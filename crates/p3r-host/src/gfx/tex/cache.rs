//! The table of live images and their life (`vka_tex.c` lines 209-383, 2660-2728, 2897-2960,
//! 3355-3372): what the C keeps in statics under `g_tmu` is one [`Cache`] behind one mutex.
//!
//! Images stay `*mut Img`: the C of `vka_draw.c` still holds them. A function the C calls with `g_tmu`
//! held is a method on `&mut Cache`; never call [`lock`] inside one, it would hang.

use super::bc;
use super::family::{Census, Desc};
use super::gwlog;
use super::keep::{self, Owners};
use super::learn;
use super::pool_reads;
use super::prune;
use super::registry;
use super::relist::Relist;
use super::samplers;
use super::sys;
use super::whole;
use super::tables::{self, Epochs, LiveList, SerialMap};
use super::writes::{GpuWrites, Step};
use crate::gfx::tex_layout::TexDesc;
use crate::gfx::vka::tex::Img;
use std::collections::HashSet;
use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicU64, Ordering};

/// `g_tgen`: raised when an image leaves the serial map, so the recording memo's views expire.
static TGEN: AtomicU32 = AtomicU32::new(0);
/// `g_tmap_gen`: the epoch stamps over the serial map's buckets.
static EPOCHS: Epochs = Epochs::new();
/// `g_rl_npend`: the relist queue's count, read without the lock (0: nothing pending).
static RL_NPEND: AtomicI32 = AtomicI32::new(0);
/// `g_img_bytes` and `g_nlive`, as the lock-free readers see them.
static IMG_BYTES: AtomicU64 = AtomicU64::new(0);
static LIVE_N: AtomicU32 = AtomicU32::new(0);

static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();

