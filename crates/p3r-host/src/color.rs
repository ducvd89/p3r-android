//! Decoded pictures: the layouts MediaCodec hands out, the NV12 frame the game reads, and the
//! conversion to RGBA for a picture written straight into the game's texture.

/// How the chroma of a MediaCodec buffer lies.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Chroma {
    /// U plane, then V plane, each half the stride.
    Planar,
    /// One plane of U,V pairs (NV12).
    Uv,
    /// One plane of V,U pairs (NV21).
    Vu,
}

impl Chroma {
    /// From MediaCodec's `color-format`; `None` for one the host cannot read.
    pub fn of(color_format: i32) -> Option<Self> {
        match color_format {
            19 | 20 => Some(Self::Planar),
            // NV12, packed NV12, the flexible format when NV12 was asked for, Qualcomm's 32m.
            21 | 39 | 0x7f42_0888 | 0x7fa3_0c04 => Some(Self::Uv),
            0x7fa3_0c00 => Some(Self::Vu),
            _ => None,
        }
    }
}

/// A decoder's output buffer: its rows' stride, the rows of its luma plane, and the crop rectangle.
#[derive(Clone, Copy, Debug)]
pub struct Layout {
    pub chroma: Option<Chroma>,
    pub stride: usize,
    pub slice: usize,
    pub left: usize,
    pub top: usize,
    pub width: usize,
    pub height: usize,
}

impl Layout {
    /// The tight frame the crop makes: both sides even.
    pub fn frame_size(&self) -> (usize, usize) {
        ((self.width + 1) & !1, (self.height + 1) & !1)
    }

    /// The bytes a buffer of this layout must have. The chroma counts only the rows the crop reads,
    /// not the slice height's: a decoder may end its buffer right after them, and a buffer counted
    /// short would be read with the wrong slice height (green stripes on a first picture).
    pub fn bytes(&self) -> usize {
        let luma = self.stride.saturating_mul(self.slice);
        let plane = self.slice.div_ceil(2);
        let rows = (self.top / 2 + self.height.div_ceil(2)).min(plane);
        let chroma = if self.chroma == Some(Chroma::Planar) {
            (plane + rows).saturating_mul(self.stride.div_ceil(2))
        } else {
            rows.saturating_mul(self.stride)
        };
        luma.saturating_add(chroma)
    }

    /// Copies the cropped picture into a tight NV12 frame of `frame_size`: Y, then U,V pairs, both
    /// with the frame's width as stride. `None` when the buffer is smaller than the layout says.
    pub fn to_nv12(&self, src: &[u8]) -> Option<Vec<u8>> {
        let mut l = *self;
        // A decoder whose slice height overstates its buffer: the picture's own height.
        if src.len() < l.bytes() && l.slice > l.top + l.height {
            l.slice = l.top + l.height;
        }
        let chroma = l.chroma?;
        if l.width == 0
            || l.height == 0
            || l.stride < l.left + l.width
            || l.slice < l.top + l.height
            || src.len() < l.bytes()
        {
            return None;
        }
        let (w, h) = l.frame_size();
        let mut out = vec![0u8; w * h * 3 / 2];
        let (y, uv) = out.split_at_mut(w * h);
        for (r, row) in y.chunks_exact_mut(w).enumerate() {
            let at = (l.top + r.min(l.height - 1)) * l.stride + l.left;
            row[..l.width].copy_from_slice(&src[at..at + l.width]);
            if w > l.width {
                row[w - 1] = row[l.width - 1];
            }
        }
        let base = l.stride * l.slice;
        let (c0, r0, last) = (l.left / 2, l.top / 2, l.slice.div_ceil(2) - 1);
        for (r, row) in uv.chunks_exact_mut(w).enumerate() {
            let sr = (r0 + r).min(last);
            if chroma == Chroma::Planar {
                let cs = l.stride.div_ceil(2);
                let u = base + sr * cs + c0;
                let v = base + l.slice.div_ceil(2) * cs + sr * cs + c0;
                for (c, pair) in row.chunks_exact_mut(2).enumerate() {
                    pair[0] = *src.get(u + c)?;
                    pair[1] = *src.get(v + c)?;
                }
            } else {
                let at = base + sr * l.stride + 2 * c0;
                let s = src.get(at..at + w)?;
                if chroma == Chroma::Uv {
                    row.copy_from_slice(s);
                } else {
                    for (pair, s) in row.chunks_exact_mut(2).zip(s.chunks_exact(2)) {
                        pair[0] = s[1];
                        pair[1] = s[0];
                    }
                }
            }
        }
        Some(out)
    }
}

