//! The command records (`legacy/dm/gfx/nvn/nvn_obj.h`): the header, every `p_*` payload and the walk over
//! a record stream.
//!
//! A record is `{op, size}` followed by its payload, `size` counting the header and rounded up to 8. The
//! stream is not one list: an `OP_JUMP` links a segment to the next one, an `OP_CALL` runs another list and
//! comes back, and an `OP_END` ends it. [`Walk`] follows those links as `exec` in `vka_exec.c` does and
//! yields every record it finds; it runs nothing.

use super::obj::{Prog, Sync, Tex, View};
use std::ffi::c_int;
use std::mem::{offset_of, size_of};
use std::ptr;

/// `op_hdr`.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct OpHdr {
    pub op: u32,
    pub size: u32,
}

/// The `OP_*` numbers, in the C's declaration order.
pub mod op {
    pub const END: u32 = 0;
    pub const JUMP: u32 = 1;
    pub const BEGIN: u32 = 2;
    pub const CALL: u32 = 3;
    pub const SIGNAL_EVENT: u32 = 4;
    pub const REPORT_COUNTER: u32 = 5;
    pub const COPY_B2B: u32 = 6;
    pub const UPDATE_UB: u32 = 7;
    pub const SET_RT: u32 = 8;
    pub const CLEAR_COLOR: u32 = 9;
    pub const CLEAR_DS: u32 = 10;
    pub const VIEWPORTS: u32 = 11;
    pub const SCISSOR: u32 = 12;
    pub const DEPTH_RANGE: u32 = 13;
    pub const BIND_PROGRAM: u32 = 14;
    pub const BIND_STATE: u32 = 15;
    pub const BIND_VATTR: u32 = 16;
    pub const BIND_VSTREAM: u32 = 17;
    pub const BIND_VBUF: u32 = 18;
    pub const BIND_UBO: u32 = 19;
    pub const BIND_SSBO: u32 = 20;
    pub const BIND_TEX: u32 = 21;
    pub const BIND_SAMP: u32 = 22;
    pub const STENCIL: u32 = 23;
    pub const POLY_OFFSET: u32 = 24;
    pub const DRAW: u32 = 25;
    pub const DRAW_IDX: u32 = 26;
    pub const DISPATCH: u32 = 27;
    pub const BARRIER: u32 = 28;
    pub const SET_TEX_POOL: u32 = 29;
    pub const SET_SAMP_POOL: u32 = 30;
    pub const COPY_B2T: u32 = 31;
    pub const COPY_STRIDE: u32 = 32;
    pub const BLEND_COLOR: u32 = 33;
    pub const COPY_T2B: u32 = 34;
    pub const BIND_IMG: u32 = 35;
    pub const COPY_T2T: u32 = 36;
    pub const RESET_COUNTER: u32 = 37;
    pub const CLEAR_TEX: u32 = 38;
    pub const CLEAR_BUF: u32 = 39;
    pub const DEPTH_CLAMP: u32 = 40;
    pub const RENDER_COND: u32 = 41;
    pub const FENCE_SYNC: u32 = 42;
    pub const TF_BIND: u32 = 43;
    pub const TF_STATE: u32 = 44;
    pub const RAST_DISCARD: u32 = 45;
    pub const VP_SWIZZLE: u32 = 46;
    pub const BIND_TEX1: u32 = 47;
    pub const PRIM_RESTART: u32 = 48;
    pub const BIND_UBO_SMALL: u32 = 49;
    pub const BIND_VBUF1: u32 = 50;
    pub const DRAW_TEX: u32 = 51;
    pub const ALPHA_REF: u32 = 52;
    pub const PUSH_CONST: u32 = 53;
    pub const WAIT_EVENT: u32 = 54;
    pub const WAIT_SYNC: u32 = 55;
    pub const DLSS: u32 = 56;
    pub const PATCH_SIZE: u32 = 57;
    pub const COUNT: u32 = 58;
}

/// `BIND_TEX1_NOBASE`: `p_bind_tex1.stage` carries it when the record ends after the handle.
pub const BIND_TEX1_NOBASE: i32 = 0x100;
/// `NVN_PRIM_MESH`: `p_draw.prim` of an NVN2 DrawMeshTasks, outside NVN's primitives.
pub const NVN_PRIM_MESH: i32 = 0x100;
/// `DM_COPY_RESOLVE`: a Downsample recorded as a texture copy.
pub const DM_COPY_RESOLVE: i32 = 0x4000_0000;
/// `NVN_SEPTEX_SLOT0`: the first slot of the separate texture binds.
pub const SEPTEX_SLOT0: i32 = 128;

/// The DLSS texture kinds (`p_dlss.tex`).
pub mod dlss_tex {
    pub const COLOR: usize = 0;
    pub const DEPTH: usize = 1;
    pub const MOTION: usize = 2;
    pub const OUTPUT: usize = 3;
    pub const BIAS: usize = 4;
    pub const EXPOSURE: usize = 5;
    pub const N: usize = 6;
}

