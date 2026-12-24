//! Command memory: the segments the host lends when the game's own pool runs out, and the rooms of
//! [`super::arena`] an empty pool's grants are carved from.
//!
//! Our records are larger than real-device NVN commands, so the budget the game reserved for them is not
//! necessarily enough, and an out-of-memory callback that adds nothing is not an error of the game but
//! something the host must catch. A segment is lent for one recording and reclaimed when the game gives
//! out memory overlapping the guest range that recording occupies; a room of an empty pool's grant has
//! no guest range, so it is never reclaimed and only its unused tail goes back.

use super::arena::Arena;
use super::obj::Cmd;
use super::rec::{op, OpHdr};
use std::cell::RefCell;
use std::ffi::{c_int, c_void};
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Mutex, Once, OnceLock};

/// `HOSTSEG_SZ`: a segment lent for a recording, and a room chunk.
pub const HOSTSEG_SZ: usize = 256 << 10;
/// `HOSTSEG_SMALL`: a room of an empty pool's grant.
pub const HOSTSEG_SMALL: usize = 4 << 10;
/// `HOSTSEG_CAP`: the cap over every segment's and every chunk's bytes together.
pub const HOSTSEG_CAP: u64 = 1 << 30;
/// `OP_RESERVE`: the bytes kept at the segment end after every record but the END, one JUMP.
pub const OP_RESERVE: u32 = 16;
/// `NVN_COMMAND_BUFFER_MEMORY_EVENT_OUT_OF_COMMAND_MEMORY` (nvn.h).
const MEM_EVENT_OUT: c_int = 0;

#[cfg(all(target_os = "android", not(test)))]
unsafe extern "C" {
    // crash.rs: the page-fault hooks, and the preparation before the host writes guest memory.
    fn dm_fault_hook_register(f: unsafe extern "C" fn(*mut c_void, c_int, *mut c_void) -> c_int);
    fn dm_guest_write_prepare(addr: *mut c_void, len: usize);
    // kernel.rs: the 4 KiB pages of a range the guest has not mapped.
    fn dm_guest_unmapped(a: usize, n: usize) -> u64;
    // loader.rs: the module an address is in.
    fn module_of(p: *const c_void) -> *const crate::sys::Module;
}

/// The frame the host is on; 0 off Android, where the C is not linked.
pub fn frame() -> u64 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: a plain call.
        super::stats::dm_nvn_frame_count()
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        0
    }
}

/// Before the host writes guest memory at `[addr, addr + len)`.
pub fn write_prepare(addr: *mut c_void, len: usize) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: addr is guest memory of a pool the game gave.
        unsafe { dm_guest_write_prepare(addr, len) };
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (addr, len);
    }
}

/// The 4 KiB pages of `[a, a + n)` the guest has not mapped; 0 outside the alias and heap regions.
pub fn unmapped(a: usize, n: usize) -> u64 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: a plain call.
        unsafe { dm_guest_unmapped(a, n) }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = n;
        u64::from((a as u64) >= UNMAPPED.load(Relaxed))
    }
}

#[cfg(not(all(target_os = "android", not(test))))]
static UNMAPPED: AtomicU64 = AtomicU64::new(u64::MAX);

/// The stand-in's answer for [`unmapped`]: every address at or above it is unmapped.
#[cfg(not(all(target_os = "android", not(test))))]
pub fn set_unmapped(from: usize) {
    UNMAPPED.store(from as u64, Relaxed);
}

/// The module a code address is in: its name and its offset in it. None when it is in no module.
pub fn module_at(p: usize) -> Option<(&'static str, u64)> {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let m = unsafe { module_of(p as *const c_void) };
        if m.is_null() {
            return None;
        }
        // SAFETY: the module table is filled once at start-up and never freed.
        let m = unsafe { &*m };
        Some((m.name(), (p as u64).wrapping_sub(m.base_addr())))
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = p;
        None
    }
}

/// Reads `out` at `addr`; false when it is not readable.
pub fn mem_read(addr: u64, out: &mut [u8]) -> bool {
    #[cfg(all(target_os = "android", not(test)))]
    {
        crate::sys::mem_read(addr, out)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        // SAFETY: out is the caller's buffer and addr is memory this process owns.
        unsafe { out.copy_from_slice(std::slice::from_raw_parts(addr as *const u8, out.len())) };
        true
    }
}

// ---- the segments the host lends ----

