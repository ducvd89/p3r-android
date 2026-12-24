//! What a draw's texture slot holds (`vka_tex.c` 4219-4306 and 4742-4786): whether a texture's pool is
//! still the one it was registered in, the write of one slot, the write of every slot of an image, and
//! the two reports over them.
//!
//! The pool tables (set 1: the sampled table at binding 0 and the image table at binding 2) are one
//! update-after-bind set every command buffer in flight reads, so a slot holds one view — the texture's
//! own — written only when it changes. A binding's own view goes only into that draw's descriptors.

use super::cache::{self, Cache};
use super::get;
use super::own::{self, PoolSlots};
use super::own::own as img_own;
use super::pool_reads;
use super::registry::{self, Entry};
use super::remake;
use super::sys;
use super::tables_vk;
use super::viewof;
use super::wback;
use crate::gfx::vka::tex::Img;
use crate::gfx::vk::*;
use std::sync::atomic::{AtomicI32, Ordering};

/// `NVN_TEXTURE_FLAGS_IMAGE`.
const F_IMAGE: i32 = 0x4;
/// `treg_dead`'s line: the first eight, then nothing more.
const DEAD_LOG: i32 = 8;
/// The descriptor writes of one [`rewrite_now`] batch.
const BATCH: usize = 64;

/// An address as the C's `%p` prints it.
pub fn ptr(p: usize) -> String {
    if p == 0 {
        "(nil)".to_owned()
    } else {
        format!("{p:#x}")
    }
}

/// A texture whose pool was finalized since it was registered (or is another pool now, initialized at the
/// same address) is not made or read: the game may have unmapped its storage and the pool object. Its ID
/// gets the null view: sampling a texture of a finalized pool is undefined in NVN, and an ID registered
/// again is dirty again. `pgen` 0: its pool was not live at the registration, so not dead by this test.
///
/// The caller holds `nvn_pool_use` from this check until the image is made and uploaded.
pub fn dead(id: i32, e: &Entry) -> bool {
    let d = !e.t.pool.is_null() && e.pgen != 0 && sys::pool_live(e.t.pool, std::ptr::null_mut(), std::ptr::null_mut()) != e.pgen;
    if d {
        static N: AtomicI32 = AtomicI32::new(0);
        if N.fetch_add(1, Ordering::Relaxed) < DEAD_LOG {
            sys::log(&format!(
                "texture ID {id} (serial {}, storage {}): its pool {} was finalized after the registration: null view",
                e.t.serial,
                ptr(e.t.mem as usize),
                ptr(e.t.pool as usize)
            ));
        }
    }
    d
}

/// `slot_put_locked`: slot `b`'s id will hold view `v` of the image with `serial`. True = write it.
/// Caller holds the cache's lock. The queue trace the C writes for a replaced view is not ported.
pub fn put(c: &mut Cache, b: i32, id: i32, v: usize, serial: u64) -> bool {
    if b < 0 || b > 2 || id <= 0 || v == 0 {
        // a null view is not a write; a binding or an ID outside the tables writes whatever it was given
        return v != 0;
    }
    c.slots[b as usize].put(id as u32, v, serial).0
}

/// What [`write_tex`] wrote into a slot: the binding it went to, the ID, the view and the image's serial
/// (0 with the null view).
pub struct Write {
    pub binding: u32,
    pub id: i32,
    pub view: VkImageView,
    pub serial: u64,
}

