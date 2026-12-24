//! The parts of an H.264 stream the movie decoder reads: the NAL units of a packet, the parameter
//! sets, and from the sequence parameter set (SPS) the picture size, the colour space and whether
//! pictures can leave the decoder out of order.

/// Calls `f` with each NAL unit of `p`: Annex B start codes, else 4-byte big-endian lengths.
pub fn for_each_nal<'a>(p: &'a [u8], mut f: impl FnMut(&'a [u8])) {
    let next_start = |from: usize| {
        p.get(from..)
            .and_then(|s| s.windows(3).position(|w| w == [0, 0, 1]))
            .map_or(p.len(), |i| from + i)
    };
    let mut s = next_start(0);
    if s < p.len() && s <= 1 {
        while s < p.len() {
            let begin = s + 3;
            let next = next_start(begin);
            let mut end = next;
            while end > begin && p[end - 1] == 0 {
                end -= 1;
            }
            if end > begin {
                f(&p[begin..end]);
            }
            s = next;
        }
    } else {
        let mut i = 0;
        while i + 4 <= p.len() {
            let n = u32::from_be_bytes([p[i], p[i + 1], p[i + 2], p[i + 3]]) as usize;
            i += 4;
            if n == 0 || n > p.len() - i {
                break;
            }
            f(&p[i..i + n]);
            i += n;
        }
    }
}

const SPS: u8 = 7;
const PPS: u8 = 8;
const AUD: u8 = 9;
const PARAMETER_SET_MAX: usize = 512;

/// The newest SPS and PPS of the stream.
#[derive(Default)]
pub struct ParamSets {
    pub sps: Vec<u8>,
    pub pps: Vec<u8>,
    /// One of them changed since the decoder was configured.
    pub dirty: bool,
}

impl ParamSets {
    /// Keeps `nal` when it is an SPS or PPS. False for one too long to be real.
    pub fn keep(&mut self, nal: &[u8]) -> bool {
        let set = match nal.first().map(|b| b & 31) {
            Some(SPS) => &mut self.sps,
            Some(PPS) => &mut self.pps,
            _ => return true,
        };
        if nal.len() > PARAMETER_SET_MAX {
            return false;
        }
        if set != nal {
            set.clear();
            set.extend_from_slice(nal);
            self.dirty = true;
        }
        true
    }

    /// The parameter sets of a codec-specific data blob (`csd-0` / `csd-1`).
    pub fn keep_all(&mut self, blob: &[u8]) -> bool {
        let mut ok = true;
        for_each_nal(blob, |n| ok &= self.keep(n));
        ok
    }

    /// Builds in `au` the access unit a packet holds, as Annex B, and keeps its parameter sets: they
    /// reach the decoder only as its configuration. True when it has a picture (a slice).
    pub fn access_unit(&mut self, packet: &[u8], au: &mut Vec<u8>) -> bool {
        au.clear();
        let mut picture = false;
        for_each_nal(packet, |nal| match nal[0] & 31 {
            SPS | PPS => {
                self.keep(nal);
            }
            AUD => {}
            t => {
                picture |= (1..=5).contains(&t);
                au.extend_from_slice(&[0, 0, 0, 1]);
                au.extend_from_slice(nal);
            }
        });
        picture
    }
}

/// The colour space an SPS declares, as the Switch's decoder reads it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Colour {
    /// 0 BT.601, 1 BT.709, 2 BT.2020.
    pub space: u8,
    pub full: bool,
}

/// What the host reads of an SPS. A field is `None` when the SPS could not be read that far.
#[derive(Default, Debug, PartialEq, Eq)]
pub struct SpsInfo {
    /// The cropped picture size.
    pub size: Option<(usize, usize)>,
    /// A stream that declares none is BT.601 limited whatever its size.
    pub colour: Option<Colour>,
    /// No picture can be reordered (POC type 2, or Baseline): the decoder may run in low latency.
    /// Without it a decoder keeps a stream's last pictures until the end of stream, and a player
    /// that waits for each picture never sees the last one.
    pub in_order: bool,
    pub profile: u8,
}

struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}

impl Bits<'_> {
    fn u(&mut self, n: u32) -> Option<u32> {
        let mut v = 0u32;
        for _ in 0..n {
            let byte = *self.data.get(self.at / 8)?;
            v = v << 1 | u32::from(byte >> (7 - self.at % 8) & 1);
            self.at += 1;
        }
        Some(v)
    }
    fn flag(&mut self) -> Option<bool> {
        Some(self.u(1)? != 0)
    }
    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while !self.flag()? {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        Some(((1u32 << zeros) - 1).wrapping_add(self.u(zeros)?))
    }
}

