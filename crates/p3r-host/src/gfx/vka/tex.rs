//! Textures (`vka_img`, vka_tex.c): the struct, and what of vka_tex.c the ported files call.
//!
//! A `*mut Img` with a hold (from `vka_tex_acquire`) is not remade or freed. The recording thread still
//! writes its bookkeeping fields, so read the ones needed through the pointer; never make a `&Img`.

use crate::gfx::tex_layout::{TexDesc, TexLayout};
use crate::gfx::vk::*;
use std::ffi::{c_int, c_void};
use std::mem::{offset_of, size_of};

pub const VKFL_MAX: usize = 8;

impl Imem {
    /// An empty description, as the C's `memset` of it makes it.
    pub const EMPTY: Imem = Imem { dm: VkDeviceMemory::NULL, off: 0, size: 0, blk: std::ptr::null_mut(), units: 0, flags: 0 };

    /// Zero-shared memory: the C's bit field `z`, bit 0 of `flags`.
    pub fn z(&self) -> bool {
        self.flags & 1 != 0
    }

    /// A family allocation: the C's bit field `fam`, bit 1 of `flags`.
    pub fn fam(&self) -> bool {
        self.flags & 2 != 0
    }

    pub fn mark_z(&mut self) {
        self.flags |= 1;
    }

    pub fn mark_fam(&mut self) {
        self.flags |= 2;
    }
}

/// `vka_fmt`: what an NVN format is here.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Fmt {
    pub vk: VkFormat,
    pub view: VkFormat,
    pub kind: u8,
    pub srgb: u8,
    pub bpb: u8,
    pub bw: u8,
    pub bh: u8,
}

impl Fmt {
    /// `compressed`: a block-compressed format (its blocks span more than one texel).
    pub fn compressed(&self) -> bool {
        self.bw > 1 || self.bh > 1
    }
}

/// `vka_imem`: an image's memory.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Imem {
    pub dm: VkDeviceMemory,
    pub off: u64,
    pub size: u64,
    /// The address of the image's block, or null: only a name to find it again in the block list,
    /// never read through.
    pub blk: *mut c_void,
    pub units: u32,
    /// The C's bit fields: bit 0 `z` (zero-shared), bit 1 `fam` (a family allocation).
    pub flags: u32,
}

/// `vkfl` (vka_fmtlist.h): the formats an image's views may take besides its own.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FmtList {
    pub any: c_int,
    pub alt: u32,
    pub x: [u32; VKFL_MAX],
    pub nx: c_int,
}

impl FmtList {
    /// Whether the image (of format `own`) takes views in `v`.
    pub fn has(&self, own: u32, v: u32) -> bool {
        v != 0
            && (v == own || v == self.alt || self.any != 0 || self.x[..(self.nx.max(0) as usize).min(VKFL_MAX)].contains(&v))
    }

    /// The VkImageFormatListCreateInfo entries (own first, no 0 entry), at most 2 + VKFL_MAX in `out`;
    /// 0 = the image needs no list (views in its own format only).
    pub fn entries(&self, own: u32, out: &mut [u32; 2 + VKFL_MAX]) -> usize {
        if self.alt == 0 && self.nx == 0 {
            return 0;
        }
        let mut n = 0;
        out[n] = own;
        n += 1;
        if self.alt != 0 {
            out[n] = self.alt;
            n += 1;
        }
        for k in 0..(self.nx.max(0) as usize).min(VKFL_MAX) {
            out[n] = self.x[k];
            n += 1;
        }
        n
    }
}