/// `write_tex`: the view texture ID `id` stands for, made when it is not yet, and the slot's write.
///
/// Called WITHOUT the cache's lock: it takes it for each part, and never holds it across [`get::get`],
/// [`viewof::view_of`], [`remake::learn_view`] or [`wback::written`]. Its caller must not hold it.
pub fn write_tex(id: i32, cb: VkCommandBuffer) -> Option<Write> {
    let mut e = {
        let c = cache::lock();
        c.reg.lookup(id)?.clone()
    };
    // an image registration is image intent, with or without the texture's IMAGE flag
    if e.img {
        e.t.d.flags |= F_IMAGE;
    }
    // DM_VK_EAGER_TEX: the slot's image is made here when it is not made yet. A slot the GPU read through
    // the pool while it held the null view (PFB_WANT) is made here as a first use. The bit is cleared
    // BEFORE the image is made.
    let want = pool_reads::state(&mut cache::lock()).map_or(false, |s| has(s, id, pool_reads::WANT));
    if want {
        let mut c = cache::lock();
        if let Some(s) = pool_reads::state(&mut c) {
            set(s, id, pool_reads::WANT, false);
        }
    }
    let im;
    if want {
        sys::pool_use(true);
        get::set_first(!e.img, false);
        im = if dead(id, &e) { std::ptr::null_mut() } else { get::get(&e.t, cb) };
        get::set_first(false, false);
        sys::pool_use(false);
        if !im.is_null() {
            let _c = cache::lock();
            // SAFETY: im is a live image.
            unsafe { (*im).holds += 1 };
        }
    } else {
        let c = cache::lock();
        im = if e.t.serial != 0 { c.map_get(e.t.serial).unwrap_or(std::ptr::null_mut()) } else { std::ptr::null_mut() };
        if !im.is_null() {
            // SAFETY: im is a live image.
            unsafe { (*im).holds += 1 };
        }
    }
    // img_storage_upgrade runs without nvn_pool_use: it copies image to image and never reads the storage
    if !im.is_null() && e.img {
        // SAFETY: im is a live image.
        if unsafe { (*im).m.z() } {
            // shaders write it: memory of its own first
            let mut c = cache::lock();
            img_own(&mut c, im, cb);
        }
        // SAFETY: im is a live image.
        let (usage, rsc) = unsafe { ((*im).usage, (*im).rsc) };
        if usage & VK_IMAGE_USAGE_STORAGE_BIT == 0 || rsc != 0 {
            let mut c = cache::lock();
            remake::storage_upgrade(&mut c, im, cb, VK_FORMAT_UNDEFINED);
        }
        let need = remake::learn_view(&e, im);
        if need != VK_FORMAT_UNDEFINED {
            let mut c = cache::lock();
            remake::storage_upgrade(&mut c, im, cb, need);
        }
    }
    let mut view = if !im.is_null() && !dead(id, &e) { viewof::view_of(&e, im, -1, false, VK_FORMAT_UNDEFINED, false, None) } else { VkImageView::NULL };
    if view.is_null() {
        view = VkImageView::NULL; // g_null_view is never assigned: the null view is the null handle
    }
    // SAFETY: im is a live image, or null.
    let serial = if !view.is_null() && !im.is_null() { unsafe { (*im).serial } } else { 0 };
    let mut c = cache::lock();
    if !e.img {
        // whether the slot holds the null view: a pool read of it asks for its image
        let made_before = pool_reads::state(&mut c).map_or(false, |s| has(s, id, pool_reads::MADE));
        if let Some(s) = pool_reads::state(&mut c) {
            set(s, id, pool_reads::NULL, view.is_null());
        }
        if want && !im.is_null() {
            // SAFETY: im is a live image.
            let bytes = unsafe { (*im).bytes };
            c.pfb.made = c.pfb.made.wrapping_add(1);
            c.pfb.made_b = c.pfb.made_b.wrapping_add(bytes);
            // again: an ID whose image a read made before, evicted since
            if made_before {
                c.pfb.again = c.pfb.again.wrapping_add(1);
            }
            if let Some(s) = pool_reads::state(&mut c) {
                set(s, id, pool_reads::MADE, true);
            }
        }
    }
    c.unhold(im);
    if !im.is_null() && e.img {
        // an image registration: shaders write it
        drop(c);
        wback::written(im, -1, wback::Bc::Full, file!(), line!() as i32);
    }
    Some(Write { binding: if e.img { 2 } else { 0 }, id, view, serial })
}