/// The payload of a NAL unit: without its header byte and the emulation prevention bytes.
fn rbsp(nal: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(nal.len());
    for i in 1..nal.len() {
        if !(i >= 3 && nal[i] == 3 && nal[i - 1] == 0 && nal[i - 2] == 0) {
            out.push(nal[i]);
        }
    }
    out
}

/// Reads an SPS NAL unit (with its header byte).
pub fn sps_info(nal: &[u8]) -> SpsInfo {
    let mut info = SpsInfo::default();
    if nal.len() >= 4 && nal.len() <= 1024 && nal[0] & 31 == SPS {
        let data = rbsp(nal);
        let _ = read_sps(&mut Bits { data: &data, at: 0 }, &mut info);
    }
    info
}

fn read_sps(b: &mut Bits, info: &mut SpsInfo) -> Option<()> {
    let profile = b.u(8)?;
    info.profile = profile as u8;
    info.in_order = profile == 66;
    b.u(16)?;
    b.ue()?; // seq_parameter_set_id
    let mut chroma = 1;
    let extended = matches!(profile, 44 | 83 | 86 | 100 | 110 | 118 | 122 | 128 | 134 | 135 | 138 | 139 | 144 | 244);
    if extended {
        chroma = b.ue()?;
        if chroma > 3 {
            return None;
        }
        if chroma == 3 {
            b.u(1)?;
        }
        b.ue()?;
        b.ue()?;
        b.u(1)?;
        if b.flag()? {
            for i in 0..if chroma == 3 { 12 } else { 8 } {
                if b.flag()? {
                    scaling_list(b, if i < 6 { 16 } else { 64 })?;
                }
            }
        }
    }
    let log2_frame_num = b.ue()?;
    let poc = b.ue()?;
    info.in_order |= poc == 2 && log2_frame_num <= 12 && (extended || profile == 77 || profile == 88);
    if poc == 0 {
        b.ue()?;
    } else if poc == 1 {
        b.u(1)?;
        b.ue()?;
        b.ue()?;
        let n = b.ue()?;
        if n > 255 {
            return None;
        }
        for _ in 0..n {
            b.ue()?;
        }
    }
    b.ue()?; // max_num_ref_frames
    b.u(1)?;
    let wide = i64::from(b.ue()?) + 1;
    let high = i64::from(b.ue()?) + 1;
    let frame_mbs_only = i64::from(b.u(1)?);
    if frame_mbs_only == 0 {
        b.u(1)?;
    }
    b.u(1)?;
    let (mut w, mut h) = (wide * 16, high * 16 * (2 - frame_mbs_only));
    if b.flag()? {
        let [l, r, t, bottom] = [b.ue()?, b.ue()?, b.ue()?, b.ue()?].map(i64::from);
        let ux = if chroma == 1 || chroma == 2 { 2 } else { 1 };
        let uy = if chroma == 1 { 2 } else { 1 } * (2 - frame_mbs_only);
        w -= (l + r) * ux;
        h -= (t + bottom) * uy;
    }
    if (1..=8192).contains(&w) && (1..=8192).contains(&h) {
        info.size = Some((w as usize, h as usize));
    }
    let (mut primaries, mut transfer, mut matrix, mut full) = (2, 2, 2, false);
    if b.flag()? {
        // vui_parameters_present_flag
        if b.flag()? && b.u(8)? == 255 {
            b.u(32)?; // Extended_SAR
        }
        if b.flag()? {
            b.u(1)?;
        }
        if b.flag()? {
            // video_signal_type
            b.u(3)?;
            full = b.flag()?;
            if b.flag()? {
                (primaries, transfer, matrix) = (b.u(8)?, b.u(8)?, b.u(8)?);
            }
        }
    }
    let space = if matrix == 9 {
        2
    } else {
        u8::from(matrix == 1 && primaries == 1 && (transfer == 1 || transfer == 13))
    };
    info.colour = Some(Colour { space, full });
    Some(())
}

