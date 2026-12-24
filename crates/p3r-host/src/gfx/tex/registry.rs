//! The registered textures and their IDs (`vka_tex.c` 1636-1682 and 3857-3884, `vka_treg.h`, `nvn_obj.h`):
//! the CPU-side registry of texture IDs, the dirty lists of the IDs a submission must write again, the
//! buffer sweep's ID list and the two walks over them.
//!
//! The registry is paged (`tables::Pages`), a page per 256 IDs, made on first use and never moved. The
//! three tables beside it are read without the cache's lock.

use super::cache::Cache;
use super::sys;
use super::tables::Pages;
use crate::gfx::tex_layout::{TexDesc, TexLayout, TARGET_BUFFER};
use crate::gfx::vka::tex::Img;
use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, AtomicU8, Ordering};

/// `TREG_PAGE`: 256 IDs to a page.
pub const PAGE: usize = 256;
/// `TREG_GPU`: IDs from here are kept for direct binds, not in Vulkan set 1.
pub const GPU: i32 = 1 << 20;
/// `NVN_DPOOL_TEX_IDS`: 16 M IDs, 65,536 pages.
pub const PAGES: usize = (16 << 20) / PAGE;
/// `4096 * 8`: every pool's span of sampler IDs.
pub const SAMP_IDS: i32 = 4096 * 8;

/// `tex_t` (`nvn_obj.h`): 0x80 bytes. The bit fields `set_swz` and `stencil` share one byte, bit 0 and
/// bit 1.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct TexObj {
    pub magic: u32,
    pub d: TexDesc,
    pub has_layout: u8,
    /// `set_swz` bit 0, `stencil` bit 1.
    pub bits: u8,
    pub swz: u16,
    pub l: TexLayout,
    pub mem: *mut u8,
    pub pool: *mut c_void,
    pub off: i64,
    pub layout: [u8; 8],
    pub serial: u64,
}

impl Default for TexObj {
    /// All zero bytes, as the C's `memset` (a default `TexLayout` is not).
    fn default() -> TexObj {
        // SAFETY: integers and raw pointers, all valid as zero bytes.
        unsafe { std::mem::zeroed() }
    }
}

impl TexObj {
    pub fn set_swz(&self) -> bool {
        self.bits & 1 != 0
    }
    pub fn stencil(&self) -> bool {
        self.bits & 2 != 0
    }
}

const _: () = {
    assert!(std::mem::size_of::<TexObj>() == 0x80);
    assert!(std::mem::offset_of!(TexObj, magic) == 0);
    assert!(std::mem::offset_of!(TexObj, d) == 4);
    assert!(std::mem::offset_of!(TexObj, has_layout) == 44);
    assert!(std::mem::offset_of!(TexObj, bits) == 45);
    assert!(std::mem::offset_of!(TexObj, swz) == 46);
    assert!(std::mem::offset_of!(TexObj, l) == 48);
    assert!(std::mem::offset_of!(TexObj, mem) == 88);
    assert!(std::mem::offset_of!(TexObj, pool) == 96);
    assert!(std::mem::offset_of!(TexObj, off) == 104);
    assert!(std::mem::offset_of!(TexObj, layout) == 112);
    assert!(std::mem::offset_of!(TexObj, serial) == 120);
};

/// `view_t` (`nvn_obj.h`): at most 16 bytes. The bit fields are `set_levels` bit 0, `set_layers` bit 1,
/// `set_format` bit 2, `set_target` bit 3, `set_swizzle` bit 4, `set_dsmode` bit 5 and `dsmode` bits 6-7.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ViewObj {
    pub bits: u8,
    pub target: u8,
    pub base_level: u8,
    pub nlevels: u8,
    pub format: u16,
    pub min_layer: u16,
    pub nlayers: u16,
    pub swz: [u8; 4],
    pub rsv: u16,
}

impl ViewObj {
    pub fn set_levels(&self) -> bool {
        self.bits & 1 != 0
    }
    pub fn set_layers(&self) -> bool {
        self.bits & 2 != 0
    }
    pub fn set_format(&self) -> bool {
        self.bits & 4 != 0
    }
    pub fn set_target(&self) -> bool {
        self.bits & 8 != 0
    }
    pub fn set_swizzle(&self) -> bool {
        self.bits & 16 != 0
    }
    pub fn set_dsmode(&self) -> bool {
        self.bits & 32 != 0
    }
    pub fn dsmode(&self) -> u8 {
        self.bits >> 6
    }
}