/// `rewrite_pool_slots_now`: every registered ID below `TREG_GPU` of `im`, copied first and then
/// rewritten one by one without the lock. Called with the image held, not with the cache's lock.
pub fn rewrite_now(im: *mut Img) {
    if tables_vk::set().0 == 0 || im.is_null() {
        return;
    }
    let list: Vec<(i32, Entry)> = {
        let mut c = cache::lock();
        let mut v = Vec::new();
        for i in 0..c.reg.pages.count() {
            let id = c.reg.pages.id(i);
            if id <= 0 || id >= registry::GPU {
                continue;
            }
            let e = c.reg.pages.at(i).clone();
            if e.t.serial == 0 {
                continue;
            }
            if c.map_get(e.t.serial).unwrap_or(std::ptr::null_mut()) == im {
                v.push((id, e));
            }
        }
        v
    };
    if list.is_empty() {
        return;
    }
    // SAFETY: im is a held image.
    let serial = unsafe { (*im).serial };
    let mut w: Vec<VkWriteDescriptorSet> = Vec::with_capacity(BATCH);
    let mut ii: Vec<VkDescriptorImageInfo> = Vec::with_capacity(BATCH);
    for &(id, e) in &list {
        if id >= if e.img { tables_vk::img_slots() as i32 } else { tables_vk::tex_slots() as i32 } {
            continue;
        }
        let sv = if dead(id, &e) { VkImageView::NULL } else { viewof::view_of(&e, im, -1, false, VK_FORMAT_UNDEFINED, false, None) };
        if sv.is_null() {
            continue;
        }
        let did;
        {
            let mut c = cache::lock();
            let same = c.reg.lookup(id).is_some_and(|cur| cur.t.serial == e.t.serial && cur.img == e.img);
            did = same && put(&mut c, if e.img { 2 } else { 0 }, id, sv.0 as usize, serial);
            if did && !e.img {
                if let Some(s) = pool_reads::state(&mut c) {
                    set(s, id, pool_reads::NULL, false);
                }
            }
        }
        if !did {
            continue;
        }
        ii.push(VkDescriptorImageInfo { sampler: VkSampler::NULL, imageView: sv, imageLayout: VK_IMAGE_LAYOUT_GENERAL });
        w.push(VkWriteDescriptorSet {
            sType: VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,
            dstSet: tables_vk::set(),
            dstBinding: if e.img { 2 } else { 0 },
            dstArrayElement: id as u32,
            descriptorCount: 1,
            descriptorType: if e.img { VK_DESCRIPTOR_TYPE_STORAGE_IMAGE } else { VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE },
            pImageInfo: std::ptr::from_ref(ii.last().unwrap()),
            ..Default::default()
        });
        if w.len() == BATCH {
            sys::desc_write(tables_vk::set(), &w);
            w.clear();
            ii.clear(); // never past its capacity: the writes point into it
        }
    }
    if !w.is_empty() {
        sys::desc_write(tables_vk::set(), &w);
    }
}

/// `vka_tex_slot_desc`: what texture ID id's sampled pool slot holds now against the texture registered
/// there and whether its image is made.
pub fn desc(id: i32) -> String {
    let c = cache::lock();
    let e = if id > 0 { c.slots[0].get(id as u32) } else { None };
    let rs = if id > 0 { c.reg.lookup(id).map_or(0, |t| t.t.serial) } else { 0 };
    let made = rs != 0 && c.map_get(rs).unwrap_or(std::ptr::null_mut()) != std::ptr::null_mut();
    // "holds the null view," is the C's second arm; g_null_view is never assigned, so a slot that holds
    // it holds 0 and the first arm takes it.
    let held = match e {
        None | Some((0, _)) => "never written",
        Some(_) => "names",
    };
    format!(
        "slot {held} serial {}; registered serial {rs}, image {}",
        e.map_or(0, |(_, s)| s),
        if made { "made" } else { "not made" }
    )
}

/// `vka_tex_slot_counts`: the writes and the changes of the two pool tables.
pub fn counts() -> (u64, u64) {
    let c = cache::lock();
    (c.slots[0].writes + c.slots[2].writes, c.slots[0].changes + c.slots[2].changes)
}

/// The hook `own` calls back into. Set once, before anything is replayed.
pub fn init_hooks() {
    own::set_pool_slots(PoolSlots { rewrite: rewrite_now });
}

/// The bit of texture ID `id` in the pool reads' state, false when the table does not reach it.
fn has(s: &[u8], id: i32, b: u8) -> bool {
    id >= 0 && (id as usize) < s.len() && s[id as usize] & b != 0
}