fn scaling_list(b: &mut Bits, size: u32) -> Option<()> {
    let (mut last, mut next) = (8i64, 8i64);
    for _ in 0..size {
        if next != 0 {
            let k = i64::from(b.ue()?);
            let delta = if k & 1 != 0 { (k + 1) / 2 } else { -(k / 2) };
            next = (last + delta).rem_euclid(256);
        }
        if next != 0 {
            last = next;
        }
    }
    Some(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Writes an SPS bit by bit.
    #[derive(Default)]
    pub(crate) struct Writer(Vec<bool>);
    impl Writer {
        fn u(&mut self, v: u32, n: u32) -> &mut Self {
            self.0.extend((0..n).rev().map(|i| v >> i & 1 != 0));
            self
        }
        fn ue(&mut self, v: u32) -> &mut Self {
            let n = 32 - (v + 1).leading_zeros();
            self.u(0, n - 1).u(v + 1, n)
        }
        fn nal(&self) -> Vec<u8> {
            let mut out = vec![0x67];
            let mut zeros = 0;
            let mut bits = self.0.clone();
            bits.push(true);
            for c in bits.chunks(8) {
                let byte = c.iter().enumerate().fold(0u8, |v, (i, &b)| v | u8::from(b) << (7 - i));
                if zeros >= 2 && byte <= 3 {
                    out.push(3);
                    zeros = 0;
                }
                out.push(byte);
                zeros = if byte == 0 { zeros + 1 } else { 0 };
            }
            out
        }
    }

    /// The shape of this game's movies: High profile, POC type 2, `mbs` macroblocks, VUI without a
    /// colour description.
    fn game_like(wmb: u32, hmb: u32, crop_bottom: u32, colour: Option<(u32, u32)>) -> Vec<u8> {
        let mut w = Writer::default();
        w.u(100, 8).u(0, 8).u(40, 8).ue(0).ue(1).ue(0).ue(0).u(0, 1).u(0, 1);
        w.ue(4).ue(2).ue(2).u(0, 1).ue(wmb - 1).ue(hmb - 1).u(1, 1).u(1, 1);
        if crop_bottom != 0 {
            w.u(1, 1).ue(0).ue(0).ue(0).ue(crop_bottom);
        } else {
            w.u(0, 1);
        }
        w.u(1, 1).u(0, 1).u(0, 1);
        match colour {
            Some((matrix, full)) => w.u(1, 1).u(5, 3).u(full, 1).u(1, 1).u(1, 8).u(1, 8).u(matrix, 8),
            None => w.u(0, 1),
        };
        w.u(0, 32);
        w.nal()
    }

    #[test]
    fn size_order_and_colour() {
        let i = sps_info(&game_like(120, 68, 0, None));
        assert_eq!((i.size, i.in_order, i.profile), (Some((1920, 1088)), true, 100));
        assert_eq!(i.colour, Some(Colour { space: 0, full: false }));
        let i = sps_info(&game_like(120, 68, 4, Some((1, 0))));
        assert_eq!(i.size, Some((1920, 1080)));
        assert_eq!(i.colour, Some(Colour { space: 1, full: false }));
        assert_eq!(sps_info(&game_like(1, 1, 0, Some((9, 1)))).colour, Some(Colour { space: 2, full: true }));
    }

    #[test]
    fn damaged_parameter_sets() {
        let good = game_like(120, 68, 0, None);
        for n in 0..good.len() {
            sps_info(&good[..n]);
        }
        assert_eq!(sps_info(&[0x68, 1, 2, 3]), SpsInfo::default());
        assert_eq!(sps_info(&[0x67, 100, 0, 40, 0, 0, 0, 0, 0, 0, 0]).size, None);
        let mut seed = 7u32;
        for _ in 0..20000 {
            let mut p = good.clone();
            for _ in 0..3 {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                let i = 1 + (seed >> 16) as usize % (p.len() - 1);
                p[i] ^= (seed >> 8) as u8;
            }
            sps_info(&p);
        }
    }

    fn units(p: &[u8]) -> Vec<&[u8]> {
        let mut v = Vec::new();
        for_each_nal(p, |n| v.push(n));
        v
    }

    #[test]
    fn nal_units_of_both_framings() {
        assert_eq!(units(&[0, 0, 0, 1, 9, 16, 0, 0, 1, 0x65, 5, 0, 0]), [&[9u8, 16][..], &[0x65, 5]]);
        assert_eq!(units(&[0, 0, 0, 2, 0x67, 1, 0, 0, 0, 1, 0x68]), [&[0x67u8, 1][..], &[0x68]]);
        // A length past the end, a zero length, nothing.
        assert!(units(&[0, 0, 0, 9, 1, 2]).is_empty());
        assert!(units(&[0; 64]).is_empty());
        assert!(units(&[]).is_empty());
        assert!(units(&[0, 0, 1]).is_empty());
    }

    #[test]
    fn access_units_leave_parameter_sets_to_the_configuration() {
        let mut ps = ParamSets::default();
        let mut au = Vec::new();
        let packet = [0, 0, 1, 9, 16, 0, 0, 1, 0x67, 1, 0, 0, 1, 0x68, 2, 0, 0, 1, 6, 3, 0, 0, 1, 0x65, 4];
        assert!(ps.access_unit(&packet, &mut au));
        assert_eq!(au, [0, 0, 0, 1, 6, 3, 0, 0, 0, 1, 0x65, 4]);
        assert_eq!((ps.sps.as_slice(), ps.pps.as_slice(), ps.dirty), (&[0x67, 1][..], &[0x68, 2][..], true));
        ps.dirty = false;
        ps.access_unit(&packet, &mut au);
        assert!(!ps.dirty);
        assert!(!ps.access_unit(&[0, 0, 1, 6, 3], &mut au));
        assert!(!ps.keep(&[0x67; 600]));
    }
}