/// The cache's lock. A poisoned lock is taken all the same: a panic inside it leaves the tables as they
/// were, and the next caller must still find them.
pub fn lock() -> MutexGuard<'static, Cache> {
    CACHE
        .get_or_init(|| Mutex::new(Cache::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// `g_rl_npend`: read without the lock (0: nothing pending).
pub fn relist_npend() -> i32 {
    RL_NPEND.load(Ordering::Relaxed)
}

/// `g_tgen`: read without the lock, an image leaving the serial map raises it.
pub fn tgen() -> u32 {
    TGEN.load(Ordering::Acquire)
}

/// `g_tmap_gen`: the stamp of `serial`, and whether one is still current.
pub fn stamp(serial: u64) -> tables::Stamp {
    EPOCHS.stamp(serial)
}

pub fn stamp_valid(s: tables::Stamp) -> bool {
    EPOCHS.valid(s)
}

/// `g_rl_npend` stored after a change made under the lock.
pub fn set_relist_npend(n: i32) {
    RL_NPEND.store(n, Ordering::Relaxed);
}

/// `view_ent`, as `Img::views` holds it: a chain of `Box::into_raw` links.
#[repr(C)]
pub struct ViewEnt {
    pub next: *mut ViewEnt,
    pub v: usize,
    pub f: i32,
    pub t: i32,
    pub asp: u32,
    pub l0: u32,
    pub nl: u32,
    pub a0: u32,
    pub na: u32,
    pub swz: [i32; 4],
}

/// `img_shape`: what keeps being made, by size, NVN format, levels, layers, target, flags and whether the
/// image was made from storage.
#[derive(Clone, Copy)]
pub struct Shape {
    pub w: u32,
    pub h: u32,
    pub fmt: i32,
    pub lv: u32,
    pub ly: u32,
    pub tgt: u32,
    pub fl: u32,
    pub st: u8,
    pub n: u32,
    pub serial0: u64,
    pub serial1: u64,
}

/// `LINGER_MAX` / `LINGER_FRAMES`.
const LINGER_MAX: usize = 32;
const LINGER_FRAMES: u64 = 2;
/// `g_shp`: at most this many shapes.
const SHAPES: usize = 48;

pub struct Cache {
    /// `g_smap`: serial → image.
    pub smap: SerialMap<Img>,
    /// `g_cpuw`: serials the CPU wrote before their image existed.
    pub cpuw: HashSet<u64>,
    /// `g_tfcpuw`: the same, through the follow rule's flush mark.
    pub tfcpuw: HashSet<u64>,
    /// `g_live`, `g_lvx`.
    pub live: LiveList<Img>,
    /// Raised when an image joins or leaves the live list.
    pub live_gen: u64,
    /// `g_tfgw`: the GPU-written ranges.
    pub tfgw: GpuWrites,
    /// `g_tf_epoch`: the epoch of the newest GPU write.
    pub tf_epoch: u64,
    /// `g_tf_n`: the rule's counters.
    pub tf_n: [u64; Step::N],
    /// `g_recorded_fence`: the highest fence whose recording has begun.
    pub recorded_fence: u64,
    /// `g_img_bytes`.
    pub img_bytes: u64,
    /// `g_img_made_n` / `g_img_made_b` / `g_img_evict_n` / `g_img_evict_b`.
    pub made_n: u64,
    pub made_b: u64,
    pub evict_n: u64,
    pub evict_b: u64,
    /// `g_shp`.
    pub shapes: Vec<Shape>,
    /// The soft textures' numbers, and `g_soft_hard`: keyed by the storage an image was made over.
    pub soft_n: u64,
    pub soft_bytes: u64,
    pub soft_made: u64,
    pub soft_whole: u64,
    pub soft_hard: HashSet<u64>,
    /// `g_big`.
    pub big: Vec<*mut Img>,
    /// `g_lrz_prev`: the depth image of the last pass that had one.
    pub lrz_prev: *mut Img,
    /// `g_linger`.
    pub linger: Vec<*mut Img>,
    /// `g_rl`.
    pub relist: Relist,
    /// `g_redo`: the re-read queue. A null entry: freed while queued.
    pub redo: Vec<*mut Img>,
    /// `g_tex_own`.
    pub own: Owners,
    /// `g_ifam`: the live descriptions of the image family's shape.
    pub families: Census,
    /// The learned view formats (`g_vl`), under learn.rs's own lock.
    pub learned: learn::Learned,
    /// `g_tpage`, `g_tdirty`, `g_tbid`, `g_gpu_end`: the registered textures and their IDs.
    pub reg: registry::Registry,
    /// `g_sreg`, `g_sdirty`, `g_sres`, `g_samp` and `vka_samp_default`'s static.
    pub samp: samplers::Samplers,
    /// `g_pfb_r` and the pool reads' counters.
    pub pfb: pool_reads::Pfb,
    /// `g_pfb_st`: per texture ID, `PFB_WANT` and `PFB_NULL`. Through `pool_reads::state`.
    pub pool_state: Vec<u8>,
    /// `g_sv`: what each slot of the pool tables holds, bindings 0 (sampled) and 2 (images).
    pub slots: [tables::Slots; 3],
    /// `g_rows_up`, `g_tb_full`, `g_tb_sent`, `g_tb_retired`, `g_gw_over`, `g_edge_skips`.
    pub up: whole::Counts,
    /// `g_st_up`: the first uses by mode, and `g_reup`: the re-uploads.
    pub up_modes: [u64; 4],
    pub reup: u64,
    /// `g_nvn2_first`: textures taken from their storage at a first sample, [0] with data and [1] storage
    /// all zero.
    pub nvn2_first: [u64; 2],
    /// `nsp`: SPARSE textures taken in a plain pool, [0] block-compressed and [1] not.
    pub sparse_plain: [u64; 2],
    /// `g_bc_sync`: the images waiting for a copy into their block-compressed alias. What is read of it
    /// without the lock: [`super::sync::any_pending`].
    pub bc: bc::Queue<*mut Img>,
    /// `g_wb`: the linear textures the GPU wrote in this submission, in recording order. An entry may be
    /// null (cancelled by [`super::wback::cancel`]); its place stays until the next write-back.
    pub wb: Vec<*mut Img>,
    /// `g_img_lim`, `g_lim_frame`, `g_prune_dry`, `g_img_ws`, `g_psi`, `g_psi_shrink` and the sweep's
    /// `next` / `last_buffer`, with the log limits' counters.
    pub lim: prune::Limits,
    /// `g_gw`: the GPU's writes into guest memory. What is read of it without the lock: [`gwlog::GW`].
    pub gw: gwlog::Log<'static>,
    /// `g_reg_writes`: the region writes the next prepare copies into the images. A cancelled one leaves
    /// an empty place; only the empty ones at the end are cut off.
    pub writes: Vec<Option<super::regions::Write>>,
    /// The overlap check of a prepare's region copies since its last barrier.
    pub rw: super::regions::Seen,
    /// `g_gml`: the raw global memory write logs.
    pub gml: super::gmlog::Log,
    /// The live images with a storage, by start address, kept while [`Cache::live_gen`] stands, and the
    /// generation it was made at.
    pub gw_by: Vec<*mut Img>,
    pub gw_by_gen: u64,
    /// `g_gw_late`: the images re-uploaded after a done GPU write.
    pub gw_late: u64,
    /// The four clocks of the prepare's scan and `g_wbf_wait`, `g_wbf_up` and `g_wbf_waits`.
    pub scan_seen: u64,
    pub vscan_seen: u64,
    pub vw_seen: u64,
    pub ve_seen: u64,
    pub wbf_wait: i32,
    pub wbf_up: u64,
    pub wbf_waits: u64,
}

// SAFETY: an Img is only ever touched under this lock, by one thread at a time; the pointers inside it
// are addresses, not borrows, and no &Img leaves the cache.
unsafe impl Send for Cache {}

impl Cache {
    pub fn new() -> Cache {
        Cache {
            smap: SerialMap::default(),
            cpuw: HashSet::new(),
            tfcpuw: HashSet::new(),
            live: LiveList::default(),
            live_gen: 0,
            tfgw: GpuWrites::default(),
            tf_epoch: 0,
            tf_n: [0; Step::N],
            recorded_fence: 0,
            img_bytes: 0,
            made_n: 0,
            made_b: 0,
            evict_n: 0,
            evict_b: 0,
            shapes: Vec::new(),
            soft_n: 0,
            soft_bytes: 0,
            soft_made: 0,
            soft_whole: 0,
            soft_hard: HashSet::new(),
            big: Vec::new(),
            lrz_prev: std::ptr::null_mut(),
            linger: Vec::new(),
            relist: Relist::new(),
            redo: Vec::new(),
            own: Owners::default(),
            families: Census::new(),
            // $DM_TEMP/vk_view_formats.txt, as the C's vl_load reads it (C 447): no folder, no file.
            learned: learn::Learned::new(crate::env::get("DM_TEMP").filter(|d| !d.is_empty()).map(std::path::PathBuf::from)),
            reg: registry::Registry::new(),
            samp: Default::default(),
            pfb: pool_reads::Pfb::default(),
            pool_state: Vec::new(),
            slots: Default::default(),
            up: whole::Counts::default(),
            up_modes: [0; 4],
            reup: 0,
            nvn2_first: [0; 2],
            sparse_plain: [0; 2],
            bc: bc::Queue::new(),
            wb: Vec::new(),
            lim: prune::Limits::default(),
            gw: gwlog::Log::new(&gwlog::GW),
            writes: Vec::new(),
            rw: super::regions::Seen::default(),
            gml: super::gmlog::Log::new(),
            gw_by: Vec::new(),
            gw_by_gen: u64::MAX,
            gw_late: 0,
            scan_seen: 0,
            vscan_seen: 0,
            vw_seen: 0,
            ve_seen: 0,
            wbf_wait: 0,
            wbf_up: 0,
            wbf_waits: 0,
        }
    }

    /// What the lock-free readers are told: the image bytes and the live count.
    fn note(&self) {
        IMG_BYTES.store(self.img_bytes, Ordering::Relaxed);
        LIVE_N.store(self.live.len() as u32, Ordering::Relaxed);
    }

    // ---------- the live list ----------

    /// `live_add`: caller holds the lock.
    pub fn live_add(&mut self, im: *mut Img) {
        if self.live.add(im) {
            self.live_gen += 1;
            self.note();
        }
    }

    /// `live_del`: nothing happens when im is not live.
    pub fn live_del(&mut self, im: *mut Img) {
        if self.live.del(im) {
            self.live_gen += 1;
            self.note();
        }
    }

    /// The live images whose storage starts at `mem`, in the order they were linked.
    pub fn live_at(&self, mem: usize) -> impl Iterator<Item = *mut Img> + '_ {
        self.live.iter_mem(mem)
    }

    // ---------- the serial map ----------

    /// `map_get`: None = not in it, Some(null) = there without an image (format refused).
    pub fn map_get(&self, s: u64) -> Option<*mut Img> {
        self.smap.get(s)
    }

    /// `map_put`. No memory for a new key: the texture has no entry, so its next lookup makes its image
    /// again, and the old image goes when its refs do.
    pub fn map_put(&mut self, s: u64, im: *mut Img) {
        self.smap.put(s, im);
    }

    /// `map_del`: scoped, so a memo of this serial's bucket expires.
    pub fn map_del(&mut self, s: u64) {
        tables::del_scoped(&mut self.smap, &EPOCHS, s);
    }

    /// `map_del_im`: true = it removed something (TGEN raised).
    pub fn map_del_im(&mut self, im: *mut Img) -> bool {
        if im.is_null() || self.smap.del_im(im) == 0 {
            return false;
        }
        TGEN.fetch_add(1, Ordering::Release);
        true
    }

    /// `g_tgen` raised on its own: an image's handles moved under it, so the recording memo's views of
    /// the old range expire.
    pub fn raise_tgen() {
        TGEN.fetch_add(1, Ordering::Release);
    }

    /// `cpuw_take`: add = insert; else remove and say whether it was there.
    pub fn cpuw_take(&mut self, s: u64, add: bool) -> bool {
        if add {
            self.cpuw.insert(s);
            false
        } else {
            self.cpuw.remove(&s)
        }
    }

    // ---------- the diagnostics ----------

    /// `img_shape_note`: caller holds the lock.
    pub fn shape_note(&mut self, d: &TexDesc, im: &Img, from_storage: bool, serial: u64) {
        let k = Shape {
            w: im.w,
            h: im.h,
            fmt: d.format,
            lv: im.levels,
            ly: im.layers,
            tgt: d.target as u32,
            fl: d.flags as u32,
            st: from_storage as u8,
            n: 1,
            serial0: serial,
            serial1: serial,
        };
        for e in &mut self.shapes {
            if e.w == k.w && e.h == k.h && e.fmt == k.fmt && e.lv == k.lv && e.ly == k.ly && e.tgt == k.tgt && e.fl == k.fl && e.st == k.st {
                e.n += 1;
                if serial > e.serial1 {
                    e.serial1 = serial;
                }
                return;
            }
        }
        if self.shapes.len() < SHAPES {
            self.shapes.push(k);
        }
    }

    /// `vka_tex_mem`: all of the image memory, the live count and the part whose content the GPU wrote.
    pub fn mem(&self) -> (u64 /* all */, i32 /* n */, u64 /* gpu */) {
        let all = self.img_bytes.wrapping_add(sys::zbytes());
        let mut gw = 0u64;
        for i in 0..self.live.len() {
            // SAFETY: the image is live in the list.
            let im = unsafe { &*self.live.at(i) };
            if im.gpu_owned != 0 {
                gw = gw.wrapping_add(im.bytes);
            }
        }
        (all, self.live.len() as i32, gw)
    }

    /// `vka_tex_mem_nolock`: the count is read without the lock, so it is an atomic written wherever the
    /// live list or the bytes change.
    pub fn mem_nolock() -> (u64, i32) {
        (IMG_BYTES.load(Ordering::Relaxed).wrapping_add(sys::zbytes_nolock()), LIVE_N.load(Ordering::Relaxed) as i32)
    }

    /// `vka_tex_alias_stats`, word for word.
    pub fn alias_stats(&self) -> String {
        let mut by = [[0u64; 2]; 3];
        let mut cnt = [0i32; 3];
        let mut gw = 0u64;
        for i in 0..self.live.len() {
            // SAFETY: the image is live in the list.
            let im = unsafe { &*self.live.at(i) };
            if im.gpu_owned != 0 {
                gw = gw.wrapping_add(im.bytes);
                continue;
            }
            let m = if im.mode < 3 { im.mode as usize } else { 0 };
            by[m][0] = by[m][0].wrapping_add(im.bytes);
            cnt[m] += 1;
            if im.pool_fit != 0 {
                by[m][1] = by[m][1].wrapping_add(im.bytes);
            }
        }
        format!(
            "images not GPU-written: cleared {:.0} MB ({}, {:.0} MB would fit their storage), filled once {:.0} MB ({}, {:.0} MB fit), tracked {:.0} MB ({}, {:.0} MB fit); GPU-written {:.0} MB",
            by[0][0] as f64 / 1e6,
            cnt[0],
            by[0][1] as f64 / 1e6,
            by[1][0] as f64 / 1e6,
            cnt[1],
            by[1][1] as f64 / 1e6,
            by[2][0] as f64 / 1e6,
            cnt[2],
            by[2][1] as f64 / 1e6,
            gw as f64 / 1e6
        )
    }

    // ---------- the image's life ----------

    /// A zeroed image, made by `Box` and freed by [`Cache::img_destroy`].
    pub fn img_new() -> *mut Img {
        Box::into_raw(Box::new(unsafe { std::mem::zeroed() }))
    }

    /// `img_destroy`: the callback `after` runs. A level child frees its views and itself; else `zold`
    /// first (recursion), the views, the sparse residency, the VkImage, its memory, the snapshot, itself.
    ///
    /// # Safety
    /// `arg` is an image no one holds any more.
    pub unsafe extern "C" fn img_destroy(arg: *mut c_void) {
        if arg.is_null() {
            return;
        }
        // SAFETY: arg is the image.
        let mut im = unsafe { Box::from_raw(arg.cast::<Img>()) };
        if !im.par.is_null() {
            // SAFETY: the views are this image's chain.
            free_views(im.views.cast());
            // SAFETY: snap is libc::malloc memory.
            unsafe { libc::free(im.snap.cast()) };
            return;
        }
        if !im.zold.is_null() {
            // SAFETY: zold is an image of its own, made by img_new.
            unsafe { Self::img_destroy(im.zold.cast()) };
        }
        // SAFETY: the views are this image's chain.
        free_views(im.views.cast());
        if !im.rs.is_null() {
            sys::vks_free(im.rs);
            sys::vks_va_give(im.va);
        }
        if im.img.0 != 0 {
            sys::destroy_image(im.img.0 as usize);
        }
        sys::imem_free(std::ptr::addr_of_mut!(im.m));
        // SAFETY: snap is libc::malloc memory.
        unsafe { libc::free(im.snap.cast()) };
    }

    /// `im_unhold_locked`: a holder lets go. With no hold left, the old image of a zero-shared one goes at
    /// the next fence, since a holder may still read `im->img` unlocked.
    pub fn unhold(&mut self, im: *mut Img) {
        if im.is_null() {
            return;
        }
        // SAFETY: im is a held image.
        unsafe {
            if (*im).holds > 0 {
                (*im).holds -= 1;
            }
            if (*im).holds == 0 && !(*im).zold.is_null() {
                let z = (*im).zold;
                (*im).zold = std::ptr::null_mut();
                sys::after(sys::fence_last().wrapping_add(1), Some(Self::img_destroy), z.cast());
            }
        }
    }

    /// `unref_locked`: the whole body, in its order.
    pub fn unref(&mut self, im: *mut Img) {
        if im.is_null() {
            return;
        }
        // SAFETY: im is an image the caller holds a reference on. refs is not checked against going below
        // 0, as in the C.
        let left = unsafe {
            (*im).refs -= 1;
            (*im).refs
        };
        if left != 0 {
            return;
        }
        TGEN.fetch_add(1, Ordering::Release);
        if self.lrz_prev == im {
            self.lrz_prev = std::ptr::null_mut();
        }
        // SAFETY: im is the image being retired.
        unsafe {
            if (*im).linger != 0 {
                if let Some(i) = self.linger.iter().position(|&o| o == im) {
                    self.linger[i] = *self.linger.last().unwrap();
                    self.linger.pop();
                }
                (*im).linger = 0;
            }
        }
        self.map_del_im(im);
        self.relist_forget(im);
        // SAFETY: im is the image being retired.
        let f = unsafe { keep::retire_fence((*im).last_fence, self.recorded_fence) };
        // SAFETY: im is the image being retired.
        unsafe {
            if (*im).tf_in != 0 {
                self.tfgw.drop_owner(im as usize);
                (*im).tf_in = 0;
            }
            if !(*im).par.is_null() {
                // a level child: destroyed after its last use, then its reference on the parent let go
                let p = (*im).par;
                (*p).nkids -= 1;
                if f > (*p).last_fence {
                    (*p).last_fence = f;
                }
                sys::after(f, Some(Self::img_destroy), im.cast());
                self.unref(p);
                return;
            }
            if (*im).cpu_dirty != 0 {
                self.redo_forget(im);
            }
        }
        self.live_del(im);
        self.unprotect_edges(im);
        if let Some(i) = self.big.iter().position(|&o| o == im) {
            self.big[i] = *self.big.last().unwrap();
            self.big.pop();
        }
        // SAFETY: im is the image being retired.
        unsafe {
            self.img_bytes = self.img_bytes.wrapping_sub((*im).bytes);
            if (*im).soft != 0 {
                self.soft_n = self.soft_n.wrapping_sub(1);
                self.soft_bytes = self.soft_bytes.wrapping_sub((*im).soft_saved);
            }
        }
        self.note();
        // SAFETY: im is the image being retired.
        sys::after(f, Some(Self::img_destroy), im.cast());
    }

    /// The block-aligned interior pages of a destroyed tracked texture, when no other live tracked image
    /// covers them, go back to the system: a streaming pool allocator reusing freed texture slots must
    /// not fault and re-upload its live neighbours.
    fn unprotect_edges(&mut self, im: *mut Img) {
        // SAFETY: im is the image being retired, out of the live list already.
        unsafe {
            if (*im).track == 0 || (*im).pdead != 0 || (*im).mem.is_null() || !(*im).vpool.is_null() || (*im).L.size < 4096 {
                return;
            }
            let mut blk = sys::dirty_block_bytes();
            if blk == 0 {
                blk = sys::page_size();
            }
            let m = (*im).mem as usize;
            let a = m.wrapping_add(blk - 1) & !(blk - 1);
            let e = m.wrapping_add((*im).L.size as usize) & !(blk - 1);
            if e <= a {
                return;
            }
            for i in 0..self.live.len() {
                let o = self.live.at(i);
                // SAFETY: o is live in the list.
                let o = &*o;
                if o.track == 0 || o.gpu_owned != 0 || o.pdead != 0 || o.mem.is_null() || !o.vpool.is_null() {
                    continue;
                }
                let oa = o.mem as usize;
                if oa.wrapping_add(o.L.size as usize) > a && oa < e {
                    return;
                }
            }
            sys::unprotect_unused(a, e - a);
        }
    }

    /// `relist_waits`: im waits to be remade with v in its list.
    pub fn relist_waits(&self, im: *mut Img, v: u32) -> bool {
        if self.relist.npend() == 0 {
            return false;
        }
        // SAFETY: im is a live image.
        unsafe { self.relist.waits(im as usize, (*im).serial, v) }
    }

    /// `relist_forget_locked`: im is freed, its entries go with it.
    pub fn relist_forget(&mut self, im: *mut Img) {
        self.relist.forget(im as usize);
        RL_NPEND.store(self.relist.npend(), Ordering::Relaxed);
    }

    /// `redo_add_locked`: its guest storage holds a write the next prepare must read again. An entry is
    /// no reference.
    pub fn redo_add(&mut self, im: *mut Img) {
        // SAFETY: im is a live image, or null.
        let im = unsafe { if !im.is_null() && !(*im).par.is_null() { (*im).par } else { im } };
        if im.is_null() {
            return;
        }
        // SAFETY: im is a live image.
        unsafe {
            if (*im).gpu_owned != 0 || (*im).cpu_dirty != 0 {
                return;
            }
            (*im).cpu_dirty = 1;
        }
        self.redo.push(im);
    }

    /// `redo_forget_locked`: im is about to be freed, its entry is emptied.
    pub fn redo_forget(&mut self, im: *mut Img) {
        for e in &mut self.redo {
            if *e == im {
                *e = std::ptr::null_mut();
            }
        }
        // SAFETY: im is the image being freed.
        unsafe {
            (*im).cpu_dirty = 0;
        }
    }

    // ---------- lingering ----------

    /// `linger_drop_at`: the image goes with its last texture object.
    fn linger_drop_at(&mut self, i: usize) {
        let im = self.linger[i];
        self.linger[i] = *self.linger.last().unwrap();
        self.linger.pop();
        // SAFETY: im is a lingering image the cache holds a reference on.
        unsafe {
            (*im).linger = 0;
        }
        self.unref(im);
    }

    /// `linger_prune_locked`: one not taken over within LINGER_FRAMES frames goes.
    pub fn linger_prune(&mut self) {
        let f = sys::frame();
        let mut i = 0;
        while i < self.linger.len() {
            // SAFETY: the image is lingering.
            if f > unsafe { (*self.linger[i]).linger }.wrapping_add(LINGER_FRAMES) {
                self.linger_drop_at(i);
            } else {
                i += 1;
            }
        }
    }

    /// `linger_keep`: the texture object's reference, kept. `mem` is the texture's storage.
    pub fn linger_keep(&mut self, im: *mut Img, mem: usize, mode: u8) -> bool {
        if im.is_null() {
            return false;
        }
        // SAFETY: im is a live image.
        unsafe {
            if !keep::linger(true, mem != 0, (*im).gpu_owned != 0, (*im).refs, (*im).linger != 0, false, mode == 0, sys::frame(), (*im).last_frame) {
                return false;
            }
        }
        self.linger_prune();
        if self.linger.len() == LINGER_MAX {
            let mut o = 0;
            for i in 1..self.linger.len() {
                // SAFETY: both images are lingering.
                if unsafe { (*self.linger[i]).linger } < unsafe { (*self.linger[o]).linger } {
                    o = i;
                }
            }
            self.linger_drop_at(o);
        }
        // SAFETY: im is a live image.
        unsafe {
            (*im).linger = sys::frame().wrapping_add(1); // (+1: never 0)
        }
        self.linger.push(im);
        true
    }

    /// `linger_take`: im taken over by a texture, the lingering reference becomes that texture's.
    pub fn linger_take(&mut self, im: *mut Img) {
        if let Some(i) = self.linger.iter().position(|&o| o == im) {
            self.linger[i] = *self.linger.last().unwrap();
            self.linger.pop();
        }
        // SAFETY: im is a live image.
        unsafe {
            (*im).linger = 0;
        }
    }

    // ---------- the callers ----------

    /// `vka_tex_acquire`: a reference and a hold, stamped used.
    pub fn acquire(&mut self, serial: u64) -> *mut Img {
        let im = self.map_get(serial).unwrap_or(std::ptr::null_mut());
        if !im.is_null() {
            // SAFETY: im is a live image.
            unsafe {
                (*im).refs += 1;
                (*im).holds += 1;
                (*im).last_frame = sys::frame();
                (*im).last_fence = sys::fence_last();
            }
        }
        im
    }

    /// `vka_tex_acquire_tex` without its shape test: the pin is the live image over `mem` the caller's
    /// `same` accepts, and only when the serial has none (`vka_present_pin`).
    pub fn acquire_tex(&mut self, serial: u64, mem: usize, mut same: impl FnMut(&Img) -> bool) -> *mut Img {
        if self.map_get(serial).map_or(false, |im| !im.is_null()) {
            return std::ptr::null_mut();
        }
        if mem == 0 {
            return std::ptr::null_mut();
        }
        for o in self.live_at(mem) {
            // SAFETY: o is live in the list.
            if same(unsafe { &*o }) {
                // SAFETY: o is a live image.
                unsafe {
                    (*o).refs += 1;
                    (*o).holds += 1;
                    (*o).last_frame = sys::frame();
                    (*o).last_fence = sys::fence_last();
                }
                return o;
            }
        }
        std::ptr::null_mut()
    }

    /// `vka_tex_drop`.
    pub fn drop_im(&mut self, im: *mut Img) {
        if im.is_null() {
            return;
        }
        self.unhold(im);
        self.unref(im);
    }

    /// `vka_tex_ref`.
    pub fn add_ref(&mut self, im: *mut Img) -> *mut Img {
        if !im.is_null() {
            // SAFETY: im is a live image.
            unsafe {
                (*im).refs += 1;
                (*im).holds += 1;
                (*im).last_fence = sys::fence_last();
            }
        }
        im
    }

    /// `vka_tex_drop_pool`: every image of a finalized pool that no holder has. `cancel` stands for the
    /// three `*_cancel_locked` calls of later targets. An image that left the list leaves `i` where it
    /// is, so the next one takes its place. The images and the bytes that went: the caller logs them after
    /// it let the lock go (C 2958).
    pub fn drop_pool(&mut self, pool: usize, mut cancel: impl FnMut(&mut Cache, *mut Img)) -> (i32, u64) {
        let mut ndrop = 0i32;
        let mut bytes = 0u64;
        let mut i = 0;
        while i < self.live.len() {
            let im = self.live.at(i);
            // SAFETY: im is live in the list.
            let (over, holds, size) = unsafe { ((*im).pool as usize, (*im).holds, (*im).m.size) };
            if over == pool && holds == 0 {
                bytes = bytes.wrapping_add(size);
                ndrop += 1;
                cancel(self, im);
                self.map_del_im(im);
                // SAFETY: the count is forced: the image goes at its fence whatever holds it.
                unsafe {
                    (*im).refs = 1;
                }
                self.unref(im);
            } else {
                i += 1;
            }
        }
        // the pool's family descriptions go (C 2953)
        self.families.drop_pool(pool as u64);
        // once per finalized pool, also when every image in it is held: a memo hit skips treg_dead
        TGEN.fetch_add(1, Ordering::Release);
        (ndrop, bytes)
    }

    /// `mtl_tex_init`: which texture object a serial was initialized in, and, when `fam` is Some, the
    /// texture's description of the family's shape. The shape was asked by the caller BEFORE the lock
    /// (`ifam_shape` reads the pool), so `fam` is passed in.
    pub fn init(&mut self, serial: u64, obj: usize, fam: Option<Desc>) {
        self.own.own(serial, obj);
        match fam {
            Some(d) => self.families.add(d),
            None => self.families.del(serial),
        }
    }

    /// `mtl_tex_release`. `holds` is `tex_obj_holds`: whether the object at `obj` still names `serial`.
    /// False = a copy of its texture object, the original still holds it. `mem` is the texture's storage,
    /// for [`Cache::linger_keep`]. The caller logs a copy's Finalize (C 2949: the first four, then each
    /// power of two).
    pub fn release(&mut self, serial: u64, obj: usize, mem: usize, holds: impl Fn(usize, u64) -> bool) -> bool {
        if !self.own.release(serial, obj, holds) {
            return false;
        }
        // its family description goes (C 2952): its image keeps the allocation until it goes
        self.families.del(serial);
        let im = self.map_get(serial).unwrap_or(std::ptr::null_mut());
        if self.map_get(serial).is_some() {
            self.map_del(serial);
        }
        self.cpuw_take(serial, false);
        self.tfcpuw.remove(&serial);
        if !im.is_null() && !self.linger_keep(im, mem, unsafe { (*im).mode }) {
            self.unref(im);
        }
        true
    }

    /// `tex_obj_holds`: read through the guest's mappings, the game may have freed and unmapped it.
    pub fn tex_obj_holds(obj: usize, serial: u64) -> bool {
        let mut buf = [0u8; 128];
        sys::guest_read_mapped(buf.as_mut_ptr().cast(), obj, buf.len());
        // SAFETY: the buffer is tex_t's head: its magic at 0 and its serial at 120.
        let t = unsafe { &*(buf.as_ptr().cast::<TexObj>()) };
        t.magic == TEX_MAGIC && t.serial == serial
    }
}

impl Default for Cache {
    fn default() -> Cache {
        Cache::new()
    }
}

/// `MAGIC('T', 'E', 'X', 0)`.
const TEX_MAGIC: u32 = b'T' as u32 | (b'E' as u32) << 8 | (b'X' as u32) << 16;

/// `tex_t`'s head: its magic at 0 and its serial at 120 (nvn_texdesc 40 bytes, the bit fields and swz to
/// 48, nvn_texlayout to 88, mem, pool, off and layout[8] to 120).
#[repr(C)]
struct TexObj {
    magic: u32,
    pad: [u32; 29],
    serial: u64,
}

const _: () = {
    assert!(std::mem::offset_of!(TexObj, serial) == 120);
};

/// The view chain of a dying image.
fn free_views(mut v: *mut ViewEnt) {
    while !v.is_null() {
        // SAFETY: v is a ViewEnt made by Box::into_raw.
        unsafe {
            let e = Box::from_raw(v);
            sys::destroy_view(e.v);
            v = e.next;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RS: usize = 0x5253;
    const VA: u64 = 0x900;
    const POOL: usize = 0xB001;

    /// A fresh cache and a cleared stand-in log, on this test's own thread.
    fn fresh() -> MutexGuard<'static, Cache> {
        sys::set_frame(1);
        sys::set_fence(0);
        sys::set_zbytes(0);
        sys::set_block(4096);
        sys::take();
        let mut c = lock();
        *c = Cache::new();
        c
    }

    fn view(v: usize, next: *mut ViewEnt) -> *mut ViewEnt {
        Box::into_raw(Box::new(ViewEnt { next, v, f: 0, t: 0, asp: 0, l0: 0, nl: 0, a0: 0, na: 0, swz: [0; 4] }))
    }

    fn kinds(ev: &[sys::Event]) -> Vec<(&'static str, u64)> {
        ev.iter().map(|e| (e.what, e.a)).collect()
    }

    #[test]
    fn destroy_order_of_a_viewed_sparse_image_with_an_old_one() {
        let mut c = fresh();
        let im = Cache::img_new();
        // SAFETY: im is the image under test.
        unsafe {
            (*im).refs = 1;
            (*im).views = view(11, view(22, std::ptr::null_mut()).cast()).cast();
            (*im).rs = RS as *mut c_void;
            (*im).va = VA;
            (*im).img.0 = 7;
            (*im).zold = Cache::img_new();
        }
        c.unref(im);
        sys::run_after(u64::MAX);
        let got = kinds(&sys::take().0);
        assert_eq!(
            got,
            vec![
                ("mem", 0),   // zold: no views, no residency, no VkImage
                ("view", 11), // then the image's own views, head first
                ("view", 22),
                ("rs", RS as u64),
                ("va", VA),
                ("image", 7),
                ("mem", 0),
            ]
        );
    }

    #[test]
    fn a_level_child_goes_before_its_parent() {
        let mut c = fresh();
        let p = Cache::img_new();
        let k = Cache::img_new();
        // SAFETY: p and k are the images under test.
        unsafe {
            (*k).refs = 1;
            (*k).par = p;
            (*p).refs = 1;
            (*p).nkids = 1;
            (*k).img.0 = 11;
            (*p).img.0 = 22;
            (*k).last_fence = 5;
            (*p).last_fence = 1;
            // a level child's own views: they are all it frees
            (*k).views = view(11, std::ptr::null_mut()).cast();
        }
        c.unref(k);
        // SAFETY: k went: its reference on p went with it.
        assert_eq!(unsafe { (*p).nkids }, 0);
        assert_eq!(unsafe { (*p).last_fence }, 5);
        sys::run_after(u64::MAX);
        assert_eq!(kinds(&sys::take().0), vec![("view", 11), ("image", 22), ("mem", 0)]);
    }

    #[test]
    fn a_hold_keeps_the_old_image_until_the_last_one_goes() {
        let mut c = fresh();
        let im = Cache::img_new();
        let z = Cache::img_new();
        // SAFETY: im and z are the images under test.
        unsafe {
            (*im).holds = 2;
            (*im).zold = z;
        }
        c.unhold(im);
        assert_eq!(unsafe { (*im).holds }, 1);
        assert!(!unsafe { (*im).zold }.is_null());
        assert!(sys::pending_after().is_empty());
        c.unhold(im);
        assert_eq!(unsafe { (*im).holds }, 0);
        assert!(unsafe { (*im).zold }.is_null());
        assert_eq!(sys::pending_after().iter().map(|a| a.0).collect::<Vec<_>>(), vec![1]); // fence_last() + 1
        sys::run_after(u64::MAX);
        assert_eq!(kinds(&sys::take().0), vec![("mem", 0)]);
    }

    #[test]
    fn tracked_images_unprotect_only_what_no_live_one_covers() {
        let mut c = fresh();
        let a = Cache::img_new();
        let b = Cache::img_new();
        // SAFETY: a and b are the images under test.
        unsafe {
            for im in [a, b] {
                (*im).refs = 1;
                (*im).track = 1;
                (*im).mem = 0x1000 as *const u8;
                (*im).L.size = 0x3000;
            }
            (*b).mem = 0x2000 as *const u8;
            (*b).L.size = 0x2000;
        }
        c.live_add(a);
        c.live_add(b);
        c.unref(a); // b is still live over the same pages
        assert!(sys::take().0.is_empty());
        c.unref(b);
        sys::run_after(u64::MAX);
        let ev = sys::take().0;
        // b's own range, block aligned: [0x2000, 0x4000)
        assert_eq!(kinds(&ev), vec![("unprotect", 0x2000), ("mem", 0)]);
        assert_eq!(ev[0].b, 0x2000);
    }

    #[test]
    fn thirty_three_lingering_images_keep_thirty_two() {
        let mut c = fresh();
        let ims: Vec<*mut Img> = (0..33).map(|_| Cache::img_new()).collect();
        for &im in &ims {
            // SAFETY: im is a live GPU-written image with one reference.
            unsafe {
                (*im).refs = 1;
                (*im).gpu_owned = 1;
                (*im).mem = 0x1000 as *const u8;
            }
            assert!(c.linger_keep(im, 0x1000, 0));
        }
        assert_eq!(c.linger.len(), LINGER_MAX);
        // the first in was the one pushed out, and went with its last texture object
        assert!(!c.linger.contains(&ims[0]));
        assert!(c.linger.contains(&ims[32]));
        // SAFETY: im is a lingering image, except the first, which was dropped.
        assert_eq!(unsafe { (*ims[0]).linger }, 0);
        for &im in &ims[1..] {
            assert_eq!(unsafe { (*im).linger }, 2);
        }
    }

    #[test]
    fn a_lingering_image_taken_over_leaves_the_list() {
        let mut c = fresh();
        let im = Cache::img_new();
        // SAFETY: im is a live GPU-written image with one reference.
        unsafe {
            (*im).refs = 1;
            (*im).gpu_owned = 1;
            (*im).mem = 0x1000 as *const u8;
        }
        assert!(c.linger_keep(im, 0x1000, 0));
        assert_eq!(c.linger.len(), 1);
        c.linger_take(im);
        assert!(c.linger.is_empty());
        // SAFETY: im is the taken-over image.
        assert_eq!(unsafe { (*im).linger }, 0);
    }

    #[test]
    fn drop_pool_leaves_the_held_images() {
        let mut c = fresh();
        let pool = POOL as *const c_void;
        let mut ims = Vec::new();
        for k in 0..10 {
            let im = Cache::img_new();
            // SAFETY: im is a live image of the pool.
            unsafe {
                (*im).pool = pool;
                (*im).refs = 1;
                (*im).m.size = 1024 * (k as u64 + 1);
                (*im).img.0 = 100 + k;
            }
            c.live_add(im);
            ims.push(im);
        }
        // SAFETY: ims[3] and ims[7] are held.
        unsafe {
            (*ims[3]).holds = 1;
            (*ims[7]).holds = 1;
        }
        let (ndrop, bytes) = c.drop_pool(POOL, |_, _| {});
        assert_eq!(ndrop, 8);
        assert_eq!(bytes, 1024 * (55 - 4 - 8)); // every size but the two held
        assert_eq!(c.live.len(), 2);
        sys::run_after(u64::MAX);
        let ev = sys::take().0;
        assert_eq!(ev.iter().filter(|e| e.what == "image").count(), 8);
    }

    #[test]
    fn a_queued_image_freed_leaves_its_entry_empty() {
        let mut c = fresh();
        let im = Cache::img_new();
        // SAFETY: im is a live image.
        unsafe {
            (*im).refs = 1;
            (*im).img.0 = 9;
        }
        c.redo_add(im);
        assert_eq!(c.redo.len(), 1);
        // SAFETY: im is queued.
        assert_eq!(unsafe { (*im).cpu_dirty }, 1);
        c.unref(im);
        assert_eq!(c.redo.len(), 1);
        assert!(c.redo[0].is_null());
        // SAFETY: im is the freed image.
        assert_eq!(unsafe { (*im).cpu_dirty }, 0);
        sys::run_after(u64::MAX);
        assert_eq!(kinds(&sys::take().0), vec![("image", 9), ("mem", 0)]);
    }

    #[test]
    fn a_finalize_of_a_copy_of_a_texture_object_ends_nothing() {
        let mut c = fresh();
        let im = Cache::img_new();
        // SAFETY: im is a live GPU-written image with one reference.
        unsafe {
            (*im).refs = 1;
            (*im).gpu_owned = 1;
            (*im).mem = 0x1000 as *const u8;
        }
        c.map_put(7, im);
        c.init(7, 100, None);
        // a copy at 200: the owner at 100 still holds it
        assert!(!c.release(7, 200, 0x1000, |obj, _| obj == 100));
        assert_eq!(c.map_get(7), Some(im));
        assert!(c.own.0.contains_key(&7));
        // the owner itself: ended, and the image lingers
        assert!(c.release(7, 100, 0x1000, |_, _| true));
        assert!(c.map_get(7).is_none());
        assert!(c.own.0.is_empty());
        assert_eq!(c.linger.len(), 1);
        // SAFETY: im lingers.
        assert_eq!(unsafe { (*im).linger }, 2);
    }

    #[test]
    fn tex_obj_holds_reads_the_objects_head() {
        let mut buf = [0u8; 128];
        // SAFETY: the buffer is a tex_t.
        unsafe {
            *(buf.as_mut_ptr().cast::<u32>()) = TEX_MAGIC;
            *(buf.as_mut_ptr().add(120).cast::<u64>()) = 4242;
        }
        sys::guest_write(0x4000, &buf);
        assert!(Cache::tex_obj_holds(0x4000, 4242));
        assert!(!Cache::tex_obj_holds(0x4000, 4243));
        // another magic: not a texture object
        let mut bad = buf;
        // SAFETY: the buffer is a tex_t with another magic.
        unsafe {
            *(bad.as_mut_ptr().cast::<u32>()) = TEX_MAGIC + 1;
        }
        sys::guest_write(0x5000, &bad);
        assert!(!Cache::tex_obj_holds(0x5000, 4242));
    }

    #[test]
    fn acquire_tex_pins_only_a_serial_with_no_image() {
        let mut c = fresh();
        let im = Cache::img_new();
        // SAFETY: im is a live image over 0x1000.
        unsafe {
            (*im).mem = 0x1000 as *const u8;
            (*im).w = 64;
        }
        c.live_add(im);
        // the serial has an image: no pin
        c.map_put(1, im);
        assert!(c.acquire_tex(1, 0x1000, |_| true).is_null());
        // no image of its own: the live one over its storage is the pin
        let pin = c.acquire_tex(2, 0x1000, |o| o.w == 64);
        assert_eq!(pin, im);
        // SAFETY: im was pinned.
        assert_eq!(unsafe { (*im).holds }, 1);
        // a shape the caller refuses: no pin
        assert!(c.acquire_tex(3, 0x1000, |_| false).is_null());
        // no storage: no search
        assert!(c.acquire_tex(4, 0, |_| true).is_null());
    }

    #[test]
    fn alias_stats_counts_by_mode() {
        let mut c = fresh();
        let im = Cache::img_new();
        // SAFETY: im is a live image.
        unsafe {
            (*im).bytes = 1_000_000;
            (*im).mode = 2; // ST_TRACK
            (*im).pool_fit = 1;
        }
        c.live_add(im);
        assert_eq!(
            c.alias_stats(),
            "images not GPU-written: cleared 0 MB (0, 0 MB would fit their storage), filled once 0 MB (0, 0 MB fit), tracked 1 MB (1, 1 MB fit); GPU-written 0 MB"
        );
    }
}