const _: () = {
    assert!(std::mem::size_of::<ViewObj>() == 16);
    assert!(std::mem::offset_of!(ViewObj, bits) == 0);
    assert!(std::mem::offset_of!(ViewObj, target) == 1);
    assert!(std::mem::offset_of!(ViewObj, base_level) == 2);
    assert!(std::mem::offset_of!(ViewObj, nlevels) == 3);
    assert!(std::mem::offset_of!(ViewObj, format) == 4);
    assert!(std::mem::offset_of!(ViewObj, min_layer) == 6);
    assert!(std::mem::offset_of!(ViewObj, nlayers) == 8);
    assert!(std::mem::offset_of!(ViewObj, swz) == 10);
    assert!(std::mem::offset_of!(ViewObj, rsv) == 14);
};

/// `treg_ent`: zero = not registered.
#[derive(Clone, Copy, Default)]
pub struct Entry {
    pub t: TexObj,
    pub v: ViewObj,
    pub has_v: bool,
    pub img: bool,
    /// The texture's pool's Initialize serial at registration (`nvn_pool_live`).
    pub pgen: u64,
}

/// `dirty`'s list and flag array: the IDs a submission must write again, each flagged once.
#[derive(Default)]
pub struct DirtyList {
    pub list: Vec<i32>,
    flag: Vec<u8>,
}

impl DirtyList {
    /// `dirty`: nothing when the ID is flagged already. `nslots` is the flag array's size.
    pub fn add(&mut self, nslots: usize, id: i32) {
        if self.flag.is_empty() {
            self.flag.resize(nslots, 0);
        }
        if self.flag[id as usize] != 0 {
            return;
        }
        self.flag[id as usize] = 1;
        self.list.push(id);
    }

    /// The k-th ID, its flag cleared, or none past the end. `vka_tex_prepare` walks k = 0, 1, .. and then
    /// calls [`DirtyList::done`]: what is added during the walk is reached by the same walk, as in the C.
    pub fn at(&mut self, k: usize) -> Option<i32> {
        let id = *self.list.get(k)?;
        self.flag[id as usize] = 0;
        Some(id)
    }

    /// The end of a walk: the list is empty again.
    pub fn done(&mut self) {
        self.list.clear();
    }

    /// Everything dropped, the flags too (no descriptor tables).
    pub fn clear(&mut self) {
        self.list.clear();
        self.flag.fill(0);
    }

    /// A whole walk, for the tests.
    #[cfg(test)]
    pub fn take(&mut self) -> Vec<i32> {
        let mut out = Vec::new();
        while let Some(id) = self.at(out.len()) {
            out.push(id);
        }
        self.done();
        out
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }
}

/// `g_tbid` and `g_tbin`: the IDs registered with a buffer texture, and a bit per ID set while it is in
/// the list.
#[derive(Default)]
pub struct BufIds {
    pub list: Vec<i32>,
    pub bits: Vec<u8>,
}

impl BufIds {
    /// `tbid_note`: nothing for a non-positive or out-of-range ID, a texture that is not there, or one
    /// whose target is not a buffer.
    pub fn note(&mut self, id: i32, t: Option<&TexObj>) {
        if id <= 0 || id as usize >= PAGES * PAGE || t.map_or(true, |t| t.d.target != TARGET_BUFFER) {
            return;
        }
        if self.bits.is_empty() {
            self.bits.resize(PAGES * PAGE / 8, 0);
        }
        let b = (id as usize) >> 3;
        let m = 1u8 << (id as usize & 7);
        if self.bits[b] & m != 0 {
            return;
        }
        self.list.push(id);
        self.bits[b] |= m;
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }
}

/// `g_tver`, `g_tisbuf` and `g_sver`: read without the cache's lock.
static TVER: OnceLock<Box<[AtomicU32]>> = OnceLock::new();
static TISBUF: OnceLock<Box<[AtomicU8]>> = OnceLock::new();
static SVER: OnceLock<Box<[AtomicU32]>> = OnceLock::new();