/// `NVNcopyRegion` (nvn.h).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct CopyRegion {
    pub xoffset: c_int,
    pub yoffset: c_int,
    pub zoffset: c_int,
    pub width: c_int,
    pub height: c_int,
    pub depth: c_int,
}

/// `NVNbufferRange` (nvn.h).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BufRange {
    pub address: u64,
    pub size: u64,
}

/// `NVNdrawTextureRegion` (nvn.h).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DrawTexRegion {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

// ---------- The payloads ----------

/// `p_set_rt`. The textures are snapshots taken at record time, after the record.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SetRt {
    pub n: c_int,
    pub color: [*const Tex; 8],
    pub cview: [View; 8],
    pub has_cview: [u8; 8],
    pub depth: *const Tex,
    pub dview: View,
    pub has_dview: u8,
}

/// `p_clear_color`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ClearColor {
    pub index: c_int,
    pub mask: c_int,
    pub rgba: [f32; 4],
}

/// `p_draw_tex`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DrawTex {
    pub h: u64,
    pub d: DrawTexRegion,
    pub s: DrawTexRegion,
}

/// `p_render_cond`. Mode 0 / 1: render if the counters at `addr` and `addr + 16` are equal / not equal;
/// 2 / 3: SetRenderEnable(true / false).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct RenderCond {
    pub mode: c_int,
    pub pad: c_int,
    pub addr: u64,
}

/// `p_wait_event`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WaitEvent {
    pub val: *mut u32,
    pub mode: u32,
    pub value: u32,
}

/// `p_wait_sync`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WaitSync {
    pub sync: *const Sync,
}

/// `p_clear_ds`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ClearDs {
    pub depth: f32,
    pub depth_mask: c_int,
    pub stencil: c_int,
    pub stencil_mask: c_int,
}

/// `p_viewports`: x, y, w, h, near, far (near and far are overridden by DEPTH_RANGE).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Viewports {
    pub first: c_int,
    pub n: c_int,
    pub v: [[f32; 6]; 16],
}

/// `p_scissor`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Scissor {
    pub x: c_int,
    pub y: c_int,
    pub w: c_int,
    pub h: c_int,
}

/// `p_depth_range`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DepthRange {
    pub n: f32,
    pub f: f32,
}

/// `p_prim_restart`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PrimRestart {
    pub on: u32,
    pub index: u32,
}

/// `p_patch_size`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PatchSize {
    pub size: c_int,
}

/// `p_depth_clamp`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DepthClamp {
    pub on: c_int,
}

/// `p_vp_swizzle`: per viewport the source of clip x, y, z, w, XOR the identity (0, 2, 4, 6).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct VpSwizzle {
    pub first: c_int,
    pub n: c_int,
    pub sw: [[u8; 4]; 16],
}

/// `p_bind_program`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct BindProgram {
    pub prog: *const Prog,
    pub stages: c_int,
}

/// `p_bind_state`. Recorded with the state object's own bytes only: 16 bytes with the header for color,
/// channel mask and polygon state, 24 for blend, multisample and depth-stencil.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct BindState {
    pub kind: c_int,
    pub bytes: [u8; 0x18],
}

/// `p_bind_vattr`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct BindVattr {
    pub first: c_int,
    pub n: c_int,
    pub st: [u32; 16],
}

/// `p_bind_vstream`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct BindVstream {
    pub first: c_int,
    pub n: c_int,
    pub st: [super::obj::VsSt; 16],
}

/// `p_bind_vbuf`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BindVbuf {
    pub first: c_int,
    pub n: c_int,
    pub r: [BufRange; 16],
}

/// `p_bind_vbuf1`: a single bounded binding, 24 bytes with its header.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BindVbuf1 {
    pub index: u32,
    pub size: u32,
    pub addr: u64,
}

/// `p_bind_buf`: a UBO or SSBO.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BindBuf {
    pub stage: c_int,
    pub index: c_int,
    pub addr: u64,
    pub size: u64,
}

/// `p_bind_ubo_small`: 24 bytes with its header instead of 32.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BindUboSmall {
    pub stage: u16,
    pub index: u16,
    pub size: u32,
    pub addr: u64,
}

/// `p_bind_handles`: separate texture / sampler / image handles.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BindHandles {
    pub stage: c_int,
    pub first: c_int,
    pub n: c_int,
    pub defer: c_int,
    pub src: u64,
    pub h: [u64; 32],
}

/// `p_bind_tex1`: one combined handle, laid out as the hardware's command so an engine that patches its
/// recorded commands in place finds the handle 16 bytes into the record.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BindTex1 {
    pub stage: c_int,
    pub slot: c_int,
    pub h: u64,
    pub tbase: c_int,
    pub sbase: c_int,
}

/// `p_stencil`. `which`: 0 value mask, 1 write mask, 2 reference value.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Stencil {
    pub face: c_int,
    pub value_mask: c_int,
    pub mask: c_int,
    pub ref_: c_int,
    pub which: c_int,
}

