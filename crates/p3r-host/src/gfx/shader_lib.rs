//! The Vulkan shader library (`dmsh_vk.lib`, format: `dm/gfx/nvn/dmsh_abi_vk.h`): one mapped file per
//! game, checked whole when it is opened, so that lookups afterwards index its tables without checks.
//! The C callers see it through `vka_shlib.h`.

use std::ffi::{CStr, c_char, c_int, c_uint, c_void};
use std::mem::{offset_of, size_of};
use std::ptr;

const MAGIC: u32 = 0x4B56_534D;
const VERSION: u32 = 1;
const CODEC_RAW: u8 = 0;
const CODEC_ZSTD: u8 = 1;
const STAGE_MAX: u8 = 7;
const SPIRV_MAGIC: u32 = 0x0723_0203;

/// This host's library ABI (`dm/gfx/nvn/dmsh_chain_vk.h` DMSH_VK_ABI).
const HOST_ABI: &str = "288a138fa7d1";
const _: () = assert!(
    contains(include_str!("../../../../legacy/dm/gfx/nvn/dmsh_chain_vk.h"), "#define DMSH_VK_ABI \"288a138fa7d1\""),
    "DMSH_VK_ABI moved: check the rows of COMPAT against the headers' differences, then raise HOST_ABI"
);

/// A compatible older ABI's modules log raw global memory writes as a page-hash set (`vka_abi_compat.h`).
const LOG_PAGES: u32 = 1;