/// Sets or clears one bit of texture ID `id`, and nothing when the table does not reach it.
fn set(s: &mut [u8], id: i32, b: u8, on: bool) {
    if id < 0 || (id as usize) >= s.len() {
        return;
    }
    if on {
        s[id as usize] |= b;
    } else {
        s[id as usize] &= !b;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::cache::{self, Cache};
    use super::super::pool_reads;
    use super::super::registry::TexObj;
    use super::super::tables_vk;
    use super::super::viewof;
    use crate::gfx::tex_layout::{TexDesc, TexLayout, TARGET_2D};
    use crate::gfx::vka::tex::Fmt;
    use std::ffi::c_void;

    fn guard() -> std::sync::MutexGuard<'static, ()> {
        sys::test_lock()
    }

    const RGBA8: VkFormat = VK_FORMAT_R8G8B8A8_UNORM;
    const POOL: usize = 0xB001;

    fn setup() {
        sys::set_frame(1);
        sys::set_fence(0);
        sys::take();
        sys::take_logs();
        sys::set_make(|m| {
            *m = sys::Make::default();
            m.dev = true;
            m.uab = true;
            m.fstores = true;
            m.uab_sb = (128, 128);
            m.max_sets = 3;
            m.static_ok = true;
            m.desc_r = vec![VK_SUCCESS; 8];
            m.feats.push((RGBA8, VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT | VK_FORMAT_FEATURE_TRANSFER_DST_BIT));
            m.feat_default = VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT | VK_FORMAT_FEATURE_TRANSFER_DST_BIT;
            m.views.push((VK_SUCCESS, VkImageView(21)));
        });
        viewof::feedback(&[], &[]);
        *cache::lock() = Cache::new();
        tables_vk::set_slots(1024, 1024, 1024);
        pool_reads::forget();
        pool_reads::avail();
    }

    fn entry(pool: *mut c_void, pgen: u64) -> Entry {
        let mut t = TexObj::default();
        t.serial = 5;
        t.mem = 0x1000 as *mut u8;
        t.pool = pool;
        Entry { t, v: Default::default(), has_v: false, img: false, pgen }
    }

    #[test]
    fn a_texture_of_a_finalized_pool_is_dead() {
        let _g = guard();
        setup();
        // no pool: not dead, whatever pgen is
        assert!(!dead(7, &entry(std::ptr::null_mut(), 0)));
        assert!(!dead(7, &entry(std::ptr::null_mut(), 5)));
        // a pool that was not live at the registration: not dead by this test, even when it is live now
        sys::set_make(|m| m.pool = 0);
        assert!(!dead(7, &entry(POOL as *mut c_void, 0)));
        sys::set_make(|m| m.pool = 9);
        assert!(!dead(7, &entry(POOL as *mut c_void, 0)));
        // a pool whose generation moved on: dead, and the line is logged for the first eight
        sys::set_make(|m| m.pool = 9);
        assert!(dead(7, &entry(POOL as *mut c_void, 5)));
        assert!(sys::logs().iter().any(|(_, s)| s.contains("was finalized after the registration: null view")));
    }

    #[test]
    fn a_slot_is_written_once_and_not_again() {
        let _g = guard();
        setup();
        {
            let mut c = cache::lock();
            // out of range, a non-positive ID and a null view: no write, and the answer is the view's own
            assert!(!put(&mut c, -1, 7, 0, 1));
            assert!(!put(&mut c, 3, 7, 0, 1));
            // a binding or an ID outside the tables with a view: it is a write, and nothing is stored
            assert!(put(&mut c, -1, 7, 21, 1));
            assert!(put(&mut c, 3, 7, 21, 1));
            assert!(put(&mut c, 0, 0, 21, 1));
            // the first write of a view is a write, the second is not
            assert!(put(&mut c, 0, 7, 21, 1));
            assert!(!put(&mut c, 0, 7, 21, 1));
            // another view of the same image: a write, and a change
            assert!(put(&mut c, 0, 7, 22, 1));
        }
        assert_eq!(counts(), (2, 1));
        // and the same view of another image: a write, no change (the slot held a view)
        {
            let mut c = cache::lock();
            assert!(put(&mut c, 2, 7, 21, 2));
        }
        // a slot that held nothing is a write with no change
        assert_eq!(counts(), (3, 1));
    }

    #[test]
    fn the_slot_report_names_what_it_holds() {
        let _g = guard();
        setup();
        assert_eq!(desc(7), "slot never written serial 0; registered serial 0, image not made");
        {
            let mut c = cache::lock();
            put(&mut c, 0, 7, 21, 9);
        }
        assert_eq!(desc(7), "slot names serial 9; registered serial 0, image not made");
        // an ID of zero is never written
        assert_eq!(desc(0), "slot never written serial 0; registered serial 0, image not made");
    }

    /// A registered ID whose serial has an image held `holds` times.
    fn put_id(id: i32, img_flag: bool, holds: i32) -> *mut Img {
        let mut c = cache::lock();
        let im = Cache::img_new();
        // SAFETY: im is the image under test.
        unsafe {
            (*im).serial = 1000 + id as u64;
            (*im).d = TexDesc { target: TARGET_2D, format: 0x25, width: 64, height: 64, depth: 1, levels: 1, ..Default::default() };
            (*im).L = TexLayout { size: 4096, layer_size: 4096, align: 256, layers: 1, bpb: 4, ..Default::default() };
            (*im).f = Fmt { vk: RGBA8, view: RGBA8, kind: 0, srgb: 0, bpb: 4, bw: 1, bh: 1 };
            (*im).w = 64;
            (*im).h = 64;
            (*im).depth = 1;
            (*im).layers = 1;
            (*im).levels = 1;
            (*im).samples = 1;
            (*im).refs = 1;
            (*im).img = VkImage(9);
            (*im).usage = VK_IMAGE_USAGE_SAMPLED_BIT;
            (*im).aspect = VK_IMAGE_ASPECT_COLOR_BIT;
            (*im).fl.any = 1;
            (*im).bytes = 4096;
            (*im).holds = holds;
        }
        c.map_put(1000 + id as u64, im);
        let mut t = TexObj::default();
        t.serial = 1000 + id as u64;
        t.d = TexDesc { target: TARGET_2D, format: 0x25, width: 64, height: 64, depth: 1, levels: 1, ..Default::default() };
        c.reg.register(id, Some(&t), None, img_flag, 0);
        im
    }

    #[test]
    fn a_wanted_slot_makes_its_image_and_counts_it() {
        let _g = guard();
        setup();
        assert!(pool_reads::avail());
        let im = put_id(7, false, 0);
        {
            let mut c = cache::lock();
            pool_reads::state(&mut c).unwrap()[7] = pool_reads::WANT;
        }
        let w = write_tex(7, VkCommandBuffer::NULL).unwrap();
        assert_eq!(w.binding, 0);
        assert_eq!(w.id, 7);
        assert_eq!(w.view, VkImageView(21));
        assert_eq!(w.serial, 1007);
        {
            let c = cache::lock();
            // the bit was cleared before the image was made, and the slot holds a view, not the null one
            assert_eq!(c.pool_state[7] & pool_reads::WANT, 0);
            assert_eq!(c.pool_state[7] & pool_reads::NULL, 0);
            assert_ne!(c.pool_state[7] & pool_reads::MADE, 0);
            assert_eq!(c.pfb.made, 1);
            assert_eq!(c.pfb.made_b, 4096);
            // SAFETY: im is the image under test, and the hold was given back.
            assert_eq!(unsafe { (*im).holds }, 0);
        }
        // again: the bit is gone, so no image is made and nothing is counted
        let w2 = write_tex(7, VkCommandBuffer::NULL).unwrap();
        assert_eq!(w2.view, VkImageView(21));
        {
            let c = cache::lock();
            assert_eq!(c.pfb.made, 1);
        }
        // a third time with the bit set again: the image is made again and counted as again
        {
            let mut c = cache::lock();
            pool_reads::state(&mut c).unwrap()[7] |= pool_reads::WANT;
        }
        write_tex(7, VkCommandBuffer::NULL).unwrap();
        {
            let c = cache::lock();
            assert_eq!(c.pfb.made, 2);
            assert_eq!(c.pfb.again, 1);
        }
    }

    #[test]
    fn an_image_slot_is_written_and_its_image_is_noted() {
        let _g = guard();
        setup();
        let im = put_id(8, true, 0);
        let w = write_tex(8, VkCommandBuffer::NULL).unwrap();
        assert_eq!(w.binding, 2);
        assert_eq!(w.serial, 1008);
        // SAFETY: im is the image under test.
        assert_eq!(unsafe { (*im).holds }, 0);
        // the pool reads' bits are for a texture slot only
        {
            let mut c = cache::lock();
            assert_eq!(pool_reads::state(&mut c).unwrap()[8], 0);
        }
    }
}