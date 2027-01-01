//! Loads the game's three rewritten modules, as Horizon's rtld does: maps them, registers their gates,
//! binds every symbol across them and the host, and answers questions about them afterwards.
//!
//! The code (text and patch area) is made read-only and executable as soon as it is copied in; from
//! then on only data is written. The module table does not change once `load` has returned, so it is
//! read without a lock.

use crate::module_image::{self as image, Dynamic, Layout, Nvn2Switch, Rela, Sym, page_down, page_up};
use crate::resolve::Imports;
use crate::sys::{self, Module};
use crate::{env, gates, layers, output};
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::fs::{self, File};
use std::os::unix::fs::FileExt;
use std::ptr::{null_mut};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicI32, Ordering::Release, Ordering::SeqCst};

unsafe extern "C" {
    // plat_android.c: the four per-thread slots the rewritten code reaches through a module's key page
    fn plat_slots_init();
    fn plat_slot_key_entry(slot: u32) -> u64;
    fn plat_slot_check(k18_entry: u64);
    // crash.c
    fn dm_host_has_pac() -> c_int;
}

const _: () = {
    assert!(size_of::<Sym>() == size_of::<sys::Elf64_Sym>());
    assert!(size_of::<sys::Elf64_Dyn>() == 16);
};

/// The module table, for the C that reads it (dm.h `g_mod`, `g_nmod`).
#[unsafe(no_mangle)]
pub static mut g_mod: *mut Module = null_mut();
#[unsafe(no_mangle)]
pub static mut g_nmod: c_int = 0;
/// Set once every module is relocated: hle_fpslock.c's by-name searches read relocated data.
#[unsafe(no_mangle)]
pub static dm_mods_ready: AtomicI32 = AtomicI32::new(0);

static MODULE_DIR: OnceLock<CString> = OnceLock::new();

/// The pack's folder, where the modules and the rewriter's tables were read from.
#[unsafe(no_mangle)]
pub extern "C" fn dm_module_dir() -> *const c_char {
    MODULE_DIR.get().map_or(c"".as_ptr(), |d| d.as_ptr())
}

// ---- mapping ----

/// The next `len` bytes of the arena, or a mapping of their own without one; zeroed, read-write.
struct Arena(Option<std::ops::Range<usize>>);

fn mmap(at: usize, len: usize, prot: c_int, flags: c_int) -> Option<*mut u8> {
    let flags = libc::MAP_PRIVATE | libc::MAP_ANON | flags;
    // SAFETY: a new anonymous mapping; MAP_FIXED is used only inside the arena's own reservation.
    let p = unsafe { libc::mmap(at as *mut c_void, len, prot, flags, -1, 0) };
    (p != libc::MAP_FAILED).then_some(p.cast())
}

impl Arena {
    /// One inaccessible reservation for all modules, so that they stand back to back in load order as
    /// on the console: a game may read a little past its own module and find the next one's bytes.
    fn reserve(total: usize, n: usize) -> Arena {
        match mmap(0, total, libc::PROT_NONE, libc::MAP_NORESERVE) {
            Some(a) => {
                log!("module arena {a:p} +{total:#x}: {n} modules back to back in load order");
                Arena(Some(a as usize..a as usize + total))
            }
            None => {
                log!("[RED] module arena of {total:#x} bytes not reserved: modules mapped apart");
                Arena(None)
            }
        }
    }

    fn take(&mut self, name: &str, len: usize) -> *mut u8 {
        let rw = libc::PROT_READ | libc::PROT_WRITE;
        let p = match &mut self.0 {
            None => mmap(0, len, rw, 0),
            Some(free) => {
                if len > free.len() {
                    die!("{name}: {len:#x} bytes do not fit in the module arena ({:#x} left)", free.len());
                }
                let p = mmap(free.start, len, rw, libc::MAP_FIXED);
                free.start += len;
                p
            }
        };
        p.unwrap_or_else(|| die!("{name} mmap {len:#x}"))
    }
}

unsafe fn protect(name: &str, what: &str, at: *mut u8, len: u64, prot: c_int) {
    if libc::mprotect(at.cast(), len as usize, prot) != 0 {
        die!("{name} mprotect {what}");
    }
}

/// What a module is loaded from.
struct Source {
    name: String,
    layout: Layout,
    /// The folder with its image and tables: the pack's, or a variant's.
    dir: String,
    file: File,
    file_len: u64,
}