/// `vka_img`. The C allocates it with `calloc` and frees it with `free`.
#[allow(non_snake_case)]
#[repr(C)]
pub struct Img {
    pub serial: u64,
    pub mem: *const u8,
    pub d: TexDesc,
    pub L: TexLayout,
    pub img: VkImage,
    pub m: Imem,
    pub f: Fmt,
    pub usage: VkImageUsageFlags,
    pub aspect: VkImageAspectFlags,
    pub w: u32,
    pub h: u32,
    pub depth: u32,
    pub layers: u32,
    pub levels: u32,
    pub samples: u32,
    pub bytes: u64,
    pub cflags: VkImageCreateFlags,
    pub nvf: u32,
    pub vf: [VkFormat; 2 + VKFL_MAX],
    pub refs: c_int,
    pub inited: c_int,
    pub gpu_owned: c_int,
    pub cpu_dirty: c_int,
    pub is_video: c_int,
    pub gl_ahb: u8,
    pub last_frame: u64,
    pub linger: u64,
    pub pool_frame: u64,
    pub last_fence: u64,
    pub no_storage: c_int,
    pub holds: c_int,
    pub track: c_int,
    pub wb_pending: c_int,
    pub stamp: u64,
    pub span: *const c_void,
    pub tiled_wb_levels: u32,
    pub wb_fence: u64,
    pub wbf_waiting: c_int,
    pub wt: c_int,
    pub edge_h: [u64; 2],
    pub edged: c_int,
    /// Its shared ends are not protected: their hashes say whether the CPU wrote them (`tracked::open_clean`).
    pub open: u8,
    /// How often only a neighbour's pages were written ([`edges_clean`](super::super::tex::tracked::edges_clean)).
    pub beside: u8,
    /// Open and unchanged for this many sixteenths of checks, and how often that closed it: the patience doubles.
    pub quiet: u8,
    pub closed: u8,
    pub hash: u64,
    pub gw_seen: u64,
    pub from_mem: c_int,
    pub head: u64,
    pub up_fence: u64,
    pub snap: *mut u8,
    pub vpool: *const c_void,
    pub vtrack: c_int,
    pub vgen: u64,
    pub vbind: c_int,
    pub base: u32,
    pub vmin: u32,
    pub par: *mut Img,
    pub lvk: u32,
    pub nkids: u32,
    pub rs: *mut c_void,
    pub rs_tw: u32,
    pub rs_th: u32,
    pub bfloor: u32,
    pub va: u64,
    pub bneed: u64,
    pub views: *mut c_void,
    pub fl: FmtList,
    pub mode: u8,
    pub tf: u8,
    pub tf_in: u8,
    pub tf_key: u8,
    pub tf_gpu: u64,
    pub tf_up: u64,
    pub pool_fit: u8,
    pub pool: *const c_void,
    pub pgen: u64,
    pub pfin: u64,
    pub pdead: c_int,
    pub dcap: u8,
    pub zold: *mut Img,
    pub nsamp: u32,
    pub novl: u32,
    pub ovl: [u64; 4],
    pub soft: u8,
    pub soft_saved: u64,
    pub live_ix: c_int,
    pub smap_head: u32,
    pub mnext: *mut Img,
    pub vep: u64,
    /// Its VkImage is the render scale's factor times the texture's size.
    pub rsc: u8,
    pub rs_no: u8,
    pub rs_re: u8,
    pub sweep_buffer: u8,
    pub rw_pend: u32,
    pub rb_gen: u64,
    pub rb_fence: u64,
    pub rb_pgen: u64,
    pub rb_pfence: u64,
    pub rb_frame: u64,
    pub rb_rt: u8,
    pub rb_redrawn: u8,
    pub rb_pok: u8,
    pub rb_srgb: u8,
    pub rb_holds: u16,
    pub smap_n: u32,
    /// Smaller levels of our own below the game's, not counted in `levels` (`tex/own_mips.rs`).
    pub xl: u8,
    /// They hold the content of level 0.
    pub xl_ok: u8,
}

