//! Unreal post-process materials drawn after a temporal upsampling TAA: Unreal 4.27 still binds the view's
//! uniform buffer with the primary view's sizes while the material draws over and reads the upsampled image,
//! so a material that turns a pixel position into a texture coordinate through them reads the wrong part.
//! The listed pixel shaders get a copy of that buffer with the sizes set to the draw's viewport, when the
//! viewport is larger than the view it holds.

use super::rtlog::fmt_g;
use crate::gfx::nvn::draw_state::DState;
use crate::gfx::shader::types::Span;
use crate::gfx::vk::VkDescriptorBufferInfo;

/// The town map's blur material: its taps outside 0..1 are skipped, so only the scene's size showed.
const KEYS: [u64; 1] = [0x33ee_9bcf_486c_6486];

// FViewUniformShaderParameters: ViewRectMin, ViewSizeAndInvSize, BufferSizeAndInvSize, BufferBilinearUVMinMax
const RMIN: u64 = 0x810;
const VSIZE: usize = 0x820;
const BSIZE: usize = 0x840;
const BUV: usize = 0x850;
const END: u64 = 0x860;

/// The floats from `RMIN` to `END`.
const WORDS: usize = 0x14;

pub trait Api {
    /// `rd_cb`: guest bytes as the GPU will see them at the draw.
    fn read(&mut self, addr: u64, out: &mut [u8]) -> bool;
    /// `vka_tex_gw_read`: the range as the GPU sees it now.
    fn gw_read(&mut self, addr: u64, out: &mut [u8]) -> bool;
    /// Scratch at the uniform buffer alignment.
    fn view_scratch(&mut self, n: u64) -> Option<Span>;
    fn log(&mut self, line: &str);
}

pub fn listed(key: u64) -> bool {
    KEYS.contains(&key)
}

/// A size as w, h, 1/w, 1/h.
fn size4(v: &[f32]) -> bool {
    v[0] >= 1.0 && v[1] >= 1.0 && v[0] < 16384.0 && v[1] < 16384.0 && (v[0] * v[2] - 1.0).abs() < 1e-3 && (v[1] * v[3] - 1.0).abs() < 1e-3
}

/// Whether the buffer's view (`f`: the words from `RMIN`) is smaller than the `vw` x `vh` viewport, with
/// both sizes well formed and the view's rectangle at 0, 0.
pub fn wants(f: &[f32; WORDS], vw: f32, vh: f32) -> bool {
    let (rmin, vs, bs) = (&f[0..2], &f[4..8], &f[12..16]);
    if rmin[0] != 0.0 || rmin[1] != 0.0 || !size4(vs) || !size4(bs) {
        return false;
    }
    // the material draws at the view's own size: nothing to mend
    !(vw < vs[0] + 0.5 && vh < vs[1] + 0.5)
}

/// Writes a `vw` x `vh` view and buffer into the copy, which holds at least `END` bytes.
pub fn patch(buf: &mut [u8], vw: f32, vh: f32) {
    let sz = [vw, vh, 1.0 / vw, 1.0 / vh];
    let uv = [0.5 / vw, 0.5 / vh, (vw - 0.5) / vw, (vh - 0.5) / vh];
    for (at, v) in [(VSIZE, sz), (BSIZE, sz), (BUV, uv)] {
        for (i, x) in v.iter().enumerate() {
            buf[at + 4 * i..at + 4 * i + 4].copy_from_slice(&x.to_le_bytes());
        }
    }
}

/// `ue_view_fix`: binds `bi` to a patched copy of the uniform buffer at `addr` when the pixel shader `key`
/// is listed and needs it. `said`: how many times it was logged.
pub fn fix(api: &mut impl Api, said: &mut u32, d: &DState, key: u64, addr: u64, bi: &mut VkDescriptorBufferInfo) {
    if d.has_vp == 0 || bi.range < END || !listed(key) {
        return;
    }
    let (vw, vh) = (d.vp[0][2].abs(), d.vp[0][3].abs());
    let mut raw = [0u8; 4 * WORDS];
    if !api.read(addr.wrapping_add(RMIN), &mut raw) {
        return;
    }
    let f: [f32; WORDS] = std::array::from_fn(|i| f32::from_le_bytes([raw[4 * i], raw[4 * i + 1], raw[4 * i + 2], raw[4 * i + 3]]));
    if !wants(&f, vw, vh) {
        return;
    }
    let n = bi.range;
    let Some(s) = api.view_scratch(n) else { return };
    // SAFETY: a scratch block of n mapped bytes that nothing else holds.
    let out = unsafe { std::slice::from_raw_parts_mut(s.ptr, n as usize) };
    // the span is left unused when the buffer cannot be read
    if !api.gw_read(addr, out) && !api.read(addr, out) {
        return;
    }
    patch(out, vw, vh);
    if *said < 4 {
        *said += 1;
        api.log(&format!(
            "Unreal view sizes for a post-upsampling material: pixel shader {key:016x}, view {}x{} buffer {}x{} -> {}x{} (DM_VK_UE_VIEW_FIX)",
            fmt_g(f[4]),
            fmt_g(f[5]),
            fmt_g(f[12]),
            fmt_g(f[13]),
            fmt_g(vw),
            fmt_g(vh)
        ));
    }
    *bi = VkDescriptorBufferInfo { buffer: s.buf, offset: s.off, range: n };
}

#[cfg(test)]
mod tests;