/// The YUV to RGB matrix of a picture.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Matrix {
    /// BT.709, else BT.601.
    pub bt709: bool,
    /// Full range, else video range (16..235).
    pub full: bool,
}

/// NV12 (both planes with `stride`) to `width` x `height` pixels of R,G,B,A bytes (B,G,R,A with
/// `swap_rb`) in rows of `dst_stride` bytes. 16.16 fixed point.
#[allow(clippy::too_many_arguments)]
pub fn nv12_to_rgba(
    y: &[u8],
    uv: &[u8],
    width: usize,
    height: usize,
    stride: usize,
    dst: &mut [u8],
    dst_stride: usize,
    m: Matrix,
    swap_rb: bool,
) {
    if width == 0 {
        return;
    }
    let (ys, cs): (i32, i64) = if m.full { (65536, 65536) } else { (76309, 74606) }; // 255/219, 255/224
    let k: [i64; 4] = if m.bt709 { [103206, 12276, 30679, 121609] } else { [91881, 22553, 46802, 116130] };
    let [rv, gu, gv, bu] = k.map(|c| ((c * cs) >> 16) as i32);
    let floor = if m.full { 0 } else { 16 };
    let clamp = |v: i32| v.clamp(0, 255) as u8;
    for (r, out) in dst.chunks_mut(dst_stride).take(height).enumerate() {
        let luma = &y[r * stride..][..width];
        let chroma = &uv[r / 2 * stride..][..(width + 1) & !1];
        for (x, (px, &l)) in out[..width * 4].chunks_exact_mut(4).zip(luma).enumerate() {
            let l = (i32::from(l) - floor) * ys;
            let u = i32::from(chroma[x & !1]) - 128;
            let v = i32::from(chroma[(x & !1) + 1]) - 128;
            let red = clamp((l + rv * v + 32768) >> 16);
            let green = clamp((l - gu * u - gv * v + 32768) >> 16);
            let blue = clamp((l + bu * u + 32768) >> 16);
            px[0] = if swap_rb { blue } else { red };
            px[1] = green;
            px[2] = if swap_rb { red } else { blue };
            px[3] = 255;
        }
    }
}

/// Puts a tight NV12 picture of `pw` x `ph` into an NV12 frame of `w` x `h` (`w` even): a smaller
/// picture is padded with black, a larger one cropped.
pub fn fit_nv12(src: &[u8], pw: usize, ph: usize, dst: &mut Vec<u8>, w: usize, h: usize) {
    dst.clear();
    dst.resize(w * h, 16);
    dst.resize(w * h * 3 / 2, 128);
    let (cw, ch) = (pw.min(w), ph.min(h));
    for r in 0..ch {
        dst[r * w..][..cw].copy_from_slice(&src[r * pw..][..cw]);
    }
    let uvw = ((cw + 1) & !1).min(w);
    for r in 0..ch.div_ceil(2).min(h / 2) {
        dst[w * h + r * w..][..uvw].copy_from_slice(&src[pw * ph + r * pw..][..uvw]);
    }
}

/// As `fit_nv12`, into an RGBA frame: the padding is opaque black.
pub fn fit_rgba(src: &[u8], pw: usize, ph: usize, dst: &mut Vec<u8>, w: usize, h: usize, m: Matrix, swap_rb: bool) {
    dst.clear();
    dst.resize(w * h * 4, 0);
    let (cw, ch) = (pw.min(w), ph.min(h));
    if cw < w || ch < h {
        for px in dst.chunks_exact_mut(4) {
            px[3] = 255;
        }
    }
    nv12_to_rgba(&src[..pw * ph], &src[pw * ph..], cw, ch, pw, dst, w * 4, m, swap_rb);
}

/// A copy of `rgba` with red and blue exchanged, for a BGRA texture.
pub fn swapped(rgba: &[u8], out: &mut Vec<u8>) {
    out.clear();
    out.extend_from_slice(rgba);
    for px in out.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
}

