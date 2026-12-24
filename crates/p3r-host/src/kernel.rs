//! The kernel calls about memory and the process: heap, alias region, borrowed stacks, `QueryMemory`,
//! `GetInfo`, and the SDK's address regions. Thread and synchronization calls are `hle_thread.c`'s.

use crate::memmap::{self, Image, Mapping, PageBits, Space, PAGE};
use crate::{clock, guest_os, profile, sys, ue_malloc};
use std::cell::Cell;
use std::ffi::{c_int, c_void};
use std::sync::atomic::{AtomicI64, AtomicU32, AtomicU64, Ordering::Relaxed, Ordering::SeqCst};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

unsafe extern "C" {
    // hle.c
    fn gate_obs_set(id: c_int, f: extern "C" fn(*mut u64, c_int));
    // loader.c
    fn module_of(p: *const c_void) -> *const sys::Module;
    // hle_thread.c
    fn svc_thread(num: c_int, regs: *mut u64) -> c_int;
    fn thr_limit_used() -> c_int;
    // crash.c
    fn dm_guest_write_prepare(addr: *mut c_void, len: usize);
    fn dm_backtrace(fp: u64);
    // main.c
    static g_flag: Flags;
    // gfx/mem/capi.rs: GPU memory placed at guest addresses
    fn dm_gfx_guest_release(lo: usize, hi: usize) -> c_int;
    // plat_android.c
    fn plat_mem_reserve(size: usize) -> *mut c_void;
    fn plat_mem_name_guest(p: *mut c_void, n: usize);
    fn plat_maps_count(max: *mut c_int) -> c_int;
    fn plat_thread_stack(top: *mut u64, size: *mut u64);
}

#[repr(C)]
struct Flags {
    thr: c_int,
    svc: c_int,
    fs: c_int,
    dbg: c_int,
    imports: c_int,
    bootprof: c_int,
}

const GB: f64 = 1_073_741_824.0;
const RES_OUT_OF_MEMORY: u64 = 0xD001;
const RES_LIMIT_REACHED: u64 = 0x10801;
const RES_OUT_OF_RESOURCE: u32 = 0xCE01;
/// `MapMemory` ranges at a time.
const MAX_MAPPINGS: usize = 4096;
/// The application pool is what the game is told (`GetInfo`) and the most it may map, as on the console:
/// its SDK keeps freed pages mapped and gives them back only when a map is refused.
const APP_POOL: u64 = profile::APP_POOL;
/// Guest mappings must carry these flags so that Linux can merge neighbours again (one mapping per give-back
/// otherwise, until vm.max_map_count is reached).
const GUEST_MAP: c_int = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE;

struct Kernel {
    space: Space,
    /// Host page size.
    page: u64,
    /// Mapped 4 KiB pages of the alias region. Read without the lock.
    alias: PageBits,
    /// Host pages of the alias region that were ever opened. Changed under `maps`.
    opened: PageBits,
    heap_len: AtomicU64,
    alias_mapped: AtomicI64,
    /// The `MapMemory` table. Its lock is held over every whole look-up, check and change of guest memory.
    maps: Mutex<Vec<Mapping>>,
}

static KERNEL: OnceLock<Kernel> = OnceLock::new();

fn kernel() -> &'static Kernel {
    KERNEL.get_or_init(Kernel::new)
}

