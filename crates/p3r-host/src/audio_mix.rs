//! The arithmetic on sound samples: downmixes, resamplers and channel mapping. No state outside the
//! values here, no allocation in the calls, so the real-time threads may use all of it.

/// Frames of one rendered block the upsampler takes at most.
pub const UP_MAX: usize = 1024;

fn sat16(v: i64) -> i16 {
    v.clamp(-32768, 32767) as i16
}

/// The system's default 6 to 2 downmix, Q15: front 1.0, centre 0.707, LFE 0.251, back 0.707.
/// Channel order: front left, front right, centre, LFE, back left, back right.
#[inline]
pub fn downmix_frame(p: [i64; 6]) -> (i64, i64) {
    const FRONT: i64 = 32768;
    const CENTRE: i64 = 23167;
    const LFE: i64 = 8224;
    const BACK: i64 = 23167;
    let c = p[2] * CENTRE + p[3] * LFE;
    ((p[0] * FRONT + c + p[4] * BACK) >> 15, (p[1] * FRONT + c + p[5] * BACK) >> 15)
}

/// Six-channel PCM16 to stereo, saturating. Returns the frames written: what both slices have room for.
pub fn downmix_51(src: &[i16], dst: &mut [i16]) -> usize {
    let mut n = 0;
    for (s, d) in src.chunks_exact(6).zip(dst.chunks_exact_mut(2)) {
        let (l, r) = downmix_frame(std::array::from_fn(|i| i64::from(s[i])));
        d[0] = sat16(l);
        d[1] = sat16(r);
        n += 1;
    }
    n
}

/// Linear interpolation for an output stream that would not open at 48 kHz. Pull model: `need(n)` says
/// how many source frames `n` output frames take, the caller pulls that many, `run` makes the frames.
/// Two pulled frames are kept, so nothing is lost between calls. The step is 16.16 fixed point.
pub struct LinearResampler {
    step: u32,
    frac: u32,
    ch: usize,
    a: [i16; 8],
    b: [i16; 8],
}

impl LinearResampler {
    pub fn new(src_rate: u32, dst_rate: u32, ch: usize) -> Self {
        LinearResampler {
            step: ((u64::from(src_rate) << 16) / u64::from(dst_rate.max(1))) as u32,
            frac: 0,
            ch: ch.clamp(1, 8),
            a: [0; 8],
            b: [0; 8],
        }
    }

    pub fn need(&self, n: u32) -> u32 {
        ((u64::from(self.frac) + u64::from(n) * u64::from(self.step)) >> 16) as u32
    }

    /// `src` holds the pulled frames, `dst` takes `dst.len() / ch` frames.
    pub fn run(&mut self, src: &[i16], dst: &mut [i16]) {
        let ch = self.ch;
        let nsrc = src.len() / ch;
        let n = dst.len() / ch;
        for (j, out) in dst.chunks_exact_mut(ch).enumerate() {
            let pos = u64::from(self.frac) + j as u64 * u64::from(self.step);
            let i = (pos >> 16) as usize;
            let f = (pos & 0xffff) as i64;
            // S(0) = a, S(1) = b, S(k) = src[k - 2]
            let at = |k: usize, c: usize| match k {
                0 => Some(self.a[c]),
                1 => Some(self.b[c]),
                _ => src.get((k - 2) * ch + c).copied(),
            };
            for (c, o) in out.iter_mut().enumerate() {
                let s0 = i64::from(at(i, c).unwrap_or(0));
                let s1 = at(i + 1, c).map_or(s0, i64::from);
                *o = (s0 + (((s1 - s0) * f) >> 16)) as i16;
            }
        }
        let end = u64::from(self.frac) + n as u64 * u64::from(self.step);
        self.frac = (end & 0xffff) as u32;
        // Fewer frames pulled than asked: keep what there is.
        let adv = ((end >> 16) as usize).min(nsrc);
        for c in 0..ch {
            let na = match adv {
                0 => self.a[c],
                1 => self.b[c],
                _ => src[(adv - 2) * ch + c],
            };
            let nb = if adv == 0 { self.b[c] } else { src[(adv - 1) * ch + c] };
            self.a[c] = na;
            self.b[c] = nb;
        }
    }
}

const TAPS: usize = 16;

/// 32 kHz stereo to 48 kHz: a windowed sinc (Blackman, 16 taps, cutoff 0.9 of the input's Nyquist) in
/// three phases, evaluated 8 input samples late so that every tap is known.
pub struct Upsampler3to2 {
    h: [[f32; TAPS]; 3],
    /// The last `TAPS - 1` frames of the block before, then the block.
    buf: Vec<[i32; 2]>,
    /// The next output's position in thirds of an input sample, from the block's start.
    pos: usize,
}

impl Default for Upsampler3to2 {
    fn default() -> Self {
        Self::new()
    }
}

