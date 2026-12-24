//! Whether a draw must end or may keep the open pass (`vka_draw.c`: `rp_keeps`, `bar_hazard`, the depth
//! questions, `ub_hazard`). Every walked result here comes from the draw's walk.

use super::push::{shader, POOL_READS};
use super::table::Walk;
use super::ubq::Ubq;
use crate::gfx::bind::{what, NSTAGE};
use crate::gfx::nvn::draw_state::DState;
use crate::gfx::nvn::rec;
use crate::gfx::shader::types::Shader;
use crate::gfx::vk::*;
use crate::vlog;
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};

/// Stages whose fragment stage is left out with rasterizer discard.
fn runs<'a>(sh: &[*mut Shader; NSTAGE], st: usize, rast_discard: bool) -> Option<&'a Shader> {
    if st == 1 && rast_discard { None } else { shader(sh, st) }
}

/// The questions of a draw's sampled textures: `in_pass` is 1 for a colour attachment of the open pass,
/// 2 for its depth / stencil attachment.
fn samples(walk: &Walk, st: usize, mut pred: impl FnMut(i32, u8) -> bool) -> bool {
    walk.results(st).iter().any(|r| (r.what == what::TEX || r.what == what::TBUF) && r.tid != 0 && pred(r.tid, r.dim))
}

/// `bar_hazard`, after a game barrier taken inside the pass: the draw needs the pass ended first.
pub fn bar_hazard(walk: &Walk, sh: &[*mut Shader; NSTAGE], rast_discard: bool, draw_writes: impl FnOnce() -> bool, mut in_pass: impl FnMut(i32, u8) -> i32) -> bool {
    // target 5: `draw_writes`
    if draw_writes() {
        return true;
    }
    for st in 0..NSTAGE {
        if runs(sh, st, rast_discard).is_none() {
            continue;
        }
        if walk.pool[st] & POOL_READS != 0 || walk.n[st] < 0 {
            return true;
        }
        if samples(walk, st, |t, d| in_pass(t, d) != 0) {
            return true;
        }
    }
    false
}

/// `depth_sampled`: a stage samples the pass's depth / stencil attachment.
pub fn depth_sampled(walk: &Walk, sh: &[*mut Shader; NSTAGE], rast_discard: bool, mut in_pass: impl FnMut(i32, u8) -> i32) -> bool {
    (0..NSTAGE).any(|st| runs(sh, st, rast_discard).is_some() && samples(walk, st, |t, d| in_pass(t, d) == 2))
}

/// `depth_writes_d`: the draw writes the open pass's depth attachment (`df` its format).
pub fn depth_writes_d(d: &DState, df: VkFormat) -> bool {
    d.rast_discard == 0 && df != VK_FORMAT_UNDEFINED && d.ds.dt() != 0 && d.ds.dw() != 0
}

/// `depth_writes`: depth or stencil.
pub fn depth_writes(d: &DState, df: VkFormat, sf: VkFormat) -> bool {
    depth_writes_d(d, df) || (d.rast_discard == 0 && sf != VK_FORMAT_UNDEFINED && d.ds.st() != 0 && (d.st_wmask[0] != 0 || d.st_wmask[1] != 0))
}

/// The fragment shaders already logged by [`dloop_note`].
#[derive(Default)]
pub struct DloopSeen {
    keys: [u64; 16],
    n: usize,
}

/// `dloop_keep_note`: once per fragment shader (16 of them), a draw that reads and writes depth and keeps
/// the pass open. The line to log, if this shader is new.
pub fn dloop_line(seen: &mut DloopSeen, key: u64, width: u32, height: u32, fb_loop: bool) -> Option<String> {
    if seen.keys[..seen.n].contains(&key) || seen.n >= seen.keys.len() {
        return None;
    }
    seen.keys[seen.n] = key;
    seen.n += 1;
    let how = if fb_loop { "pass kept open without R.dread" } else { "pass kept open without R.dread (DM_VK_DLOOP_KEEP=1, no fb_loop ext)" };
    Some(format!(
        "depth feedback loop keep-pass: fragment {key:016x} samples and writes depth ({width} x {height}): {how} ({} shaders so far)",
        seen.n
    ))
}

pub fn dloop_note(seen: &mut DloopSeen, fs: *const Shader, width: u32, height: u32, fb_loop: bool) {
    // SAFETY: a shader lives as long as the process.
    let key = unsafe { fs.as_ref() }.map_or(0, |s| s.key);
    if let Some(line) = dloop_line(seen, key, width, height, fb_loop) {
        vlog!("{line}");
    }
}