/// Older ABIs this host also plays, and what each one's modules do otherwise. A library of one of them
/// keeps drawing while its update runs. The list is also DMSH_VK_ABI_COMPAT in `vka_abi_compat.h`,
/// which the app reads.
const COMPAT: [(&str, u32); 5] = [
    // no sampler word that is a bare sampler ID (a binding flag no library of that ABI sets)
    ("3d4e8bb1e1e8", 0),
    // no step between the handles of an array read by record (0 there means 8, as they mean)
    ("cb5a89b39291", 0),
    // no image handles in uniform buffers under the kind number added since
    ("d9c33f6111c1", 0),
    ("228b73bd10f6", 0),
    // a smaller pool table (a subset of today's) and the page-hash write log
    ("674db0a4ff79", LOG_PAGES),
];

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Header {
    pub magic: u32,
    pub version: u32,
    pub chain: [u8; 16],
    pub vk_chain: [u8; 16],
    pub game: [u8; 16],
    pub inputs: [u8; 16],
    pub entry_count: u32,
    pub entry_off: u32,
    pub bind_count: u32,
    pub bind_off: u32,
    pub mod_count: u32,
    pub mod_off: u32,
    pub blob_off: u64,
    pub blob_size: u64,
    pub subgroup_size: u16,
    pub ssbo_align: u16,
    pub abi: [u8; 12],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Entry {
    pub key: u64,
    pub vin_types: u64,
    pub stage: u8,
    pub mod_count: u8,
    pub flags: u16,
    pub module: u32,
    pub bind: u32,
    pub bind_count: u16,
    pub fout_types: u16,
    pub local: [u16; 3],
    pub fout_mask: u8,
    pub uint_mask: u8,
    pub shared: u32,
    pub c1_off: u32,
    pub c1_len: u32,
    pub vin_mask: u32,
    pub c1_off_hi: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Bind {
    pub kind: u8,
    pub desc: u8,
    pub binding: u16,
    pub set: u8,
    pub flags: u8,
    pub count: u16,
    pub reg: i16,
    pub off: u16,
    pub skind: u8,
    pub dim: u8,
    pub sreg: i16,
    pub soff: u16,
    pub step: u16,
    pub bytes: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ModuleRec {
    pub off: u32,
    pub size: u32,
    pub stored: u32,
    pub variant: u8,
    pub codec: u8,
    pub off_hi: u16,
}

/// The C's `vka_shlib`: an opened library.
#[repr(C)]
pub struct Shlib {
    base: *const u8,
    size: usize,
    h: *const Header,
    ent: *const Entry,
    bind: *const Bind,
    module: *const ModuleRec,
    blob: *const u8,
    mapped: c_int,
    by_abi: c_int,
    differs: c_uint,
}

const _: () = {
    assert!(size_of::<Header>() == 128);
    assert!(offset_of!(Header, game) == 40);
    assert!(offset_of!(Header, entry_count) == 72);
    assert!(offset_of!(Header, blob_off) == 96);
    assert!(offset_of!(Header, subgroup_size) == 112);
    assert!(offset_of!(Header, abi) == 116);
    assert!(size_of::<Entry>() == 64);
    assert!(offset_of!(Entry, module) == 20);
    assert!(offset_of!(Entry, shared) == 40);
    assert!(offset_of!(Entry, c1_off) == 44);
    assert!(offset_of!(Entry, c1_off_hi) == 56);
    assert!(size_of::<Bind>() == 24);
    assert!(offset_of!(Bind, reg) == 8);
    assert!(offset_of!(Bind, bytes) == 20);
    assert!(size_of::<ModuleRec>() == 16);
    assert!(offset_of!(ModuleRec, off_hi) == 14);
    assert!(size_of::<Shlib>() == 72);
    assert!(offset_of!(Shlib, blob) == 48);
    assert!(offset_of!(Shlib, by_abi) == 60);
};

const fn contains(hay: &str, needle: &str) -> bool {
    let (h, n) = (hay.as_bytes(), needle.as_bytes());
    let mut i = 0;
    while i + n.len() <= h.len() {
        let mut k = 0;
        while k < n.len() && h[i + k] == n[k] {
            k += 1;
        }
        if k == n.len() {
            return true;
        }
        i += 1;
    }
    false
}

/// What the host was built with; `None` is not checked.
#[derive(Default, Clone, Copy)]
pub struct Want<'a> {
    pub chain: Option<&'a [u8]>,
    pub vk_chain: Option<&'a [u8]>,
    pub game: Option<&'a [u8]>,
    pub abi: Option<&'a [u8]>,
}

/// How a library was taken.
#[derive(Debug, PartialEq, Eq)]
pub struct Taken {
    /// 0: by its versions; 1: only by this host's ABI; 2: by a compatible older ABI.
    pub by_abi: i32,
    /// What a compatible older ABI's modules do otherwise.
    pub differs: u32,
}

/// A header string: 16 bytes, NUL padded.
fn field(f: &[u8]) -> &[u8] {
    &f[..f.iter().position(|&c| c == 0).unwrap_or(f.len())]
}

fn text(b: &[u8]) -> std::borrow::Cow<'_, str> {
    String::from_utf8_lossy(b)
}

/// C's `%#x`.
fn hex(v: u64) -> String {
    if v == 0 { "0".into() } else { format!("{v:#x}") }
}

/// Reads record `i` of a table at `off`; the caller has checked that the table lies in `image`.
fn record<T: Copy>(image: &[u8], off: u32, i: u32) -> T {
    let at = off as usize + i as usize * size_of::<T>();
    let b = &image[at..at + size_of::<T>()];
    // SAFETY: the slice holds size_of::<T>() bytes, and every record type is plain integers.
    unsafe { ptr::read_unaligned(b.as_ptr().cast()) }
}

/// Checks a whole library image. After an `Ok`, every offset and count in it is inside the image.
/// A library whose versions differ is still taken when its header records this host's ABI, or an older
/// one of `COMPAT`: it plays while its update is made.
pub fn check(image: &[u8], want: &Want) -> Result<Taken, String> {
    if image.len() < size_of::<Header>() {
        return Err(format!("{} bytes: shorter than the header", image.len()));
    }
    let h: Header = record(image, 0, 0);
    if h.magic != MAGIC {
        return Err(format!("magic {}, not a Vulkan shader library", hex(h.magic.into())));
    }
    if h.version != VERSION {
        return Err(format!("library format {}, this host reads {VERSION}", h.version));
    }
    let differs_from = |want: Option<&[u8]>, have: &[u8]| want.is_some_and(|w| field(have) != w);
    let mut taken = Taken { by_abi: 0, differs: 0 };
    if differs_from(want.chain, &h.chain) || differs_from(want.vk_chain, &h.vk_chain) {
        if want.abi.is_some_and(|a| a == h.abi) {
            taken.by_abi = 1;
        } else if want.abi == Some(HOST_ABI.as_bytes())
            && let Some(&(_, d)) = COMPAT.iter().find(|(a, _)| a.as_bytes() == h.abi)
        {
            taken = Taken { by_abi: 2, differs: d };
        }
        if taken.by_abi == 0 {
            let have = if h.abi.iter().all(|c| (32..=126).contains(c)) { text(&h.abi) } else { "none".into() };
            let asked = want.abi.map_or("not asked".into(), text);
            let (what, lib, host) = if differs_from(want.chain, &h.chain) {
                ("translator", &h.chain, want.chain)
            } else {
                ("Vulkan", &h.vk_chain, want.vk_chain)
            };
            return Err(format!(
                "{what} chain {}, this host has {} (library ABI {have}, this host's {asked})",
                text(field(lib)),
                text(host.unwrap_or_default())
            ));
        }
    }
    if differs_from(want.game, &h.game) {
        return Err(format!("built for game {}, this is {}", text(field(&h.game)), text(want.game.unwrap_or_default())));
    }
    let size = image.len() as u64;
    let table = |off: u32, count: u32, each: usize| u64::from(off) + u64::from(count) * each as u64 <= size && off & 7 == 0;
    if !table(h.entry_off, h.entry_count, size_of::<Entry>()) {
        return Err("entry table out of the file".into());
    }
    if !table(h.bind_off, h.bind_count, size_of::<Bind>()) {
        return Err("binding table out of the file".into());
    }
    if !table(h.mod_off, h.mod_count, size_of::<ModuleRec>()) {
        return Err("module table out of the file".into());
    }
    if h.blob_off > size || h.blob_size > size - h.blob_off {
        return Err("blob out of the file".into());
    }
    let in_blob = |off: u64, len: u32| off.checked_add(len.into()).is_some_and(|end| end <= h.blob_size);
    let mut last = None;
    for i in 0..h.entry_count {
        let e: Entry = record(image, h.entry_off, i);
        if last.is_some_and(|k| e.key <= k) {
            return Err(format!("entry {i} (key {:016x}) out of order", e.key));
        }
        last = Some(e.key);
        if u64::from(e.bind) + u64::from(e.bind_count) > h.bind_count.into() {
            return Err(format!("entry {:016x}: bindings past the table", e.key));
        }
        if u64::from(e.module) + u64::from(e.mod_count) > h.mod_count.into() || e.mod_count == 0 {
            return Err(format!("entry {:016x}: modules past the table", e.key));
        }
        if !in_blob(c1_off(&e), e.c1_len) {
            return Err(format!("entry {:016x}: c1 bytes past the blob", e.key));
        }
        if e.stage > STAGE_MAX {
            return Err(format!("entry {:016x}: stage {}", e.key, e.stage));
        }
    }
    for i in 0..h.mod_count {
        let m: ModuleRec = record(image, h.mod_off, i);
        if !in_blob(mod_off(&m), m.stored) {
            return Err(format!("module {i} past the blob"));
        }
        if m.codec != CODEC_RAW && m.codec != CODEC_ZSTD {
            return Err(format!("module {i}: codec {}", m.codec));
        }
        if m.size & 3 != 0 || m.size < 20 || (m.codec == CODEC_RAW && m.stored != m.size) {
            return Err(format!("module {i}: {} bytes of SPIR-V, {} stored", m.size, m.stored));
        }
    }
    Ok(taken)
}

fn c1_off(e: &Entry) -> u64 {
    u64::from(e.c1_off_hi) << 32 | u64::from(e.c1_off)
}

fn mod_off(m: &ModuleRec) -> u64 {
    u64::from(m.off_hi) << 32 | u64::from(m.off)
}

/// 8 bytes a step: the stored modules of a game's shaders are tens of MB.
fn mix(b: &[u8], mut h: u64) -> u64 {
    let (words, rest) = b.as_chunks::<8>();
    for w in words {
        h = (h ^ u64::from_le_bytes(*w)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        h ^= h >> 29;
    }
    for &c in rest {
        h = (h ^ u64::from(c)).wrapping_mul(1_099_511_628_211);
    }
    h
}

fn bytes_of<T: Copy>(v: &T) -> &[u8] {
    // SAFETY: the record types are plain integers without padding (their sizes are asserted above).
    unsafe { std::slice::from_raw_parts(ptr::from_ref(v).cast(), size_of::<T>()) }
}

/// An entry as one number, for the pipeline cache's stamp on the player's device: the entry, its
/// bindings, its c1 bytes and each module as stored, with every position in the file zeroed. It must not
/// change: a cache written before would be thrown away. Never 0.
fn hash_entry<'a>(e: &Entry, binds: &[u8], c1: &[u8], modules: impl Iterator<Item = (ModuleRec, &'a [u8])>) -> u64 {
    let z = Entry { module: 0, bind: 0, c1_off: 0, c1_off_hi: 0, ..*e };
    let mut h = mix(b"DMVKPC1\0", 1_469_598_103_934_665_603);
    h = mix(bytes_of(&z), h);
    h = mix(binds, h);
    if !c1.is_empty() {
        h = mix(c1, h);
    }
    for (mut m, stored) in modules {
        m.off = 0;
        m.off_hi = 0;
        h = mix(bytes_of(&m), h);
        h = mix(stored, h);
    }
    h ^= h >> 32;
    h.max(1)
}