fn tver() -> &'static [AtomicU32] {
    TVER.get_or_init(|| (0..GPU as usize).map(|_| AtomicU32::new(0)).collect::<Vec<_>>().into_boxed_slice())
}

fn tisbuf() -> &'static [AtomicU8] {
    TISBUF.get_or_init(|| (0..GPU as usize).map(|_| AtomicU8::new(0)).collect::<Vec<_>>().into_boxed_slice())
}

fn sver_tab() -> &'static [AtomicU32] {
    SVER.get_or_init(|| (0..SAMP_IDS as usize).map(|_| AtomicU32::new(0)).collect::<Vec<_>>().into_boxed_slice())
}

/// `g_tver[id]`, raised with Release at a registration.
pub fn ver(id: i32) -> u32 {
    tver()[id as usize].load(Ordering::Acquire)
}

/// `g_sver[id]`, raised with Release at a sampler registration.
pub fn sver(id: i32) -> u32 {
    sver_tab()[id as usize].load(Ordering::Acquire)
}

/// `g_sver[id] += 1`, with Release.
pub fn raise_sver(id: i32) {
    sver_tab()[id as usize].fetch_add(1, Ordering::Release);
}

/// `vka_tex_id_is_buffer`: the lock-free flag table covers the GPU-addressable range, the registry the
/// rest (under the cache's lock: not to be called with it held).
pub fn is_buffer(id: i32) -> bool {
    if id >= GPU {
        return super::cache::lock().reg.lookup(id).is_some_and(|e| {
            e.t.serial != 0 && (if e.has_v && e.v.set_target() { e.v.target as i32 } else { e.t.d.target }) == TARGET_BUFFER
        });
    }
    id > 0 && (id as usize) < (1 << 20) && tisbuf()[id as usize].load(Ordering::Acquire) != 0
}

/// The registry behind `g_tmu`, a field of [`Cache`].
#[derive(Default)]
pub struct Registry {
    pub pages: Pages<Entry>,
    /// `g_tdirty`, `g_tdflag`.
    pub tex_dirty: DirtyList,
    /// `g_tbid`, `g_tbin`.
    pub buffers: BufIds,
    /// `g_gpu_end`: the highest representable Vulkan pool slot registered, plus one.
    pub gpu_end: i32,
}

impl Registry {
    pub fn new() -> Registry {
        Registry::default()
    }

    /// `treg`: the C's order. An ID of `TREG_GPU` or more ends after the buffer note.
    pub fn register(&mut self, id: i32, t: Option<&TexObj>, v: Option<&ViewObj>, img: bool, pgen: u64) {
        if id <= 0 {
            return;
        }
        let Some(e) = self.pages.add(id) else {
            sys::red_once("treg-alloc", &format!("cannot allocate texture registration {}", id));
            return;
        };
        match t {
            None => {
                // a NULL registration clears the ID: its slot reads the null view
                sys::log_once(
                    "treg-null",
                    &format!(
                        "texture ID {} registered with no texture (a {} registration of NULL): the ID is cleared, its slot the null view",
                        id,
                        if img { "RegisterImage" } else { "RegisterTexture" }
                    ),
                );
                *e = Entry::default();
            }
            Some(t) => {
                e.t = *t;
                e.has_v = v.is_some();
                if let Some(v) = v {
                    e.v = *v;
                }
                e.img = img;
                e.pgen = pgen;
            }
        }
        self.buffers.note(id, t);
        if id >= GPU {
            return; // directly bound; not addressable in Vulkan set 1
        }
        if self.gpu_end <= id {
            self.gpu_end = id + 1;
        }
        self.tex_dirty.add(1 << 20, id);
        tver()[id as usize].fetch_add(1, Ordering::Release);
        let buf = t.is_some_and(|t| match v {
            Some(v) if v.set_target() => v.target as i32 == TARGET_BUFFER,
            _ => t.d.target == TARGET_BUFFER,
        });
        tisbuf()[id as usize].store(buf as u8, Ordering::Release);
    }

    /// `treg_lookup`: the entry of an ID, or none when no page holds it.
    pub fn lookup(&self, id: i32) -> Option<&Entry> {
        self.pages.lookup(id)
    }
}

