//! The render commands the game records into a command buffer.
//!
//! Every parameter goes into command memory in the payload format of `nvn_obj.h`; the replay reads it
//! back at submit. These run for every draw, so the normal path allocates nothing, takes no lock and
//! formats nothing: a record is a header, a cleared payload and the fields the command names.

use crate::gfx::tex_layout::{format_block, TARGET_2D, TARGET_2D_ARRAY, TARGET_CUBEMAP, TARGET_CUBEMAP_ARRAY};
use super::code::{self, Kind};
use super::dpool::nvn_dpool_base_first;
use super::obj::{pool_flags, tex_flags, BlendSt, ChMaskSt, Cmd, ColorSt, DPool, DsSt, MsSt, PolySt, Prog, Tex, VaSt, View, VsSt};
use super::record::{cb, copy_view, rec, rec_n, rec_snap, rec_draw, rec_draw_idx, rec_t, snap_off, tex_snap};
use super::rec::{
    op, BindBuf, BindHandles, BindProgram, BindState, BindUboSmall, BindVattr, BindVbuf, BindVbuf1, BindVstream, BufRange, BlendColor,
    ClearColor, ClearDs, ClearTex, CopyB2T, CopyRegion, CopyStride, CopyT2T, Draw, DrawIdx, DrawTex, DrawTexRegion, Dispatch, DepthRange,
    PolyOffset, Scissor, SetPool, SetRt, Stencil, Viewports, SEPTEX_SLOT0,
};
use super::sys;
use std::ffi::{c_int, c_void};
use std::mem::{offset_of, size_of};
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering::*};

/// `NVN_TEXTURE_FLAGS_IMAGE`: a texture a compute shader writes through an image store.
const TEX_IMAGE: c_int = 0x4;
/// `NVN_TEXTURE_FLAGS_SPARSE`.
const TEX_SPARSE: c_int = 0x20;

/// The first eight of [`nvnCommandBufferBindVertexBuffers`]'s out-of-range binds say their line.
static VBUF_RED: AtomicU32 = AtomicU32::new(0);
/// The first eight of [`ssbo_slot_check`]'s lines.
static SSBO_RED: AtomicU32 = AtomicU32::new(0);