/// `hostseg_t`, without its `frame`: the reuse of an origin-less segment by age was the only reader,
/// and `dm_ue_malloc_ue4_20` is 0 for this game.
struct Lent {
    mem: *mut u8,
    n: usize,
    busy: c_int,
    org_lo: usize,
    org_hi: usize,
}

/// `g_hostseg_mu`: the segment pool and the arena's chunk count.
static MU: Mutex<()> = Mutex::new(());
/// `g_hostseg`, only under [`MU`].
static mut SEGS: Vec<Lent> = Vec::new();
/// `g_hostseg_bytes`, only under [`MU`].
static BYTES: AtomicU64 = AtomicU64::new(0);
/// `hostseg_take`'s `total`: how many segments were lent, counted without the lock as in the C.
static LENTS: AtomicU32 = AtomicU32::new(0);
/// `g_cmdarena_chunks`.
static CHUNKS: AtomicU32 = AtomicU32::new(0);
/// `g_cmdarena_grants` and `g_cmdarena_fresh`.
static GRANTS: AtomicU32 = AtomicU32::new(0);
static FRESH: AtomicU32 = AtomicU32::new(0);
/// `g_cmdarena_back`.
static BACK: AtomicU32 = AtomicU32::new(0);
/// `g_cmdarena_on`: a chunk was handed to an arena, so [`end_room`] and [`reopen`] may run.
static ON: AtomicUsize = AtomicUsize::new(0);

// `t_cmdarena`: one arena per thread.
thread_local! {
    static ARENA: RefCell<Arena> = const { RefCell::new(Arena::new()) };
}

/// `align8`.
fn align8(p: *mut u8) -> *mut u8 {
    ((p as usize + 7) & !7usize) as *mut u8
}

/// `put_hdr`: the `{op, size}` header of a record, written before its payload.
pub fn put_hdr(p: *mut u8, op: u32, size: u32) {
    // SAFETY: p points at 8 bytes of command memory the recording owns.
    unsafe { p.cast::<OpHdr>().write_unaligned(OpHdr { op, size }) };
}

/// `hostseg_size`: a segment of `want` bytes plus room for the next JUMP, rounded to 4 KiB; an empty
/// pool's grant takes a whole segment.
pub fn seg_size(empty_pool: bool, want: usize) -> usize {
    if empty_pool {
        return HOSTSEG_SZ;
    }
    if want + 16 > HOSTSEG_SZ {
        (want + 16 + 0xfff) & !0xfff
    } else {
        HOSTSEG_SZ
    }
}

/// `cmd_new_segment`: a new segment of `n` bytes at `mem`. A recording in progress with records writes
/// a JUMP at the old write pointer to link it, and those 16 bytes count into `used`; a recording with
/// none yet starts here, its first record being its handle.
pub fn new_segment(o: &mut Cmd, mem: *mut u8, n: usize) {
    let start = align8(mem);
    // SAFETY: the segment is [mem, mem + n).
    let end = unsafe { mem.add(n) };
    if o.recording == 1 && !o.cur.is_null() {
        put_hdr(o.cur, op::JUMP, 16);
        // SAFETY: the JUMP stands where a record was to go, so 16 bytes are free at o.cur.
        unsafe { o.cur.add(8).cast::<*mut u8>().write_unaligned(start) };
        o.used = o.used.wrapping_add(16);
    }
    o.cur = start;
    o.end = end;
}