impl Shlib {
    /// What `vka_shader.c` reads of an open library: its header, its whole image, its entries, and what
    /// a compatible older ABI's modules do otherwise.
    pub fn header(&self) -> &Header {
        // SAFETY: an open library's header points into its own image.
        unsafe { &*self.h }
    }

    pub fn size(&self) -> usize {
        self.size
    }

    pub fn differs(&self) -> u32 {
        self.differs
    }

    /// The library's entries, in key order.
    pub fn entries(&self) -> &[Entry] {
        // SAFETY: check() put the entry table inside the image, and its count is what it holds.
        unsafe { std::slice::from_raw_parts(self.ent, self.header().entry_count as usize) }
    }

    /// An entry's bindings (`vka_shlib_binds`).
    pub fn binds(&self, e: &Entry) -> &[Bind] {
        // SAFETY: check() put every entry's bindings inside the image.
        unsafe { std::slice::from_raw_parts(self.bind.add(e.bind as usize), e.bind_count as usize) }
    }

    /// An entry's c1 bytes (`vka_shlib_c1`); `None` when it has none.
    pub fn c1(&self, e: &Entry) -> Option<&[u8]> {
        if e.c1_len == 0 {
            return None;
        }
        // SAFETY: check() put the c1 bytes inside the image.
        Some(unsafe { std::slice::from_raw_parts(self.blob.add(c1_off(e) as usize), e.c1_len as usize) })
    }