/// The image a registered ID names, or null.
fn image_of(c: &Cache, serial: u64) -> *mut Img {
    c.map_get(serial).unwrap_or(std::ptr::null_mut())
}

/// `redirty_ids`: queue registered IDs of one image, or of the entire buffer sweep when `im` is none.
/// Returns how many IDs were queued.
pub fn redirty(c: &mut Cache, im: Option<*mut Img>) -> u32 {
    let mut nid = 0u32;
    if im.is_none() && !c.reg.buffers.bits.is_empty() {
        let mut i = 0;
        while i < c.reg.buffers.len() {
            let id = c.reg.buffers.list[i];
            let buf = c.reg.lookup(id).map_or(false, |t| t.t.serial != 0 && t.t.d.target == TARGET_BUFFER);
            if !buf {
                // no buffer any more: its bit goes and the last ID takes its place, i stays
                c.reg.buffers.bits[(id as usize) >> 3] &= !(1u8 << (id as usize & 7));
                c.reg.buffers.list.swap_remove(i);
                continue;
            }
            i += 1;
            let e = image_of(c, c.reg.lookup(id).unwrap().t.serial);
            if e.is_null() {
                continue;
            }
            // SAFETY: e is a live image.
            unsafe {
                if (*e).sweep_buffer == 2 {
                    (*e).sweep_buffer = 0;
                    continue;
                }
                if id < GPU && (*e).sweep_buffer != 0 {
                    c.reg.tex_dirty.add(1 << 20, id);
                    nid += 1;
                }
            }
        }
        return nid;
    }
    for i in 0..c.reg.pages.count() {
        let serial = c.reg.pages.at(i).t.serial;
        let id = c.reg.pages.id(i);
        if serial == 0 || (im.is_some() && id >= GPU) {
            continue;
        }
        let e = image_of(c, serial);
        if e.is_null() {
            continue;
        }
        // SAFETY: e is a live image.
        unsafe {
            // A younger candidate stays if any registered alias still names it, including a direct-only ID.
            if im.is_none() && (*e).sweep_buffer == 2 {
                (*e).sweep_buffer = 0;
                continue;
            }
            let hits = match im {
                Some(want) => e == want,
                None => (*e).sweep_buffer != 0,
            };
            if id < GPU && hits {
                c.reg.tex_dirty.add(1 << 20, id);
                nid += 1;
            }
        }
    }
    nid
}