/// `p_poly_offset`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PolyOffset {
    pub factor: f32,
    pub units: f32,
    pub clamp: f32,
}

/// `p_draw`. `instances` 0 counts as 1; `ind` != 0: DrawArraysIndirect; `mdi_cnt` != 0: an indirect-count
/// multi-draw of `mdi_n` draws `mdi_stride` bytes apart.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Draw {
    pub prim: c_int,
    pub first: c_int,
    pub count: c_int,
    pub instances: c_int,
    pub base_instance: c_int,
    pub ind: u64,
    pub mdi_cnt: u64,
    pub mdi_i: c_int,
    pub mdi_n: u16,
    pub mdi_stride: u16,
}

/// `p_draw_idx`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DrawIdx {
    pub prim: c_int,
    pub itype: c_int,
    pub count: c_int,
    pub base_vertex: c_int,
    pub base_instance: c_int,
    pub instances: c_int,
    pub ibuf: u64,
    pub ind: u64,
    pub mdi_cnt: u64,
    pub mdi_i: c_int,
    pub mdi_n: u16,
    pub mdi_stride: u16,
}

/// `p_dispatch`. `caller`: the game call site's return address; `ind` != 0: DispatchComputeIndirect.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Dispatch {
    pub x: c_int,
    pub y: c_int,
    pub z: c_int,
    pub caller: u64,
    pub ind: u64,
}

/// `p_set_pool`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SetPool {
    pub pool: *const super::obj::DPool,
}

/// `p_copy_b2t`. Also OP_COPY_T2B, where `src` stores the destination buffer address.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CopyB2T {
    pub src: u64,
    pub tex: *const Tex,
    pub view: View,
    pub has_view: u8,
    pub r: CopyRegion,
    pub flags: c_int,
}

/// `p_copy_t2t`. Reused for T2B: `src` stores the destination buffer address.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CopyT2T {
    pub src: *const Tex,
    pub dst: *const Tex,
    pub sv: View,
    pub dv: View,
    pub has_sv: u8,
    pub has_dv: u8,
    pub sr: CopyRegion,
    pub dr: CopyRegion,
    pub flags: c_int,
}

/// `p_dlss_t2t`: FSR 3.1's inputs for one DLSS evaluation.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DlssT2T {
    pub c: CopyT2T,
    pub depth: *const Tex,
    pub motion: *const Tex,
    pub jitter: [f32; 2],
    pub mv: [f32; 2],
    pub reset: u32,
}

/// `p_clear_tex`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ClearTex {
    pub tex: *const Tex,
    pub view: View,
    pub has_view: u8,
    pub is_uint: u8,
    pub r: CopyRegion,
    pub mask: c_int,
    pub c: ClearColorUnion,
}

/// `p_clear_tex.c`: the clear value, as floats or as the bits of integers.
#[repr(C)]
pub union ClearColorUnion {
    pub f: [f32; 4],
    pub u: [u32; 4],
}

impl Clone for ClearColorUnion {
    fn clone(&self) -> Self {
        // SAFETY: a union of two arrays of four floats / integers is valid as the bits it holds.
        unsafe { Self { u: self.u } }
    }
}
impl Copy for ClearColorUnion {}
impl Default for ClearColorUnion {
    fn default() -> Self {
        // SAFETY: zero bytes are a valid value of both alternatives.
        unsafe { std::mem::zeroed::<Self>() }
    }
}

/// `p_copy_stride`. `image`: SetCopyImageStride instead of SetCopyRowStride.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct CopyStride {
    pub stride: i64,
    pub image: c_int,
}

/// `p_dlss`: NVN2's DLSS evaluation.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Dlss {
    pub tex: [*const Tex; dlss_tex::N],
    pub net: u64,
    pub iw: c_int,
    pub ih: c_int,
    pub ow: c_int,
    pub oh: c_int,
    pub base: [[c_int; 2]; dlss_tex::N],
    pub mv: [f32; 2],
    pub jitter: [f32; 2],
    pub pre_exposure: f32,
    pub flags: u32,
    pub reset: u32,
}

/// `p_clear_buf`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ClearBuf {
    pub addr: u64,
    pub size: u64,
    pub value: u32,
    pub _pad: u32,
}

/// `p_blend_color`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BlendColor {
    pub rgba: [f32; 4],
}

/// `p_alpha_ref`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct AlphaRef {
    pub ref_: f32,
}

/// `p_push_const`: NVN2 push constants. The bytes at `offset` in the graphics or compute block.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PushConst {
    pub compute: u16,
    pub offset: u16,
    pub size: u32,
    pub data: [u8; 0],
}

/// `p_tf_bind`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct TfBind {
    pub index: c_int,
    pub pad: c_int,
    pub addr: u64,
    pub size: u64,
}

/// `p_tf_state`. `what`: 0 begin, 1 end, 2 pause, 3 resume.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct TfState {
    pub what: c_int,
    pub pad: c_int,
    pub ctl: u64,
}