/// `hostseg_take`: a segment of `n` bytes. Its origin is the current recording's guest bytes
/// `[BEGIN, end of JUMP)`; a write pointer already in a host segment keeps that segment's origin.
pub fn take(o: Option<&Cmd>, n: usize) -> *mut u8 {
    let f = frame();
    let cur = o.map_or(0, |o| o.cur as usize);
    let (mut lo, mut hi) = (0usize, 0usize);
    let mut m;
    {
        let _g = MU.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: SEGS is only touched under MU.
        let segs = unsafe { &mut *std::ptr::addr_of_mut!(SEGS) };
        let mut in_seg = false;
        if let (true, Some(o)) = (cur != 0, o) {
            for s in segs.iter() {
                // By the segment's end too: a small segment can end where another one starts.
                if cur >= s.mem as usize && o.end == unsafe { s.mem.add(s.n) } {
                    lo = s.org_lo;
                    hi = s.org_hi;
                    in_seg = true;
                    break;
                }
            }
        }
        if !in_seg {
            if let Some(o) = o.filter(|o| o.recording != 0 && !o.cur.is_null()) {
                let c = o.cur as usize;
                lo = if o.recording == 1 && !o.begin.is_null() && (o.begin as usize) <= c { o.begin as usize } else { c };
                hi = c + 16;
            }
        }
        m = std::ptr::null_mut();
        for s in segs.iter_mut() {
            if s.busy == 0 && s.n == n {
                *s = Lent { mem: s.mem, n, busy: 1, org_lo: lo, org_hi: hi };
                m = s.mem;
                break;
            }
        }
        if m.is_null() && BYTES.load(Relaxed) + n as u64 <= HOSTSEG_CAP {
            // SAFETY: n bytes of host memory, kept until the process ends.
            let p = unsafe { libc::malloc(n).cast::<u8>() };
            if !p.is_null() {
                segs.push(Lent { mem: p, n, busy: 1, org_lo: lo, org_hi: hi });
                BYTES.store(BYTES.load(Relaxed) + n as u64, Relaxed);
                m = p;
            }
        }
    }
    let t = LENTS.fetch_add(1, Relaxed) + 1;
    if m.is_null() {
        crate::die!("NVN command memory: the game's pool is empty and host-lent segments reached {} MB without being reclaimed by the game's blocks", HOSTSEG_CAP >> 20);
    }
    if t == 1 || t % 1024 == 0 {
        // SAFETY: SEGS is only read under MU.
        let (ns, bytes) = {
            let _g = MU.lock().unwrap_or_else(|e| e.into_inner());
            (unsafe { (*SEGS).len() }, BYTES.load(Relaxed))
        };
        crate::log!(
            "[nvn] the game's command memory ran short, the host lends a segment of {} KB ({} times so far, frame {}, segment pool {} segments, {} KB)",
            n >> 10,
            t,
            f,
            ns,
            bytes >> 10
        );
    }
    m
}

/// The segments of the pool, for a test: how many there are, how many are free, and their bytes.
#[cfg(test)]
pub fn pool_state() -> (usize, usize, u64) {
    let _g = MU.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: SEGS is only read under MU.
    let segs = unsafe { &*std::ptr::addr_of!(SEGS) };
    (segs.len(), segs.iter().filter(|s| s.busy == 0).count(), BYTES.load(Relaxed))
}

/// `hostseg_release`: the segments whose recording's guest bytes overlap `[lo, hi)` are dead.
pub fn release(lo: usize, hi: usize) {
    let _g = MU.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: SEGS is only touched under MU.
    for s in unsafe { &mut *std::ptr::addr_of_mut!(SEGS) }.iter_mut() {
        if s.busy != 0 && s.org_hi > lo && s.org_lo < hi {
            s.busy = 0;
        }
    }
}

/// `cmdarena_room`: a room of [`HOSTSEG_SMALL`] in this thread's arena, adding a chunk of
/// [`HOSTSEG_SZ`] when the lane's chunk has too little left. Null at the cap.
fn room() -> *mut u8 {
    let lane = ARENA.with(|a| a.borrow().lane_pick());
    let p = ARENA.with(|a| a.borrow_mut().take(lane, HOSTSEG_SMALL));
    if !p.is_null() {
        return p;
    }
    let m;
    {
        let _g = MU.lock().unwrap_or_else(|e| e.into_inner());
        let left = BYTES.load(Relaxed) + HOSTSEG_SZ as u64 <= HOSTSEG_CAP;
        // SAFETY: HOSTSEG_SZ bytes of host memory, kept until the process ends.
        m = if left { unsafe { libc::malloc(HOSTSEG_SZ).cast::<u8>() } } else { std::ptr::null_mut() };
        if !m.is_null() {
            BYTES.store(BYTES.load(Relaxed) + HOSTSEG_SZ as u64, Relaxed);
            CHUNKS.fetch_add(1, Relaxed);
        }
    }
    if m.is_null() {
        return std::ptr::null_mut();
    }
    ARENA.with(|a| a.borrow_mut().add(lane, m, HOSTSEG_SZ));
    ON.store(1, Relaxed);
    let k = CHUNKS.load(Relaxed);
    if k == 1 || k % 64 == 0 {
        crate::log!(
            "[nvn] the game's command memory ran short, the host lends rooms of {} KB from chunks of {} KB ({} grants so far, {} from a command buffer initialized again, {} rooms' tails given back; frame {}, {} chunks, {} KB lent in all)",
            HOSTSEG_SMALL >> 10,
            HOSTSEG_SZ >> 10,
            GRANTS.load(Relaxed),
            FRESH.load(Relaxed),
            BACK.load(Relaxed),
            frame(),
            k,
            BYTES.load(Relaxed) >> 10
        );
    }
    ARENA.with(|a| a.borrow_mut().take(lane, HOSTSEG_SMALL))
}