/// A black NV12 picture in video range over `buf`, whose first `luma` bytes are the Y plane.
pub fn black_nv12(buf: &mut [u8], luma: usize) {
    let (y, uv) = buf.split_at_mut(luma.min(buf.len()));
    y.fill(16);
    uv.fill(128);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(n: usize, mut seed: u32) -> Vec<u8> {
        (0..n)
            .map(|_| {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                (seed >> 16) as u8
            })
            .collect()
    }

    fn fnv(b: &[u8]) -> u64 {
        b.iter().fold(0xcbf2_9ce4_8422_2325, |h, &c| (h ^ u64::from(c)).wrapping_mul(0x100_0000_01b3))
    }

    /// The hashes are what `nx_nv12_to_rgba` of the C host (dm/host/android/av_android.h) gives for
    /// these inputs.
    #[test]
    fn rgba_matches_the_c_conversion() {
        let (w, h, stride) = (37usize, 18usize, 40usize);
        let y = bytes(stride * h, 1);
        let uv = bytes(stride * h.div_ceil(2), 2);
        let mut got = Vec::new();
        for (bt709, full, swap) in
            [(false, false, false), (false, true, false), (true, false, false), (true, true, false), (true, false, true)]
        {
            let mut d = vec![0u8; w * 4 * h];
            nv12_to_rgba(&y, &uv, w, h, stride, &mut d, w * 4, Matrix { bt709, full }, swap);
            got.push(fnv(&d));
        }
        assert_eq!(got, GOLDEN);
    }

    const GOLDEN: [u64; 5] =
        [0x05ed_4e1a_df1d_d3fe, 0x58df_5fb9_0a1c_d601, 0x48c2_7b17_97b0_9dfe, 0xf406_b833_0551_0612, 0x563e_c46a_26a7_2656];

    #[test]
    fn known_pixels() {
        let mut d = [0u8; 8];
        let m = Matrix { bt709: false, full: false };
        nv12_to_rgba(&[16, 235], &[128, 128], 2, 1, 2, &mut d, 8, m, false);
        assert_eq!(d, [0, 0, 0, 255, 255, 255, 255, 255]);
    }

    fn layout(chroma: Chroma, stride: usize, slice: usize, width: usize, height: usize) -> Layout {
        Layout { chroma: Some(chroma), stride, slice, left: 0, top: 0, width, height }
    }

    #[test]
    fn a_buffer_may_end_at_the_last_chroma_row_read() {
        // Slice height 8 over a 6-line picture: 4 chroma rows in the plane, 3 of them in the buffer.
        let l = layout(Chroma::Uv, 8, 8, 8, 6);
        assert_eq!(l.bytes(), 8 * 8 + 3 * 8);
        assert!(l.to_nv12(&vec![7; l.bytes()]).is_some());
    }

    #[test]
    fn an_overstated_slice_height_falls_back_to_the_picture() {
        let l = layout(Chroma::Uv, 4, 16, 4, 4);
        let mut src = vec![1u8; 4 * 4];
        src.extend([2u8; 8]);
        let out = l.to_nv12(&src).unwrap();
        assert_eq!(&out[..16], &[1; 16]);
        assert_eq!(&out[16..], &[2; 8]);
    }

    #[test]
    fn crop_odd_sizes_and_chroma_orders() {
        let src: Vec<u8> = (0..6 * 4 + 6 * 2).collect();
        let l = Layout { chroma: Some(Chroma::Vu), stride: 6, slice: 4, left: 2, top: 2, width: 3, height: 1 };
        let out = l.to_nv12(&src).unwrap();
        assert_eq!(l.frame_size(), (4, 2));
        assert_eq!(&out[..8], &[14, 15, 16, 16, 14, 15, 16, 16]);
        assert_eq!(&out[8..], &[33, 32, 35, 34]);
        let p = layout(Chroma::Planar, 4, 2, 4, 2);
        let out = p.to_nv12(&[0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4]).unwrap();
        assert_eq!(&out[8..], &[1, 3, 2, 4]);
    }

    #[test]
    fn a_short_buffer_or_bad_layout_is_refused() {
        assert!(layout(Chroma::Uv, 4, 4, 4, 4).to_nv12(&[0; 20]).is_none());
        assert!(layout(Chroma::Uv, 2, 4, 4, 4).to_nv12(&[0; 64]).is_none());
        assert!(layout(Chroma::Uv, 4, 4, 0, 4).to_nv12(&[0; 64]).is_none());
        assert_eq!(Chroma::of(2), None);
    }

    #[test]
    fn fitting_pads_and_crops() {
        let pic = [50u8, 50, 50, 50, 90, 91];
        let mut d = Vec::new();
        fit_nv12(&pic, 2, 2, &mut d, 4, 4);
        assert_eq!(d[..4], [50, 50, 16, 16]);
        assert_eq!(d[8..12], [16; 4]);
        assert_eq!(d[16..20], [90, 91, 128, 128]);
        fit_nv12(&pic, 2, 2, &mut d, 2, 2);
        assert_eq!(d, pic);
        fit_rgba(&pic, 2, 2, &mut d, 4, 2, Matrix { bt709: false, full: true }, false);
        assert_eq!(d[8..12], [0, 0, 0, 255]);
    }
}