/// `p_rast_discard`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct RastDiscard {
    pub on: c_int,
}

const _: () = {
    assert!(size_of::<OpHdr>() == 8);
    assert!(size_of::<SetRt>() == 240 && offset_of!(SetRt, color) == 8 && offset_of!(SetRt, cview) == 72);
    assert!(offset_of!(SetRt, has_cview) == 200 && offset_of!(SetRt, depth) == 208 && offset_of!(SetRt, dview) == 216 && offset_of!(SetRt, has_dview) == 232);
    assert!(size_of::<ClearColor>() == 24 && offset_of!(ClearColor, rgba) == 8);
    assert!(size_of::<DrawTex>() == 40 && offset_of!(DrawTex, d) == 8 && offset_of!(DrawTex, s) == 24);
    assert!(size_of::<RenderCond>() == 16 && offset_of!(RenderCond, addr) == 8);
    assert!(size_of::<WaitEvent>() == 16 && offset_of!(WaitEvent, mode) == 8 && offset_of!(WaitEvent, value) == 12);
    assert!(size_of::<WaitSync>() == 8);
    assert!(size_of::<ClearDs>() == 16 && offset_of!(ClearDs, depth_mask) == 4);
    assert!(size_of::<Viewports>() == 392 && offset_of!(Viewports, v) == 8);
    assert!(size_of::<Scissor>() == 16 && size_of::<DepthRange>() == 8 && size_of::<PrimRestart>() == 8);
    assert!(size_of::<PatchSize>() == 4 && size_of::<DepthClamp>() == 4);
    assert!(size_of::<VpSwizzle>() == 72 && offset_of!(VpSwizzle, sw) == 8);
    assert!(size_of::<BindProgram>() == 16 && offset_of!(BindProgram, stages) == 8);
    assert!(size_of::<BindState>() == 28 && offset_of!(BindState, bytes) == 4);
    assert!(size_of::<BindVattr>() == 72 && offset_of!(BindVattr, st) == 8);
    assert!(size_of::<BindVstream>() == 136 && offset_of!(BindVstream, st) == 8);
    assert!(size_of::<BindVbuf>() == 264 && offset_of!(BindVbuf, r) == 8);
    assert!(size_of::<BindVbuf1>() == 16 && offset_of!(BindVbuf1, addr) == 8);
    assert!(size_of::<BindBuf>() == 24 && offset_of!(BindBuf, addr) == 8 && offset_of!(BindBuf, size) == 16);
    assert!(size_of::<BindUboSmall>() == 16 && offset_of!(BindUboSmall, size) == 4 && offset_of!(BindUboSmall, addr) == 8);
    assert!(size_of::<BindHandles>() == 280 && offset_of!(BindHandles, src) == 16 && offset_of!(BindHandles, h) == 24);
    assert!(size_of::<BindTex1>() == 24 && offset_of!(BindTex1, h) == 8 && offset_of!(BindTex1, tbase) == 16 && offset_of!(BindTex1, sbase) == 20);
    assert!(size_of::<Stencil>() == 20 && offset_of!(Stencil, which) == 16);
    assert!(size_of::<PolyOffset>() == 12);
    assert!(size_of::<Draw>() == 48 && offset_of!(Draw, ind) == 24 && offset_of!(Draw, mdi_cnt) == 32 && offset_of!(Draw, mdi_i) == 40);
    assert!(offset_of!(Draw, mdi_n) == 44 && offset_of!(Draw, mdi_stride) == 46);
    assert!(size_of::<DrawIdx>() == 56 && offset_of!(DrawIdx, ibuf) == 24 && offset_of!(DrawIdx, ind) == 32 && offset_of!(DrawIdx, mdi_cnt) == 40);
    assert!(offset_of!(DrawIdx, mdi_i) == 48 && offset_of!(DrawIdx, mdi_n) == 52 && offset_of!(DrawIdx, mdi_stride) == 54);
    assert!(size_of::<Dispatch>() == 32 && offset_of!(Dispatch, caller) == 16 && offset_of!(Dispatch, ind) == 24);
    assert!(size_of::<SetPool>() == 8);
    assert!(size_of::<CopyB2T>() == 64 && offset_of!(CopyB2T, tex) == 8 && offset_of!(CopyB2T, view) == 16 && offset_of!(CopyB2T, has_view) == 32);
    assert!(offset_of!(CopyB2T, r) == 36 && offset_of!(CopyB2T, flags) == 60);
    assert!(size_of::<CopyT2T>() == 104 && offset_of!(CopyT2T, src) == 0 && offset_of!(CopyT2T, dst) == 8 && offset_of!(CopyT2T, sv) == 16);
    assert!(offset_of!(CopyT2T, dv) == 32 && offset_of!(CopyT2T, has_sv) == 48 && offset_of!(CopyT2T, has_dv) == 49);
    assert!(offset_of!(CopyT2T, sr) == 52 && offset_of!(CopyT2T, dr) == 76 && offset_of!(CopyT2T, flags) == 100);
    assert!(size_of::<DlssT2T>() == 144 && offset_of!(DlssT2T, depth) == 104 && offset_of!(DlssT2T, motion) == 112);
    assert!(offset_of!(DlssT2T, jitter) == 120 && offset_of!(DlssT2T, mv) == 128 && offset_of!(DlssT2T, reset) == 136);
    assert!(size_of::<ClearTex>() == 72);
    assert!(offset_of!(ClearTex, view) == 8 && offset_of!(ClearTex, has_view) == 24 && offset_of!(ClearTex, is_uint) == 25);
    assert!(offset_of!(ClearTex, r) == 28 && offset_of!(ClearTex, mask) == 52 && offset_of!(ClearTex, c) == 56);
    assert!(size_of::<CopyStride>() == 16 && offset_of!(CopyStride, image) == 8);
    assert!(size_of::<Dlss>() == 152 && offset_of!(Dlss, tex) == 0 && offset_of!(Dlss, net) == 48 && offset_of!(Dlss, iw) == 56);
    assert!(offset_of!(Dlss, oh) == 68 && offset_of!(Dlss, base) == 72 && offset_of!(Dlss, mv) == 120 && offset_of!(Dlss, jitter) == 128);
    assert!(offset_of!(Dlss, pre_exposure) == 136 && offset_of!(Dlss, flags) == 140 && offset_of!(Dlss, reset) == 144);
    assert!(size_of::<ClearBuf>() == 24 && offset_of!(ClearBuf, value) == 16);
    assert!(size_of::<BlendColor>() == 16 && size_of::<AlphaRef>() == 4);
    assert!(size_of::<PushConst>() == 8 && offset_of!(PushConst, size) == 4);
    assert!(size_of::<TfBind>() == 24 && offset_of!(TfBind, addr) == 8 && offset_of!(TfBind, size) == 16);
    assert!(size_of::<TfState>() == 16 && offset_of!(TfState, ctl) == 8);
    assert!(size_of::<RastDiscard>() == 4);
    assert!(size_of::<CopyRegion>() == 24 && offset_of!(CopyRegion, width) == 12);
    assert!(size_of::<BufRange>() == 16 && size_of::<DrawTexRegion>() == 16);
};