/// `cmdarena_grant`: a room for an empty pool's grant, as a new segment of [`HOSTSEG_SMALL`].
pub fn grant(o: &mut Cmd) {
    {
        let _g = MU.lock().unwrap_or_else(|e| e.into_inner());
        GRANTS.fetch_add(1, Relaxed);
        if o.cur.is_null() {
            FRESH.fetch_add(1, Relaxed);
        }
    }
    let p = room();
    if p.is_null() {
        crate::die!("NVN command memory: the game's pool is empty and host-lent segments reached {} MB without being reclaimed by the game's blocks", HOSTSEG_CAP >> 20);
    }
    new_segment(o, p, HOSTSEG_SMALL);
}

/// `cmdarena_end`: a recording that ended in the room handed out last gives the room's tail back, and
/// its command buffer's segment ends at the END.
pub fn end_room(o: &mut Cmd) {
    if ON.load(Relaxed) == 0 {
        return;
    }
    if ARENA.with(|a| a.borrow_mut().end(o.cur, o.end)) {
        o.end = o.cur;
        BACK.fetch_add(1, Relaxed);
    }
}

/// `cmdarena_reopen`: a recording's first record on a command buffer whose room was given back, with no
/// grant since, takes a new room right where the tail went back if nothing took it meanwhile.
pub fn reopen(o: &mut Cmd) -> bool {
    if ON.load(Relaxed) == 0 || o.recording != 2 || o.cur.is_null() || o.cur != o.end {
        return false;
    }
    let lane = ARENA.with(|a| a.borrow().lane_at(o.end));
    let p = if lane >= 0 { ARENA.with(|a| a.borrow_mut().take(lane as usize, HOSTSEG_SMALL)) } else { std::ptr::null_mut() };
    if !p.is_null() {
        new_segment(o, p, HOSTSEG_SMALL);
    }
    !p.is_null()
}

// ---- the game's out-of-memory callback ----

/// What the signal hook of [`cb_fault`] needs per thread: the callback this thread is in, and whether
/// it branched to 0.
#[derive(Default)]
struct CbState {
    cb: AtomicU64,
    null: AtomicUsize,
}

/// The key whose value is this thread's [`CbState`]. A pthread key and not `thread_local!`: the hook
/// reads it in a signal handler, where a Rust thread-local's first access would allocate.
static CB_KEY: OnceLock<libc::pthread_key_t> = OnceLock::new();

/// The key, made on first use.
fn cb_key() -> libc::pthread_key_t {
    *CB_KEY
        .get_or_init(|| {
            let mut k = 0;
            // SAFETY: k is the out pointer and the key has no destructor.
            if unsafe { libc::pthread_key_create(&mut k, None) } != 0 {
                crate::die!("NVN command memory: pthread_key_create");
            }
            k
        })
}

/// This thread's state, made on its first callback. The signal handler never calls this: it reads
/// [`CB_KEY`] with `get`, which allocates nothing, and answers 0 when the key is not there yet.
fn cb_state() -> *mut CbState {
    let key = cb_key();
    let s = unsafe { libc::pthread_getspecific(key) };
    if !s.is_null() {
        return s.cast();
    }
    // SAFETY: a box leaked for the life of the thread; the key belongs to this process.
    let b: *mut CbState = std::ptr::from_mut(Box::leak(Box::new(CbState::default())));
    unsafe { libc::pthread_setspecific(key, b.cast()) };
    b
}

/// The two registers of a signal context the hook reads and writes.
#[derive(Clone, Copy)]
pub struct Uc {
    pub pc: u64,
    pub lr: u64,
}

#[cfg(all(target_os = "android", not(test)))]
unsafe fn uc_of(uc: *mut c_void) -> Uc {
    // SAFETY: uc is the context a signal handler was given.
    let m = unsafe { &(*uc.cast::<libc::ucontext_t>()).uc_mcontext };
    Uc { pc: m.pc, lr: m.regs[30] }
}