/// The device's limits and the address questions of [`ub_hazard`].
pub trait Addr {
    fn sb_range(&mut self) -> u64;
    fn ub_range(&mut self) -> u64;
    /// `vka_tex_gw_read` without bytes: the range as the GPU sees it is known.
    fn gw_known(&mut self, addr: u64, n: u64) -> bool;
    /// `vka_addr_run`: bytes from `addr`, at most `n`, in one segment; 0: none.
    fn addr_run(&mut self, addr: u64, n: u64) -> u64;
}

/// The arguments of the draw that [`ub_hazard`] looks at, besides its bindings.
#[derive(Clone, Copy)]
pub enum Args<'a> {
    Arrays(&'a rec::Draw),
    Indexed(&'a rec::DrawIdx),
    None,
}

/// How far the index buffer of an indirect draw on a range with no run is probed at most.
const PROBE_CAP: u64 = 64 << 20;

/// `ub_hazard`: with inline updates deferred, a draw that could read or write their range before they
/// reach guest memory ends the pass first.
#[allow(clippy::too_many_arguments)]
pub fn ub_hazard(a: &mut impl Addr, q: &Ubq, d: &DState, walk: &Walk, sh: &[*mut Shader; NSTAGE], args: Args, mdi_n: u32, mdi_stride: u32) -> bool {
    let rast_discard = d.rast_discard != 0;
    for st in 0..NSTAGE {
        if runs(sh, st, rast_discard).is_none() {
            continue;
        }
        if walk.n[st] < 0 {
            return true;
        }
        let res = walk.results(st);
        // raw global memory has no addresses known here
        if res.iter().any(|r| r.what == what::GMEM_MAP) {
            static SAID: AtomicI32 = AtomicI32::new(0);
            let n = SAID.fetch_add(1, Relaxed);
            if n < 8 {
                vlog!("pass ended: a draw with raw global memory access while inline uniform updates are deferred ({} so far)", n + 1);
            }
            return true;
        }
        for r in res.iter().filter(|r| r.what == what::BUF) {
            if i32::from(r.desc) == VK_DESCRIPTOR_TYPE_STORAGE_BUFFER {
                let size = if r.size != 0 { r.size } else { a.sb_range() };
                if q.overlaps(r.addr, size) {
                    return true;
                }
            } else if i32::from(r.desc) == VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER {
                let range = a.ub_range();
                let size = if r.size == 0 { 65536.min(range) } else { r.size.min(range) };
                if q.overlaps(r.addr, size) && !a.gw_known(r.addr, size) {
                    return true;
                }
            }
        }
    }
    if d.vbuf.iter().any(|v| v.addr != 0 && q.overlaps(v.addr, v.size)) {
        return true;
    }
    if let Args::Indexed(di) = args {
        if di.ibuf != 0 {
            let width: u64 = match di.itype {
                0 => 1,
                1 => 2,
                _ => 4,
            };
            let mut bytes = width.wrapping_mul(u64::from(di.count as u32));
            // an indirect draw's count is the GPU's: the run of the buffer, or on a range with none the
            // queued updates' span past it
            if di.ind != 0 {
                bytes = a.addr_run(di.ibuf, u64::MAX);
                if bytes == 0 {
                    let cap = (0..q.len())
                        .map(|i| q.entry(i))
                        .filter(|(dst, data)| !data.is_empty() && dst.wrapping_add(data.len() as u64) > di.ibuf)
                        .map(|(dst, data)| dst.wrapping_add(data.len() as u64) - di.ibuf)
                        .max()
                        .unwrap_or(0)
                        .min(PROBE_CAP);
                    if cap != 0 {
                        bytes = a.addr_run(di.ibuf, cap);
                    }
                }
            }
            if bytes != 0 && q.overlaps(di.ibuf, bytes) {
                return true;
            }
        }
    }
    let (ind, count_at, record) = match args {
        Args::Arrays(dw) => (dw.ind, dw.mdi_cnt, 16),
        Args::Indexed(di) => (di.ind, di.mdi_cnt, 20),
        Args::None => (0, 0, 16),
    };
    if mdi_n != 0 && q.overlaps(count_at, 4) {
        return true;
    }
    let span = if mdi_n != 0 { u64::from(mdi_n - 1) * u64::from(mdi_stride) + record } else { record };
    ind != 0 && q.overlaps(ind, span)
}

#[cfg(test)]
mod tests;