/// `vbuf_rec` (nvn_obj.h): a bounded vertex-buffer bind read as the full record.
pub fn vbuf_rec<'a>(op: u32, a: *const u8, t: &'a mut BindVbuf) -> &'a BindVbuf {
    if op != op::BIND_VBUF1 {
        // SAFETY: the caller passes the record's payload, which is a p_bind_vbuf when op is not BIND_VBUF1.
        return unsafe { &*a.cast::<BindVbuf>() };
    }
    // SAFETY: the payload is a p_bind_vbuf1, which fits in the p_bind_vbuf the caller gave.
    let b = unsafe { &*a.cast::<BindVbuf1>() };
    t.first = b.index as c_int;
    t.n = 1;
    t.r[0] = BufRange { address: b.addr, size: u64::from(b.size) };
    t
}

/// `bind_buf_rec` (nvn_obj.h): a small uniform bind read as the full record.
pub fn bind_buf_rec<'a>(op: u32, a: *const u8, t: &'a mut BindBuf) -> &'a BindBuf {
    if op != op::BIND_UBO_SMALL {
        // SAFETY: as vbuf_rec.
        return unsafe { &*a.cast::<BindBuf>() };
    }
    // SAFETY: as vbuf_rec.
    let b = unsafe { &*a.cast::<BindUboSmall>() };
    *t = BindBuf { stage: b.stage as c_int, index: b.index as c_int, addr: b.addr, size: u64::from(b.size) };
    t
}

/// `bind_rec` (nvn_obj.h): one combined texture bind read as a handle record. The bases are added to a
/// field that is not zero; with BIND_TEX1_NOBASE both are zero.
pub fn bind_rec<'a>(op: u32, a: *const u8, t: &'a mut BindHandles) -> &'a BindHandles {
    if op != op::BIND_TEX1 {
        // SAFETY: as vbuf_rec.
        return unsafe { &*a.cast::<BindHandles>() };
    }
    // SAFETY: as vbuf_rec.
    let b = unsafe { &*a.cast::<BindTex1>() };
    let tid = b.h & 0xffff_f;
    let sid = (b.h as u32) as u64 >> 20;
    let nobase = b.stage & BIND_TEX1_NOBASE != 0;
    let tb = if nobase { 0 } else { b.tbase as u64 };
    let sb = if nobase { 0 } else { b.sbase as u64 };
    *t = BindHandles {
        stage: b.stage & !BIND_TEX1_NOBASE,
        first: b.slot,
        n: 1,
        defer: 0,
        src: 0,
        h: {
            let mut h = [0u64; 32];
            // a part that is 0 stays 0: the base is not added to it
            h[0] = (if tid != 0 { tid.wrapping_add(tb) } else { 0 }) | (if sid != 0 { sid.wrapping_add(sb) << 20 } else { 0 });
            h
        },
    };
    t
}