#[cfg(all(target_os = "android", not(test)))]
unsafe fn uc_put(uc: *mut c_void, u: &Uc) {
    // SAFETY: uc is the context a signal handler was given.
    unsafe { (&mut *uc.cast::<libc::ucontext_t>()).uc_mcontext.pc = u.pc };
}

#[cfg(not(all(target_os = "android", not(test))))]
unsafe fn uc_of(uc: *mut c_void) -> Uc {
    // SAFETY: the test hands over a Uc it owns.
    unsafe { *uc.cast() }
}

#[cfg(not(all(target_os = "android", not(test))))]
unsafe fn uc_put(uc: *mut c_void, u: &Uc) {
    // SAFETY: the test hands over a Uc it owns.
    unsafe { *uc.cast::<Uc>() = *u };
}

/// BLR Xn (any register) or BL.
fn is_call(insn: u32) -> bool {
    (insn & 0xFFFF_FC1F) == 0xD63F_0000 || (insn & 0xFC00_0000) == 0x9400_0000
}

/// `cmd_cb_fault`: the hook for a call to address 0 made by the game's command memory callback. 1 when
/// the branch is taken and the instruction must run again at the call's return address.
fn cb_fault_u(u: &mut Uc, addr: *mut c_void, is_write: c_int) -> c_int {
    if !addr.is_null() || is_write != 0 || u.pc != 0 {
        return 0; // only a branch to 0, tested before the thread's state is read
    }
    let Some(key) = CB_KEY.get() else { return 0 }; // no callback was ever entered on this thread
    let st = unsafe { libc::pthread_getspecific(*key).cast::<CbState>() };
    if st.is_null() {
        return 0;
    }
    // SAFETY: the box belongs to this thread and was made outside the handler.
    let st = unsafe { &*st };
    let cb = st.cb.load(Relaxed);
    if cb == 0 {
        return 0;
    }
    let lr = u.lr;
    if lr < cb.wrapping_add(4) || lr.wrapping_sub(cb) > 0x100 {
        return 0;
    }
    let mut insn = 0u32;
    // SAFETY: a 4-byte buffer on the stack.
    if !mem_read(lr.wrapping_sub(4) as u64, unsafe { std::slice::from_raw_parts_mut((&mut insn as *mut u32).cast(), 4) }) {
        return 0;
    }
    // The call before lr: BLR Xn, or BL to code that branched on to 0.
    if !is_call(insn) {
        return 0;
    }
    u.pc = lr;
    st.null.store(1, Relaxed);
    1
}

unsafe extern "C" fn cb_fault(addr: *mut c_void, is_write: c_int, uc: *mut c_void) -> c_int {
    let mut u = unsafe { uc_of(uc) };
    let r = cb_fault_u(&mut u, addr, is_write);
    unsafe { uc_put(uc, &u) };
    r
}

fn cb_hook() {
    let _ = cb_key(); // made before the hook can run on another thread
    #[cfg(all(target_os = "android", not(test)))]
    unsafe {
        dm_fault_hook_register(cb_fault)
    };
}

static LOGGED: AtomicU32 = AtomicU32::new(0);
static LENT_ONCE: AtomicU32 = AtomicU32::new(0);

/// `cmd_cb_call`: runs the game's callback. 1 when it called a null function, which is taken as adding
/// nothing. The thread's own callback is saved and put back: one may record on another command buffer.
fn cb_call(o: &mut Cmd, need: usize) -> bool {
    static ONCE: Once = Once::new();
    ONCE.call_once(cb_hook);
    // SAFETY: the box belongs to this thread and lives until the process ends.
    let st = unsafe { &*cb_state() };
    let cb = o.cb.map_or(0, |f| f as *const () as usize) as u64;
    let outer = st.cb.swap(cb, Relaxed);
    st.null.store(0, Relaxed);
    if let Some(f) = o.cb {
        // SAFETY: o is the command buffer the game gave and f its own callback.
        unsafe { f(o as *mut Cmd, MEM_EVENT_OUT, need, o.cb_data) };
    }
    let null_call = st.null.load(Relaxed) != 0;
    st.cb.store(outer, Relaxed);
    st.null.store(0, Relaxed);
    if null_call && LOGGED.swap(1, Relaxed) == 0 {
        let (name, off) = module_at(cb as usize).unwrap_or(("?", cb));
        crate::log!(
            "[nvn] command memory: the game's memory callback {}+{} called a null function (no out-of-memory handler set) for {} bytes: taken as adding none, the host lends a segment (logged once)",
            name,
            hx(off),
            need
        );
    }
    null_call
}