/// `DM_PATCH_VARIANT=<name>` (Game settings: a native aspect ratio): a module the pack has under
/// `<dir>/<name>/` is loaded from there with its tables.
fn variant_dir(dir: &str, name: &str) -> String {
    let Some(v) = env::non_empty("DM_PATCH_VARIANT").filter(|v| !v.contains(['/', '.'])) else { return dir.into() };
    let at = format!("{dir}/{v}");
    if fs::metadata(&at).is_err() {
        log!("[RED] DM_PATCH_VARIANT={v}: the pack has no {v}/ folder (Prepare again makes it): {name} runs without the variant");
        return dir.into();
    }
    // a module the variant leaves as it is has no file there
    if File::open(format!("{at}/{name}.patched.bin")).is_err() {
        return dir.into();
    }
    log!("{name}: variant {v} ({at})");
    at
}

impl Source {
    fn open(dir: &str, name: &str) -> Source {
        let dir = variant_dir(dir, name);
        let path = format!("{dir}/{name}.fixups.tsv");
        let text = fs::read(&path).unwrap_or_else(|_| die!("open {path}"));
        let layout = image::parse_layout(&String::from_utf8_lossy(&text)).unwrap_or_else(|e| die!("{path}: {e}"));
        let path = format!("{dir}/{name}.patched.bin");
        let file = File::open(&path).unwrap_or_else(|_| die!("open {path}"));
        let file_len = file.metadata().unwrap_or_else(|_| die!("stat {path}")).len();
        Source { name: name.into(), layout, dir, file, file_len }
    }

    /// The bytes from the base on.
    fn image_len(&self) -> u64 {
        if self.layout.patch_off < 0 { self.layout.image_size } else { page_up(self.file_len) }
    }

    /// Everything the module's mapping holds: with the patch area before the base, that too.
    fn span(&self) -> u64 {
        self.image_len() + self.layout.patch_off.min(0).unsigned_abs()
    }

    unsafe fn read_into(&self, offset: u64, at: *mut u8, len: u64) {
        let out = std::slice::from_raw_parts_mut(at, len as usize);
        if self.file.read_exact_at(out, offset).is_err() {
            die!("read {}/{}.patched.bin", self.dir, self.name);
        }
    }

    /// Copies the module in and seals its code; only the data stays writable.
    unsafe fn map(&self, m: &mut Module, arena: &mut Arena) {
        let (name, l) = (self.name.as_str(), &self.layout);
        let size = self.image_len();
        m.size = size as usize;
        let rx = page_up(l.text_end);
        let code = libc::PROT_READ | libc::PROT_EXEC;
        if l.patch_off < 0 {
            // The file is the first part of the image (code and data) and then the patch area, which
            // goes before the base; bss and the key page are zero pages. The gap between the patch
            // area's end and the base is left inaccessible
            let pre = l.patch_off.unsigned_abs();
            let Some(patch) = self.file_len.checked_sub(l.file_image_len) else {
                die!("{name}.patched.bin is shorter than FILE_IMAGE_LEN {:#x}", l.file_image_len);
            };
            m.patch_len = page_up(patch);
            if m.patch_len > pre || l.file_image_len > size {
                die!("{name}: patch area of {:#x} bytes does not fit in the {pre:#x} before the base", m.patch_len);
            }
            let a = arena.take(name, (pre + size) as usize);
            m.base = a.add(pre as usize);
            self.read_into(0, m.base, l.file_image_len);
            self.read_into(l.file_image_len, a, patch);
            prepare_code(m);
            protect(name, "text", m.base, rx, code);
            protect(name, "patch", a, m.patch_len, code);
            if pre > m.patch_len {
                protect(name, "gap", a.add(m.patch_len as usize), pre - m.patch_len, libc::PROT_NONE);
            }
        } else {
            m.base = arena.take(name, size as usize);
            self.read_into(0, m.base, self.file_len);
            prepare_code(m);
            protect(name, "text", m.base, rx, code);
            let po = page_down(l.patch_off as u64);
            protect(name, "patch", m.base.add(po as usize), size - po, code);
        }
    }
}

