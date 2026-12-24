//! The command-buffer functions the game binds textures, draws, sets the viewport and waits through.
//! Most map onto the record formats of [`super::commands`]; the rest are hints the host ignores.

use super::cmdbuf;
use super::cmdmem::{alloc, put_hdr};
use super::code::{self, hx, Kind};
use super::commands::{self, bind_handles};
use super::obj::{Cmd, Ev, Sync, Tex, View};
use super::rec::{
    op, AlphaRef, BindTex1, BufRange, ClearBuf, CopyRegion, CopyT2T, DepthClamp, Draw, DrawIdx, PrimRestart, RastDiscard, RenderCond, VpSwizzle,
    WaitEvent, WaitSync, BIND_TEX1_NOBASE, DM_COPY_RESOLVE,
};
use super::record::{cb, copy_view, rec, rec_draw, rec_draw_idx, rec_snap, rec_t, snap_off, tex_snap};
use std::ffi::c_int;
use std::mem::offset_of;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering::*};

/// The most draws one indirect-count multi-draw records.
const MDI_MAX: c_int = 1024;

/// A single texture bind keeps its handle 16 bytes into the record (8 of header): an engine that patches
/// its recorded commands in place finds it there.
const _: () = assert!(offset_of!(BindTex1, h) == 8 && offset_of!(BindTex1, tbase) == 16);

/// `ONCE_LOG`: one line per run per place.
macro_rules! once_log {
    ($($a:tt)*) => {{
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            crate::log!("[nvn] {}", ::core::format_args!($($a)*));
        }
    }};
}

/// `NVNboolean`: only the low 8 bits count.
const fn b8(x: u32) -> bool {
    x & 0xff != 0
}

// ---- calls and binds ----

/// A CALL record; CopyCommands is what copies.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferCallCommands(c: *mut Cmd, n: c_int, h: *const u64) {
    cmdbuf::call_lists(cb(c), n, h);
}