impl Kernel {
    fn new() -> Self {
        // SAFETY: no preconditions.
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as u64;
        // SAFETY: reserves address space only.
        let base = unsafe { plat_mem_reserve(profile::MEM_RESERVE as usize) };
        if base.is_null() {
            die!("reserve guest AS ({:#x} bytes): {}", profile::MEM_RESERVE, std::io::Error::last_os_error());
        }
        let space = Space::at(base as u64, profile::MEM_RESERVE, profile::MEM_ALIAS, profile::MEM_STACK);
        log!("guest AS {base:p} +{:#x}  heap {:#x} alias {:#x}  stack {:#x}", space.reserve, space.heap, space.alias, space.stack);
        Kernel {
            space,
            page,
            alias: PageBits::new(space.alias_cap / PAGE),
            opened: PageBits::new(space.alias_cap / page),
            heap_len: AtomicU64::new(0),
            alias_mapped: AtomicI64::new(0),
            maps: Mutex::new(Vec::new()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Mapping>> {
        self.maps.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn heap_len(&self) -> u64 {
        self.heap_len.load(SeqCst)
    }

    fn alias_mapped(&self) -> u64 {
        self.alias_mapped.load(SeqCst) as u64
    }

    /// Whether the guest may read the page at `p` (page aligned). Takes no lock: `UnmapPhysicalMemory`
    /// holds the lock while the graphics layer waits for fences that the reading thread completes.
    fn page_mapped(&self, p: u64) -> bool {
        let s = &self.space;
        if p >= s.alias && p - s.alias < s.alias_cap {
            return self.alias.get((p - s.alias) / PAGE);
        }
        if p >= s.heap && p - s.heap < s.heap_cap {
            return p - s.heap < self.heap_len();
        }
        true
    }

    /// Gives guest memory back: a fresh inaccessible mapping over whole host pages. (`mprotect` alone keeps
    /// the pages resident.) True when the range now holds zero pages; false when it is only inaccessible.
    fn release(&self, lo: u64, hi: u64) -> bool {
        // SAFETY: [lo, hi) is inside the guest block and the game has given it up.
        unsafe {
            if dm_gfx_guest_release(lo as usize, hi as usize) != 0 {
                return true;
            }
            let n = (hi - lo) as usize;
            if libc::mmap(lo as *mut c_void, n, libc::PROT_NONE, GUEST_MAP | libc::MAP_FIXED, -1, 0) != libc::MAP_FAILED {
                plat_mem_name_guest(lo as *mut c_void, n);
                return true;
            }
            let e = std::io::Error::last_os_error();
            static REDS: AtomicU32 = AtomicU32::new(0);
            if REDS.fetch_add(1, Relaxed) < 8 {
                log!("[RED] guest memory {lo:#x}+{n:#x} not given back ({e}): it stays resident");
            }
            maps_red("guest_release mmap", lo, hi - lo, &e);
            if libc::mprotect(lo as *mut c_void, n, libc::PROT_NONE) != 0 {
                let e = std::io::Error::last_os_error();
                maps_red("guest_release mprotect", lo, hi - lo, &e);
                die!("guest_release mprotect {lo:#x}+{n:#x}: {e}");
            }
            false
        }
    }

    fn open(&self, what: &str, lo: u64, len: u64) {
        // SAFETY: a range of the guest block; the protection of it is put back here.
        unsafe {
            if libc::mprotect(lo as *mut c_void, len as usize, libc::PROT_READ | libc::PROT_WRITE) != 0 {
                let e = std::io::Error::last_os_error();
                maps_red(what, lo, len, &e);
                die!("{what} {lo:#x}+{len:#x}: {e}");
            }
        }
    }

    // ---- SetHeapSize ----

    /// The result; the heap's base goes to x1 when it is 0.
    fn set_heap_size(&self, size: u64) -> u64 {
        let s = &self.space;
        // nn::os turns only this and LimitReached into its own error; it aborts on anything else
        if size > s.heap_cap {
            log!("SetHeapSize OOM: req {size:#x} > cap {:#x}", s.heap_cap);
            return RES_OUT_OF_MEMORY;
        }
        let maps = self.lock();
        let previous = self.heap_len();
        if size < previous && memmap::source_busy(&maps, s.heap + size, previous - size) {
            return u64::from(memmap::RES_BAD_RANGE);
        }
        let image = image_bytes();
        if image > APP_POOL || size > APP_POOL - image {
            static ONCE: AtomicU32 = AtomicU32::new(0);
            if ONCE.fetch_add(1, Relaxed) == 0 {
                log!("[mem] SetHeapSize {size:#x} + modules {image:#x} > app pool {APP_POOL:#x}");
            }
            return RES_LIMIT_REACHED;
        }
        let charged = profile::MEM_USED + big_bss_bytes() + self.alias_mapped();
        if profile::MEM_MAP_LIMIT && (charged > APP_POOL || size > APP_POOL - charged) {
            return RES_LIMIT_REACHED;
        }
        if size > previous {
            self.open("SetHeapSize mprotect", s.heap + previous, size - previous);
            log!("[mem] heap {:.2} GB (heap region {:.2} GB)", size as f64 / GB, s.heap_cap as f64 / GB);
        } else if size < previous {
            self.release(s.heap + size, s.heap + previous);
        }
        self.heap_len.store(size, SeqCst);
        0
    }

    // ---- MapMemory: the SDK moves a new thread's stack into the stack region ----

    fn source_backed(&self, src: u64, size: u64) -> bool {
        let s = &self.space;
        if memmap::contains(s.heap, self.heap_len(), src, size) {
            return true;
        }
        // Unreal allocates its threads' stacks from its heap, which is outside the guest block
        if ue_malloc::heap_owns(src, size) {
            return true;
        }
        if memmap::contains(s.alias, s.alias_cap, src, size) {
            let (a, b) = memmap::page_span(src - s.alias, size);
            return self.alias.count_clear(a, b) == 0;
        }
        // SAFETY: returns NULL or one of the loaded modules.
        let m = unsafe { module_of(src as *const c_void).as_ref() };
        m.is_some_and(|m| m.loaded.load(SeqCst) != 0 && image(m).data_backs(src, size))
    }

    fn map_memory(&self, dst: u64, src: u64, size: u64) -> u32 {
        let s = &self.space;
        let r = memmap::map_arguments(s.stack, s.stack_cap, dst, src, size);
        if r != 0 {
            return r;
        }
        let mut maps = self.lock();
        let refused = if memmap::mapping_at(&maps, dst, size).is_some() {
            Some((memmap::RES_BAD_RANGE, "the destination is mapped already".into()))
        } else if memmap::source_busy(&maps, src, size) {
            Some((memmap::RES_BAD_RANGE, "the source is mapped elsewhere".into()))
        } else if !self.source_backed(src, size) {
            Some((memmap::RES_BAD_RANGE, format!("the source is not backed memory: {}", ue_malloc::heap_why(src, size))))
        } else if maps.len() == MAX_MAPPINGS {
            Some((RES_OUT_OF_RESOURCE, format!("{MAX_MAPPINGS} mappings already")))
        } else {
            None
        };
        if let Some((r, why)) = refused {
            drop(maps);
            log!("[RED] MapMemory refused ({r:#x}): {dst:#x} <- {src:#x} +{size:#x}: {why}");
            return r;
        }
        let mask = self.page - 1;
        let (lo, hi) = (dst & !mask, (dst + size + mask) & !mask);
        // SAFETY: dst is inside the stack region and src is backed memory, checked above; the lock keeps
        // both from being unmapped. The guest does not use the source while it is mapped, so a copy does.
        unsafe {
            if libc::mprotect(lo as *mut c_void, (hi - lo) as usize, libc::PROT_READ | libc::PROT_WRITE) != 0 {
                die!("MapMemory mprotect: {}", std::io::Error::last_os_error());
            }
            dm_guest_write_prepare(lo as *mut c_void, (hi - lo) as usize);
            std::ptr::copy_nonoverlapping(src as *const u8, dst as *mut u8, size as usize);
        }
        maps.push(Mapping { base: dst, size, src });
        drop(maps);
        static N: AtomicU32 = AtomicU32::new(0);
        if N.fetch_add(1, Relaxed) < 256 {
            log!("MapMemory {dst:#x} <- {src:#x} +{size:#x}");
        }
        0
    }

    fn unmap_memory(&self, dst: u64, src: u64, size: u64) -> u32 {
        let s = &self.space;
        let r = memmap::map_arguments(s.stack, s.stack_cap, dst, src, size);
        if r != 0 {
            return r;
        }
        let mut maps = self.lock();
        let Some(k) = maps.iter().position(|m| *m == Mapping { base: dst, size, src }) else {
            drop(maps);
            log!("UnmapMemory does not match a mapping {dst:#x}+{size:#x}");
            return memmap::RES_BAD_RANGE;
        };
        // The contents go back. Permissions stay: a host page may be shared with the next mapping.
        // SAFETY: the pair was validated by MapMemory and is still in the table.
        unsafe {
            dm_guest_write_prepare(src as *mut c_void, size as usize);
            std::ptr::copy_nonoverlapping(dst as *const u8, src as *mut u8, size as usize);
        }
        maps.swap_remove(k);
        drop(maps);
        static N: AtomicU32 = AtomicU32::new(0);
        if N.fetch_add(1, Relaxed) < 256 {
            log!("UnmapMemory {dst:#x} -> {src:#x} +{size:#x} (contents copied back)");
        }
        0
    }

    // ---- MapPhysicalMemory / UnmapPhysicalMemory ----

    fn physical_memory(&self, commit: bool, addr: u64, size: u64) -> u64 {
        let s = &self.space;
        if size == 0 || (addr | size) & (PAGE - 1) != 0 || !memmap::contains(s.alias, s.alias_cap, addr, size) {
            let num = if commit { 0x2C } else { 0x2D };
            log!("SVC {num:#x} outside the alias region {addr:#x}+{size:#x}");
            return u64::from(memmap::RES_BAD_RANGE);
        }
        let maps = self.lock();
        // The SDK commits windows again across borrowed stacks, which keeps every byte; only a decommit
        // would lose what UnmapMemory must copy back into.
        if !commit && memmap::source_busy(&maps, addr, size) {
            return u64::from(memmap::RES_BAD_RANGE);
        }
        let off = addr - s.alias;
        let (first, end) = memmap::page_span(off, size);
        let need = self.alias.count_clear(first, end) * PAGE;
        if commit && profile::MEM_MAP_LIMIT {
            // the SDK frees its cached pages and asks again when a map is refused at the pool's end
            let used = self.heap_len() + profile::MEM_USED + big_bss_bytes() + self.alias_mapped();
            if need != 0 && used + need > APP_POOL {
                drop(maps);
                static N: AtomicU32 = AtomicU32::new(0);
                if N.fetch_add(1, Relaxed) < 8 {
                    log!("[mem] MapPhysicalMemory +{size:#x} refused: {:.2} GB mapped, the application pool is full", self.alias_mapped() as f64 / GB);
                }
                return RES_LIMIT_REACHED;
            }
        }
        let (lo, hi) = if commit {
            (off & !(self.page - 1), (off + size + self.page - 1) & !(self.page - 1))
        } else {
            memmap::release_span(&self.alias, off, size, self.page)
        };
        let changed = if commit { need != 0 } else { need != size };
        let mut delta = 0i64;
        if commit {
            if changed {
                self.open("MapPhysicalMemory mprotect", s.alias + lo, hi - lo);
                // SAFETY: the range was just opened.
                unsafe { dm_guest_write_prepare((s.alias + lo) as *mut c_void, (hi - lo) as usize) };
                memmap::initialize(&self.alias, &self.opened, off, size, self.page / PAGE, |a, b| {
                    // SAFETY: pages of the range opened above that the guest has not mapped.
                    unsafe { std::ptr::write_bytes((s.alias + a * PAGE) as *mut u8, 0, ((b - a) * PAGE) as usize) };
                });
            }
            delta += (self.alias.change(first, end, true) * PAGE) as i64;
        } else {
            // the bits go first: a host reader that finds a page mapped must not find it inaccessible
            delta -= (self.alias.change(first, end, false) * PAGE) as i64;
            // released pages are fresh zeros: nothing to clear when they are mapped again
            if changed && hi > lo && self.release(s.alias + lo, s.alias + hi) {
                self.opened.change(lo / self.page, hi / self.page, false);
            }
        }
        let before = self.alias_mapped.fetch_add(delta, SeqCst);
        drop(maps);
        if before >> 28 != (before + delta) >> 28 {
            log!("[mem] alias region mapped {:.2} GB (app pool {:.2} GB)", (before + delta) as f64 / GB, APP_POOL as f64 / GB);
        }
        0
    }

    // ---- QueryMemory ----

    fn query_memory(&self, out: u64, addr: u64) {
        static IMAGES: OnceLock<Vec<Image>> = OnceLock::new();
        let images = IMAGES.get_or_init(|| sys::modules().iter().map(image).collect());
        let (mut top, mut size) = (0, 0);
        // SAFETY: two out parameters.
        unsafe { plat_thread_stack(&mut top, &mut size) };
        let maps = self.lock();
        let view = memmap::View { space: self.space, heap_len: self.heap_len(), maps: &maps, alias: &self.alias, images };
        let i = view.query(addr, (top, size));
        drop(maps);
        if out != 0 {
            // MemoryInfo: base, size, state, attribute, permission, ipc count, device count, padding
            let info: [u64; 5] = [i.base, i.size, u64::from(i.state) | u64::from(i.attr) << 32, u64::from(i.perm), 0];
            // SAFETY: the guest's 40-byte output; a protected page faults as any guest store does.
            unsafe { std::ptr::write_unaligned(out as *mut [u64; 5], info) };
        }
    }

    // ---- GetInfo ----

    /// (result, value); the value goes to x1 when the result is 0.
    fn get_info(&self, id: u64) -> (u64, u64) {
        let s = &self.space;
        let v = match id {
            0 => 7, // core mask
            1 => 0, // priority mask
            2 => s.alias,
            3 => s.alias_cap,
            4 => s.heap,
            5 => s.heap_cap,
            6 | 21 => APP_POOL,
            7 | 22 => {
                let _maps = self.lock();
                let mapped = if profile::MEM_MAP_LIMIT { self.alias_mapped() } else { 0 };
                self.heap_len() + profile::MEM_USED + big_bss_bytes() + mapped
            }
            8 => 0, // debugger attached
            11 => guest_os::entropy64(),
            12 => s.base,
            13 => s.reserve,
            14 => s.stack,
            15 => s.stack_cap,
            16 => profile::SYS_RESOURCE,
            17 => 0x40_0000,
            18 => profile::PROGRAM_ID,
            20 => user_exception_area(),
            23 => 1, // is an application
            // the thread limit of an application less the threads alive
            // SAFETY: takes hle_thread.c's own lock; nothing of ours is held.
            24 => (96 - unsafe { thr_limit_used() }).max(0) as u64,
            // thread tick count, permitted SVCs, I/O region, extra alias size: none
            25..=28 | 0xF000_0002 => 0,
            // the Switch 2's remote region and remote memory: the GPU driver that uses them is the host's
            29..=32 => 0,
            33 => PAGE, // the kernel's page size, the alignment of every module's segments
            64.. => {
                // Horizon answers InvalidEnumValue and leaves x1 alone
                static SEEN: AtomicU64 = AtomicU64::new(0);
                if SEEN.swap(id, Relaxed) != id {
                    log!("svc GetInfo: invalid info type {id:#x}");
                }
                return (0xF001, 0);
            }
            _ => {
                static SEEN: AtomicU64 = AtomicU64::new(0);
                if SEEN.fetch_or(1 << id, Relaxed) & 1 << id == 0 {
                    log!("[RED] svc GetInfo: unknown info type {id} (answered 0)");
                }
                0
            }
        };
        (0, v)
    }
}

/// The user exception context area: newer SDKs write at +0x1c0 of it.
fn user_exception_area() -> u64 {
    #[repr(align(4096))]
    struct Area(#[allow(dead_code)] [u8; 4096]);
    static mut AREA: Area = Area([0; 4096]);
    &raw mut AREA as u64
}

fn image(m: &sys::Module) -> Image {
    Image {
        base: m.base_addr(),
        size: m.size as u64,
        text_end: m.text_end,
        ro_off: m.ro_off,
        data_off: m.data_off,
        key_page_off: m.key_page_off,
        key_page_size: m.key_page_size,
        patch_off: m.patch_off,
        patch_len: m.patch_len,
        back_off: m.back_off,
        back_len: m.back_len,
    }
}

/// What the modules take from the application pool, in 2 MiB steps.
fn image_bytes() -> u64 {
    sys::modules().iter().map(|m| m.size as u64).sum::<u64>().next_multiple_of(0x20_0000)
}

/// A module rewritten with its patch area before it has a large bss, which Horizon counts as used.
fn big_bss_bytes() -> u64 {
    let big = sys::modules().iter().filter(|m| m.patch_off < 0);
    big.map(|m| m.size as u64 - m.back_len - m.file_image_len).sum()
}

/// A memory call on guest memory failed with ENOMEM, which on Linux also means too many memory maps.
fn maps_red(what: &str, addr: u64, len: u64, e: &std::io::Error) {
    if e.raw_os_error() != Some(libc::ENOMEM) {
        return;
    }
    let mut max = 0;
    // SAFETY: an out parameter.
    let n = unsafe { plat_maps_count(&mut max) };
    if n >= 0 {
        let limit = if n >= max - 64 { ": at the limit, a change that splits a mapping fails" } else { "" };
        log!("[RED] {what} {addr:#x}+{len:#x}: ENOMEM with {n} memory maps in the process (vm.max_map_count {max}){limit}");
    }
}

// ---- the dispatcher ----

/// Kernel call `num`; `regs` are x0 to x30 as the gate saved them.
#[unsafe(no_mangle)]
pub extern "C" fn svc_dispatch(num: c_int, regs: *mut u64, orig_addr: u64) -> u64 {
    let k = kernel();
    // SAFETY: the frame of the gate, 31 registers.
    if unsafe { svc_thread(num, regs) } != 0 {
        return unsafe { *regs };
    }
    // SAFETY: as above; nothing else touches the frame while the guest thread is here.
    let r = unsafe { &mut *regs.cast::<[u64; 31]>() };
    match num {
        0x01 => {
            r[0] = k.set_heap_size(r[1]);
            if r[0] == 0 {
                r[1] = k.space.heap;
            }
        }
        // permission and attribute changes do nothing, but must be refused on a borrowed range
        0x02 | 0x03 => {
            let (addr, size) = (r[0], r[1]);
            let busy = size > u64::MAX - addr || (size != 0 && memmap::source_busy(&k.lock(), addr, size));
            r[0] = if busy { u64::from(memmap::RES_BAD_RANGE) } else { 0 };
        }
        0x04 => r[0] = u64::from(k.map_memory(r[0], r[1], r[2])),
        0x05 => r[0] = u64::from(k.unmap_memory(r[0], r[1], r[2])),
        0x06 => {
            k.query_memory(r[0], r[2]);
            (r[0], r[1]) = (0, 0);
        }
        0x2C | 0x2D => r[0] = k.physical_memory(num == 0x2C, r[0], r[1]),
        0x26 => break_(r, orig_addr),
        // GetSystemTick: no result; the SDK mostly reads the counter itself (a gate in hle.c)
        0x1E => {
            clock::guest_clock_read_wait();
            (r[0], r[1]) = (0, clock::guest_ticks());
        }
        // OutputDebugString
        0x27 => {
            // SAFETY: set once by main.c before the guest runs.
            if unsafe { g_flag.dbg } != 0 {
                debug_string(r[0], r[1]);
            }
            r[0] = 0;
        }
        0x29 => {
            let (result, value) = k.get_info(r[1]);
            r[0] = result;
            if result == 0 {
                r[1] = value;
            }
        }
        _ => {
            static SEEN: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
            let n = num as usize & 0xFF;
            if SEEN[n / 64].fetch_or(1 << (n % 64), Relaxed) & 1 << (n % 64) == 0 {
                log!("SVC {num:#x} x0={:#x} x1={:#x} x2={:#x} (placeholder returns success)", r[0], r[1], r[2]);
            }
            r[0] = 0;
        }
    }
    0
}

/// Break: the SDK's abort. The process ends unless it is only a notification.
fn break_(r: &mut [u64; 31], orig_addr: u64) {
    let mut code = [0u8; 4];
    let result = if r[1] != 0 && r[2] >= 4 && sys::mem_read(r[1], &mut code) { u32::from_le_bytes(code) } else { 0 };
    // SAFETY: returns NULL or one of the loaded modules.
    let m = unsafe { module_of(r[30] as *const c_void).as_ref() };
    static N: AtomicU32 = AtomicU32::new(0);
    log!(
        "Break#{} reason={:#x} Result={result:#x} svc at {}+{orig_addr:#x}",
        N.fetch_add(1, Relaxed) + 1,
        r[0],
        m.map_or("?", sys::Module::name)
    );
    // SAFETY: the guest's frame pointer; the walk reads it safely.
    unsafe { dm_backtrace(r[29]) };
    if r[0] & 0x8000_0000 == 0 {
        // SAFETY: ends the process.
        unsafe { libc::_exit(42) };
    }
}

fn debug_string(at: u64, len: u64) {
    let mut buf = [0u8; 512];
    let n = (len as usize).min(buf.len() - 9);
    buf[..8].copy_from_slice(b"[guest] ");
    if sys::mem_read(at, &mut buf[8..8 + n]) {
        buf[8 + n] = b'\n';
        // SAFETY: an initialized buffer to stderr.
        unsafe { libc::write(2, buf.as_ptr().cast::<c_void>(), 9 + n) };
    }
}

// ---- what other parts of the host ask about guest memory ----

/// The whole guest block (NULL and 0 before it is reserved).
#[unsafe(no_mangle)]
pub extern "C" fn svc_guest_range(base: *mut *mut u8, size: *mut usize) {
    let s = KERNEL.get().map(|k| k.space);
    // SAFETY: the caller's two out parameters.
    unsafe {
        *base = s.map_or(0, |s| s.base) as *mut u8;
        *size = s.map_or(0, |s| s.reserve) as usize;
    }
}

/// Whether the address is in the guest block, where every guest thread's stack is.
#[unsafe(no_mangle)]
pub extern "C" fn dm_guest_as_contains(a: usize) -> c_int {
    c_int::from(KERNEL.get().is_some_and(|k| (a as u64).wrapping_sub(k.space.base) < k.space.reserve))
}

/// The 4 KiB pages of `[a, a + n)` the guest has not mapped; 0 outside the alias and heap regions.
#[unsafe(no_mangle)]
pub extern "C" fn dm_guest_unmapped(a: usize, n: usize) -> u64 {
    let Some(k) = KERNEL.get().filter(|_| n != 0) else { return 0 };
    let (a, end) = (a as u64, a as u64 + n as u64);
    (a & !(PAGE - 1)..end).step_by(PAGE as usize).filter(|&p| !k.page_mapped(p)).count() as u64
}

/// Copies `[a, a + n)` to `dst`, pages the guest has not mapped as zeros; returns how many those were.
#[unsafe(no_mangle)]
pub extern "C" fn dm_guest_read_mapped(dst: *mut c_void, a: usize, n: usize) -> u64 {
    if n == 0 {
        return 0;
    }
    // SAFETY: the caller's buffer of n bytes.
    let dst = unsafe { std::slice::from_raw_parts_mut(dst.cast::<u8>(), n) };
    let k = KERNEL.get();
    memmap::read_mapped(dst, a as u64, |p| k.is_none_or(|k| k.page_mapped(p)), guest_copy)
}

/// Copies our own memory, which may become inaccessible meanwhile: the kernel reads it, so such a page is a
/// short count and not a signal. Returns the bytes copied.
fn guest_copy(dst: &mut [u8], from: u64) -> usize {
    let l = libc::iovec { iov_base: dst.as_mut_ptr().cast(), iov_len: dst.len() };
    let r = libc::iovec { iov_base: from as *mut c_void, iov_len: dst.len() };
    // SAFETY: the destination is `dst`; the kernel checks the source.
    let got = unsafe { libc::process_vm_readv(libc::getpid(), &l, 1, &r, 1, 0) };
    if got >= 0 {
        return got as usize;
    }
    let e = std::io::Error::last_os_error();
    if e.raw_os_error() == Some(libc::EFAULT) {
        return 0;
    }
    static RED: AtomicU32 = AtomicU32::new(0);
    if RED.fetch_add(1, Relaxed) == 0 {
        log!("[RED] process_vm_readv refused ({e}): guest pages are copied without fault protection");
    }
    // SAFETY: the caller checked the pages are mapped.
    unsafe { std::ptr::copy_nonoverlapping(from as *const u8, dst.as_mut_ptr(), dst.len()) };
    dst.len()
}

/// The loader asks before it takes a module out: refused while a mapped stack borrows its data.
#[unsafe(no_mangle)]
pub extern "C" fn svc_nro_deactivate(m: *const sys::Module) -> c_int {
    // SAFETY: one of the loader's modules.
    let m = unsafe { &*m };
    let maps = kernel().lock();
    if memmap::source_busy(&maps, m.base_addr(), m.size as u64) {
        return 0;
    }
    m.loaded.store(0, SeqCst);
    1
}

// ---- the SDK's address regions ----
// The rewriter puts observation gates on the sdk's region manager and on two places that reserve a region
// sized for the console's 64 GiB alias region. Such a request is cut to what is left, or it would abort.

const OBS_REGION_ASK: c_int = 22;
const OBS_REGION_GOT: c_int = 23;
const OBS_REGION_FREE: c_int = 24;
const OBS_STDALLOC_INIT: c_int = 25;
const OBS_UE_REGION: c_int = 26;

/// The regions made: (offset in the alias region, size).
static REGIONS: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());
thread_local!(static ASKED: Cell<u64> = const { Cell::new(0) });

fn regions() -> MutexGuard<'static, Vec<(u64, u64)>> {
    REGIONS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// SAFETY of every callback: `r` is the gate's frame of x0 to x29, and writes to it reach the guest.
extern "C" fn region_ask(r: *mut u64, _: c_int) {
    ASKED.set(unsafe { *r.add(2) });
}

extern "C" fn region_got(r: *mut u64, reg: c_int) {
    let s = kernel().space;
    if !(0..31).contains(&reg) {
        return;
    }
    let off = unsafe { *r.add(reg as usize) }.wrapping_sub(s.alias);
    if off >= s.alias_cap {
        return;
    }
    let size = ASKED.get();
    regions().push((off, size));
    if size >= 0x1000_0000 {
        log!("[mem] address region {:.2} GB at alias +{:.2} GB", size as f64 / GB, off as f64 / GB);
    }
}

extern "C" fn region_free(r: *mut u64, _: c_int) {
    let off = unsafe { *r.add(1) }.wrapping_sub(kernel().space.alias);
    let mut t = regions();
    if let Some(i) = t.iter().position(|&(o, _)| o == off) {
        t.swap_remove(i);
    }
}

fn room() -> u64 {
    memmap::alias_room(kernel().space.alias_cap, &regions())
}

/// `StandardAllocator::Initialize(nullptr, size)` lays a heap out over a region of `size`.
extern "C" fn stdalloc_init(r: *mut u64, _: c_int) {
    // a heap over memory the game passes in takes no region
    if unsafe { *r.add(1) } != 0 {
        return;
    }
    let (cap, size) = (room(), unsafe { *r.add(2) });
    if cap != 0 && size > cap {
        log!("[mem] StandardAllocator::Initialize(nullptr, {:.2} GB): {:.2} GB of address space", size as f64 / GB, cap as f64 / GB);
        unsafe { *r.add(2) = cap };
    }
}

/// Unreal's own engine region: the register the gate names holds its size, x1 the request.
extern "C" fn ue_region(r: *mut u64, reg: c_int) {
    if !(1..=28).contains(&reg) || reg == 18 {
        return;
    }
    let (cap, size) = (room(), unsafe { *r.add(reg as usize) });
    if cap != 0 && size > cap {
        log!("[mem] Unreal's engine region: {:.2} GB asked, {:.2} GB of address space", size as f64 / GB, cap as f64 / GB);
        unsafe {
            *r.add(reg as usize) = cap;
            *r.add(1) = cap;
        }
    }
}

/// Before the loader runs: it looks at which gates have a callback while it loads.
extern "C" fn attach_gates() {
    let gates: [(c_int, extern "C" fn(*mut u64, c_int)); 5] = [
        (OBS_REGION_ASK, region_ask),
        (OBS_REGION_GOT, region_got),
        (OBS_REGION_FREE, region_free),
        (OBS_STDALLOC_INIT, stdalloc_init),
        (OBS_UE_REGION, ue_region),
    ];
    for (id, f) in gates {
        // SAFETY: hle.c keeps the callbacks in a static table.
        unsafe { gate_obs_set(id, f) };
    }
}

#[used]
#[unsafe(link_section = ".init_array")]
static ATTACH: extern "C" fn() = attach_gates;