/// `vka_tex_id_of_serial`: the NVN texture ID registered with a texture's serial (0 = none).
pub fn id_of_serial(c: &mut Cache, serial: u64) -> i32 {
    for i in 0..c.reg.pages.count() {
        let id = c.reg.pages.id(i);
        if id >= GPU {
            continue;
        }
        if c.reg.pages.at(i).t.serial == serial {
            return id;
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buf() -> TexObj {
        let mut t = TexObj::default();
        t.serial = 7;
        t.d.target = TARGET_BUFFER;
        t
    }

    #[test]
    fn the_objects_layouts() {
        assert_eq!(std::mem::size_of::<TexObj>(), 0x80);
        assert_eq!(std::mem::size_of::<ViewObj>(), 16);
    }

    #[test]
    fn a_registration_and_its_replacement_and_clearing() {
        let mut r = Registry::new();
        let t = buf();
        r.register(300, Some(&t), None, false, 11);
        let e = r.lookup(300).unwrap();
        assert_eq!(e.t.serial, 7);
        assert!(!e.has_v);
        assert_eq!(e.pgen, 11);
        assert_eq!(r.gpu_end, 301);
        assert_eq!(r.tex_dirty.len(), 1);
        assert_eq!(r.buffers.len(), 1);
        assert!(is_buffer(300));
        // a view that names another target wins over the texture's own
        let mut v = ViewObj::default();
        v.bits = 8; // set_target
        v.target = TARGET_BUFFER as u8;
        r.register(300, Some(&t), Some(&v), true, 12);
        let e = r.lookup(300).unwrap();
        assert!(e.has_v && e.img);
        assert_eq!(e.pgen, 12);
        // a NULL registration clears it, every field
        r.register(300, None, None, false, 0);
        let e = r.lookup(300).unwrap();
        assert_eq!(e.t.serial, 0);
        assert!(!e.has_v && !e.img);
        assert_eq!(e.pgen, 0);
    }

    #[test]
    fn ids_at_the_edges() {
        let mut r = Registry::new();
        let mut t = TexObj::default();
        t.serial = 1;
        r.register(0, Some(&t), None, false, 0); // not positive: nothing
        assert!(r.lookup(0).is_none());
        r.register(1, Some(&t), None, false, 0);
        assert!(r.lookup(1).is_some());
        r.register(GPU - 1, Some(&t), None, false, 0);
        assert!(r.lookup(GPU - 1).is_some());
        assert_eq!(r.gpu_end, GPU);
        // an ID of TREG_GPU or more is kept but not addressable in set 1
        r.register(GPU, Some(&t), None, false, 0);
        assert!(r.lookup(GPU).is_some());
        assert_eq!(r.gpu_end, GPU);
        assert_eq!(r.tex_dirty.len(), 2); // 1 and GPU - 1
        // the last ID of the range, and one past it
        let last = (16 << 20) - 1;
        r.register(last, Some(&t), None, false, 0);
        assert!(r.lookup(last).is_some());
        r.register(last + 1, Some(&t), None, false, 0);
        assert!(r.lookup(last + 1).is_none());
    }

    #[test]
    fn the_buffer_walk_drops_an_id_that_is_no_buffer() {
        let mut c = Cache::new();
        let im = Cache::img_new();
        // SAFETY: im is the image under test.
        unsafe {
            (*im).serial = 7;
            (*im).sweep_buffer = 1;
        }
        c.map_put(7, im);
        let t = buf();
        c.reg.register(400, Some(&t), None, false, 0);
        // the same ID registered with another target: no buffer any more
        let mut o = TexObj::default();
        o.serial = 7;
        o.d.target = 1;
        c.reg.register(400, Some(&o), None, false, 0);
        // the registration itself queued 400, so the walk has it to drop
        assert_eq!(c.reg.tex_dirty.take(), vec![400]);
        assert_eq!(redirty(&mut c, None), 0);
        assert!(c.reg.buffers.is_empty());
        // and one that is still a buffer is queued
        c.reg.register(401, Some(&t), None, false, 0);
        assert_eq!(c.reg.tex_dirty.take(), vec![401]);
        assert_eq!(redirty(&mut c, None), 1);
        // already flagged by its registration: the walk queues it again without a second entry
        assert_eq!(c.reg.tex_dirty.take(), vec![401]);
    }

    #[test]
    fn redirty_for_one_image_and_for_the_sweep() {
        let mut c = Cache::new();
        let a = Cache::img_new();
        let b = Cache::img_new();
        // SAFETY: a and b are the images under test.
        unsafe {
            (*a).serial = 1;
            (*a).sweep_buffer = 1;
            (*b).serial = 2;
            (*b).sweep_buffer = 2;
        }
        c.map_put(1, a);
        c.map_put(2, b);
        let mut t = TexObj::default();
        t.d.target = 1;
        t.serial = 1;
        c.reg.register(10, Some(&t), None, false, 0);
        t.serial = 2;
        c.reg.register(11, Some(&t), None, false, 0);
        // the registrations queued both IDs
        assert_eq!(c.reg.tex_dirty.take(), vec![10, 11]);
        // one image: only its own ID
        assert_eq!(redirty(&mut c, Some(a)), 1);
        assert_eq!(c.reg.tex_dirty.take(), vec![10]);
        // the sweep: the younger candidate of b is taken to 0 and stays
        assert_eq!(redirty(&mut c, None), 1);
        // SAFETY: b is live.
        assert_eq!(unsafe { (*b).sweep_buffer }, 0);
    }

    #[test]
    fn id_of_serial_finds_the_first_below_the_gpu_range() {
        let mut c = Cache::new();
        let mut t = TexObj::default();
        t.serial = 9;
        c.reg.register(GPU + 5, Some(&t), None, false, 0);
        assert_eq!(id_of_serial(&mut c, 9), 0);
        c.reg.register(60, Some(&t), None, false, 0);
        assert_eq!(id_of_serial(&mut c, 9), 60);
        assert_eq!(id_of_serial(&mut c, 10), 0);
    }
}