    /// A module record of an entry by variant; `None` when the entry has no such variant.
    pub fn module(&self, e: &Entry, variant: c_int) -> Option<&ModuleRec> {
        (0..e.mod_count as usize)
            .map(|i| unsafe { &*self.module.add(e.module as usize + i) })
            .find(|m| c_int::from(m.variant) == variant)
    }

    const CLOSED: Shlib = Shlib {
        base: ptr::null(),
        size: 0,
        h: ptr::null(),
        ent: ptr::null(),
        bind: ptr::null(),
        module: ptr::null(),
        blob: ptr::null(),
        mapped: 0,
        by_abi: 0,
        differs: 0,
    };

    /// # Safety
    /// `base..base + size` must stay readable and unchanged while the library is used.
    unsafe fn over(base: *const u8, size: usize, want: &Want) -> Result<Shlib, String> {
        let image = std::slice::from_raw_parts(base, size);
        let t = check(image, want)?;
        let h: Header = record(image, 0, 0);
        // check() has put every table and the blob inside the image
        Ok(Shlib {
            base,
            size,
            h: base.cast(),
            ent: base.add(h.entry_off as usize).cast(),
            bind: base.add(h.bind_off as usize).cast(),
            module: base.add(h.mod_off as usize).cast(),
            blob: base.add(h.blob_off as usize),
            mapped: 0,
            by_abi: t.by_abi,
            differs: t.differs,
        })
    }
}