impl Upsampler3to2 {
    pub fn new() -> Self {
        let mut h = [[0f32; TAPS]; 3];
        for (p, row) in h.iter_mut().enumerate() {
            let mut sum = 0.0f64;
            let mut w = [0f64; TAPS];
            for (k, wk) in w.iter_mut().enumerate() {
                let x = p as f64 / 3.0 + (TAPS / 2) as f64 - 1.0 - k as f64;
                let fc = 0.9;
                let pi = std::f64::consts::PI;
                let s = if x == 0.0 { fc } else { (pi * fc * x).sin() / (pi * x) };
                let t = (x + (TAPS / 2) as f64) / TAPS as f64;
                // Fused as the C compiler fuses them, so the taps are the same bits.
                let win = 0.08f64.mul_add((4.0 * pi * t).cos(), (-0.5f64).mul_add((2.0 * pi * t).cos(), 0.42));
                *wk = s * win;
                sum += *wk;
            }
            for (o, wk) in row.iter_mut().zip(w) {
                *o = (wk / sum) as f32;
            }
        }
        Upsampler3to2 { h, buf: vec![[0; 2]; TAPS - 1 + UP_MAX], pos: 0 }
    }

    /// Takes `frames[..n]` and writes the upsampled block over `frames`; returns its length.
    /// `frames` must have room for `n * 3 / 2 + 1` frames.
    pub fn run(&mut self, frames: &mut [[i32; 2]], n: usize) -> usize {
        self.buf[TAPS - 1..TAPS - 1 + n].copy_from_slice(&frames[..n]);
        let mut pos = self.pos;
        let mut m = 0;
        while pos < 3 * n {
            let x = &self.buf[pos / 3..pos / 3 + TAPS];
            let (mut l, mut r) = (0f32, 0f32);
            for (c, s) in self.h[pos % 3].iter().zip(x) {
                l = c.mul_add(s[0] as f32, l);
                r = c.mul_add(s[1] as f32, r);
            }
            frames[m] = [l.round_ties_even() as i32, r.round_ties_even() as i32];
            m += 1;
            pos += 2;
        }
        self.pos = pos - 3 * n;
        self.buf.copy_within(n..n + TAPS - 1, 0);
        m
    }
}

/// Interleaved PCM16 from `sch` to `dch` channels, appended to `out`: one source channel goes to every
/// output, one output takes the mean of all inputs, else the first channels are copied and the rest are
/// silent (an AAC decoder that turns a mono track with parametric stereo into stereo, say).
pub fn channel_map(src: &[i16], sch: usize, dch: usize, out: &mut Vec<i16>) {
    for s in src.chunks_exact(sch) {
        if sch == 1 {
            out.extend(std::iter::repeat_n(s[0], dch));
        } else if dch == 1 {
            out.push((s.iter().map(|&v| i32::from(v)).sum::<i32>() / sch as i32) as i16);
        } else {
            out.extend((0..dch).map(|c| s.get(c).copied().unwrap_or(0)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downmix_uses_the_default_coefficients_and_saturates() {
        let mut out = [0i16; 6];
        let src = [1000, 2000, 0, 0, 0, 0, 0, 0, 1000, 1000, 1000, 1000, 32767, -32768, 32767, 0, 32767, -32768];
        assert_eq!(downmix_51(&src, &mut out), 3);
        assert_eq!(out, [1000, 2000, 1664, 1664, 32767, -32768]);
    }

    #[test]
    fn the_linear_resampler_runs_two_frames_behind() {
        let mut r = LinearResampler::new(48000, 48000, 1);
        assert_eq!(r.need(4), 4);
        let mut out = [0i16; 4];
        r.run(&[1, 2, 3, 4], &mut out);
        assert_eq!(out, [0, 0, 1, 2]);
        r.run(&[5, 6, 7, 8], &mut out);
        assert_eq!(out, [3, 4, 5, 6]);
    }

    #[test]
    fn upsampling_makes_three_frames_of_two() {
        let mut up = Upsampler3to2::new();
        let mut buf = vec![[1000i32, -1000]; 241];
        assert_eq!(up.run(&mut buf, 160), 240);
        buf.iter_mut().for_each(|f| *f = [1000, -1000]);
        assert_eq!(up.run(&mut buf, 160), 240);
        // Unity gain at DC once the history is full.
        assert!(buf[..240].iter().all(|f| f == &[1000, -1000]));
    }

    #[test]
    fn channels_map() {
        let mut o = Vec::new();
        channel_map(&[5, 7], 1, 2, &mut o);
        channel_map(&[4, 8], 2, 1, &mut o);
        channel_map(&[1, 2], 2, 3, &mut o);
        assert_eq!(o, [5, 5, 7, 7, 6, 1, 2, 0]);
    }
}