/// C's `%#llx`: a plain 0 for zero.
fn hx(v: u64) -> String {
    if v == 0 {
        String::from("0")
    } else {
        format!("{v:#x}")
    }
}

// ---- one record ----

/// `cmd_alloc_keep`: space for one record of `size` bytes with `keep` bytes kept after it (`OP_RESERVE`,
/// none for the END). When the segment has too little, the game is called back per the NVN convention
/// to add command memory, at most twice, and then a host segment is lent.
pub fn alloc_keep(o: &mut Cmd, size: u32, keep: u32) -> *mut u8 {
    let size = size.wrapping_add(7) & !7;
    let need = size as usize + keep as usize;
    let mut tries = 0u32;
    let mut declined = false;
    while o.cur.is_null() || (o.cur as usize) + need > o.end as usize {
        // The game's callback cannot supply enough: continue recording in a host segment instead.
        let lend = o.cb.is_none() || tries == 2 || declined;
        if lend && need <= HOSTSEG_SMALL && reopen(o) {
            break;
        }
        if lend {
            if LENT_ONCE.fetch_add(1, Relaxed) == 0 {
                crate::log!(
                    "[nvn] command memory: the game's callback did not add enough (cb={:p}, need {} bytes), using a host-lent segment",
                    o.cb.map_or(std::ptr::null(), |f| f as *const () as *const c_void),
                    need
                );
            }
            let sz = seg_size(false, need);
            let m = take(Some(o), sz);
            new_segment(o, m, sz);
            break;
        }
        declined = cb_call(o, need);
        tries += 1;
    }
    let p = o.cur;
    // SAFETY: the segment holds `size` bytes from p.
    o.cur = unsafe { p.add(size as usize) };
    o.used = o.used.wrapping_add(size as u64);
    // The header is written with op 0 first: a record not finished yet reads as op 0.
    put_hdr(p, 0, size);
    if o.recording == 2 {
        o.begin = p;
        o.recording = 1;
    }
    p
}

/// `cmd_alloc`: space for one record, keeping [`OP_RESERVE`] bytes after it.
pub fn alloc(o: &mut Cmd, size: u32) -> *mut u8 {
    alloc_keep(o, size, OP_RESERVE)
}

#[cfg(test)]
mod tests {
    use super::super::obj::MAGIC_CMD;
    use super::*;
    use std::ffi::c_void;

    /// The thread's callback state, with `cb` as the callback this thread is in.
    fn set_cb(cb: u64) {
        // SAFETY: the box belongs to this test thread.
        unsafe { (*cb_state()).cb.store(cb, Relaxed) };
    }

    fn null_flag() -> bool {
        // SAFETY: the box belongs to this test thread.
        unsafe { (*cb_state()).null.load(Relaxed) != 0 }
    }

    /// The hook takes a branch to 0 made by a call inside the callback, and only that.
    #[test]
    fn a_call_is_a_blr_of_any_register_or_a_bl() {
        for insn in [0xD63F_0000u32, 0xD63F_0020, 0xD63F_0100, 0xD63F_0260, 0xD63F_03C0, 0x9400_0001, 0x97FF_FFFF] {
            assert!(is_call(insn), "{insn:#x}");
        }
        // BR x8, RET, B, NOP
        for insn in [0xD61F_0100u32, 0xD65F_03C0, 0x1400_0001, 0xD503_201F] {
            assert!(!is_call(insn), "{insn:#x}");
        }
    }