/// The last writes to a module's image before its code is sealed.
unsafe fn prepare_code(m: &mut Module) {
    install_key_page(m);
    // The SDK's Switch 2 code returns through `retaa`, which a CPU without pointer authentication
    // (Armv8.2, e.g. Snapdragon 888) does not have; trapping it would cost a signal per call
    if dm_host_has_pac() == 0 {
        let n = image::plain_returns(std::slice::from_raw_parts_mut(m.base.cast(), m.text_end as usize / 4));
        if n != 0 {
            log!("{}: {n} RETAB/RETAA returns rewritten to RET (host CPU has no PAC)", m.name());
        }
    }
    if m.name() == "main" {
        camera_shape(m);
        let known = CStr::from_ptr(m.build_id.as_ptr()).to_bytes() == crate::profile::MAIN_BUILD.as_bytes();
        let text = std::slice::from_raw_parts_mut(m.base.cast::<u32>(), m.ro_off as usize / 4);
        if !crate::game_code::install(text, known) {
            log!("[RED] main: not the known code: all costume textures are loaded at the start");
        }
    }
}

/// The game's cameras fill a picture that is not 16:9, and its 2D is centred on it.
unsafe fn camera_shape(m: &mut Module) {
    let Some(size) = output::wanted() else { return };
    let words = layers::words(size, m.base as u64, m.text_end as usize);
    if words.is_empty() {
        return;
    }
    let build = CStr::from_ptr(m.build_id.as_ptr()).to_bytes();
    let text = std::slice::from_raw_parts_mut(m.base.cast::<u32>(), m.ro_off as usize / 4);
    if build == crate::profile::MAIN_BUILD.as_bytes() && output::apply(text, &words) {
        log!("main: the cameras fill {} x {} (no 16:9 lock), the 2D is centred", size.0, size.1);
    } else {
        log!("[RED] main: not the known build: the cameras keep 16:9, with bars");
    }
}

/// The page the rewritten code reads each thread slot's place from.
unsafe fn install_key_page(m: &mut Module) {
    if m.key_page_off + m.key_page_size > m.size as u64 {
        die!("{}: key page out of range", m.name());
    }
    let at = m.base.add(m.key_page_off as usize);
    let page = std::slice::from_raw_parts_mut(at.cast::<u64>(), m.key_page_size as usize / 8);
    page.fill(0);
    let mut entries = [0; image::KEY_SLOTS];
    for (slot, e) in entries.iter_mut().enumerate() {
        let i = m.key_idx[slot] as usize;
        *e = plat_slot_key_entry(slot as u32);
        *page.get_mut(i).unwrap_or_else(|| die!("{}: key page index {i} out of range", m.name())) = *e;
    }
    // two slots must not share an entry
    for k in 0..entries.len() {
        for j in 0..k {
            if page[m.key_idx[k] as usize] == page[m.key_idx[j] as usize] {
                die!("{}: key page entries {j} and {k} are the same", m.name());
            }
        }
    }
    protect(m.name(), "key page", at, m.key_page_size, libc::PROT_READ);
}

fn set_text(field: &mut [c_char], s: &str) {
    let n = s.len().min(field.len() - 1);
    field.fill(0);
    for (c, &b) in field.iter_mut().zip(&s.as_bytes()[..n]) {
        *c = b;
    }
}

fn fill(m: &mut Module, name: &str, l: &Layout) {
    set_text(&mut m.name, name);
    set_text(&mut m.build_id, &l.build_id);
    m.text_end = l.text_end;
    m.ro_off = l.ro_off;
    m.data_off = l.data_off;
    m.key_page_off = l.key_page_off;
    m.key_page_size = l.key_page_size;
    m.key_idx = l.key_idx;
    m.patch_off = l.patch_off;
    m.image_size = l.image_size;
    m.file_image_len = l.file_image_len;
    m.ue_malloc_vt = l.ue_malloc_vt;
    m.ue_malloc_slot = l.ue_malloc_slot;
    m.ue_malloc_self = l.ue_malloc_self;
    m.ue_malloc_self_ptr = l.ue_malloc_self_ptr;
    m.ue_tls_alloc = l.ue_tls_alloc;
    m.ue_tls_free = l.ue_tls_free;
    for (slot, (name, off)) in m.ue_cvar.iter_mut().zip(&l.ue_cvars) {
        set_text(&mut slot.name, name);
        slot.off = *off;
    }
    m.n_ue_cvar = l.ue_cvars.len() as c_int;
}