const _: () = {
    assert!(size_of::<Fmt>() == 16);
    assert!(offset_of!(Fmt, vk) == 0);
    assert!(offset_of!(Fmt, view) == 4);
    assert!(offset_of!(Fmt, kind) == 8);
    assert!(offset_of!(Fmt, srgb) == 9);
    assert!(offset_of!(Fmt, bpb) == 10);
    assert!(offset_of!(Fmt, bw) == 11);
    assert!(offset_of!(Fmt, bh) == 12);
};
const _: () = {
    assert!(size_of::<Imem>() == 40);
    assert!(offset_of!(Imem, dm) == 0);
    assert!(offset_of!(Imem, off) == 8);
    assert!(offset_of!(Imem, size) == 16);
    assert!(offset_of!(Imem, blk) == 24);
    assert!(offset_of!(Imem, units) == 32);
    assert!(offset_of!(Imem, flags) == 36);
};
const _: () = {
    assert!(size_of::<FmtList>() == 44);
    assert!(offset_of!(FmtList, any) == 0);
    assert!(offset_of!(FmtList, alt) == 4);
    assert!(offset_of!(FmtList, x) == 8);
    assert!(offset_of!(FmtList, nx) == 40);
};
const _: () = {
    assert!(size_of::<Img>() == 792);
    assert!(offset_of!(Img, serial) == 0);
    assert!(offset_of!(Img, mem) == 8);
    assert!(offset_of!(Img, d) == 16);
    assert!(offset_of!(Img, L) == 56);
    assert!(offset_of!(Img, img) == 96);
    assert!(offset_of!(Img, m) == 104);
    assert!(offset_of!(Img, f) == 144);
    assert!(offset_of!(Img, usage) == 160);
    assert!(offset_of!(Img, aspect) == 164);
    assert!(offset_of!(Img, w) == 168);
    assert!(offset_of!(Img, h) == 172);
    assert!(offset_of!(Img, depth) == 176);
    assert!(offset_of!(Img, layers) == 180);
    assert!(offset_of!(Img, levels) == 184);
    assert!(offset_of!(Img, samples) == 188);
    assert!(offset_of!(Img, bytes) == 192);
    assert!(offset_of!(Img, cflags) == 200);
    assert!(offset_of!(Img, nvf) == 204);
    assert!(offset_of!(Img, vf) == 208);
    assert!(offset_of!(Img, refs) == 248);
    assert!(offset_of!(Img, inited) == 252);
    assert!(offset_of!(Img, gpu_owned) == 256);
    assert!(offset_of!(Img, cpu_dirty) == 260);
    assert!(offset_of!(Img, is_video) == 264);
    assert!(offset_of!(Img, gl_ahb) == 268);
    assert!(offset_of!(Img, last_frame) == 272);
    assert!(offset_of!(Img, linger) == 280);
    assert!(offset_of!(Img, pool_frame) == 288);
    assert!(offset_of!(Img, last_fence) == 296);
    assert!(offset_of!(Img, no_storage) == 304);
    assert!(offset_of!(Img, holds) == 308);
    assert!(offset_of!(Img, track) == 312);
    assert!(offset_of!(Img, wb_pending) == 316);
    assert!(offset_of!(Img, stamp) == 320);
    assert!(offset_of!(Img, span) == 328);
    assert!(offset_of!(Img, tiled_wb_levels) == 336);
    assert!(offset_of!(Img, wb_fence) == 344);
    assert!(offset_of!(Img, wbf_waiting) == 352);
    assert!(offset_of!(Img, wt) == 356);
    assert!(offset_of!(Img, edge_h) == 360);
    assert!(offset_of!(Img, edged) == 376);
    assert!(offset_of!(Img, hash) == 384);
    assert!(offset_of!(Img, gw_seen) == 392);
    assert!(offset_of!(Img, from_mem) == 400);
    assert!(offset_of!(Img, head) == 408);
    assert!(offset_of!(Img, up_fence) == 416);
    assert!(offset_of!(Img, snap) == 424);
    assert!(offset_of!(Img, vpool) == 432);
    assert!(offset_of!(Img, vtrack) == 440);
    assert!(offset_of!(Img, vgen) == 448);
    assert!(offset_of!(Img, vbind) == 456);
    assert!(offset_of!(Img, base) == 460);
    assert!(offset_of!(Img, vmin) == 464);
    assert!(offset_of!(Img, par) == 472);
    assert!(offset_of!(Img, lvk) == 480);
    assert!(offset_of!(Img, nkids) == 484);
    assert!(offset_of!(Img, rs) == 488);
    assert!(offset_of!(Img, rs_tw) == 496);
    assert!(offset_of!(Img, rs_th) == 500);
    assert!(offset_of!(Img, bfloor) == 504);
    assert!(offset_of!(Img, va) == 512);
    assert!(offset_of!(Img, bneed) == 520);
    assert!(offset_of!(Img, views) == 528);
    assert!(offset_of!(Img, fl) == 536);
    assert!(offset_of!(Img, mode) == 580);
    assert!(offset_of!(Img, tf) == 581);
    assert!(offset_of!(Img, tf_in) == 582);
    assert!(offset_of!(Img, tf_key) == 583);
    assert!(offset_of!(Img, tf_gpu) == 584);
    assert!(offset_of!(Img, tf_up) == 592);
    assert!(offset_of!(Img, pool_fit) == 600);
    assert!(offset_of!(Img, pool) == 608);
    assert!(offset_of!(Img, pgen) == 616);
    assert!(offset_of!(Img, pfin) == 624);
    assert!(offset_of!(Img, pdead) == 632);
    assert!(offset_of!(Img, dcap) == 636);
    assert!(offset_of!(Img, zold) == 640);
    assert!(offset_of!(Img, nsamp) == 648);
    assert!(offset_of!(Img, novl) == 652);
    assert!(offset_of!(Img, ovl) == 656);
    assert!(offset_of!(Img, soft) == 688);
    assert!(offset_of!(Img, soft_saved) == 696);
    assert!(offset_of!(Img, live_ix) == 704);
    assert!(offset_of!(Img, smap_head) == 708);
    assert!(offset_of!(Img, mnext) == 712);
    assert!(offset_of!(Img, vep) == 720);
    assert!(offset_of!(Img, rsc) == 728);
    assert!(offset_of!(Img, rs_no) == 729);
    assert!(offset_of!(Img, rs_re) == 730);
    assert!(offset_of!(Img, sweep_buffer) == 731);
    assert!(offset_of!(Img, rw_pend) == 732);
    assert!(offset_of!(Img, rb_gen) == 736);
    assert!(offset_of!(Img, rb_fence) == 744);
    assert!(offset_of!(Img, rb_pgen) == 752);
    assert!(offset_of!(Img, rb_pfence) == 760);
    assert!(offset_of!(Img, rb_frame) == 768);
    assert!(offset_of!(Img, rb_rt) == 776);
    assert!(offset_of!(Img, rb_redrawn) == 777);
    assert!(offset_of!(Img, rb_pok) == 778);
    assert!(offset_of!(Img, rb_srgb) == 779);
    assert!(offset_of!(Img, rb_holds) == 780);
    assert!(offset_of!(Img, smap_n) == 784);
};

unsafe extern "C" {
    pub fn vka_tex_acquire(serial: u64) -> *mut Img; // vka_tex.c: a reference that keeps the image
    pub fn vka_tex_drop(im: *mut Img); // vka_tex.c
    pub fn vka_fmt_of(nvn_format: c_int, f: *mut Fmt) -> c_int; // vka_tex.c: 0 = no Vulkan format
    pub fn vka_img_barrier(cb: VkCommandBuffer, img: VkImage, aspect: VkImageAspectFlags, from: VkImageLayout, to: VkImageLayout); // vka_tex.c
    pub fn vka_view(
        im: *mut Img, fmt: VkFormat, ty: VkImageViewType, aspect: VkImageAspectFlags, level: u32, nlevels: u32, layer: u32, nlayers: u32, swz: *const VkComponentMapping,
    ) -> VkImageView; // vka_tex.c
    pub fn vka_tex_get(t: *const c_void, cb: VkCommandBuffer) -> *mut Img; // vka_tex.c: `const tex_t *`, its address is all a caller keeps
}