    #[test]
    fn the_fault_hook_takes_only_a_branch_to_zero_from_a_call_in_the_callback() {
        let mut code = vec![0u8; 512];
        let cb = code.as_mut_ptr() as u64;
        set_cb(cb);
        // SAFETY: the box belongs to this test thread.
        unsafe { (*cb_state()).null.store(0, Relaxed) };

        // A BLR Xn at lr - 4: the branch is taken and the instruction runs again at lr.
        unsafe { code[8..12].copy_from_slice(&0xD63F_0000u32.to_le_bytes()) };
        let mut u = Uc { pc: 0, lr: cb + 12 };
        assert_eq!(cb_fault_u(&mut u, std::ptr::null_mut(), 0), 1);
        assert_eq!(u.pc, cb + 12);
        assert!(null_flag());

        // A BL to code that branched on to 0 also counts.
        unsafe { code[8..12].copy_from_slice(&0x9400_0000u32.to_le_bytes()) };
        let mut u = Uc { pc: 0, lr: cb + 12 };
        assert_eq!(cb_fault_u(&mut u, std::ptr::null_mut(), 0), 1);

        // Anything else at lr - 4 is not the call.
        unsafe { code[8..12].copy_from_slice(&0x1100_0000u32.to_le_bytes()) };
        let mut u = Uc { pc: 0, lr: cb + 12 };
        assert_eq!(cb_fault_u(&mut u, std::ptr::null_mut(), 0), 0);

        // The order of the C's tests: the address, the write and the program counter first.
        let mut u = Uc { pc: 0, lr: cb + 12 };
        assert_eq!(cb_fault_u(&mut u, 1 as *mut c_void, 0), 0);
        let mut u = Uc { pc: 0, lr: cb + 12 };
        assert_eq!(cb_fault_u(&mut u, std::ptr::null_mut(), 1), 0);
        let mut u = Uc { pc: cb, lr: cb + 12 };
        assert_eq!(cb_fault_u(&mut u, std::ptr::null_mut(), 0), 0);
        // Then the callback and the distance of lr from it.
        set_cb(0);
        let mut u = Uc { pc: 0, lr: cb + 12 };
        assert_eq!(cb_fault_u(&mut u, std::ptr::null_mut(), 0), 0);
        set_cb(cb);
        let mut u = Uc { pc: 0, lr: cb + 3 };
        assert_eq!(cb_fault_u(&mut u, std::ptr::null_mut(), 0), 0);
        let mut u = Uc { pc: 0, lr: cb + 0x101 };
        assert_eq!(cb_fault_u(&mut u, std::ptr::null_mut(), 0), 0);
        // The last lr the C allows: 0x100 bytes into the callback.
        unsafe { code[0xfc..0x100].copy_from_slice(&0xD63F_0000u32.to_le_bytes()) };
        let mut u = Uc { pc: 0, lr: cb + 0x100 };
        assert_eq!(cb_fault_u(&mut u, std::ptr::null_mut(), 0), 1);
    }

    /// A segment of `n` bytes is lent once, taken again only while it is free and of the same size, and
    /// never by a request of another size.
    #[test]
    fn a_lent_segment_is_taken_again_only_at_its_own_size() {
        let _g = crate::gfx::nvn::sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut c = Cmd {
            magic: MAGIC_CMD,
            recording: 1,
            cur: std::ptr::null_mut(),
            nvn_flag10: 0,
            end: std::ptr::null_mut(),
            begin: std::ptr::null_mut(),
            cb: None,
            cb_data: std::ptr::null_mut(),
            dev: std::ptr::null_mut(),
            used: 0,
            tex_base: 0,
            samp_base: 0,
            ctl_size: 0,
            copy_row: 0,
            copy_img: 0,
        };
        let mut mem = vec![0u8; 4096];
        c.cur = mem.as_mut_ptr();
        c.end = unsafe { mem.as_mut_ptr().add(4096) };
        c.begin = c.cur;
        let (n0, _, b0) = pool_state();
        // A size no other test lends, so the pool starts and ends with this one segment of its own.
        const SZ: usize = (300 << 10);
        // Its origin is the recording's guest bytes [begin, cur + 16).
        let m = take(Some(&c), SZ);
        assert!(!m.is_null());
        let (n1, _, b1) = pool_state();
        assert_eq!(n1, n0 + 1);
        assert_eq!(b1, b0 + SZ as u64);
        // It is busy: the game has not given the range out again, so no request takes it.
        assert_ne!(take(Some(&c), SZ), m);
        assert_eq!(pool_state().0, n0 + 2);
        // A grant over that range gives it back, and the same size takes the same segment again.
        release(c.cur as usize, unsafe { (c.cur as usize) + 16 });
        assert_eq!(take(Some(&c), SZ), m);
        // A request of another size does not take it.
        let m3 = take(Some(&c), HOSTSEG_SMALL);
        assert_ne!(m3, m);
        assert!(!m3.is_null());
        assert_eq!(pool_state().0, n0 + 3);
    }
}