unsafe fn c_bytes<'a>(s: *const c_char) -> Option<&'a [u8]> {
    (!s.is_null()).then(|| CStr::from_ptr(s).to_bytes())
}

/// `snprintf`'s way of filling an error buffer.
unsafe fn set_err(err: *mut c_char, errn: usize, msg: &str) {
    if err.is_null() || errn == 0 {
        return;
    }
    let n = msg.len().min(errn - 1);
    ptr::copy_nonoverlapping(msg.as_ptr(), err.cast(), n);
    *err.add(n) = 0;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shlib_check(
    l: *mut Shlib,
    base: *const c_void,
    size: usize,
    chain: *const c_char,
    vk_chain: *const c_char,
    game: *const c_char,
    abi: *const c_char,
    err: *mut c_char,
    errn: usize,
) -> c_int {
    l.write(Shlib::CLOSED);
    let want = Want { chain: c_bytes(chain), vk_chain: c_bytes(vk_chain), game: c_bytes(game), abi: c_bytes(abi) };
    let r = if base.is_null() {
        Err(format!("{size} bytes: shorter than the header"))
    } else {
        Shlib::over(base.cast(), size, &want)
    };
    match r {
        Ok(s) => {
            l.write(s);
            1
        }
        Err(e) => {
            set_err(err, errn, &e);
            0
        }
    }
}

/// Maps the file read-only and checks it.
///
/// # Safety
/// The strings are NUL terminated or null (only the `want` ones), `l` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shlib_open(
    l: *mut Shlib,
    path: *const c_char,
    chain: *const c_char,
    vk_chain: *const c_char,
    game: *const c_char,
    abi: *const c_char,
    err: *mut c_char,
    errn: usize,
) -> c_int {
    l.write(Shlib::CLOSED);
    let name = text(CStr::from_ptr(path).to_bytes());
    let fail = |msg: String| {
        set_err(err, errn, &msg);
        0
    };
    let fd = libc::open(path, libc::O_RDONLY | libc::O_CLOEXEC);
    if fd < 0 {
        return fail(format!("cannot open {name}"));
    }
    let mut st: libc::stat = std::mem::zeroed();
    if libc::fstat(fd, &mut st) != 0 || st.st_size < size_of::<Header>() as libc::off_t {
        libc::close(fd);
        return fail(format!("{name}: no header"));
    }
    let size = st.st_size as usize;
    let p = libc::mmap(ptr::null_mut(), size, libc::PROT_READ, libc::MAP_SHARED, fd, 0);
    libc::close(fd);
    if p == libc::MAP_FAILED {
        return fail(format!("{name}: mmap failed"));
    }
    if vka_shlib_check(l, p, size, chain, vk_chain, game, abi, err, errn) == 0 {
        libc::munmap(p, size);
        return 0;
    }
    (*l).mapped = 1;
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shlib_close(l: *mut Shlib) {
    if (*l).mapped != 0 && !(*l).base.is_null() {
        libc::munmap((*l).base as *mut c_void, (*l).size);
    }
    l.write(Shlib::CLOSED);
}

/// The host's 8-byte program key as the library's sort key: its hex digits read as one number.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shlib_key(md: *const [u8; 8]) -> u64 {
    u64::from_be_bytes(*md)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shlib_find(l: *const Shlib, key: u64) -> *const Entry {
    let l = &*l;
    if l.h.is_null() {
        return ptr::null();
    }
    let (mut lo, mut hi) = (0, (*l.h).entry_count);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let e = l.ent.add(mid as usize);
        match (*e).key.cmp(&key) {
            std::cmp::Ordering::Equal => return e,
            std::cmp::Ordering::Less => lo = mid + 1,
            std::cmp::Ordering::Greater => hi = mid,
        }
    }
    ptr::null()
}

/// The stored bytes of a checked module record.
unsafe fn stored<'a>(l: &Shlib, m: &ModuleRec) -> &'a [u8] {
    std::slice::from_raw_parts(l.blob.add(mod_off(m) as usize), m.stored as usize)
}