/// Finds the ELF tables of a mapped module and builds its name table.
unsafe fn parse_dynamic(m: &mut Module) {
    let base = m.base;
    let word = |o: u64| base.add(o as usize).cast::<u32>().read_unaligned();
    let Some(at) = image::dynamic_offset(word) else { die!("{}: no MOD0", m.name()) };
    let entries = base.add(at as usize).cast::<[u64; 2]>();
    let d = Dynamic::parse(|i| {
        let [tag, v] = entries.add(i).read_unaligned();
        (tag as i64, v)
    });
    m.dynamic = entries.cast_const().cast();
    m.symtab = base.add(d.symtab as usize).cast_const().cast();
    m.strtab = base.add(d.strtab as usize).cast_const().cast();
    m.nsym = d.nsym() as u32;
    m.init = d.init;
    m.fini = d.fini;
    m.init_array = d.init_array;
    m.init_arraysz = d.init_arraysz;
    let table = Box::leak(image::symbol_table(symbols(m), |s| name_of(m, s).to_bytes()).into_boxed_slice());
    m.symh_mask = table.len() as u32 - 1;
    m.symh = table.as_mut_ptr();
}

// ---- symbols ----

/// The module's symbol table, which nothing writes.
fn symbols(m: &Module) -> &'static [Sym] {
    // SAFETY: set by parse_dynamic to the table in the module's read-only data.
    unsafe { std::slice::from_raw_parts(m.symtab.cast(), m.nsym as usize) }
}

fn name_of(m: &Module, s: &Sym) -> &'static CStr {
    // SAFETY: an offset into the module's string table, mapped for the whole run.
    unsafe { CStr::from_ptr(m.strtab.add(s.st_name as usize)) }
}

/// The address of the module's definition of `name`.
fn defined(m: &Module, name: &[u8]) -> Option<u64> {
    // SAFETY: parse_dynamic built the table; a module not yet parsed has none.
    let table: &[u32] = if m.symh.is_null() { &[] } else { unsafe { std::slice::from_raw_parts(m.symh, m.symh_mask as usize + 1) } };
    let s = image::symbol_find(table, symbols(m), |s| name_of(m, s).to_bytes(), name)?;
    Some(m.base_addr() + s.st_value)
}

/// The first definition in load order.
fn lookup(name: &[u8]) -> Option<u64> {
    sys::modules().iter().filter(|m| m.loaded.load(SeqCst) != 0).find_map(|m| defined(m, name))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn module_sym(m: *mut Module, name: *const c_char) -> *mut c_void {
    defined(&*m, CStr::from_ptr(name).to_bytes()).unwrap_or(0) as *mut c_void
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn guest_sym(name: *const c_char) -> *mut c_void {
    lookup(CStr::from_ptr(name).to_bytes()).unwrap_or(0) as *mut c_void
}

/// The module that holds `p`, its patch area included. Takes no lock: the crash report calls it.
#[unsafe(no_mangle)]
pub extern "C" fn module_of(p: *const c_void) -> *mut Module {
    let p = p as u64;
    for m in sys::modules() {
        let base = m.base_addr();
        let patch = base.wrapping_add_signed(m.patch_off);
        if (p >= base && p < base + m.size as u64) || (m.patch_off < 0 && p >= patch && p < patch + m.patch_len) {
            return std::ptr::from_ref(m).cast_mut();
        }
    }
    null_mut()
}

fn module_name_at(v: u64) -> &'static str {
    let m = module_of(v as *const c_void);
    // SAFETY: null or an entry of the table.
    unsafe { m.as_ref() }.map_or("?", |m| m.name())
}

/// Whether main calls a function whose name starts with `prefix` that another module defines.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dm_game_imports(prefix: *const c_char) -> c_int {
    let prefix = CStr::from_ptr(prefix).to_bytes();
    sys::module("main").is_some_and(|m| {
        symbols(m).iter().skip(1).any(|s| s.st_shndx == 0 && name_of(m, s).to_bytes().starts_with(prefix))
    }) as c_int
}

// ---- relocation ----

/// What a symbol's relocation binds to: a take-over, else the first module that defines the name, else
/// the host. Returns the address, whether the module's own definition lost to an earlier module's,
/// and whether it is a weak symbol nothing defines.
fn bind(imports: &mut Imports, m: &Module, s: &Sym) -> (u64, bool, bool) {
    let name = name_of(m, s);
    if let Some(v) = imports.force(name) {
        return (v, false, false);
    }
    if s.st_shndx != 0 {
        // A module's own definitions are looked up globally too, as rtld does: the SDK has copies of
        // functions main defines (operator new and delete), and both must use main's
        let own = m.base_addr() + s.st_value;
        let v = if s.preemptible() { lookup(name.to_bytes()).unwrap_or_else(|| imports.import(name)) } else { own };
        let v = if v == 0 { own } else { v };
        return (v, v != own, false);
    }
    if let Some(v) = lookup(name.to_bytes()) {
        return (v, false, false);
    }
    // An undefined weak symbol nothing provides is 0, as rtld binds it: code tests its address before
    // calling it, and a stub would make it look defined
    if s.bind() == image::STB_WEAK && !imports.implements(name) {
        return (0, false, true);
    }
    (imports.import(name), false, false)
}