/// One combined handle, recorded as the hardware lays the command out. The record ends after `h`: the
/// next record follows, so only the fields inside it are written.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferBindTexture(c: *mut Cmd, st: c_int, i: c_int, h: u64) {
    let r = rec(c, op::BIND_TEX1, offset_of!(BindTex1, tbase)).cast::<BindTex1>();
    // SAFETY: rec gave the payload up to `tbase`, and stage, slot and h lie before it.
    unsafe {
        ptr::addr_of_mut!((*r).stage).write(st | BIND_TEX1_NOBASE);
        ptr::addr_of_mut!((*r).slot).write(i);
        ptr::addr_of_mut!((*r).h).write(h);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferBindTextures(c: *mut Cmd, st: c_int, first: c_int, n: c_int, h: *const u64) {
    bind_handles(c, op::BIND_TEX, st, first, n, h);
}

/// The GPU reads the handles at `h` when it executes the command, not at recording: the game records once,
/// submits repeatedly and writes the handles afterwards. The address is recorded beside them and the
/// replay reads it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferBindTexturesDeferred(c: *mut Cmd, st: c_int, first: c_int, n: c_int, h: *const u64) {
    let r = bind_handles(c, op::BIND_TEX, st, first, n, h);
    if !r.is_null() && !h.is_null() {
        // SAFETY: r is the p_bind_handles just recorded.
        unsafe {
            (*r).defer = 1;
            (*r).src = h as u64;
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferBindImage(c: *mut Cmd, st: c_int, i: c_int, h: u64) {
    bind_handles(c, op::BIND_IMG, st, i, 1, &raw const h);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferBindVertexBuffer(c: *mut Cmd, i: c_int, a: u64, n: usize) {
    let r = BufRange { address: a, size: n as u64 };
    // SAFETY: c is the game's command buffer and r holds one range.
    unsafe { commands::nvnCommandBufferBindVertexBuffers(c, i, 1, &r) };
}

// ---- draws ----

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferDrawElements(c: *mut Cmd, pr: c_int, it: c_int, n: c_int, ib: u64) {
    // SAFETY: c is the game's command buffer.
    unsafe { commands::nvnCommandBufferDrawElementsInstanced(c, pr, it, n, ib, 0, 0, 1) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferDrawElementsBaseVertex(c: *mut Cmd, pr: c_int, it: c_int, n: c_int, ib: u64, bv: c_int) {
    // SAFETY: c is the game's command buffer.
    unsafe { commands::nvnCommandBufferDrawElementsInstanced(c, pr, it, n, ib, bv, 0, 1) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferDrawArraysInstanced(c: *mut Cmd, pr: c_int, first: c_int, n: c_int, bi: c_int, inst: c_int) {
    rec_draw(c, Draw { prim: pr, first, count: n, instances: inst, base_instance: bi, ..Draw::default() });
}

/// The multi-draw's size and the stride a record names: 0 when the stride does not fit.
fn mdi_limits(max: c_int, stride: isize) -> (c_int, u16) {
    let st = if stride > 0 && stride <= 0xFFFF { stride as u16 } else { 0 };
    (max.min(MDI_MAX), st)
}

/// The address of record `i`: the game's own stride, the products wrapping as in 64 bits.
fn mdi_at(ind: u64, i: c_int, stride: isize) -> u64 {
    ind.wrapping_add((i as u64).wrapping_mul(stride as u64))
}

/// The GPU reads the draw count at `cnt`: `max` indirect draws are recorded, each naming the count's
/// address, its index and the whole multi-draw, so the replay can make it at its first record.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferMultiDrawElementsIndirectCount(
    c: *mut Cmd,
    pr: c_int,
    it: c_int,
    ib: u64,
    ind: u64,
    cnt: u64,
    max: c_int,
    stride: isize,
) {
    if max > MDI_MAX {
        once_log!("[RED] indirect-count multi-draw of up to {max} draws: only the first {MDI_MAX} are made");
    }
    let (max, st) = mdi_limits(max, stride);
    for i in 0..max {
        rec_draw_idx(
            c,
            DrawIdx {
                prim: pr,
                itype: it,
                instances: 1,
                ibuf: ib,
                ind: mdi_at(ind, i, stride),
                mdi_cnt: cnt,
                mdi_i: i,
                mdi_n: max as u16,
                mdi_stride: st,
                ..DrawIdx::default()
            },
        );
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferMultiDrawArraysIndirectCount(c: *mut Cmd, pr: c_int, ind: u64, cnt: u64, max: c_int, stride: isize) {
    if max > MDI_MAX {
        once_log!("[RED] indirect-count multi-draw of up to {max} draws: only the first {MDI_MAX} are made");
    }
    let (max, st) = mdi_limits(max, stride);
    for i in 0..max {
        rec_draw(
            c,
            Draw {
                prim: pr,
                instances: 1,
                ind: mdi_at(ind, i, stride),
                mdi_cnt: cnt,
                mdi_i: i,
                mdi_n: max as u16,
                mdi_stride: st,
                ..Draw::default()
            },
        );
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferDrawElementsIndirect(c: *mut Cmd, pr: c_int, it: c_int, ib: u64, ind: u64) {
    rec_draw_idx(c, DrawIdx { prim: pr, itype: it, instances: 1, ibuf: ib, ind, ..DrawIdx::default() });
}

// ---- viewport, scissor, depth range ----

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetViewport(c: *mut Cmd, x: c_int, y: c_int, w: c_int, h: c_int) {
    let v = [x as f32, y as f32, w as f32, h as f32];
    // SAFETY: c is the game's command buffer and v holds one viewport.
    unsafe { commands::nvnCommandBufferSetViewports(c, 0, 1, v.as_ptr()) };
}

/// Only index 0 is used by the host.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetScissors(c: *mut Cmd, first: c_int, n: c_int, r: *const c_int) {
    if first == 0 && n >= 1 {
        // SAFETY: r holds n rectangles of four ints.
        unsafe { commands::nvnCommandBufferSetScissor(c, *r, *r.add(1), *r.add(2), *r.add(3)) };
    }
    if first.wrapping_add(n) > 1 {
        once_log!("SetScissors first={first} n={n}: the host uses only index 0");
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetDepthRanges(c: *mut Cmd, first: c_int, n: c_int, r: *const f32) {
    if first == 0 && n >= 1 {
        // SAFETY: r holds n near / far pairs.
        unsafe { commands::nvnCommandBufferSetDepthRange(c, *r, *r.add(1)) };
    }
    if first.wrapping_add(n) > 1 {
        once_log!("SetDepthRanges first={first} n={n}: the host uses only index 0");
    }
}

// ---- waits and memory writes ----

/// The commands after it run once the event holds the value (EQUAL, or GEQUAL_WRAP); the replay parks the
/// waiting queue's work until then.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferWaitEvent(c: *mut Cmd, e: *const Ev, m: c_int, v: u32) {
    let r = rec_t::<WaitEvent>(c, op::WAIT_EVENT);
    // SAFETY: e is the event object the game gave and r is a p_wait_event.
    unsafe { *r = WaitEvent { val: (*e).val, mode: m as u32, value: v } };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferWaitSync(c: *mut Cmd, s: *const Sync) {
    // SAFETY: r is a p_wait_sync.
    unsafe { *rec_t::<WaitSync>(c, op::WAIT_SYNC) = WaitSync { sync: s } };
}

/// Writes `v` to `a` when the GPU reaches this point: an event write in the record of SignalEvent.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferReportValue(c: *mut Cmd, v: u32, a: u64) {
    code::bind(Kind::Report, a, 4);
    let p = alloc(cb(c), 24);
    put_hdr(p, op::SIGNAL_EVENT, 24);
    // SAFETY: p is a 24-byte record.
    unsafe {
        p.add(8).cast::<u64>().write_unaligned(a);
        p.add(16).cast::<u32>().write_unaligned(super::obj::signal_mode::WRITE);
        p.add(20).cast::<u32>().write_unaligned(v);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferClearBuffer(c: *mut Cmd, a: u64, n: usize, v: u32) {
    code::bind(Kind::Clear, a, n as u64);
    // SAFETY: r is a p_clear_buf.
    unsafe { *rec_t::<ClearBuf>(c, op::CLEAR_BUF) = ClearBuf { addr: a, size: n as u64, value: v, _pad: 0 } };
}

// ---- render condition and fixed state ----

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetRenderEnable(c: *mut Cmd, en: u32) {
    let mode = if b8(en) { 2 } else { 3 };
    // SAFETY: r is a p_render_cond.
    unsafe { *rec_t::<RenderCond>(c, op::RENDER_COND) = RenderCond { mode, pad: 0, addr: 0 } };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetRenderEnableConditional(c: *mut Cmd, m: c_int, a: u64) {
    code::bind(Kind::Cond, a, 0);
    // SAFETY: r is a p_render_cond.
    unsafe { *rec_t::<RenderCond>(c, op::RENDER_COND) = RenderCond { mode: m & 1, pad: 0, addr: a } };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetDepthClamp(c: *mut Cmd, en: u32) {
    // SAFETY: r is a p_depth_clamp.
    unsafe { (*rec_t::<DepthClamp>(c, op::DEPTH_CLAMP)).on = c_int::from(b8(en)) };
}

/// Per viewport the source of clip x, y, z, w (NVNviewportSwizzle), XOR the identity so 0 is unchanged.
/// The replay applies it to the viewport. `n` 0 still makes a record.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetViewportSwizzles(c: *mut Cmd, first: c_int, n: c_int, s: *const c_int) {
    if n < 0 || first < 0 || i64::from(first) + i64::from(n) > 16 {
        crate::log!("[RED] SetViewportSwizzles first={first} n={n}");
        return;
    }
    let r = rec_t::<VpSwizzle>(c, op::VP_SWIZZLE);
    // SAFETY: r is a p_vp_swizzle, s holds 4 * n swizzles and n is at most 16.
    unsafe {
        (*r).first = first;
        (*r).n = n;
        for i in 0..n as usize {
            for k in 0..4 {
                (*r).sw[i][k] = ((*s.add(4 * i + k) ^ 2 * k as c_int) & 7) as u8;
            }
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetAlphaRef(c: *mut Cmd, r: f32) {
    // SAFETY: r is a p_alpha_ref.
    unsafe { (*rec_t::<AlphaRef>(c, op::ALPHA_REF)).ref_ = r };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetLineWidth(_c: *mut Cmd, w: f32) {
    if w != 1.0 {
        once_log!("SetLineWidth {w:.2}: Metal has only 1-pixel lines");
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetPointSize(_c: *mut Cmd, _s: f32) {
    once_log!("SetPointSize: the point size comes from the shader");
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetPrimitiveRestart(c: *mut Cmd, en: u32, idx: c_int) {
    // SAFETY: r is a p_prim_restart.
    unsafe { *rec_t::<PrimRestart>(c, op::PRIM_RESTART) = PrimRestart { on: u32::from(b8(en)), index: idx as u32 } };
}

/// Draws after it run their vertex stage only; the replay rasterizes nothing.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetRasterizerDiscard(c: *mut Cmd, en: u32) {
    // SAFETY: r is a p_rast_discard.
    unsafe { (*rec_t::<RastDiscard>(c, op::RAST_DISCARD)).on = c_int::from(b8(en)) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetSampleMask(_c: *mut Cmd, m: c_int) {
    if (m & 0xffff) != 0xffff {
        once_log!("SetSampleMask {}: ignored by the host for now", hx(u64::from(m as u32)));
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetConservativeRasterEnable(_c: *mut Cmd, en: u32) {
    if b8(en) {
        once_log!("SetConservativeRasterEnable on: ignored by the host for now");
    }
}

// ---- hints the host does not need ----

/// A tiled cache hint.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetTiledCacheAction(_c: *mut Cmd, _a: c_int) {}

/// A discarded target's contents are undefined afterwards, so keeping them is correct.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferDiscardColor(_c: *mut Cmd, _i: c_int) {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferDiscardDepthStencil(_c: *mut Cmd) {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetTiledCacheTileSize(_c: *mut Cmd, _w: c_int, _h: c_int) {}

/// Colour compression hints.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetColorReductionEnable(_c: *mut Cmd, _en: u32) {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetColorReductionThresholds(_c: *mut Cmd, _cls: c_int, _t: *const c_int) {}

// ---- resolves ----

/// Resolves a whole multisample texture into a single-sample one: a texture copy with DM_COPY_RESOLVE.
fn rec_downsample(c: *mut Cmd, s: *const Tex, sv: *const View, d: *const Tex, dv: *const View) {
    let o = rec_snap::<CopyT2T>(c, op::COPY_T2T, 2);
    // SAFETY: o is a p_copy_t2t followed by two snapshot slots; sv and dv are the game's views or null,
    // and a non-null snapshot pointer is a whole texture object.
    unsafe {
        (*o).src = tex_snap(o.cast(), snap_off::<CopyT2T>(), 0, s);
        (*o).dst = tex_snap(o.cast(), snap_off::<CopyT2T>(), 1, d);
        copy_view(&raw mut (*o).sv, &raw mut (*o).has_sv, sv);
        copy_view(&raw mut (*o).dv, &raw mut (*o).has_dv, dv);
        let whole = |t: *const Tex| CopyRegion {
            xoffset: 0,
            yoffset: 0,
            zoffset: 0,
            width: (*t).d.width as c_int,
            height: (*t).d.height as c_int,
            depth: 1,
        };
        if !(*o).src.is_null() {
            (*o).sr = whole((*o).src);
        }
        if !(*o).dst.is_null() {
            (*o).dr = whole((*o).dst);
        }
        (*o).flags = DM_COPY_RESOLVE;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferDownsample(c: *mut Cmd, s: *const Tex, d: *const Tex) {
    rec_downsample(c, s, ptr::null(), d, ptr::null());
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferDownsampleTextureView(c: *mut Cmd, s: *const Tex, sv: *const View, d: *const Tex, dv: *const View) {
    rec_downsample(c, s, sv, d, dv);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::nvn::obj::{pool_flags, Pool, MAGIC_CMD, MAGIC_TEX};
    use crate::gfx::nvn::sys::{self, Call};

    /// A command buffer recording into `mem`.
    fn start(mem: &mut [u8]) -> Cmd {
        let mut c = Cmd {
            magic: MAGIC_CMD,
            recording: 0,
            cur: ptr::null_mut(),
            nvn_flag10: 0,
            end: ptr::null_mut(),
            begin: ptr::null_mut(),
            cb: None,
            cb_data: ptr::null_mut(),
            dev: ptr::null_mut(),
            used: 0,
            tex_base: 0,
            samp_base: 0,
            ctl_size: 0,
            copy_row: 0,
            copy_img: 0,
        };
        let p = Pool { magic: 0, flags: 0, mem: mem.as_mut_ptr(), size: mem.len() as u64, vp: ptr::null_mut(), vmode: 0 };
        // SAFETY: c is the test's command buffer and p is a pool of mem.
        unsafe {
            cmdbuf::nvnCommandBufferInitialize(&mut c, ptr::null_mut());
            cmdbuf::nvnCommandBufferAddCommandMemory(&mut c, &p, 0, mem.len());
            cmdbuf::nvnCommandBufferBeginRecording(&mut c);
        }
        c
    }

    /// The bytes `f` wrote.
    fn got(c: &mut Cmd, f: impl FnOnce(*mut Cmd)) -> Vec<u8> {
        let at = c.cur;
        f(c);
        // SAFETY: the records written lie between at and c.cur.
        unsafe { std::slice::from_raw_parts(at, c.cur.offset_from(at) as usize).to_vec() }
    }

    /// A record as the C writes it.
    fn want(op: u32, payload: &[u8]) -> Vec<u8> {
        let size = (8 + payload.len() + 7) & !7;
        let mut v = vec![0u8; size];
        v[0..4].copy_from_slice(&op.to_le_bytes());
        v[4..8].copy_from_slice(&(size as u32).to_le_bytes());
        v[8..8 + payload.len()].copy_from_slice(payload);
        v
    }

    fn i(v: i32) -> [u8; 4] {
        v.to_le_bytes()
    }
    fn q(v: u64) -> [u8; 8] {
        v.to_le_bytes()
    }
    fn f(v: f32) -> [u8; 4] {
        v.to_le_bytes()
    }
    fn cat(p: &[&[u8]]) -> Vec<u8> {
        p.concat()
    }

    fn lock() -> std::sync::MutexGuard<'static, ()> {
        sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn a_single_texture_bind_ends_after_its_handle_and_leaves_the_next_record() {
        let _g = lock();
        let mut mem = vec![0xEEu8; 4096];
        let mut c = start(&mut mem);
        let both = got(&mut c, |c| unsafe {
            nvnCommandBufferBindTexture(c, 1, 7, 0x1234_5678_9abc_def0);
            nvnCommandBufferSetAlphaRef(c, 0.5);
        });
        // 8 header + offsetof(tbase) = 16, so 24 bytes; the stage carries 0x100.
        let first = want(op::BIND_TEX1, &cat(&[&i(0x101), &i(7), &q(0x1234_5678_9abc_def0)]));
        assert_eq!(first.len(), 24);
        assert_eq!(&first[16..24], &q(0x1234_5678_9abc_def0));
        assert_eq!(both, cat(&[&first, &want(op::ALPHA_REF, &f(0.5))]));
    }

    #[test]
    fn the_handle_binds() {
        let _g = lock();
        let mut mem = vec![0u8; 4096];
        let mut c = start(&mut mem);
        let h = [0x1_0000_0005u64, 0x2_0000_0006];
        let plain = got(&mut c, |c| unsafe { nvnCommandBufferBindTextures(c, 2, 3, 2, h.as_ptr()) });
        let body = |defer: i32, src: u64| cat(&[&i(2), &i(3), &i(2), &i(defer), &q(src), &q(5), &q(6)]);
        assert_eq!(plain, want(op::BIND_TEX, &body(0, 0)));
        let deferred = got(&mut c, |c| unsafe { nvnCommandBufferBindTexturesDeferred(c, 2, 3, 2, h.as_ptr()) });
        assert_eq!(deferred, want(op::BIND_TEX, &body(1, h.as_ptr() as u64)));
        // A bad count records nothing, and a null address is not marked deferred.
        assert!(got(&mut c, |c| unsafe { nvnCommandBufferBindTexturesDeferred(c, 2, 3, 33, h.as_ptr()) }).is_empty());
        let none = got(&mut c, |c| unsafe { nvnCommandBufferBindTexturesDeferred(c, 2, 3, 0, ptr::null()) });
        assert_eq!(none, want(op::BIND_TEX, &cat(&[&i(2), &i(3), &i(0), &i(0), &q(0)])));
        let img = got(&mut c, |c| unsafe { nvnCommandBufferBindImage(c, 5, 4, 0x7_0000_0009) });
        assert_eq!(img, want(op::BIND_IMG, &cat(&[&i(5), &i(4), &i(1), &i(0), &q(0), &q(9)])));
    }

    #[test]
    fn a_single_vertex_buffer_takes_the_short_record() {
        let _g = lock();
        let mut mem = vec![0u8; 4096];
        let mut c = start(&mut mem);
        let v = got(&mut c, |c| unsafe { nvnCommandBufferBindVertexBuffer(c, 3, 0x1000, 0x80) });
        assert_eq!(v, want(op::BIND_VBUF1, &cat(&[&i(3), &i(0x80), &q(0x1000)])));
    }

    #[test]
    fn the_call_record_names_each_list() {
        let _g = lock();
        let mut mem = vec![0u8; 4096];
        let mut c = start(&mut mem);
        let h = [0x1122u64, 0x3344];
        let v = got(&mut c, |c| unsafe { nvnCommandBufferCallCommands(c, 2, h.as_ptr()) });
        assert_eq!(v, cat(&[&want(op::CALL, &q(0x1122)), &want(op::CALL, &q(0x3344))]));
    }

    /// The payload of a full indexed draw (56 bytes) or its short form (32).
    fn idx(p: [i32; 6], ib: u64, rest: Option<(u64, u64, i32, u16, u16)>) -> Vec<u8> {
        let mut v: Vec<u8> = p.iter().flat_map(|&x| i(x)).collect();
        v.extend(q(ib));
        if let Some((ind, cnt, mi, n, st)) = rest {
            v.extend(cat(&[&q(ind), &q(cnt), &i(mi), &n.to_le_bytes(), &st.to_le_bytes()]));
        }
        v
    }

    /// The payload of a full array draw (48 bytes) or its short form (24); the padding before `ind` is 0.
    fn arr(p: [i32; 5], rest: Option<(u64, u64, i32, u16, u16)>) -> Vec<u8> {
        let mut v: Vec<u8> = p.iter().flat_map(|&x| i(x)).collect();
        v.extend([0; 4]);
        if let Some((ind, cnt, mi, n, st)) = rest {
            v.extend(cat(&[&q(ind), &q(cnt), &i(mi), &n.to_le_bytes(), &st.to_le_bytes()]));
        }
        v
    }

    #[test]
    fn the_draws() {
        let _g = lock();
        let mut mem = vec![0u8; 4096];
        let mut c = start(&mut mem);
        let v = got(&mut c, |c| unsafe { nvnCommandBufferDrawElements(c, 4, 2, 36, 0x9000) });
        assert_eq!(v, want(op::DRAW_IDX, &idx([4, 2, 36, 0, 0, 1], 0x9000, None)));
        let v = got(&mut c, |c| unsafe { nvnCommandBufferDrawElementsBaseVertex(c, 4, 1, 3, 0x9000, -5) });
        assert_eq!(v, want(op::DRAW_IDX, &idx([4, 1, 3, -5, 0, 1], 0x9000, None)));
        let v = got(&mut c, |c| unsafe { nvnCommandBufferDrawArraysInstanced(c, 4, 10, 6, 2, 3) });
        assert_eq!(v, want(op::DRAW, &arr([4, 10, 6, 3, 2], None)));
        let v = got(&mut c, |c| unsafe { nvnCommandBufferDrawElementsIndirect(c, 4, 1, 0x9000, 0x5000) });
        assert_eq!(v, want(op::DRAW_IDX, &idx([4, 1, 0, 0, 0, 1], 0x9000, Some((0x5000, 0, 0, 0, 0)))));
    }

    #[test]
    fn a_draw_writes_nothing_past_its_record() {
        let _g = lock();
        let mut mem = vec![0xEEu8; 16384];
        let mut c = start(&mut mem);
        let v = got(&mut c, |c| unsafe {
            nvnCommandBufferDrawElements(c, 4, 2, 36, 0x9000);
            nvnCommandBufferDrawArraysInstanced(c, 4, 0, 3, 0, 1);
        });
        // SAFETY: the memory goes on past what the draws wrote.
        let after = unsafe { std::slice::from_raw_parts(c.cur, 4096) };
        assert_eq!(v.len(), 40 + 32);
        assert!(after.iter().all(|&b| b == 0xEE));
    }

    #[test]
    fn the_multi_draws_record_their_limits() {
        let _g = lock();
        let mut mem = vec![0u8; 1 << 17];
        let mut c = start(&mut mem);
        let v = got(&mut c, |c| unsafe { nvnCommandBufferMultiDrawElementsIndirectCount(c, 4, 1, 0x9000, 0x5000, 0x6000, 2, 20) });
        assert_eq!(
            v,
            cat(&[
                &want(op::DRAW_IDX, &idx([4, 1, 0, 0, 0, 1], 0x9000, Some((0x5000, 0x6000, 0, 2, 20)))),
                &want(op::DRAW_IDX, &idx([4, 1, 0, 0, 0, 1], 0x9000, Some((0x5014, 0x6000, 1, 2, 20)))),
            ])
        );
        // A stride past 0xFFFF is recorded as 0, the address still uses it; a negative one wraps.
        for (stride, second) in [(0x1_0000isize, 0x1_5000u64), (-16, 0x4FF0), (0, 0x5000)] {
            let v = got(&mut c, |c| unsafe { nvnCommandBufferMultiDrawArraysIndirectCount(c, 4, 0x5000, 0x6000, 2, stride) });
            assert_eq!(
                v,
                cat(&[
                    &want(op::DRAW, &arr([4, 0, 0, 1, 0], Some((0x5000, 0x6000, 0, 2, 0)))),
                    &want(op::DRAW, &arr([4, 0, 0, 1, 0], Some((second, 0x6000, 1, 2, 0)))),
                ]),
                "stride {stride}"
            );
        }
        let v = got(&mut c, |c| unsafe { nvnCommandBufferMultiDrawArraysIndirectCount(c, 4, 0x5000, 0x6000, 2, 0xFFFF) });
        assert_eq!(&v[54..56], &0xFFFFu16.to_le_bytes());
        assert!(got(&mut c, |c| unsafe { nvnCommandBufferMultiDrawArraysIndirectCount(c, 4, 0x5000, 0x6000, -1, 16) }).is_empty());
        let v = got(&mut c, |c| unsafe { nvnCommandBufferMultiDrawArraysIndirectCount(c, 4, 0x5000, 0x6000, 5000, 16) });
        assert_eq!(v.len(), 1024 * 56);
        let last = want(op::DRAW, &arr([4, 0, 0, 1, 0], Some((0x5000 + 1023 * 16, 0x6000, 1023, 1024, 16))));
        assert_eq!(&v[1023 * 56..], &last[..]);
    }

    #[test]
    fn viewport_scissor_and_depth_range_use_index_0_only() {
        let _g = lock();
        let mut mem = vec![0u8; 4096];
        let mut c = start(&mut mem);
        let v = got(&mut c, |c| unsafe { nvnCommandBufferSetViewport(c, -1, 2, 640, 360) });
        let mut body = cat(&[&i(0), &i(1), &f(-1.0), &f(2.0), &f(640.0), &f(360.0)]);
        body.resize(8 + 16 * 24, 0);
        assert_eq!(v, want(op::VIEWPORTS, &body));
        let r = [1, 2, 3, 4, 5, 6, 7, 8];
        let v = got(&mut c, |c| unsafe { nvnCommandBufferSetScissors(c, 0, 2, r.as_ptr()) });
        assert_eq!(v, want(op::SCISSOR, &cat(&[&i(1), &i(2), &i(3), &i(4)])));
        let d = [0.25f32, 0.75, 0.0, 1.0];
        let v = got(&mut c, |c| unsafe { nvnCommandBufferSetDepthRanges(c, 0, 2, d.as_ptr()) });
        assert_eq!(v, want(op::DEPTH_RANGE, &cat(&[&f(0.25), &f(0.75)])));
        for (first, n) in [(1, 1), (0, 0), (0, -1)] {
            assert!(got(&mut c, |c| unsafe { nvnCommandBufferSetScissors(c, first, n, r.as_ptr()) }).is_empty());
            assert!(got(&mut c, |c| unsafe { nvnCommandBufferSetDepthRanges(c, first, n, d.as_ptr()) }).is_empty());
        }
    }

    #[test]
    fn waits_and_memory_writes() {
        let _g = lock();
        let mut mem = vec![0u8; 4096];
        let mut c = start(&mut mem);
        let mut word = 0u32;
        let e = Ev { magic: 0, val: &mut word };
        let v = got(&mut c, |c| unsafe { nvnCommandBufferWaitEvent(c, &e, 1, 0xfeed) });
        assert_eq!(v, want(op::WAIT_EVENT, &cat(&[&q(e.val as u64), &i(1), &i(0xfeed)])));
        let s = Sync { magic: 0, fenced: 0, fence: 0 };
        let v = got(&mut c, |c| unsafe { nvnCommandBufferWaitSync(c, &s) });
        assert_eq!(v, want(op::WAIT_SYNC, &q(&s as *const Sync as u64)));
        let v = got(&mut c, |c| unsafe { nvnCommandBufferReportValue(c, 42, 0x7000) });
        assert_eq!(v, want(op::SIGNAL_EVENT, &cat(&[&q(0x7000), &i(0), &i(42)])));
        let v = got(&mut c, |c| unsafe { nvnCommandBufferClearBuffer(c, 0x7000, 0x40, 0xabcd) });
        assert_eq!(v, want(op::CLEAR_BUF, &cat(&[&q(0x7000), &q(0x40), &i(0xabcd), &i(0)])));
    }

    #[test]
    fn the_addresses_are_noted_in_a_shader_code_pool() {
        let _g = lock();
        let mut mem = vec![0u8; 4096];
        let mut code_mem = vec![0u8; 0x1000];
        let mut c = start(&mut mem);
        let at = code_mem.as_mut_ptr() as u64;
        let p = Pool { magic: 0, flags: pool_flags::SHADER_CODE as u32, mem: code_mem.as_mut_ptr(), size: 0x1000, vp: ptr::null_mut(), vmode: 0 };
        code::add(&p);
        sys::clear();
        // SAFETY: c is the test's command buffer.
        unsafe {
            nvnCommandBufferReportValue(&mut c, 1, at);
            nvnCommandBufferClearBuffer(&mut c, at + 16, 32, 0);
            nvnCommandBufferSetRenderEnableConditional(&mut c, 1, at + 64);
        }
        code::del(&p);
        let need: Vec<(u64, u64)> = sys::calls()
            .iter()
            .filter_map(|c| match *c {
                Call::PoolNeed(a, n, _) => Some((a, n)),
                _ => None,
            })
            .collect();
        // The report takes 4 bytes, the clear its own length, the condition the pool's rest.
        assert_eq!(need, [(at, 4), (at + 16, 32), (at + 64, 0x1000 - 64)]);
    }

    #[test]
    fn the_render_condition_and_fixed_state() {
        let _g = lock();
        let mut mem = vec![0u8; 4096];
        let mut c = start(&mut mem);
        let cond = |mode: i32, addr: u64| want(op::RENDER_COND, &cat(&[&i(mode), &i(0), &q(addr)]));
        for (en, mode) in [(1u32, 2), (0x100, 3), (0, 3), (0x180, 2)] {
            assert_eq!(got(&mut c, |c| unsafe { nvnCommandBufferSetRenderEnable(c, en) }), cond(mode, 0), "{en:#x}");
        }
        for (m, mode) in [(0, 0), (1, 1), (2, 0), (3, 1)] {
            assert_eq!(got(&mut c, |c| unsafe { nvnCommandBufferSetRenderEnableConditional(c, m, 0x8000) }), cond(mode, 0x8000));
        }
        for (en, on) in [(1u32, 1), (0x100, 0), (0x101, 1)] {
            assert_eq!(got(&mut c, |c| unsafe { nvnCommandBufferSetDepthClamp(c, en) }), want(op::DEPTH_CLAMP, &i(on)));
            assert_eq!(got(&mut c, |c| unsafe { nvnCommandBufferSetRasterizerDiscard(c, en) }), want(op::RAST_DISCARD, &i(on)));
            let v = got(&mut c, |c| unsafe { nvnCommandBufferSetPrimitiveRestart(c, en, -1) });
            assert_eq!(v, want(op::PRIM_RESTART, &cat(&[&i(on), &i(-1)])));
        }
    }

    #[test]
    fn viewport_swizzles_are_xored_with_the_identity() {
        let _g = lock();
        let mut mem = vec![0u8; 4096];
        let mut c = start(&mut mem);
        // Viewport 0 is the identity, viewport 1 flips y (NEGATIVE_Y = 3) and has a high bit that is masked.
        let s = [0, 2, 4, 6, 8, 3, 4, 7];
        let v = got(&mut c, |c| unsafe { nvnCommandBufferSetViewportSwizzles(c, 2, 2, s.as_ptr()) });
        let mut body = cat(&[&i(2), &i(2), &[0, 0, 0, 0], &[0, 1, 0, 1]]);
        body.resize(8 + 64, 0);
        assert_eq!(v, want(op::VP_SWIZZLE, &body));
        let v = got(&mut c, |c| unsafe { nvnCommandBufferSetViewportSwizzles(c, 16, 0, ptr::null()) });
        let mut body = cat(&[&i(16), &i(0)]);
        body.resize(8 + 64, 0);
        assert_eq!(v, want(op::VP_SWIZZLE, &body));
        for (first, n) in [(-1, 1), (0, -1), (16, 1), (i32::MAX, 2)] {
            assert!(got(&mut c, |c| unsafe { nvnCommandBufferSetViewportSwizzles(c, first, n, s.as_ptr()) }).is_empty());
        }
    }

    #[test]
    fn the_hints_record_nothing() {
        let _g = lock();
        let mut mem = vec![0u8; 4096];
        let mut c = start(&mut mem);
        let v = got(&mut c, |c| unsafe {
            nvnCommandBufferSetLineWidth(c, 2.0);
            nvnCommandBufferSetPointSize(c, 2.0);
            nvnCommandBufferSetSampleMask(c, 0);
            nvnCommandBufferSetConservativeRasterEnable(c, 1);
            nvnCommandBufferSetTiledCacheAction(c, 1);
            nvnCommandBufferDiscardColor(c, 0);
            nvnCommandBufferDiscardDepthStencil(c);
            nvnCommandBufferSetTiledCacheTileSize(c, 1, 1);
            nvnCommandBufferSetColorReductionEnable(c, 1);
            nvnCommandBufferSetColorReductionThresholds(c, 0, ptr::null());
        });
        assert!(v.is_empty());
    }

    #[test]
    fn a_downsample_is_a_resolving_copy_of_the_whole_textures() {
        let _g = lock();
        let mut mem = vec![0u8; 8192];
        let mut c = start(&mut mem);
        let mut s = Tex::new();
        (s.magic, s.d.width, s.d.height) = (MAGIC_TEX, 320, 200);
        let mut d = s;
        d.d.width = 64;
        let view = View::new();
        let v = got(&mut c, |c| unsafe { nvnCommandBufferDownsampleTextureView(c, &s, &view, &d, ptr::null()) });
        // The struct rounded up to 8, then the two snapshots of 0x80 bytes.
        let at = 8 + snap_off::<CopyT2T>();
        assert_eq!(v.len(), at + 256);
        let rd = |o: usize| u64::from_le_bytes(v[8 + o..16 + o].try_into().unwrap());
        let base = c.cur as u64 - v.len() as u64 + at as u64;
        assert_eq!((rd(0), rd(8)), (base, base + 128));
        let off = |o: usize| 8 + o;
        assert_eq!(v[off(offset_of!(CopyT2T, has_sv))], 1);
        assert_eq!(v[off(offset_of!(CopyT2T, has_dv))], 0);
        let ints = |o: usize, n: usize| (0..n).map(|k| i32::from_le_bytes(v[off(o) + 4 * k..off(o) + 4 * k + 4].try_into().unwrap())).collect::<Vec<_>>();
        assert_eq!(ints(offset_of!(CopyT2T, sr), 6), [0, 0, 0, 320, 200, 1]);
        assert_eq!(ints(offset_of!(CopyT2T, dr), 6), [0, 0, 0, 64, 200, 1]);
        assert_eq!(ints(offset_of!(CopyT2T, flags), 1), [0x4000_0000]);
        // A null texture: a null snapshot and a region left 0.
        let v = got(&mut c, |c| unsafe { nvnCommandBufferDownsample(c, ptr::null(), &d) });
        let ints = |o: usize, n: usize| v[8 + o..8 + o + 4 * n].to_vec();
        assert_eq!(&v[8..16], &q(0));
        assert_eq!(ints(offset_of!(CopyT2T, sr), 6), vec![0; 24]);
        assert_eq!(v[8 + offset_of!(CopyT2T, has_sv)], 0);
    }
}