/// # Safety
/// `l` is an open library and `e` an entry of it (or a copy of one).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shlib_entry_hash(l: *const Shlib, e: *const Entry) -> u64 {
    let (l, e) = (&*l, &*e);
    let binds = std::slice::from_raw_parts(l.bind.add(e.bind as usize).cast::<u8>(), e.bind_count as usize * size_of::<Bind>());
    let c1: &[u8] = if e.c1_len == 0 { &[] } else { std::slice::from_raw_parts(l.blob.add(c1_off(e) as usize), e.c1_len as usize) };
    let modules = (0..e.mod_count as usize).map(|i| {
        let m = *l.module.add(e.module as usize + i);
        (m, stored(l, &m))
    });
    hash_entry(e, binds, c1, modules)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shlib_module(l: *const Shlib, e: *const Entry, variant: c_int) -> *const ModuleRec {
    let (l, e) = (&*l, &*e);
    (0..e.mod_count as usize)
        .map(|i| l.module.add(e.module as usize + i))
        .find(|&m| c_int::from((*m).variant) == variant)
        .unwrap_or(ptr::null())
}

#[cfg(not(test))]
fn inflate(dst: &mut [u8], src: &[u8]) -> Result<(), String> {
    unsafe extern "C" {
        // dm/third_party/zstd/zstddeclib.c
        fn ZSTD_decompress(dst: *mut c_void, cap: usize, src: *const c_void, size: usize) -> usize;
        fn ZSTD_isError(code: usize) -> c_uint;
        fn ZSTD_getErrorName(code: usize) -> *const c_char;
    }
    // SAFETY: both ranges are the slices'; zstd writes at most `cap` bytes.
    unsafe {
        let r = ZSTD_decompress(dst.as_mut_ptr().cast(), dst.len(), src.as_ptr().cast(), src.len());
        let (name, got) = if ZSTD_isError(r) != 0 {
            (CStr::from_ptr(ZSTD_getErrorName(r)).to_string_lossy(), 0)
        } else if r != dst.len() {
            ("short frame".into(), r)
        } else {
            return Ok(());
        };
        Err(format!("zstd: {name} ({got} of {} bytes)", dst.len()))
    }
}

/// The unit tests link without zstd.
#[cfg(test)]
fn inflate(dst: &mut [u8], _src: &[u8]) -> Result<(), String> {
    Err(format!("zstd: not in this build ({} bytes)", dst.len()))
}

/// The module's SPIR-V words in a `malloc` block the caller frees; null with `err` on a bad module.
///
/// # Safety
/// `m` is a module record of the open library `l`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shlib_spirv(l: *const Shlib, m: *const ModuleRec, nbytes: *mut usize, err: *mut c_char, errn: usize) -> *mut u32 {
    let (l, m) = (&*l, &*m);
    let size = m.size as usize;
    let w = libc::malloc(size).cast::<u8>();
    if w.is_null() {
        set_err(err, errn, &format!("{} bytes for a module", m.size));
        return ptr::null_mut();
    }
    // SAFETY: a fresh block of `size` bytes; zeroed first so that the slice is of initialized memory.
    ptr::write_bytes(w, 0, size);
    let dst = std::slice::from_raw_parts_mut(w, size);
    let src = stored(l, m);
    let mut r = if m.codec == CODEC_RAW {
        dst.copy_from_slice(src);
        Ok(())
    } else {
        inflate(dst, src)
    };
    let first = ptr::read(w.cast::<u32>());
    if r.is_ok() && first != SPIRV_MAGIC {
        r = Err(format!("not SPIR-V (first word {})", hex(first.into())));
    }
    if let Err(e) = r {
        set_err(err, errn, &e);
        libc::free(w.cast());
        return ptr::null_mut();
    }
    if !nbytes.is_null() {
        *nbytes = size;
    }
    w.cast()
}

/// A header string (16 bytes, NUL padded) as a C string of at most 17 bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_shlib_str(field: *const u8, out: *mut c_char) {
    ptr::copy_nonoverlapping(field, out.cast(), 16);
    *out.add(16) = 0;
}

#[cfg(test)]
mod tests;