/// `draw_rec` (nvn_obj.h): a draw record that stops before `ind` unless it is indirect or a multi-draw.
pub fn draw_rec<'a>(a: *const u8, size: u32, t: &'a mut Draw) -> &'a Draw {
    if size.wrapping_sub(8) >= size_of::<Draw>() as u32 {
        // SAFETY: the record holds a whole p_draw.
        return unsafe { &*a.cast::<Draw>() };
    }
    // SAFETY: t is zeroed below and the record holds at least the fields before ind.
    unsafe {
        let d = (t as *mut Draw).cast::<u8>();
        ptr::write_bytes(d, 0, size_of::<Draw>());
        ptr::copy_nonoverlapping(a, d, size.wrapping_sub(8) as usize);
    }
    t
}

/// `draw_idx_rec` (nvn_obj.h): as [`draw_rec`], for an indexed draw.
pub fn draw_idx_rec<'a>(a: *const u8, size: u32, t: &'a mut DrawIdx) -> &'a DrawIdx {
    if size.wrapping_sub(8) >= size_of::<DrawIdx>() as u32 {
        // SAFETY: the record holds a whole p_draw_idx.
        return unsafe { &*a.cast::<DrawIdx>() };
    }
    // SAFETY: as draw_rec.
    unsafe {
        let d = (t as *mut DrawIdx).cast::<u8>();
        ptr::write_bytes(d, 0, size_of::<DrawIdx>());
        ptr::copy_nonoverlapping(a, d, size.wrapping_sub(8) as usize);
    }
    t
}

/// One record of a stream: its header, the bytes of its payload and where the next record of its list is.
#[derive(Clone, Copy)]
pub struct Rec {
    /// Where the header lies.
    pub at: *const u8,
    pub hdr: OpHdr,
    /// The payload, right after the header.
    pub payload: *const u8,
    /// The next record of the list this one is in.
    pub next: *const u8,
}

/// `exec`'s walk over a record stream (`vka_exec.c`): the header, the size, and the chained (JUMP) and
/// called (CALL) blocks. It yields every record it finds and runs nothing.
///
/// An `OP_END` ends the list it is in and the walk goes on at the return point of the call that led there.
/// A record of a size below 8 ends the walk, as `exec` does with its "the list is cut here" line. A call
/// nested deeper than 16 is not entered, as `exec` does with its own line.
pub struct Walk {
    p: *const u8,
    /// The return points of the calls being walked, innermost last (`exec`'s `g_xret`).
    ret: [*const u8; 16],
    nret: usize,
    done: bool,
}

impl Walk {
    /// `p`: the first record of the stream.
    pub fn new(p: *const u8) -> Walk {
        Walk { p, ret: [ptr::null(); 16], nret: 0, done: false }
    }
}