// ---- render targets and clears ----

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetRenderTargets(c: *mut Cmd, n: c_int, ct: *const *const Tex, cv: *const *const View, dt: *const Tex, dv: *const View) {
    if n < 0 || n > 8 {
        crate::log!("[RED] SetRenderTargets count {n}");
    }
    let n = if n < 0 { 0 } else { n.min(8) };
    let r = rec_snap::<SetRt>(c, op::SET_RT, n as usize + 1);
    let base = r.cast::<u8>();
    // SAFETY: r is a p_set_rt with room for n + 1 texture snapshots, and ct / cv hold n entries each.
    unsafe {
        (*r).n = n;
        for i in 0..n as usize {
            let t = if ct.is_null() { ptr::null() } else { *ct.add(i) };
            (*r).color[i] = tex_snap(base, snap_off::<SetRt>(), i, t);
            let v = if cv.is_null() { ptr::null() } else { *cv.add(i) };
            copy_view(&mut (*r).cview[i], &mut (*r).has_cview[i], v);
        }
        (*r).depth = tex_snap(base, snap_off::<SetRt>(), n as usize, dt);
        copy_view(&mut (*r).dview, &mut (*r).has_dview, dv);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferClearColor(c: *mut Cmd, index: c_int, rgba: *const f32, mask: c_int) {
    let r = rec_t::<ClearColor>(c, op::CLEAR_COLOR);
    // SAFETY: r is a p_clear_color and rgba holds four floats.
    unsafe {
        (*r).index = index;
        (*r).mask = mask;
        ptr::copy_nonoverlapping(rgba, (*r).rgba.as_mut_ptr(), 4);
    }
}

/// A clear of an integer target, recorded as floats: both replay paths convert them to the attachment's
/// integer type, exact up to 2^24 in magnitude, and 0xffffffff rounds to 2^32, which converts back to it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferClearColori(c: *mut Cmd, index: c_int, rgba: *const c_int, mask: c_int) {
    let r = rec_t::<ClearColor>(c, op::CLEAR_COLOR);
    // SAFETY: r is a p_clear_color and rgba holds four integers.
    unsafe {
        (*r).index = index;
        (*r).mask = mask;
        for i in 0..4 {
            (*r).rgba[i] = *rgba.add(i) as f32;
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferClearColorui(c: *mut Cmd, index: c_int, rgba: *const u32, mask: c_int) {
    let r = rec_t::<ClearColor>(c, op::CLEAR_COLOR);
    // SAFETY: r is a p_clear_color and rgba holds four unsigned integers.
    unsafe {
        (*r).index = index;
        (*r).mask = mask;
        for i in 0..4 {
            (*r).rgba[i] = *rgba.add(i) as f32;
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferClearDepthStencil(c: *mut Cmd, depth: f32, dmask: u32, stencil: c_int, smask: c_int) {
    // SAFETY: r is a p_clear_ds.
    unsafe { *rec_t::<ClearDs>(c, op::CLEAR_DS) = ClearDs { depth, depth_mask: (dmask & 0xff) as c_int, stencil, stencil_mask: smask } };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetViewports(c: *mut Cmd, first: c_int, n: c_int, v: *const f32) {
    if !(0..=16).contains(&n) || i64::from(first) + i64::from(n) > 16 {
        crate::log!("[RED] SetViewports first={first} n={n}");
        return;
    }
    let r = rec_t::<Viewports>(c, op::VIEWPORTS);
    // SAFETY: r is a p_viewports and v holds 4 * n floats.
    unsafe {
        (*r).first = first;
        (*r).n = n;
        for i in 0..n as usize {
            ptr::copy_nonoverlapping(v.add(4 * i), (*r).v[i].as_mut_ptr(), 4);
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetScissor(c: *mut Cmd, x: c_int, y: c_int, w: c_int, h: c_int) {
    // SAFETY: r is a p_scissor.
    unsafe { *rec_t::<Scissor>(c, op::SCISSOR) = Scissor { x, y, w, h } };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetDepthRange(c: *mut Cmd, n: f32, f: f32) {
    // SAFETY: r is a p_depth_range.
    unsafe { *rec_t::<DepthRange>(c, op::DEPTH_RANGE) = DepthRange { n, f } };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetBlendColor(c: *mut Cmd, v: *const f32) {
    let r = rec_t::<BlendColor>(c, op::BLEND_COLOR);
    // SAFETY: r is a p_blend_color and v holds four floats.
    unsafe { ptr::copy_nonoverlapping(v, (*r).rgba.as_mut_ptr(), 4) };
}

// ---- programs and state ----

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferBindProgram(c: *mut Cmd, p: *const Prog, stages: c_int) {
    let r = rec_t::<BindProgram>(c, op::BIND_PROGRAM);
    // SAFETY: r is a p_bind_program. Field by field: a whole value would write its last four bytes too.
    unsafe {
        (*r).prog = p;
        (*r).stages = stages;
    }
}

/// `bind_state`: only the state object's own bytes, not a fixed record of all of them.
fn bind_state(c: *mut Cmd, kind: c_int, st: *const u8, n: usize) {
    let r = rec(c, op::BIND_STATE, offset_of!(BindState, bytes) + n).cast::<BindState>();
    // SAFETY: r is a p_bind_state with n bytes of payload after its kind.
    unsafe {
        (*r).kind = kind;
        ptr::copy_nonoverlapping(st, (*r).bytes.as_mut_ptr(), n);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferBindBlendState(c: *mut Cmd, st: *const BlendSt) {
    bind_state(c, 0, st.cast(), size_of::<BlendSt>());
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferBindColorState(c: *mut Cmd, st: *const ColorSt) {
    bind_state(c, 1, st.cast(), size_of::<ColorSt>());
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferBindChannelMaskState(c: *mut Cmd, st: *const ChMaskSt) {
    bind_state(c, 2, st.cast(), size_of::<ChMaskSt>());
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferBindMultisampleState(c: *mut Cmd, st: *const MsSt) {
    bind_state(c, 3, st.cast(), size_of::<MsSt>());
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferBindPolygonState(c: *mut Cmd, st: *const PolySt) {
    bind_state(c, 4, st.cast(), size_of::<PolySt>());
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferBindDepthStencilState(c: *mut Cmd, st: *const DsSt) {
    bind_state(c, 5, st.cast(), size_of::<DsSt>());
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferBindVertexAttribState(c: *mut Cmd, n: c_int, st: *const VaSt) {
    if n < 0 || n > 16 {
        crate::log!("[RED] BindVertexAttribState n={n}");
        return;
    }
    let r = rec_n::<BindVattr>(c, op::BIND_VATTR, n as usize);
    // SAFETY: r is a p_bind_vattr with n attributes of payload and st holds n of them.
    unsafe {
        (*r).first = 0;
        (*r).n = n;
        ptr::copy_nonoverlapping(st.cast::<u32>(), (*r).st.as_mut_ptr(), n as usize);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferBindVertexStreamState(c: *mut Cmd, n: c_int, st: *const VsSt) {
    if n < 0 || n > 16 {
        crate::log!("[RED] BindVertexStreamState n={n}");
        return;
    }
    let r = rec_n::<BindVstream>(c, op::BIND_VSTREAM, n as usize);
    // SAFETY: r is a p_bind_vstream with n streams of payload and st holds n of them.
    unsafe {
        (*r).first = 0;
        (*r).n = n;
        ptr::copy_nonoverlapping(st, (*r).st.as_mut_ptr(), n as usize);
    }
}

// ---- buffers ----

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferBindVertexBuffers(c: *mut Cmd, first: c_int, n: c_int, rg: *const BufRange) {
    // NVN has 16 streams. A game clears 32 before each model (first = 16 to 31 with a null range,
    // thousands of times a run): nothing can read those, so only a real range past the limit is wrong.
    if first >= 16 && n == 1 && !rg.is_null() {
        // SAFETY: n is 1, so rg holds one range.
        let r0 = unsafe { &*rg };
        if r0.address == 0 && r0.size == 0 {
            return;
        }
    }
    if n < 0 || i64::from(first) + i64::from(n) > 16 {
        if VBUF_RED.fetch_add(1, Relaxed) < 8 {
            crate::log!("[RED] BindVertexBuffers first={first} n={n}");
        }
        return;
    }
    for i in 0..n as usize {
        // SAFETY: rg holds n ranges.
        let r = unsafe { &*rg.add(i) };
        code::bind(Kind::VBuf, r.address, r.size);
    }
    // One bounded binding takes the short record: 24 bytes with its header instead of the full array.
    if n == 1 && u32::try_from(first).is_ok_and(|f| f < 16) {
        // SAFETY: n is 1, so rg holds one range.
        let r0 = unsafe { &*rg };
        if r0.size <= u64::from(u32::MAX) {
            // SAFETY: r is a p_bind_vbuf1.
            unsafe { *rec_t::<BindVbuf1>(c, op::BIND_VBUF1) = BindVbuf1 { index: first as u32, size: r0.size as u32, addr: r0.address } };
            return;
        }
    }
    let r = rec_n::<BindVbuf>(c, op::BIND_VBUF, n as usize);
    // SAFETY: r is a p_bind_vbuf with n ranges of payload and rg holds n of them.
    unsafe {
        (*r).first = first;
        (*r).n = n;
        ptr::copy_nonoverlapping(rg, (*r).r.as_mut_ptr(), n as usize);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferBindUniformBuffer(c: *mut Cmd, st: c_int, i: c_int, a: u64, n: usize) {
    code::bind(Kind::Ubo, a, n as u64);
    if (st as u32) < 6 && (i as u32) < 16 && n <= u32::MAX as usize {
        // SAFETY: r is a p_bind_ubo_small.
        unsafe {
            *rec_t::<BindUboSmall>(c, op::BIND_UBO_SMALL) = BindUboSmall { stage: st as u16, index: i as u16, size: n as u32, addr: a };
        }
        return;
    }
    // SAFETY: r is a p_bind_buf.
    unsafe { *rec_t::<BindBuf>(c, op::BIND_UBO) = BindBuf { stage: st, index: i, addr: a, size: n as u64 } };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferBindUniformBuffers(c: *mut Cmd, st: c_int, first: c_int, n: c_int, rg: *const BufRange) {
    for i in 0..n.max(0) as usize {
        // SAFETY: rg holds n ranges.
        let r = unsafe { &*rg.add(i) };
        nvnCommandBufferBindUniformBuffer(c, st, first.wrapping_add(i as c_int), r.address, r.size as usize);
    }
}

/// The replay keeps 16 storage buffer slots a stage, NVN's limit; a higher one is not bound.
fn ssbo_slot_check(st: c_int, i: c_int) {
    if i >= 16 && SSBO_RED.fetch_add(1, Relaxed) < 8 {
        crate::log!("[RED] storage buffer bound at slot {i} of stage {st}: the host keeps 16 a stage, the bind is dropped");
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferBindStorageBuffer(c: *mut Cmd, st: c_int, i: c_int, a: u64, n: usize) {
    ssbo_slot_check(st, i);
    code::bind(Kind::Ssbo, a, n as u64);
    // SAFETY: r is a p_bind_buf.
    unsafe { *rec_t::<BindBuf>(c, op::BIND_SSBO) = BindBuf { stage: st, index: i, addr: a, size: n as u64 } };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferBindStorageBuffers(c: *mut Cmd, st: c_int, first: c_int, n: c_int, rg: *const BufRange) {
    for i in 0..n.max(0) as usize {
        let slot = first.wrapping_add(i as c_int);
        ssbo_slot_check(st, slot);
        // SAFETY: rg holds n ranges.
        let r = unsafe { &*rg.add(i) };
        code::bind(Kind::Ssbo, r.address, r.size);
        // SAFETY: r is a p_bind_buf.
        unsafe { *rec_t::<BindBuf>(c, op::BIND_SSBO) = BindBuf { stage: st, index: slot, addr: r.address, size: r.size } };
    }
}

// ---- handles ----

/// The driver writes each handle into the c2 table as a 32-bit word (texture ID in bits 0-19, sampler ID
/// in bits 20-31), so the GPU never sees the upper half of the 64-bit handle: a game that binds a
/// separate texture with bit 32 set would otherwise read a sampler ID past any pool.
pub(super) fn bind_handles(c: *mut Cmd, op: u32, st: c_int, first: c_int, n: c_int, h: *const u64) -> *mut BindHandles {
    if n < 0 || n > 32 {
        crate::log!("[RED] bind handle count {n}");
        return ptr::null_mut();
    }
    let r = rec_n::<BindHandles>(c, op, n as usize);
    // SAFETY: r is a p_bind_handles with n handles of payload and h holds n of them.
    unsafe {
        (*r).stage = st;
        (*r).first = first;
        (*r).n = n;
        (*r).defer = 0;
        (*r).src = 0;
        for i in 0..n as usize {
            (*r).h[i] = *h.add(i) as u32 as u64;
        }
    }
    r
}

/// An image (writable texture): its handle is a texture pool index, so it goes to the texture table.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferBindImages(c: *mut Cmd, st: c_int, first: c_int, n: c_int, h: *const u64) {
    bind_handles(c, op::BIND_IMG, st, first, n, h);
}

/// Separate texture binds fill their own handle table, apart from BindTexture's, so they start at
/// [`SEPTEX_SLOT0`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferBindSeparateTextures(c: *mut Cmd, st: c_int, first: c_int, n: c_int, h: *const u64) {
    bind_handles(c, op::BIND_TEX, st, SEPTEX_SLOT0.wrapping_add(first), n, h);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferBindSeparateTexture(c: *mut Cmd, st: c_int, i: c_int, h: u64) {
    bind_handles(c, op::BIND_TEX, st, SEPTEX_SLOT0.wrapping_add(i), 1, &raw const h);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferBindSeparateSamplers(c: *mut Cmd, st: c_int, first: c_int, n: c_int, h: *const u64) {
    bind_handles(c, op::BIND_SAMP, st, first, n, h);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferBindSeparateSampler(c: *mut Cmd, st: c_int, i: c_int, h: u64) {
    bind_handles(c, op::BIND_SAMP, st, i, 1, &raw const h);
}

// ---- fixed-function state ----

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetStencilValueMask(c: *mut Cmd, f: c_int, m: c_int) {
    // SAFETY: r is a p_stencil.
    unsafe { *rec_t::<Stencil>(c, op::STENCIL) = Stencil { face: f, value_mask: m, mask: 0, ref_: 0, which: 0 } };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetStencilMask(c: *mut Cmd, f: c_int, m: c_int) {
    // SAFETY: r is a p_stencil.
    unsafe { *rec_t::<Stencil>(c, op::STENCIL) = Stencil { face: f, value_mask: 0, mask: m, ref_: 0, which: 1 } };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetStencilRef(c: *mut Cmd, f: c_int, v: c_int) {
    // SAFETY: r is a p_stencil.
    unsafe { *rec_t::<Stencil>(c, op::STENCIL) = Stencil { face: f, value_mask: 0, mask: 0, ref_: v, which: 2 } };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetPolygonOffsetClamp(c: *mut Cmd, fa: f32, un: f32, cl: f32) {
    // SAFETY: r is a p_poly_offset.
    unsafe { *rec_t::<PolyOffset>(c, op::POLY_OFFSET) = PolyOffset { factor: fa, units: un, clamp: cl } };
}

// ---- draws and dispatches ----

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferDrawArrays(c: *mut Cmd, pr: c_int, first: c_int, n: c_int) {
    rec_draw(c, Draw { prim: pr, first, count: n, instances: 1, base_instance: 0, ind: 0, mdi_cnt: 0, mdi_i: 0, mdi_n: 0, mdi_stride: 0 });
}

/// Indirect: the {count, instances, first, base instance} record at `ind` is usually written by the GPU
/// earlier in the frame, so the replay issues a Metal indirect draw from the pool buffer instead of
/// reading it at record or replay time.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferDrawArraysIndirect(c: *mut Cmd, pr: c_int, ind: u64) {
    rec_draw(c, Draw { prim: pr, first: 0, count: 0, instances: 1, base_instance: 0, ind, mdi_cnt: 0, mdi_i: 0, mdi_n: 0, mdi_stride: 0 });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferDrawElementsInstanced(c: *mut Cmd, pr: c_int, it: c_int, n: c_int, ib: u64, bv: c_int, bi: c_int, inst: c_int) {
    rec_draw_idx(c, DrawIdx { prim: pr, itype: it, count: n, base_vertex: bv, base_instance: bi, instances: inst, ibuf: ib, ind: 0, mdi_cnt: 0, mdi_i: 0, mdi_n: 0, mdi_stride: 0 });
}

/// The thunk is a tail jump, so the C's return address here was the game's call site. Only the replay's
/// dispatch census read it, so the field is kept as 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferDispatchCompute(c: *mut Cmd, x: c_int, y: c_int, z: c_int) {
    dispatch(c, x, y, z, 0);
}

/// Indirect: the three group counts at `ind` are read by the GPU when the dispatch runs.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferDispatchComputeIndirect(c: *mut Cmd, ind: u64) {
    code::bind(Kind::Ind, ind, 12);
    dispatch(c, 0, 0, 0, ind);
}

/// A dispatch record. The four padding bytes before `caller` are not part of it: the record's bytes are
/// the same for the same parameters, which the replay's shader keys compare.
fn dispatch(c: *mut Cmd, x: c_int, y: c_int, z: c_int, ind: u64) {
    let r = rec_t::<Dispatch>(c, op::DISPATCH);
    // SAFETY: r is a p_dispatch of 32 bytes.
    unsafe {
        *r = Dispatch { x, y, z, caller: 0, ind };
        r.cast::<u8>().add(offset_of!(Dispatch, caller) - 4).write_bytes(0, 4);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferBarrier(c: *mut Cmd, bits: c_int) {
    // SAFETY: rec gave 8 bytes and bits is 4 of them.
    unsafe { (rec(c, op::BARRIER, 8) as *mut c_int).write_unaligned(bits) };
}

// ---- descriptor pools ----

/// `dpool_base`: what a bound pool's IDs are added to.
fn dpool_base(tex: bool, p: *const c_void) -> c_int {
    // SAFETY: p is the descriptor pool object the game gave.
    unsafe { nvn_dpool_base_first(p, c_int::from(tex), ptr::null_mut()) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetTexturePool(c: *mut Cmd, p: *const DPool) {
    // SAFETY: r is a p_set_pool.
    unsafe { (*rec_t::<SetPool>(c, op::SET_TEX_POOL)).pool = p };
    cb(c).tex_base = dpool_base(true, p.cast());
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetSamplerPool(c: *mut Cmd, p: *const DPool) {
    // SAFETY: r is a p_set_pool.
    unsafe { (*rec_t::<SetPool>(c, op::SET_SAMP_POOL)).pool = p };
    cb(c).samp_base = dpool_base(false, p.cast());
}

// ---- copies ----

/// The bytes a buffer ↔ texture copy reads or writes in its buffer, as the replay computes them: rows
/// SetCopyRowStride apart (tightly packed without it), layers or slices SetCopyImageStride apart. 0 when
/// the format is not known, which leaves the rest of the pool as before.
fn copy_span(c: &Cmd, t: *const Tex, r: *const CopyRegion) -> u64 {
    let (mut bw, mut bh) = (0i32, 0i32);
    let bpb = if t.is_null() {
        0
    } else {
        // SAFETY: t is a texture object.
        let (bpb, w, h) = format_block(unsafe { (*t).d.format });
        bw = w as c_int;
        bh = h as c_int;
        bpb as c_int
    };
    if bpb <= 0 || r.is_null() {
        return 0;
    }
    // SAFETY: r is the game's copy region.
    let r = unsafe { &*r };
    if r.width <= 0 || r.height <= 0 {
        return 0;
    }
    let wb = ((r.width + bw - 1) / bw) as u64 * bpb as u64;
    let rows = ((r.height + bh - 1) / bh) as u64;
    let nz = if r.depth > 0 { r.depth as u64 } else { 1 };
    let row = if c.copy_row > 0 { u64::try_from(c.copy_row).unwrap_or(0) } else { wb };
    let img = if c.copy_img > 0 { u64::try_from(c.copy_img).unwrap_or(0) } else { row * rows };
    img * (nz - 1) + row * (rows - 1) + wb
}

/// A buffer → texture copy is mirrored into the texture's storage on the GPU, and a lazily placed pool
/// places only what a command names. The copy names its source buffer alone, so the destination's
/// storage is asked for here, in one piece. Only for what the mirror takes: block-linear, 2D-like and
/// in a CPU-accessible pool.
fn b2t_need(o: *const Tex) {
    if o.is_null() {
        return;
    }
    // SAFETY: o is a texture object.
    let t = unsafe { &*o };
    if t.mem.is_null() || t.pool.is_null() || t.l.size == 0 || t.d.samples > 1 {
        return;
    }
    // SAFETY: t.pool is a pool object.
    let pf = unsafe { (*t.pool).flags };
    if pf & (pool_flags::CPU_NO_ACCESS as u32 | pool_flags::VIRTUAL as u32) != 0 {
        return;
    }
    if t.d.flags & (TEX_IMAGE | tex_flags::COMPRESSIBLE | tex_flags::LINEAR | tex_flags::LINEAR_RENDER_TARGET | TEX_SPARSE) != 0 {
        return;
    }
    if t.d.target != TARGET_2D && t.d.target != TARGET_2D_ARRAY && t.d.target != TARGET_CUBEMAP && t.d.target != TARGET_CUBEMAP_ARRAY {
        return;
    }
    sys::pool_need(t.mem.cast(), t.l.size, c"the storage of a buffer -> texture copy's destination");
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferCopyBufferToTexture(c: *mut Cmd, src: u64, t: *const Tex, v: *const View, r: *const CopyRegion, flags: c_int) {
    code::bind(Kind::Copy, src, copy_span(cb(c), t, r));
    b2t_need(t);
    let o = rec_snap::<CopyB2T>(c, op::COPY_B2T, 1);
    // SAFETY: o is a p_copy_b2t with one snapshot after it, and r holds a copy region.
    unsafe {
        (*o).src = src;
        (*o).tex = tex_snap(o.cast::<u8>(), snap_off::<CopyB2T>(), 0, t);
        copy_view(&mut (*o).view, &mut (*o).has_view, v);
        (*o).r = *r;
        (*o).flags = flags;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferCopyTextureToBuffer(c: *mut Cmd, t: *const Tex, v: *const View, r: *const CopyRegion, dst: u64, flags: c_int) {
    code::bind(Kind::Copy, dst, copy_span(cb(c), t, r));
    let o = rec_snap::<CopyB2T>(c, op::COPY_T2B, 1);
    // SAFETY: o is a p_copy_b2t with one snapshot after it, and r holds a copy region.
    unsafe {
        (*o).src = dst;
        (*o).tex = tex_snap(o.cast::<u8>(), snap_off::<CopyB2T>(), 0, t);
        copy_view(&mut (*o).view, &mut (*o).has_view, v);
        (*o).r = *r;
        (*o).flags = flags;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferClearTexture(c: *mut Cmd, t: *const Tex, v: *const View, r: *const CopyRegion, rgba: *const f32, mask: c_int) {
    let o = rec_snap::<ClearTex>(c, op::CLEAR_TEX, 1);
    // SAFETY: o is a p_clear_tex with one snapshot after it, r holds a copy region and rgba four floats.
    unsafe {
        (*o).tex = tex_snap(o.cast::<u8>(), snap_off::<ClearTex>(), 0, t);
        copy_view(&mut (*o).view, &mut (*o).has_view, v);
        (*o).r = *r;
        (*o).mask = mask;
        (*o).is_uint = 0;
        ptr::copy_nonoverlapping(rgba, (*o).c.f.as_mut_ptr(), 4);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferClearTextureui(c: *mut Cmd, t: *const Tex, v: *const View, r: *const CopyRegion, rgba: *const u32, mask: c_int) {
    let o = rec_snap::<ClearTex>(c, op::CLEAR_TEX, 1);
    // SAFETY: o is a p_clear_tex with one snapshot after it, r holds a copy region and rgba four integers.
    unsafe {
        (*o).tex = tex_snap(o.cast::<u8>(), snap_off::<ClearTex>(), 0, t);
        copy_view(&mut (*o).view, &mut (*o).has_view, v);
        (*o).r = *r;
        (*o).mask = mask;
        (*o).is_uint = 1;
        ptr::copy_nonoverlapping(rgba, (*o).c.u.as_mut_ptr(), 4);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferCopyTextureToTexture(c: *mut Cmd, s: *const Tex, sv: *const View, sr: *const CopyRegion, d: *const Tex, dv: *const View, dr: *const CopyRegion, flags: c_int) {
    let o = rec_snap::<CopyT2T>(c, op::COPY_T2T, 2);
    let base = o.cast::<u8>();
    // SAFETY: o is a p_copy_t2t with two snapshots after it, and sr / dr hold copy regions.
    unsafe {
        (*o).src = tex_snap(base, snap_off::<CopyT2T>(), 0, s);
        (*o).dst = tex_snap(base, snap_off::<CopyT2T>(), 1, d);
        copy_view(&mut (*o).sv, &mut (*o).has_sv, sv);
        copy_view(&mut (*o).dv, &mut (*o).has_dv, dv);
        (*o).sr = *sr;
        (*o).dr = *dr;
        (*o).flags = flags;
    }
}

/// A textured rectangle into the bound colour targets. The handle's IDs are moved to the pools this
/// command buffer bound, as `bind_handles` does; only the handle's lower 32 bits reach the GPU.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferDrawTexture(c: *mut Cmd, h: u64, d: *const DrawTexRegion, s: *const DrawTexRegion) {
    let tid = u64::from(h as u32 & 0x000f_ffff);
    let sid = u64::from(h as u32) >> 20;
    let o = cb(c);
    let tid = if tid != 0 { tid.wrapping_add(o.tex_base as u64) } else { 0 };
    let sid = if sid != 0 { sid.wrapping_add(o.samp_base as u64) << 20 } else { 0 };
    // SAFETY: r is a p_draw_tex and d / s hold one region each.
    unsafe { *rec_t::<DrawTex>(c, op::DRAW_TEX) = DrawTex { h: tid | sid, d: *d, s: *s } };
}

/// The record and the command buffer's field: the replay computes a copy's bytes from the stride.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetCopyRowStride(c: *mut Cmd, st: i64) {
    let o = rec_t::<CopyStride>(c, op::COPY_STRIDE);
    // SAFETY: o is a p_copy_stride.
    unsafe {
        (*o).stride = st;
        (*o).image = 0;
    }
    cb(c).copy_row = st;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetCopyImageStride(c: *mut Cmd, st: i64) {
    let o = rec_t::<CopyStride>(c, op::COPY_STRIDE);
    // SAFETY: o is a p_copy_stride.
    unsafe {
        (*o).stride = st;
        (*o).image = 1;
    }
    cb(c).copy_img = st;
}

// ---- the tests ----

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::nvn::cmdbuf;
    use crate::gfx::nvn::obj::{MAGIC_CMD, MAGIC_TEX, Pool};
    use crate::gfx::nvn::rec::{
        bind_buf_rec, bind_rec, draw_idx_rec, draw_rec, vbuf_rec, BindBuf, BindHandles, BindProgram, BindVattr, BindVbuf, BindVstream,
        BufRange, ClearColor, ClearDs, ClearTex, CopyB2T, CopyStride, CopyT2T, Draw, DrawIdx, DrawTex, Dispatch, DepthRange, PolyOffset,
        Scissor, SetPool, Viewports,
    };
    use crate::gfx::tex_layout::{TARGET_2D, TARGET_3D, TARGET_BUFFER};

    /// A command buffer as Initialize leaves it.
    fn fresh() -> Cmd {
        let mut c = Cmd {
            magic: MAGIC_CMD,
            recording: 0,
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
        // SAFETY: c is the test's command buffer.
        unsafe { cmdbuf::nvnCommandBufferInitialize(&mut c, std::ptr::null_mut()) };
        c
    }

    /// A command buffer recording into `mem`, as the game does after AddCommandMemory and BeginRecording.
    fn start(c: &mut Cmd, mem: &mut Vec<u8>) {
        let p = Pool { magic: 0, flags: 0, mem: mem.as_mut_ptr(), size: mem.len() as u64, vp: std::ptr::null_mut(), vmode: 0 };
        // SAFETY: c is the test's command buffer and p is a pool of mem.
        unsafe {
            cmdbuf::nvnCommandBufferAddCommandMemory(c, &p, 0, mem.len());
            cmdbuf::nvnCommandBufferBeginRecording(c);
        }
    }

    /// The record `f` wrote into `c`: where it lies and how long it is. `f` takes the buffer, so it does
    /// not borrow it as well.
    fn live(c: &mut Cmd, f: impl FnOnce(*mut Cmd)) -> (*mut u8, usize) {
        let at = c.cur;
        f(c);
        // SAFETY: the record just written lies between at and c.cur.
        let n = unsafe { c.cur.offset_from(at) } as usize;
        (at, n)
    }

    /// The bytes of the record `f` wrote.
    fn got(c: &mut Cmd, f: impl FnOnce(*mut Cmd)) -> Vec<u8> {
        let (at, n) = live(c, f);
        // SAFETY: at holds n bytes.
        unsafe { std::slice::from_raw_parts(at, n).to_vec() }
    }

    /// A record as the C writes it: the header, the payload and the padding up to its size.
    fn want(op: u32, payload: &[u8]) -> Vec<u8> {
        let size = (8 + payload.len() + 7) & !7;
        let mut v = vec![0u8; size];
        v[0..4].copy_from_slice(&op.to_le_bytes());
        v[4..8].copy_from_slice(&(size as u32).to_le_bytes());
        v[8..8 + payload.len()].copy_from_slice(payload);
        v
    }

    /// The bytes of a run of little-endian fields.
    fn cat(parts: &[&[u8]]) -> Vec<u8> {
        let mut v = Vec::new();
        for p in parts {
            v.extend_from_slice(p);
        }
        v
    }

    fn w32(v: u32) -> [u8; 4] {
        v.to_le_bytes()
    }
    fn w64(v: u64) -> [u8; 8] {
        v.to_le_bytes()
    }
    fn fb(v: f32) -> [u8; 4] {
        v.to_le_bytes()
    }

    /// A little-endian word of a record at `off`.
    fn rd32(p: *mut u8, off: usize) -> u32 {
        // SAFETY: the record holds a word at off.
        unsafe { p.add(off).cast::<u32>().read_unaligned() }
    }
    fn rd64(p: *mut u8, off: usize) -> u64 {
        // SAFETY: the record holds a word at off.
        unsafe { p.add(off).cast::<u64>().read_unaligned() }
    }
    fn rd8(p: *mut u8, off: usize) -> u8 {
        // SAFETY: the record holds a byte at off.
        unsafe { p.add(off).read_unaligned() }
    }
    fn rd(p: *mut u8, off: usize, n: usize) -> Vec<u8> {
        // SAFETY: the record holds n bytes at off.
        unsafe { std::slice::from_raw_parts(p.add(off), n).to_vec() }
    }

    /// A record's payload: the bytes right after its header.
    fn pl8(at: *mut u8) -> *mut u8 {
        // SAFETY: the record's payload follows its header.
        unsafe { at.add(8) }
    }

    /// A guest address of the test's own memory: an address a command may name.
    fn ga(v: &[u8], off: usize) -> u64 {
        v.as_ptr() as u64 + off as u64
    }

    /// A texture object with `magic` as its first word.
    fn tex_of(magic: u32) -> Tex {
        let mut t = Tex::new();
        t.magic = magic;
        t
    }

    /// The first `n` bytes of an object, as the snapshot holds them.
    fn raw<T>(v: &T, n: usize) -> Vec<u8> {
        // SAFETY: v is an object of at least n bytes.
        unsafe { std::slice::from_raw_parts(v as *const T as *const u8, n) }.to_vec()
    }

    /// A view with every field set, so a copy that dropped one shows.
    const VIEW: View = View { flags: 0x31, target: 4, base_level: 1, nlevels: 2, format: 0x11, min_layer: 3, nlayers: 5, swz: [2, 3, 4, 5], _rsv: 0 };

    const REGION: CopyRegion = CopyRegion { xoffset: 1, yoffset: 2, zoffset: 3, width: 8, height: 4, depth: 2 };
    const RECT: DrawTexRegion = DrawTexRegion { x0: 1.5, y0: -2.5, x1: 3.5, y1: 4.5 };

    fn region_bytes(r: &CopyRegion) -> Vec<u8> {
        cat(&[&r.xoffset.to_le_bytes(), &r.yoffset.to_le_bytes(), &r.zoffset.to_le_bytes(), &r.width.to_le_bytes(), &r.height.to_le_bytes(), &r.depth.to_le_bytes()])
    }

    /// A copy region as a tuple, since the type has no equality of its own.
    fn region_of(r: &CopyRegion) -> (i32, i32, i32, i32, i32, i32) {
        (r.xoffset, r.yoffset, r.zoffset, r.width, r.height, r.depth)
    }

    fn rect_of(r: &DrawTexRegion) -> (f32, f32, f32, f32) {
        (r.x0, r.y0, r.x1, r.y1)
    }

    #[test]
    fn the_clears_and_the_simple_setters_write_their_records() {
        let _g = sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut c = fresh();
        let mut mem = vec![0u8; 8192];
        start(&mut c, &mut mem);

        let rgba = [1.5f32, -2.5, 0.25, 3.0];
        assert_eq!(
            got(&mut c, |c| unsafe { nvnCommandBufferClearColor(c, 3, rgba.as_ptr(), 7) }),
            want(op::CLEAR_COLOR, &cat(&[&w32(3), &w32(7), &fb(1.5), &fb(-2.5), &fb(0.25), &fb(3.0)]))
        );
        // An integer clear is recorded as floats.
        let irgb = [0x1122_3344u32 as i32, -1, 0, 0x7fff_ffff];
        assert_eq!(
            got(&mut c, |c| unsafe { nvnCommandBufferClearColori(c, 1, irgb.as_ptr().cast(), 5) }),
            want(op::CLEAR_COLOR, &cat(&[&w32(1), &w32(5), &fb(0x1122_3344u32 as i32 as f32), &fb(-1.0), &fb(0.0), &fb(0x7fff_ffff as f32)]))
        );
        let urgb = [0xffff_ffffu32, 2, 0, 1];
        assert_eq!(
            got(&mut c, |c| unsafe { nvnCommandBufferClearColorui(c, 2, urgb.as_ptr(), 9) }),
            want(op::CLEAR_COLOR, &cat(&[&w32(2), &w32(9), &fb(0xffff_ffffu32 as f32), &fb(2.0), &fb(0.0), &fb(1.0)]))
        );
        // The depth mask goes through B(): only its low 8 bits.
        assert_eq!(
            got(&mut c, |c| unsafe { nvnCommandBufferClearDepthStencil(c, 0.5, 0x1_0003, 6, 0xf) }),
            want(op::CLEAR_DS, &cat(&[&fb(0.5), &w32(3), &w32(6), &w32(0xf)]))
        );
        assert_eq!(
            got(&mut c, |c| unsafe { nvnCommandBufferSetScissor(c, 1, 2, 3, 4) }),
            want(op::SCISSOR, &cat(&[&w32(1), &w32(2), &w32(3), &w32(4)]))
        );
        assert_eq!(
            got(&mut c, |c| unsafe { nvnCommandBufferSetDepthRange(c, 0.25, 9.0) }),
            want(op::DEPTH_RANGE, &cat(&[&fb(0.25), &fb(9.0)]))
        );
        assert_eq!(
            got(&mut c, |c| unsafe { nvnCommandBufferSetBlendColor(c, rgba.as_ptr()) }),
            want(op::BLEND_COLOR, &cat(&[&fb(1.5), &fb(-2.5), &fb(0.25), &fb(3.0)]))
        );
        assert_eq!(
            got(&mut c, |c| unsafe { nvnCommandBufferSetStencilValueMask(c, 3, 0xa5) }),
            want(op::STENCIL, &cat(&[&w32(3), &w32(0xa5), &w32(0), &w32(0), &w32(0)]))
        );
        assert_eq!(
            got(&mut c, |c| unsafe { nvnCommandBufferSetStencilMask(c, 1, 0x5a) }),
            want(op::STENCIL, &cat(&[&w32(1), &w32(0), &w32(0x5a), &w32(0), &w32(1)]))
        );
        assert_eq!(
            got(&mut c, |c| unsafe { nvnCommandBufferSetStencilRef(c, 2, 7) }),
            want(op::STENCIL, &cat(&[&w32(2), &w32(0), &w32(0), &w32(7), &w32(2)]))
        );
        assert_eq!(
            got(&mut c, |c| unsafe { nvnCommandBufferSetPolygonOffsetClamp(c, 1.5, -2.0, 3.0) }),
            want(op::POLY_OFFSET, &cat(&[&fb(1.5), &fb(-2.0), &fb(3.0)]))
        );
        assert_eq!(got(&mut c, |c| unsafe { nvnCommandBufferBarrier(c, -3) }), want(op::BARRIER, &cat(&[&w32(0xffff_fffd)])));
    }

    #[test]
    fn the_render_target_record_holds_the_struct_then_the_snapshots() {
        let _g = sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut c = fresh();
        let mut mem = vec![0u8; 8192];
        start(&mut c, &mut mem);
        let a = tex_of(MAGIC_TEX);
        let b = tex_of(MAGIC_TEX);
        let d = tex_of(MAGIC_TEX);
        let ts: [*const Tex; 2] = [&a, &b];
        let vs: [*const View; 2] = [&VIEW, &VIEW];
        let (at, n) = live(&mut c, |c| unsafe { nvnCommandBufferSetRenderTargets(c, 2, ts.as_ptr(), vs.as_ptr(), &d, &VIEW) });
        // 8 of header + 240 of p_set_rt + 3 * 128 of snapshots
        assert_eq!(n, 632);
        assert_eq!(rd32(at, 0), op::SET_RT);
        assert_eq!(rd32(at, 4), 632);
        // n, then four bytes of padding before the pointer array
        assert_eq!(rd32(at, 8), 2);
        assert_eq!(rd32(at, 12), 0);
        // the three snapshots, in order, are the objects' own bytes
        assert_eq!(rd(at, 8 + 240, 128), raw(&a, 128));
        assert_eq!(rd(at, 8 + 240 + 128, 128), raw(&b, 128));
        assert_eq!(rd(at, 8 + 240 + 256, 128), raw(&d, 128));
        // the recorded pointers are the snapshots, not the game's objects
        assert_eq!(rd64(at, 8 + 8) as usize, at.wrapping_add(8 + 240) as usize);
        assert_eq!(rd64(at, 8 + 16) as usize, at.wrapping_add(8 + 240 + 128) as usize);
        assert_eq!(rd64(at, 8 + 208) as usize, at.wrapping_add(8 + 240 + 256) as usize);
        // the views: the two colour targets and the depth target, all flagged
        assert_eq!(rd(at, 8 + 72, 16), raw(&VIEW, 16));
        assert_eq!(rd(at, 8 + 88, 16), raw(&VIEW, 16));
        assert_eq!(rd(at, 8 + 216, 16), raw(&VIEW, 16));
        assert_eq!(rd8(at, 8 + 200), 1);
        assert_eq!(rd8(at, 8 + 201), 1);
        assert_eq!(rd8(at, 8 + 232), 1);
        // the other six colour targets stay zero
        assert!(rd(at, 8 + 104, 6 * 16).iter().all(|&x| x == 0));
        assert!(rd(at, 8 + 202, 6).iter().all(|&x| x == 0));
    }

    #[test]
    fn a_render_target_count_out_of_range_is_clamped_after_its_line() {
        let _g = sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut c = fresh();
        let mut mem = vec![0u8; 8192];
        start(&mut c, &mut mem);
        let t = tex_of(MAGIC_TEX);
        let ts: [*const Tex; 1] = [&t];
        // 9: clamped to 8, so nine snapshots
        let (_, n) = live(&mut c, |c| unsafe { nvnCommandBufferSetRenderTargets(c, 9, ts.as_ptr(), std::ptr::null(), std::ptr::null(), std::ptr::null()) });
        assert_eq!(n, 8 + 240 + 9 * 128);
        // -1: clamped to 0, so one snapshot for the depth target alone
        let (_, n) = live(&mut c, |c| unsafe { nvnCommandBufferSetRenderTargets(c, -1, std::ptr::null(), std::ptr::null(), std::ptr::null(), std::ptr::null()) });
        assert_eq!(n, 8 + 240 + 128);
        // a null array of textures records null pointers
        let (at, _) = live(&mut c, |c| unsafe { nvnCommandBufferSetRenderTargets(c, 2, std::ptr::null(), std::ptr::null(), std::ptr::null(), std::ptr::null()) });
        assert_eq!(rd32(at, 8), 2);
        assert_eq!(rd64(at, 16), 0);
        assert_eq!(rd8(at, 8 + 200), 0);
        assert_eq!(rd8(at, 8 + 232), 0);
    }

    #[test]
    fn the_viewports_record_takes_only_the_four_floats_of_each() {
        let _g = sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut c = fresh();
        let mut mem = vec![0u8; 8192];
        start(&mut c, &mut mem);
        let v = [1.0f32, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 11.0, 12.0];
        let g = got(&mut c, |c| unsafe { nvnCommandBufferSetViewports(c, 2, 2, v.as_ptr()) });
        // 8 of header + 8 of first / n + 2 * 24 of payload, the last 8 of each left zero
        assert_eq!(g.len(), 400);
        assert_eq!(u32::from_le_bytes(g[0..4].try_into().unwrap()), op::VIEWPORTS);
        assert_eq!(u32::from_le_bytes(g[4..8].try_into().unwrap()), 400);
        assert_eq!(&g[8..16], &cat(&[&w32(2), &w32(2)]));
        assert_eq!(&g[16..32], &cat(&[&fb(1.0), &fb(2.0), &fb(3.0), &fb(4.0)]));
        assert_eq!(&g[32..40], &vec![0u8; 8]); // near and far of the first
        assert_eq!(&g[40..56], &cat(&[&fb(5.0), &fb(6.0), &fb(7.0), &fb(8.0)]));
        assert_eq!(&g[56..64], &vec![0u8; 8]);
        // past 16: refused, and nothing is recorded
        let before = c.cur;
        unsafe {
            nvnCommandBufferSetViewports(&mut c, 15, 2, v.as_ptr());
            nvnCommandBufferSetViewports(&mut c, 0, -1, v.as_ptr());
        }
        assert_eq!(c.cur, before);
        // exactly 16 is taken
        unsafe { nvnCommandBufferSetViewports(&mut c, 0, 16, v.as_ptr()) };
        assert_eq!(c.cur, unsafe { before.add(400) });
    }

    #[test]
    fn the_state_binds_take_only_the_states_own_bytes() {
        let _g = sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut c = fresh();
        let mut mem = vec![0u8; 8192];
        start(&mut c, &mut mem);
        let b = BlendSt { w: 0x0123_4567_89ab_cdef };
        assert_eq!(
            got(&mut c, |c| unsafe { nvnCommandBufferBindBlendState(c, &b) }),
            want(op::BIND_STATE, &cat(&[&w32(0), &w64(0x0123_4567_89ab_cdef)]))
        );
        let col = ColorSt { w: 0xdead_beef };
        assert_eq!(
            got(&mut c, |c| unsafe { nvnCommandBufferBindColorState(c, &col) }),
            want(op::BIND_STATE, &cat(&[&w32(1), &w32(0xdead_beef)]))
        );
        let m = ChMaskSt { mask: 0x0123_4567 };
        assert_eq!(
            got(&mut c, |c| unsafe { nvnCommandBufferBindChannelMaskState(c, &m) }),
            want(op::BIND_STATE, &cat(&[&w32(2), &w32(0x0123_4567)]))
        );
        // the multisample state is 10 bytes, so its record is 24 with the header
        let ms = MsSt { enable: 1, samples: 4, a2c: 1, a2c_dither: 0, raster_samples: 0, cov_mod: 0, cov2color_en: 0, cov2color_out: 0, sl_en: 1, sl_grid: 0 };
        let g = got(&mut c, |c| unsafe { nvnCommandBufferBindMultisampleState(c, &ms) });
        assert_eq!(g.len(), 24);
        assert_eq!(&g[8..12], &w32(3));
        assert_eq!(&g[12..22], &raw(&ms, 10));
        assert_eq!(&g[22..24], &vec![0u8; 2]);
        let p = PolySt { w: 0x1234_5678 };
        assert_eq!(
            got(&mut c, |c| unsafe { nvnCommandBufferBindPolygonState(c, &p) }),
            want(op::BIND_STATE, &cat(&[&w32(4), &w32(0x1234_5678)]))
        );
        let d = DsSt { w: 0xfeed_face_dead_beef };
        assert_eq!(
            got(&mut c, |c| unsafe { nvnCommandBufferBindDepthStencilState(c, &d) }),
            want(op::BIND_STATE, &cat(&[&w32(5), &w64(0xfeed_face_dead_beef)]))
        );
    }

    #[test]
    fn the_vertex_attribute_and_stream_binds_take_only_what_is_there() {
        let _g = sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut c = fresh();
        let mut mem = vec![0u8; 8192];
        start(&mut c, &mut mem);
        let st = [VaSt { w: 1 }, VaSt { w: 2 }, VaSt { w: 3 }];
        let g = got(&mut c, |c| unsafe { nvnCommandBufferBindVertexAttribState(c, 3, st.as_ptr()) });
        // 8 of header + 8 of first / n + 3 * 4 of payload: not the sixteen of the record's array
        assert_eq!(g.len(), 32);
        assert_eq!(&g[8..16], &cat(&[&w32(0), &w32(3)]));
        assert_eq!(&g[16..28], &raw(&st, 12));
        assert_eq!(&g[28..32], &vec![0u8; 4]);
        let vs = [VsSt { stride: 16, divisor: 1 }, VsSt { stride: 32, divisor: 2 }];
        let g = got(&mut c, |c| unsafe { nvnCommandBufferBindVertexStreamState(c, 2, vs.as_ptr()) });
        assert_eq!(g.len(), 32);
        assert_eq!(&g[8..16], &cat(&[&w32(0), &w32(2)]));
        assert_eq!(&g[16..32], &raw(&vs, 16));
        // out of range: refused
        let before = c.cur;
        unsafe {
            nvnCommandBufferBindVertexAttribState(&mut c, 17, st.as_ptr());
            nvnCommandBufferBindVertexStreamState(&mut c, -1, vs.as_ptr());
        }
        assert_eq!(c.cur, before);
    }

    #[test]
    fn three_vertex_buffers_take_three_ranges_and_not_sixteen() {
        let _g = sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut c = fresh();
        let mut mem = vec![0u8; 8192];
        let mut guest = vec![0u8; 64];
        start(&mut c, &mut mem);
        let rg = [
            BufRange { address: ga(&guest, 0), size: 64 },
            BufRange { address: ga(&guest, 16), size: 128 },
            BufRange { address: ga(&guest, 32), size: 256 },
        ];
        let g = got(&mut c, |c| unsafe { nvnCommandBufferBindVertexBuffers(c, 1, 3, rg.as_ptr()) });
        // 8 of header + 8 of first / n + 3 * 16 of payload = 64
        assert_eq!(g.len(), 64);
        assert_eq!(&g[8..16], &cat(&[&w32(1), &w32(3)]));
        for (k, r) in rg.iter().enumerate() {
            assert_eq!(&g[16 + k * 16..32 + k * 16], &cat(&[&w64(r.address), &w64(r.size)]));
        }
        // one bounded binding takes the short record
        let g = got(&mut c, |c| unsafe { nvnCommandBufferBindVertexBuffers(c, 5, 1, rg.as_ptr()) });
        assert_eq!(g, want(op::BIND_VBUF1, &cat(&[&w32(5), &w32(64), &w64(rg[0].address)])));
        // a null range past the limit is a clear, not a binding: nothing at all
        let before = c.cur;
        let null = BufRange { address: 0, size: 0 };
        unsafe { nvnCommandBufferBindVertexBuffers(&mut c, 16, 1, &raw const null) };
        assert_eq!(c.cur, before);
        // a real range past the limit is refused, and said
        unsafe { nvnCommandBufferBindVertexBuffers(&mut c, 16, 1, rg.as_ptr()) };
        assert_eq!(c.cur, before);
        // a size past 32 bits takes the full record even for one: prefix + one range
        let big = BufRange { address: ga(&guest, 0), size: 1u64 << 33 };
        let g = got(&mut c, |c| unsafe { nvnCommandBufferBindVertexBuffers(c, 0, 1, &raw const big) });
        assert_eq!(g.len(), 32);
        assert_eq!(&g[8..16], &cat(&[&w32(0), &w32(1)]));
        assert_eq!(&g[16..32], &cat(&[&w64(big.address), &w64(big.size)]));
    }

    #[test]
    fn the_uniform_and_storage_binds() {
        let _g = sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut c = fresh();
        let mut mem = vec![0u8; 8192];
        let mut guest = vec![0u8; 64];
        start(&mut c, &mut mem);
        let a = ga(&guest, 0);
        // stage and index inside the limits, size below 2^32: the short record
        assert_eq!(
            got(&mut c, |c| unsafe { nvnCommandBufferBindUniformBuffer(c, 4, 2, a, 32) }),
            want(op::BIND_UBO_SMALL, &cat(&[&w32(4 | 2 << 16), &w32(32), &w64(a)]))
        );
        // an index past 15 takes the full record
        assert_eq!(
            got(&mut c, |c| unsafe { nvnCommandBufferBindUniformBuffer(c, 4, 16, a, 32) }),
            want(op::BIND_UBO, &cat(&[&w32(4), &w32(16), &w64(a), &w64(32)]))
        );
        // a stage past 5 as well
        assert_eq!(
            got(&mut c, |c| unsafe { nvnCommandBufferBindUniformBuffer(c, 6, 0, a, 32) }),
            want(op::BIND_UBO, &cat(&[&w32(6), &w32(0), &w64(a), &w64(32)]))
        );
        // the plural version records one per buffer
        let rg = [BufRange { address: a, size: 16 }, BufRange { address: a + 16, size: 32 }];
        let (_, n) = live(&mut c, |c| unsafe { nvnCommandBufferBindUniformBuffers(c, 1, 3, 2, rg.as_ptr()) });
        assert_eq!(n, 48);
        // a storage buffer at slot 16 is said and still recorded
        assert_eq!(
            got(&mut c, |c| unsafe { nvnCommandBufferBindStorageBuffer(c, 5, 16, a, 64) }),
            want(op::BIND_SSBO, &cat(&[&w32(5), &w32(16), &w64(a), &w64(64)]))
        );
        let (_, n) = live(&mut c, |c| unsafe { nvnCommandBufferBindStorageBuffers(c, 5, 15, 2, rg.as_ptr()) });
        assert_eq!(n, 64);
    }

    #[test]
    fn the_handle_binds_keep_the_low_32_bits_and_the_separate_slots() {
        let _g = sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut c = fresh();
        let mut mem = vec![0u8; 8192];
        start(&mut c, &mut mem);
        // bit 32 set: the upper half never reaches the GPU
        let h = [0x1_0000_01d1u64, 0x2_0000_0002];
        let g = got(&mut c, |c| unsafe { nvnCommandBufferBindSeparateTextures(c, 1, 3, 2, h.as_ptr()) });
        assert_eq!(g, want(op::BIND_TEX, &cat(&[&w32(1), &w32(131), &w32(2), &w32(0), &w64(0), &w64(0x1d1), &w64(2)])));
        // the single version is the plural one with one handle
        let g = got(&mut c, |c| unsafe { nvnCommandBufferBindSeparateTexture(c, 2, 4, 0x1_0000_0005) });
        assert_eq!(g, want(op::BIND_TEX, &cat(&[&w32(2), &w32(132), &w32(1), &w32(0), &w64(0), &w64(5)])));
        let g = got(&mut c, |c| unsafe { nvnCommandBufferBindSeparateSampler(c, 0, 7, 9) });
        assert_eq!(g, want(op::BIND_SAMP, &cat(&[&w32(0), &w32(7), &w32(1), &w32(0), &w64(0), &w64(9)])));
        // an image handle is a texture pool index
        let one = [11u64];
        let g = got(&mut c, |c| unsafe { nvnCommandBufferBindImages(c, 5, 2, 1, one.as_ptr()) });
        assert_eq!(g, want(op::BIND_IMG, &cat(&[&w32(5), &w32(2), &w32(1), &w32(0), &w64(0), &w64(11)])));
        // a count past 32 is refused
        let before = c.cur;
        unsafe { nvnCommandBufferBindSeparateSamplers(&mut c, 0, 0, 33, h.as_ptr()) };
        assert_eq!(c.cur, before);
    }

    #[test]
    fn a_plain_draw_is_short_and_an_indirect_one_is_full() {
        let _g = sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut c = fresh();
        let mut mem = vec![0u8; 8192];
        let mut guest = vec![0u8; 64];
        start(&mut c, &mut mem);
        // DrawArrays: 8 of header + 24 of payload, ind and the multi-draw fields left out
        assert_eq!(
            got(&mut c, |c| unsafe { nvnCommandBufferDrawArrays(c, 9, 100, 50) }),
            want(op::DRAW, &cat(&[&w32(9), &w32(100), &w32(50), &w32(1), &w32(0), &[0u8; 4]]))
        );
        // DrawArraysIndirect: the whole 48, the four padding bytes before ind zero
        let ind = ga(&guest, 0);
        assert_eq!(
            got(&mut c, |c| unsafe { nvnCommandBufferDrawArraysIndirect(c, 5, ind) }),
            want(op::DRAW, &cat(&[&w32(5), &w32(0), &w32(0), &w32(1), &w32(0), &[0u8; 4], &w64(ind), &w64(0), &w32(0), &0u16.to_le_bytes(), &0u16.to_le_bytes()]))
        );
        // DrawElementsInstanced: 8 of header + 32 of payload
        let ib = ga(&guest, 16);
        assert_eq!(
            got(&mut c, |c| unsafe { nvnCommandBufferDrawElementsInstanced(c, 1, 2, 30, ib, 4, 5, 6) }),
            want(op::DRAW_IDX, &cat(&[&w32(1), &w32(2), &w32(30), &w32(4), &w32(5), &w32(6), &w64(ib)]))
        );
    }

    #[test]
    fn the_dispatches_record_the_groups_and_the_indirect_address() {
        let _g = sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut c = fresh();
        let mut mem = vec![0u8; 8192];
        let mut guest = vec![0u8; 64];
        start(&mut c, &mut mem);
        // 8 of header + 32 of payload: the three counts, four bytes of padding, then caller and ind
        assert_eq!(
            got(&mut c, |c| unsafe { nvnCommandBufferDispatchCompute(c, 1, 2, 3) }),
            want(op::DISPATCH, &cat(&[&w32(1), &w32(2), &w32(3), &w32(0), &w64(0), &w64(0)]))
        );
        let ind = ga(&guest, 0);
        assert_eq!(
            got(&mut c, |c| unsafe { nvnCommandBufferDispatchComputeIndirect(c, ind) }),
            want(op::DISPATCH, &cat(&[&w32(0), &w32(0), &w32(0), &w32(0), &w64(0), &w64(ind)]))
        );
    }

    #[test]
    fn the_pool_binds_record_the_pool_and_set_the_command_buffers_base() {
        let _g = sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut c = fresh();
        let mut mem = vec![0u8; 8192];
        start(&mut c, &mut mem);
        let p = DPool { pool: std::ptr::null(), off: 0, n: 0 };
        // A pool with no slot numbers from 0, so the base stays 0 and the record holds the pointer.
        assert_eq!(
            got(&mut c, |c| unsafe { nvnCommandBufferSetTexturePool(c, &p) }),
            want(op::SET_TEX_POOL, &cat(&[&w64(&p as *const DPool as u64)]))
        );
        assert_eq!(c.tex_base, 0);
        assert_eq!(
            got(&mut c, |c| unsafe { nvnCommandBufferSetSamplerPool(c, &p) }),
            want(op::SET_SAMP_POOL, &cat(&[&w64(&p as *const DPool as u64)]))
        );
        assert_eq!(c.samp_base, 0);
    }

    #[test]
    fn the_copy_records_hold_their_snapshot_and_region() {
        let _g = sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut c = fresh();
        let mut mem = vec![0u8; 16384];
        let mut guest = vec![0u8; 64];
        start(&mut c, &mut mem);
        let t = tex_of(MAGIC_TEX);
        let src = ga(&guest, 0);
        let (at, n) = live(&mut c, |c| unsafe { nvnCommandBufferCopyBufferToTexture(c, src, &t, &VIEW, &REGION, 7) });
        // 8 of header + 64 of p_copy_b2t + 128 of snapshot
        assert_eq!(n, 200);
        assert_eq!(rd32(at, 0), op::COPY_B2T);
        assert_eq!(rd64(at, 8), src);
        assert_eq!(rd64(at, 16) as usize, at.wrapping_add(8 + 64) as usize);
        assert_eq!(rd(at, 24, 16), raw(&VIEW, 16));
        assert_eq!(rd8(at, 40), 1);
        assert_eq!(rd(at, 44, 24), region_bytes(&REGION));
        assert_eq!(rd32(at, 68), 7);
        assert_eq!(rd(at, 72, 128), raw(&t, 128));
        // Texture to buffer: the same record with the destination in src
        let (at, n) = live(&mut c, |c| unsafe { nvnCommandBufferCopyTextureToBuffer(c, &t, std::ptr::null(), &REGION, src, 3) });
        assert_eq!(n, 200);
        assert_eq!(rd32(at, 0), op::COPY_T2B);
        assert_eq!(rd64(at, 8), src);
        assert_eq!(rd8(at, 40), 0); // no view
        // ClearTexture and its unsigned version
        let rgba = [1.0f32, 2.0, 3.0, 4.0];
        let (at, n) = live(&mut c, |c| unsafe { nvnCommandBufferClearTexture(c, &t, &VIEW, &REGION, rgba.as_ptr(), 5) });
        assert_eq!(n, 208);
        assert_eq!(rd32(at, 0), op::CLEAR_TEX);
        assert_eq!(rd8(at, 8 + 25), 0);
        assert_eq!(rd32(at, 8 + 52), 5);
        assert_eq!(rd(at, 8 + 56, 16), cat(&[&fb(1.0), &fb(2.0), &fb(3.0), &fb(4.0)]));
        let urgb = [7u32, 8, 9, 10];
        let (at, _) = live(&mut c, |c| unsafe { nvnCommandBufferClearTextureui(c, &t, std::ptr::null(), &REGION, urgb.as_ptr(), 6) });
        assert_eq!(rd8(at, 8 + 25), 1);
        assert_eq!(rd(at, 8 + 56, 16), cat(&[&w32(7), &w32(8), &w32(9), &w32(10)]));
        // Texture to texture: two snapshots
        let u = tex_of(MAGIC_TEX);
        let (at, n) = live(&mut c, |c| unsafe { nvnCommandBufferCopyTextureToTexture(c, &t, &VIEW, &REGION, &u, std::ptr::null(), &REGION, 2) });
        assert_eq!(n, 368);
        assert_eq!(rd32(at, 0), op::COPY_T2T);
        assert_eq!(rd64(at, 8) as usize, at.wrapping_add(8 + 104) as usize);
        assert_eq!(rd64(at, 16) as usize, at.wrapping_add(8 + 104 + 128) as usize);
        assert_eq!(rd8(at, 8 + 48), 1);
        assert_eq!(rd8(at, 8 + 49), 0);
        assert_eq!(rd32(at, 8 + 100), 2);
    }

    #[test]
    fn a_texture_snapshot_of_a_bad_object_is_recorded_by_the_games_pointer() {
        let _g = sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut c = fresh();
        let mut mem = vec![0u8; 8192];
        start(&mut c, &mut mem);
        let good = tex_of(MAGIC_TEX);
        let bad = tex_of(0);
        let ts: [*const Tex; 2] = [&good, &bad];
        let (at, _) = live(&mut c, |c| unsafe { nvnCommandBufferSetRenderTargets(c, 2, ts.as_ptr(), std::ptr::null(), std::ptr::null(), std::ptr::null()) });
        // the good one is the snapshot, the bad one the game's own object
        assert_eq!(rd64(at, 8 + 8) as usize, at.wrapping_add(8 + 240) as usize);
        assert_eq!(rd64(at, 8 + 16) as usize, &bad as *const Tex as usize);
        // and the snapshot still holds the object's bytes, magic and all
        assert_eq!(rd(at, 8 + 240 + 128, 4), w32(0));
    }

    #[test]
    fn the_draw_texture_moves_the_handles_to_the_pools_it_bound() {
        let _g = sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut c = fresh();
        let mut mem = vec![0u8; 8192];
        start(&mut c, &mut mem);
        let rect = cat(&[&fb(1.5), &fb(-2.5), &fb(3.5), &fb(4.5)]);
        // no bases: the handle as it is
        assert_eq!(
            got(&mut c, |c| unsafe { nvnCommandBufferDrawTexture(c, 5 | 3 << 20, &RECT, &RECT) }),
            want(op::DRAW_TEX, &cat(&[&w64(5 | 3 << 20), &rect, &rect]))
        );
        // a part that is 0 stays 0
        assert_eq!(got(&mut c, |c| unsafe { nvnCommandBufferDrawTexture(c, 0, &RECT, &RECT) }), want(op::DRAW_TEX, &cat(&[&w64(0), &rect, &rect])));
        // with bases, both halves move
        c.tex_base = 100;
        c.samp_base = 200;
        assert_eq!(
            got(&mut c, |c| unsafe { nvnCommandBufferDrawTexture(c, 5 | 3 << 20, &RECT, &RECT) }),
            want(op::DRAW_TEX, &cat(&[&w64((5 + 100) | (3 + 200) << 20), &rect, &rect]))
        );
        // only the lower 32 bits of the handle reach the GPU, and the bases still move it
        let g = got(&mut c, |c| unsafe { nvnCommandBufferDrawTexture(c, 0x1_0000_0007, &RECT, &RECT) });
        assert_eq!(g.len(), 48);
        assert_eq!(u64::from_le_bytes(g[8..16].try_into().unwrap()), 7 + 100);
    }

    #[test]
    fn the_copy_strides_write_the_record_and_the_command_buffers_field() {
        let _g = sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut c = fresh();
        let mut mem = vec![0u8; 8192];
        start(&mut c, &mut mem);
        assert_eq!(
            got(&mut c, |c| unsafe { nvnCommandBufferSetCopyRowStride(c, 256) }),
            want(op::COPY_STRIDE, &cat(&[&w64(256), &w32(0)]))
        );
        assert_eq!(c.copy_row, 256);
        assert_eq!(c.copy_img, 0);
        assert_eq!(
            got(&mut c, |c| unsafe { nvnCommandBufferSetCopyImageStride(c, -4) }),
            want(op::COPY_STRIDE, &cat(&[&w64(-4i64 as u64), &w32(1)]))
        );
        assert_eq!(c.copy_img, -4);
        assert_eq!(c.copy_row, 256);
    }

    #[test]
    fn the_copy_span_is_the_bytes_the_copy_reads() {
        let _g = sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut c = fresh();
        let mut mem = vec![0u8; 8192];
        start(&mut c, &mut mem);
        // format 0x11 is four bytes a pixel, one pixel a block
        let mut t = tex_of(MAGIC_TEX);
        t.d.format = 0x11;
        let r = CopyRegion { xoffset: 0, yoffset: 0, zoffset: 0, width: 8, height: 4, depth: 0 };
        assert_eq!(copy_span(cb(&mut c), &t, &r), 128); // 4 rows of 32 bytes, tightly packed
        c.copy_row = 64;
        assert_eq!(copy_span(cb(&mut c), &t, &r), 224);
        c.copy_row = 0;
        // The image stride counts only from the second slice on: one slice is the row stride alone.
        c.copy_img = 1000;
        assert_eq!(copy_span(cb(&mut c), &t, &r), 128);
        let deep = CopyRegion { depth: 3, ..r };
        assert_eq!(copy_span(cb(&mut c), &t, &deep), 1000 * 2 + 32 * 3 + 32);
        c.copy_img = 0;
        assert_eq!(copy_span(cb(&mut c), &t, &deep), 128 * 2 + 32 * 3 + 32);
        // an unknown format, a null region or an empty one names nothing
        t.d.format = 0;
        assert_eq!(copy_span(cb(&mut c), &t, &r), 0);
        t.d.format = 0x11;
        assert_eq!(copy_span(cb(&mut c), &t, std::ptr::null()), 0);
        assert_eq!(copy_span(cb(&mut c), std::ptr::null(), &r), 0);
        assert_eq!(copy_span(cb(&mut c), &t, &CopyRegion { width: 0, ..r }), 0);
    }

    #[test]
    fn the_mirror_asks_only_for_what_it_takes() {
        let _g = sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut c = fresh();
        let mut mem = vec![0u8; 8192];
        let mut guest = vec![0u8; 64];
        start(&mut c, &mut mem);
        let mut pool = Pool { magic: 0, flags: 0, mem: guest.as_mut_ptr(), size: 64, vp: std::ptr::null_mut(), vmode: 0 };
        let mut t = tex_of(MAGIC_TEX);
        t.d.target = TARGET_2D;
        t.d.format = 0x11;
        t.mem = guest.as_mut_ptr();
        t.pool = &mut pool;
        t.l.size = 64;
        sys::clear();
        b2t_need(&t);
        assert_eq!(sys::calls(), vec![sys::Call::PoolNeed(ga(&guest, 0), 64, "the storage of a buffer -> texture copy's destination")]);
        // each of the reasons to leave it alone
        for (what, mem, has_pool, size, samples, pflags, tflags, target) in [
            ("no storage", std::ptr::null_mut(), true, 64, 1, 0, 0, TARGET_2D),
            ("no pool", guest.as_mut_ptr(), false, 64, 1, 0, 0, TARGET_2D),
            ("no size", guest.as_mut_ptr(), true, 0, 1, 0, 0, TARGET_2D),
            ("multisample", guest.as_mut_ptr(), true, 64, 4, 0, 0, TARGET_2D),
            ("a pool the CPU cannot reach", guest.as_mut_ptr(), true, 64, 1, pool_flags::CPU_NO_ACCESS as u32, 0, TARGET_2D),
            ("a virtual pool", guest.as_mut_ptr(), true, 64, 1, pool_flags::VIRTUAL as u32, 0, TARGET_2D),
            ("an image", guest.as_mut_ptr(), true, 64, 1, 0, TEX_IMAGE, TARGET_2D),
            ("compressible", guest.as_mut_ptr(), true, 64, 1, 0, tex_flags::COMPRESSIBLE, TARGET_2D),
            ("linear", guest.as_mut_ptr(), true, 64, 1, 0, tex_flags::LINEAR, TARGET_2D),
            ("a linear render target", guest.as_mut_ptr(), true, 64, 1, 0, tex_flags::LINEAR_RENDER_TARGET, TARGET_2D),
            ("sparse", guest.as_mut_ptr(), true, 64, 1, 0, TEX_SPARSE, TARGET_2D),
            ("not 2D-like", guest.as_mut_ptr(), true, 64, 1, 0, 0, TARGET_3D),
            ("a buffer", guest.as_mut_ptr(), true, 64, 1, 0, 0, TARGET_BUFFER),
        ] {
            let mut t = t;
            let mut pool = pool;
            t.mem = mem;
            t.pool = if has_pool { &mut pool } else { std::ptr::null_mut() };
            t.l.size = size;
            t.d.samples = samples;
            pool.flags = pflags;
            t.d.flags = tflags;
            t.d.target = target;
            sys::clear();
            b2t_need(&t);
            assert!(sys::calls().is_empty(), "{what}");
        }
        // a null object asks for nothing
        sys::clear();
        b2t_need(std::ptr::null());
        assert!(sys::calls().is_empty());
    }

    // ---- the records read back with rec.rs's types ----

    #[test]
    fn the_records_read_back_as_the_payload_types() {
        let _g = sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut c = fresh();
        let mut mem = vec![0u8; 16384];
        let mut guest = vec![0u8; 64];
        start(&mut c, &mut mem);
        let a = ga(&guest, 0);

        let rgba = [1.0f32, 2.0, 3.0, 4.0];
        let (at, _) = live(&mut c, |c| unsafe { nvnCommandBufferClearColor(c, 3, rgba.as_ptr(), 7) });
        let r = unsafe { &*at.add(8).cast::<ClearColor>() };
        assert_eq!((r.index, r.mask), (3, 7));
        assert_eq!(r.rgba, rgba);

        let (at, _) = live(&mut c, |c| unsafe { nvnCommandBufferClearDepthStencil(c, 0.5, 0x1_0003, 6, 0xf) });
        let r = unsafe { &*at.add(8).cast::<ClearDs>() };
        assert_eq!((r.depth, r.depth_mask, r.stencil, r.stencil_mask), (0.5, 3, 6, 0xf));

        let vp = [1.0f32, 2.0, 3.0, 4.0, 5.0, 6.0];
        let (at, _) = live(&mut c, |c| unsafe { nvnCommandBufferSetViewports(c, 2, 2, vp.as_ptr()) });
        let r = unsafe { &*at.add(8).cast::<Viewports>() };
        assert_eq!((r.first, r.n), (2, 2));
        assert_eq!(r.v[0], [1.0, 2.0, 3.0, 4.0, 0.0, 0.0]);

        let rg = [BufRange { address: a, size: 64 }, BufRange { address: a + 16, size: 128 }, BufRange { address: a + 32, size: 256 }];
        let (at, size) = live(&mut c, |c| unsafe { nvnCommandBufferBindVertexBuffers(c, 1, 3, rg.as_ptr()) });
        let mut t = BindVbuf::default();
        let r = vbuf_rec(op::BIND_VBUF, pl8(at), &mut t);
        assert_eq!((r.first, r.n), (1, 3));
        for (k, e) in rg.iter().enumerate() {
            assert_eq!((r.r[k].address, r.r[k].size), (e.address, e.size));
        }
        assert_eq!(size, 64);
        let (at, _) = live(&mut c, |c| unsafe { nvnCommandBufferBindVertexBuffers(c, 5, 1, rg.as_ptr()) });
        let mut t = BindVbuf::default();
        let r = vbuf_rec(op::BIND_VBUF1, pl8(at), &mut t);
        assert_eq!((r.first, r.n, r.r[0].address, r.r[0].size), (5, 1, a, 64));

        let (at, _) = live(&mut c, |c| unsafe { nvnCommandBufferBindUniformBuffer(c, 4, 2, a, 32) });
        let mut t = BindBuf::default();
        let r = bind_buf_rec(op::BIND_UBO_SMALL, pl8(at), &mut t);
        assert_eq!((r.stage, r.index, r.addr, r.size), (4, 2, a, 32));
        let (at, _) = live(&mut c, |c| unsafe { nvnCommandBufferBindUniformBuffer(c, 4, 16, a, 1 << 33) });
        let mut t = BindBuf::default();
        let r = bind_buf_rec(op::BIND_UBO, pl8(at), &mut t);
        assert_eq!((r.stage, r.index, r.addr, r.size), (4, 16, a, 1 << 33));

        let h = [0x1_0000_01d1u64, 2];
        let (at, _) = live(&mut c, |c| unsafe { nvnCommandBufferBindSeparateTextures(c, 1, 3, 2, h.as_ptr()) });
        let mut t = BindHandles::default();
        let r = bind_rec(op::BIND_TEX, pl8(at), &mut t);
        assert_eq!((r.stage, r.first, r.n, r.defer, r.src), (1, 131, 2, 0, 0));
        assert_eq!(r.h[0..2], [0x1d1, 2]);

        let st = [VaSt { w: 1 }, VaSt { w: 2 }];
        let (at, _) = live(&mut c, |c| unsafe { nvnCommandBufferBindVertexAttribState(c, 2, st.as_ptr()) });
        let r = unsafe { &*at.add(8).cast::<BindVattr>() };
        assert_eq!((r.first, r.n, r.st[0], r.st[1]), (0, 2, 1, 2));
        let vs = [VsSt { stride: 16, divisor: 1 }];
        let (at, _) = live(&mut c, |c| unsafe { nvnCommandBufferBindVertexStreamState(c, 1, vs.as_ptr()) });
        let r = unsafe { &*at.add(8).cast::<BindVstream>() };
        assert_eq!((r.first, r.n, r.st[0].stride, r.st[0].divisor), (0, 1, 16, 1));

        let (at, size) = live(&mut c, |c| unsafe { nvnCommandBufferDrawArrays(c, 9, 100, 50) });
        let mut t = Draw::default();
        let d = draw_rec(pl8(at), size as u32, &mut t);
        assert_eq!((d.prim, d.first, d.count, d.instances, d.ind, d.mdi_cnt), (9, 100, 50, 1, 0, 0));
        let (at, size) = live(&mut c, |c| unsafe { nvnCommandBufferDrawArraysIndirect(c, 5, a) });
        let mut t = Draw::default();
        let d = draw_rec(pl8(at), size as u32, &mut t);
        assert_eq!((d.prim, d.instances, d.ind), (5, 1, a));
        let (at, size) = live(&mut c, |c| unsafe { nvnCommandBufferDrawElementsInstanced(c, 1, 2, 30, a + 16, 4, 5, 6) });
        let mut t = DrawIdx::default();
        let d = draw_idx_rec(pl8(at), size as u32, &mut t);
        assert_eq!((d.prim, d.itype, d.count, d.base_vertex, d.base_instance, d.instances, d.ibuf), (1, 2, 30, 4, 5, 6, a + 16));

        let (at, _) = live(&mut c, |c| unsafe { nvnCommandBufferDispatchCompute(c, 1, 2, 3) });
        let r = unsafe { &*at.add(8).cast::<Dispatch>() };
        assert_eq!((r.x, r.y, r.z, r.caller, r.ind), (1, 2, 3, 0, 0));
        let (at, _) = live(&mut c, |c| unsafe { nvnCommandBufferDispatchComputeIndirect(c, a) });
        let r = unsafe { &*at.add(8).cast::<Dispatch>() };
        assert_eq!((r.x, r.y, r.z, r.caller, r.ind), (0, 0, 0, 0, a));

        let (at, _) = live(&mut c, |c| unsafe { nvnCommandBufferSetStencilRef(c, 2, 7) });
        let r = unsafe { &*at.add(8).cast::<Stencil>() };
        assert_eq!((r.face, r.value_mask, r.mask, r.ref_, r.which), (2, 0, 0, 7, 2));

        let (at, _) = live(&mut c, |c| unsafe { nvnCommandBufferSetPolygonOffsetClamp(c, 1.5, -2.0, 3.0) });
        let r = unsafe { &*at.add(8).cast::<PolyOffset>() };
        assert_eq!((r.factor, r.units, r.clamp), (1.5, -2.0, 3.0));

        let (at, _) = live(&mut c, |c| unsafe { nvnCommandBufferSetScissor(c, 1, 2, 3, 4) });
        let r = unsafe { &*at.add(8).cast::<Scissor>() };
        assert_eq!((r.x, r.y, r.w, r.h), (1, 2, 3, 4));
        let (at, _) = live(&mut c, |c| unsafe { nvnCommandBufferSetDepthRange(c, 0.25, 9.0) });
        let r = unsafe { &*at.add(8).cast::<DepthRange>() };
        assert_eq!((r.n, r.f), (0.25, 9.0));

        let (at, _) = live(&mut c, |c| unsafe { nvnCommandBufferSetCopyRowStride(c, 256) });
        let r = unsafe { &*at.add(8).cast::<CopyStride>() };
        assert_eq!((r.stride, r.image), (256, 0));

        let (at, _) = live(&mut c, |c| unsafe { nvnCommandBufferBindProgram(c, std::ptr::null(), 3) });
        let r = unsafe { &*at.add(8).cast::<BindProgram>() };
        assert_eq!(r.stages, 3);

        let p = DPool { pool: std::ptr::null(), off: 0, n: 0 };
        let (at, _) = live(&mut c, |c| unsafe { nvnCommandBufferSetTexturePool(c, &p) });
        let r = unsafe { &*at.add(8).cast::<SetPool>() };
        assert_eq!(r.pool as usize, &p as *const DPool as usize);

        let t = tex_of(MAGIC_TEX);
        let (at, _) = live(&mut c, |c| unsafe { nvnCommandBufferCopyBufferToTexture(c, a, &t, &VIEW, &REGION, 7) });
        let r = unsafe { &*at.add(8).cast::<CopyB2T>() };
        assert_eq!(r.src, a);
        assert_eq!(r.has_view, 1);
        assert_eq!(region_of(&r.r), region_of(&REGION));
        assert_eq!(r.flags, 7);
        let (at, _) = live(&mut c, |c| unsafe { nvnCommandBufferClearTexture(c, &t, std::ptr::null(), &REGION, rgba.as_ptr(), 5) });
        let r = unsafe { &*at.add(8).cast::<ClearTex>() };
        assert_eq!(r.has_view, 0);
        assert_eq!(r.is_uint, 0);
        assert_eq!(r.mask, 5);
        assert_eq!(unsafe { r.c.f }, rgba);
        let (at, _) = live(&mut c, |c| unsafe { nvnCommandBufferCopyTextureToTexture(c, &t, &VIEW, &REGION, &t, &VIEW, &REGION, 2) });
        let r = unsafe { &*at.add(8).cast::<CopyT2T>() };
        assert_eq!((r.has_sv, r.has_dv, region_of(&r.sr), region_of(&r.dr), r.flags), (1, 1, region_of(&REGION), region_of(&REGION), 2));

        let (at, _) = live(&mut c, |c| unsafe { nvnCommandBufferDrawTexture(c, 5 | 3 << 20, &RECT, &RECT) });
        let r = unsafe { &*at.add(8).cast::<DrawTex>() };
        assert_eq!(r.h, 5 | 3 << 20);
        assert_eq!(rect_of(&r.d), rect_of(&RECT));
        assert_eq!(rect_of(&r.s), rect_of(&RECT));
    }
}