unsafe fn relocate(imports: &mut Imports, m: &Module) {
    let base = m.base;
    let dynamic = m.dynamic.cast::<[u64; 2]>();
    let d = Dynamic::parse(|i| {
        let [tag, v] = dynamic.add(i).read_unaligned();
        (tag as i64, v)
    });
    let add = |off: u64| {
        let p = base.add(off as usize).cast::<u64>();
        p.write_unaligned(p.read_unaligned().wrapping_add(base as u64));
    };
    let nrelr = if d.relr == 0 {
        0
    } else {
        let entries = std::slice::from_raw_parts(base.add(d.relr as usize).cast::<u64>(), d.relrsz as usize / 8);
        image::relr_walk(entries, add).unwrap_or_else(|| die!("{}: DT_RELR bitmap entry with no start before it", m.name()))
    };
    let (mut relative, mut abs, mut jump, mut earlier, mut weak) = (0, 0, 0, 0, 0);
    for (off, size) in [(d.rela, d.relasz), (d.jmprel, d.pltrelsz)] {
        let relas = std::slice::from_raw_parts(base.add(off as usize).cast::<Rela>(), size as usize / size_of::<Rela>());
        for r in relas {
            let slot = base.add(r.r_offset as usize).cast::<u64>();
            if r.kind() == image::R_RELATIVE {
                slot.write_unaligned((base as u64).wrapping_add_signed(r.r_addend));
                relative += 1;
                continue;
            }
            let s = &symbols(m)[r.sym()];
            let (v, other, weak0) = bind(imports, m, s);
            if other {
                if earlier < 8 {
                    let name = name_of(m, s).to_string_lossy();
                    log!("{}: {name} bound to an earlier module's definition ({})", m.name(), module_name_at(v));
                }
                earlier += 1;
            }
            if weak0 {
                if weak < 8 {
                    log!("{}: undefined weak {} bound to 0", m.name(), name_of(m, s).to_string_lossy());
                }
                weak += 1;
            }
            if r.kind() == image::R_JUMP_SLOT {
                slot.write_unaligned(v);
                jump += 1;
            } else {
                slot.write_unaligned(v.wrapping_add_signed(r.r_addend)); // ABS64 / GLOB_DAT
                abs += 1;
            }
        }
    }
    let note = if earlier != 0 { " (some bound to an earlier module's definition)" } else { "" };
    log!("{}: reloc relative={relative} relr={nrelr} abs/glob={abs} jump={jump}{note}", m.name());
    if earlier > 8 {
        log!("{}: {earlier} bound to an earlier module's definition in all", m.name());
    }
}

unsafe fn register_gates(m: &Module, dir: &str) {
    let path = format!("{dir}/{}.gates.tsv", m.name());
    let text = fs::read(path).unwrap_or_default();
    let mut n = 0;
    for g in image::parse_gates(&String::from_utf8_lossy(&text)) {
        gates::register(m.base_addr().wrapping_add(g.ret), g.kind, g.arg, g.orig);
        n += 1;
    }
    let [a, b, c, d] = [0, 1, 2, 3].map(|k| plat_slot_key_entry(k) / 8);
    log!("{}: gates {n} patch_off {:#x} keys {a}/{b}/{c}/{d}", m.name(), m.patch_off);
}