impl Iterator for Walk {
    type Item = Rec;
    fn next(&mut self) -> Option<Rec> {
        if self.done {
            return None;
        }
        // SAFETY: the stream the walk was given holds a header at every record it reaches; a size below 8
        // ends it before the next one is read.
        let hdr = unsafe { (self.p as *const OpHdr).read_unaligned() };
        let size = hdr.size as usize;
        let at = self.p;
        let next = at.wrapping_add(size);
        let r = Rec { at, hdr, payload: at.wrapping_add(8), next };
        if size < 8 {
            self.done = true; // the list is cut here
            return Some(r);
        }
        match hdr.op {
            op::END => {
                if self.nret == 0 {
                    self.done = true;
                } else {
                    self.nret -= 1;
                    self.p = self.ret[self.nret];
                }
            }
            op::JUMP => {
                // SAFETY: a JUMP is 16 bytes, so the target lies after the header.
                self.p = unsafe { (at.add(8) as *const *const u8).read_unaligned() };
            }
            op::CALL => {
                if self.nret < self.ret.len() {
                    self.ret[self.nret] = next;
                    self.nret += 1;
                    // SAFETY: a CALL is 16 bytes, so the target lies after the header.
                    self.p = unsafe { (at.add(8) as *const *const u8).read_unaligned() };
                } else {
                    self.p = next; // nested deeper than 16: not entered
                }
            }
            _ => self.p = next,
        }
        Some(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hdr(op: u32, size: u32) -> [u8; 8] {
        let mut b = [0u8; 8];
        b[0..4].copy_from_slice(&op.to_le_bytes());
        b[4..8].copy_from_slice(&size.to_le_bytes());
        b
    }

    /// A stream of one record per call, with a payload of `n` zero bytes after the header.
    fn stream(recs: &[(u32, u32)]) -> Vec<u8> {
        let mut v = Vec::new();
        for &(op, size) in recs {
            v.extend_from_slice(&hdr(op, size));
            v.resize(v.len() + size as usize - 8, 0);
        }
        v
    }

    /// The address of a record of a stream: a JUMP or a CALL names its target as an address, as `exec` reads
    /// it with `memcpy(&p, a, 8)` and `memcpy(&t, a, 8)`.
    fn addr(v: &[u8], off: usize) -> u64 {
        (v.as_ptr() as usize + off) as u64
    }

    /// A record buffer. A record of a stream lies at an 8-aligned address: every record size is a multiple of
    /// 8 and the stream itself is, so a whole record read as its `p_*` type is always aligned.
    #[repr(C, align(8))]
    struct Buf([u8; 64]);

    #[test]
    fn the_op_numbers_are_the_c_s() {
        assert_eq!((op::END, op::JUMP, op::BEGIN, op::CALL), (0, 1, 2, 3));
        assert_eq!(op::PUSH_CONST, 53);
        assert_eq!((op::WAIT_EVENT, op::WAIT_SYNC, op::DLSS, op::PATCH_SIZE), (54, 55, 56, 57));
        assert_eq!(op::COUNT, 58);
    }

    #[test]
    fn a_plain_stream_yields_every_record_and_stops_at_the_end() {
        let s = stream(&[(op::CLEAR_COLOR, 24), (op::SCISSOR, 16), (op::END, 8)]);
        let ops: Vec<u32> = Walk::new(s.as_ptr()).map(|r| r.hdr.op).collect();
        assert_eq!(ops, [op::CLEAR_COLOR, op::SCISSOR, op::END]);
    }

    #[test]
    fn a_jump_links_the_next_segment() {
        let a = stream(&[(op::CLEAR_COLOR, 24), (op::JUMP, 16)]);
        let b = stream(&[(op::SCISSOR, 16), (op::END, 8)]);
        let mut all = a.clone();
        all.extend_from_slice(&b);
        // the JUMP's target is the start of b: written into the JUMP's own payload
        let t = addr(&all, all.len() - b.len());
        all[32..40].copy_from_slice(&t.to_le_bytes());
        let ops: Vec<u32> = Walk::new(all.as_ptr()).map(|r| r.hdr.op).collect();
        assert_eq!(ops, [op::CLEAR_COLOR, op::JUMP, op::SCISSOR, op::END]);
    }

    #[test]
    fn a_call_runs_its_list_and_comes_back() {
        let main = stream(&[(op::CLEAR_COLOR, 24), (op::CALL, 16), (op::SCISSOR, 16), (op::END, 8)]);
        let sub = stream(&[(op::DEPTH_RANGE, 8), (op::END, 8)]);
        let mut all = main.clone();
        all.extend_from_slice(&sub);
        // the CALL's target is the start of sub, written into the CALL's own payload
        let t = addr(&all, all.len() - sub.len());
        all[32..40].copy_from_slice(&t.to_le_bytes());
        let ops: Vec<u32> = Walk::new(all.as_ptr()).map(|r| r.hdr.op).collect();
        assert_eq!(ops, [op::CLEAR_COLOR, op::CALL, op::DEPTH_RANGE, op::END, op::SCISSOR, op::END]);
    }

    #[test]
    fn a_cut_record_ends_the_walk() {
        let s = stream(&[(op::CLEAR_COLOR, 24), (op::CLEAR_DS, 4), (op::END, 8)]);
        let ops: Vec<u32> = Walk::new(s.as_ptr()).map(|r| r.hdr.op).collect();
        assert_eq!(ops, [op::CLEAR_COLOR, op::CLEAR_DS]);
    }

    #[test]
    fn a_call_deeper_than_sixteen_is_not_entered() {
        // seventeen lists, each a CALL to the next and an END; the eighteenth is what the seventeenth
        // CALL names. The walk enters lists 0 to 16 (the sixteenth CALL pushes the sixteenth return
        // point), so the seventeenth CALL stands at depth 16 and is not entered: its list is never read.
        let mut all = Vec::new();
        let mut offs = Vec::new();
        for _ in 0..17 {
            offs.push(all.len());
            all.extend_from_slice(&hdr(op::CALL, 16));
            all.extend_from_slice(&0u64.to_le_bytes());
            all.extend_from_slice(&hdr(op::END, 8));
        }
        let deep = all.len();
        all.extend_from_slice(&hdr(op::CLEAR_TEX, 24));
        all.extend_from_slice(&hdr(op::END, 8));
        for (i, o) in offs.iter().enumerate() {
            let t = addr(&all, if i < 16 { offs[i + 1] } else { deep });
            all[o + 8..o + 16].copy_from_slice(&t.to_le_bytes());
        }
        let ops: Vec<u32> = Walk::new(all.as_ptr()).map(|r| r.hdr.op).collect();
        assert_eq!(ops.iter().filter(|&&o| o == op::CALL).count(), 17);
        assert_eq!(ops.iter().filter(|&&o| o == op::END).count(), 17);
        assert!(!ops.contains(&op::CLEAR_TEX)); // the list at depth 16 was not entered
        assert_eq!(ops.len(), 34);
    }

    #[test]
    fn a_draw_record_stops_before_ind_when_it_is_plain() {
        let mut t = Draw::default();
        let mut b = Buf([0u8; 64]);
        let rec = &mut b.0;
        rec[0..4].copy_from_slice(&9u32.to_le_bytes()); // prim
        rec[4..8].copy_from_slice(&100i32.to_le_bytes()); // first
        rec[8..12].copy_from_slice(&50i32.to_le_bytes()); // count
        // a plain record: 8 of header + 24 of payload, ind and the multi-draw fields left out
        let d = draw_rec(rec.as_ptr(), 32, &mut t);
        assert_eq!(d.prim, 9);
        assert_eq!(d.first, 100);
        assert_eq!(d.count, 50);
        assert_eq!(d.instances, 0);
        assert_eq!(d.ind, 0);
        assert_eq!(d.mdi_cnt, 0);
        // a whole record keeps them
        rec[24..32].copy_from_slice(&0x1000u64.to_le_bytes());
        rec[32..40].copy_from_slice(&0x2000u64.to_le_bytes());
        rec[40..44].copy_from_slice(&3i32.to_le_bytes());
        let d = draw_rec(rec.as_ptr(), 56, &mut t);
        assert_eq!((d.ind, d.mdi_cnt, d.mdi_i), (0x1000, 0x2000, 3));
    }

    #[test]
    fn a_bounded_vertex_bind_is_read_as_a_full_record() {
        let mut t = BindVbuf::default();
        let mut b = Buf([0u8; 64]);
        let rec = &mut b.0;
        rec[0..4].copy_from_slice(&3u32.to_le_bytes()); // index
        rec[4..8].copy_from_slice(&64u32.to_le_bytes()); // size
        rec[8..16].copy_from_slice(&0xdead0000u64.to_le_bytes());
        let b = vbuf_rec(op::BIND_VBUF1, rec.as_ptr(), &mut t);
        assert_eq!(b.first, 3);
        assert_eq!(b.n, 1);
        assert_eq!(b.r[0].address, 0xdead0000);
        assert_eq!(b.r[0].size, 64);
        // the full record is taken as it is: its own first and n
        let b = vbuf_rec(op::BIND_VBUF, rec.as_ptr(), &mut t);
        assert_eq!(b.first, 3);
        assert_eq!(b.n, 64);
        assert_eq!(b.r[0].address, 0xdead0000);
    }

    #[test]
    fn a_small_uniform_bind_is_read_as_a_full_record() {
        let mut t = BindBuf::default();
        let mut b = Buf([0u8; 64]);
        let rec = &mut b.0;
        rec[0..2].copy_from_slice(&4u16.to_le_bytes()); // stage
        rec[2..4].copy_from_slice(&2u16.to_le_bytes()); // index
        rec[4..8].copy_from_slice(&32u32.to_le_bytes()); // size
        rec[8..16].copy_from_slice(&0xabcd0000u64.to_le_bytes());
        let b = bind_buf_rec(op::BIND_UBO_SMALL, rec.as_ptr(), &mut t);
        assert_eq!((b.stage, b.index, b.addr, b.size), (4, 2, 0xabcd0000, 32));
    }

    #[test]
    fn a_combined_texture_bind_adds_the_pool_bases() {
        let mut t = BindHandles::default();
        let mut b = Buf([0u8; 64]);
        let rec = &mut b.0;
        rec[0..4].copy_from_slice(&((op::BIND_TEX1 as i32 | BIND_TEX1_NOBASE) as u32).to_le_bytes());
        rec[4..8].copy_from_slice(&7i32.to_le_bytes()); // slot
        rec[8..16].copy_from_slice(&((5u64) | (3u64 << 20)).to_le_bytes());
        let b = bind_rec(op::BIND_TEX1, rec.as_ptr(), &mut t);
        assert_eq!(b.stage, op::BIND_TEX1 as c_int); // the no-base bit is cleared, the op number is not
        assert_eq!(b.first, 7);
        assert_eq!(b.n, 1);
        assert_eq!(b.h[0], 5 | 3 << 20); // no bases: the record ends after h
        // with bases, and without the no-base flag
        rec[0..4].copy_from_slice(&2i32.to_le_bytes());
        rec[16..20].copy_from_slice(&100i32.to_le_bytes());
        rec[20..24].copy_from_slice(&200i32.to_le_bytes());
        let b = bind_rec(op::BIND_TEX1, rec.as_ptr(), &mut t);
        assert_eq!(b.stage, 2);
        assert_eq!(b.h[0], (5 + 100) | (3 + 200) << 20);
        // a part that is 0 stays 0: the base is not added to it
        rec[8..16].copy_from_slice(&0u64.to_le_bytes());
        let b = bind_rec(op::BIND_TEX1, rec.as_ptr(), &mut t);
        assert_eq!(b.h[0], 0);
    }
}