/// Loads the named modules of the pack in `dir`, in load order. Runs once, before any guest code.
pub fn load(dir: &str, names: &[String]) {
    if names.is_empty() {
        die!("no modules to load");
    }
    let _ = MODULE_DIR.set(CString::new(dir).unwrap_or_default());
    let sources: Vec<Source> = names.iter().map(|n| Source::open(dir, n)).collect();
    // SAFETY: all of this runs on one thread before any guest thread exists; the table is allocated
    // once and never freed, and every address written is inside a module's own mapping.
    unsafe {
        let table: &mut [Module] = Box::leak((0..sources.len()).map(|_| std::mem::zeroed()).collect());
        g_mod = table.as_mut_ptr();
        plat_slots_init();
        let mut arena = Arena::reserve(sources.iter().map(|s| s.span() as usize).sum(), sources.len());
        for (i, source) in sources.iter().enumerate() {
            let m = &mut *g_mod.add(i);
            fill(m, &source.name, &source.layout);
            source.map(m, &mut arena);
            if i == 0 {
                // the main thread reaches the K18 slot as the rewritten code will
                plat_slot_check(*m.base.add(m.key_page_off as usize).cast::<u64>().add(m.key_idx[0] as usize));
            }
            parse_dynamic(m);
            register_gates(m, &source.dir);
            log!("{}: base {:p} size {:#x}", source.name, m.base, m.size);
            m.loaded.store(1, SeqCst);
            g_nmod += 1;
        }
    }
    // every module is in the table before any is relocated: symbols bind across them
    let mut imports = Imports::new();
    for m in sys::modules() {
        // SAFETY: as above.
        unsafe { relocate(&mut imports, m) };
    }
    dm_mods_ready.store(1, Release);
    imports.report();
}

/// rtld's InitModules: each module's DT_INIT in load order, on the main guest thread, after
/// `nninitStartup` and before `nnMain`.
pub unsafe fn run_inits() {
    for m in sys::modules().iter().filter(|m| m.init != 0) {
        log!("{}: DT_INIT +{:#x} (init_array {} entries)", m.name(), m.init, m.init_arraysz / 8);
        let init: unsafe extern "C" fn() = std::mem::transmute(m.base.add(m.init as usize));
        init();
    }
}

// ---- what the SDK says about itself ----

/// The sdk module's read-only data.
fn sdk_rodata() -> Option<&'static [u8]> {
    let m = sys::module("sdk")?;
    // SAFETY: inside the mapping; read-only data is not written after relocation.
    Some(unsafe { std::slice::from_raw_parts(m.base.add(m.ro_off as usize), (m.data_off - m.ro_off) as usize) })
}

/// The SDK's major version, from the version string in the sdk module: the NVN version and the shared
/// font's layout follow it. 0 = not found.
#[unsafe(no_mangle)]
pub extern "C" fn dm_sdk_major() -> c_int {
    static MAJOR: OnceLock<c_int> = OnceLock::new();
    *MAJOR.get_or_init(|| {
        if let Some((major, text)) = sdk_rodata().and_then(image::sdk_version) {
            log!("sdk: NintendoSDK nnSdk-{} (major {major})", String::from_utf8_lossy(text));
            return major as c_int;
        }
        log!("[RED] sdk: no SDK version string in the sdk module; SDK-dependent behaviour takes the newer SDKs' side");
        0
    })
}

/// 1 when the SDK was built for the Switch 2: its NVN reports another version, its counter runs faster.
#[unsafe(no_mangle)]
pub extern "C" fn dm_sdk_ounce() -> c_int {
    static OUNCE: OnceLock<bool> = OnceLock::new();
    *OUNCE.get_or_init(|| {
        let ounce = sdk_rodata().is_some_and(image::built_for_ounce);
        if ounce {
            log!("sdk: built for the Switch 2 (spec: Ounce)");
        }
        ounce
    }) as c_int
}

/// The constant the game's own NVN2 driver answers `nvnDeviceGetInteger(item)` with (its versions move
/// with the SDK, and a game may refuse to start on a lower one). 1 with `out` set; 0 when the item has
/// none.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dm_sdk_nvn2_item(item: u32, out: *mut c_int) -> c_int {
    static SWITCH: OnceLock<Option<Nvn2Switch>> = OnceLock::new();
    let Some(sdk) = sys::module("sdk") else { return 0 };
    let found = SWITCH.get_or_init(|| {
        // SAFETY: the code from the base up to the read-only data, which nothing writes.
        let text = unsafe { std::slice::from_raw_parts(sdk.base.cast::<u32>(), sdk.ro_off as usize / 4) };
        let found = image::find_nvn2_switch(text, sdk.ro_off..sdk.data_off);
        if found.is_none() && dm_sdk_ounce() != 0 {
            log!("[RED] sdk: NVN2's nvnDeviceGetInteger switch not found; the device answers the newest versions known");
        }
        found
    });
    let Some(s) = found.filter(|s| item <= s.last) else { return 0 };
    let case = s.cases + 4 * u64::from(*sdk.base.add((s.table + u64::from(item)) as usize));
    if case + 8 > sdk.text_end {
        return 0;
    }
    let case = sdk.base.add(case as usize).cast::<u32>();
    let Some(v) = image::nvn2_constant(*case, *case.add(1)) else { return 0 };
    *out = v;
    1
}
