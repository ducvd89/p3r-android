//! `nn::audio::AudioRendererParameter`.

use std::mem::{offset_of, size_of};

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Parameter {
    pub sample_rate: i32,
    pub sample_count: i32,
    pub mix_buffers: i32,
    pub sub_mixes: i32,
    pub voices: i32,
    pub sinks: i32,
    pub effects: i32,
    pub performance_frames: i32,
    pub voice_drop: u8,
    pub _pad: [u8; 3],
    pub splitters: i32,
    pub splitter_destinations: i32,
    /// 0 the DSP, 1 the CPU.
    pub rendering_device: i32,
    /// 0 automatic, 1 manual.
    pub execution_mode: i32,
    /// "REV" and a digit character.
    pub revision: u32,
    pub _rest: [u32; 2],
}

const _: () = {
    assert!(size_of::<Parameter>() == 0x40);
    assert!(offset_of!(Parameter, effects) == 0x18);
    assert!(offset_of!(Parameter, voice_drop) == 0x20);
    assert!(offset_of!(Parameter, splitters) == 0x24);
    assert!(offset_of!(Parameter, rendering_device) == 0x2c);
    assert!(offset_of!(Parameter, execution_mode) == 0x30);
    assert!(offset_of!(Parameter, revision) == 0x34);
};

/// "REV" in the low three bytes.
const REV: u32 = 0x564552;

impl Parameter {
    fn has_revision(&self) -> bool {
        self.revision & 0xffffff == REV && self.revision >= 0x31564552
    }

    /// The same renderer on the CPU, rendered when asked: what the SDK renders in this process.
    pub fn cpu_manual(mut self) -> Self {
        self.rendering_device = 1;
        self.execution_mode = 1;
        self
    }

    /// The effect count; None when the layout is not one the host knows.
    pub fn effect_count(&self) -> Option<i32> {
        (self.has_revision() && (0..=0x100000).contains(&self.effects)).then_some(self.effects)
    }

    /// The work buffer the console's renderer service asks for, which is what the game expects. The
    /// SDK's in-process renderer sizes its own CPU structures and asks for more. Sized as the service
    /// does, through revision 15; None for a parameter it cannot size.
    pub fn service_work_size(&self) -> Option<usize> {
        if !self.has_revision() || self.revision > 0x3f564552 {
            return None;
        }
        let r = (self.revision >> 24) - 0x30;
        let count = |v: i32| (0..=0x100000).contains(&v).then_some(v as usize);
        let samples = count(self.sample_count)?;
        count(self.sample_rate)?;
        let (mix, sub, voices) = (count(self.mix_buffers)?, count(self.sub_mixes)?, count(self.voices)?);
        let (sinks, effects, perf) = (count(self.sinks)?, count(self.effects)?, count(self.performance_frames)?);
        let (splitters, dest) = (count(self.splitters)?, count(self.splitter_destinations)?);
        let align = |n: usize, a: usize| (n + a - 1) & !(a - 1);
        let mixes = sub + 1;
        let mut size = align(((sinks + sub) * 0x3c0 + samples * 4) * (mix + 6), 64);
        size += align(mix * 4, 64) + sub * 0x400 + mixes * 0x940 + align(mixes * 8, 16);
        size += voices * 0x1d0 + align(voices * if r >= 15 { 0x238 } else { 0x220 }, 16) + align(voices * 8, 16);
        if r >= 2 {
            let graph = mixes * mixes * 4 + mixes * 12 + 2 * align(mixes, 64) / 8 + align(mixes * mixes, 64) / 8;
            size += align(graph, 16);
            let each = if r >= 15 {
                0x130
            } else if r >= 12 {
                8
            } else {
                0xe0
            };
            size += splitters * 0x20 + align(dest * each, 16);
            if r < 5 {
                size += align(dest * 4, 16);
            }
        }
        size += (effects + voices * 4) * 0x20 + 0x50;
        if r >= 12 && splitters != 0 && dest != 0 {
            size += align(dest * if r >= 14 { 0xe0 } else { 0x80 }, 64);
        }
        size = align(size + if r >= 9 { effects * 0x80 } else { 0 }, 64);
        size += (sinks + sub) * 0x280 + effects * if r >= 9 { 0x530 } else { 0x4b0 } + sinks * 0x170 + voices * 0x100 + 0x40;
        if perf != 0 {
            let frame = (sub + voices + sinks + effects + 1) * if r >= 5 { 0x18 } else { 0x10 } + if r >= 5 { 0x990 } else { 0x658 };
            size += align(frame * (perf + 1), 64) + 0xc0;
        }
        let commands = if r >= 5 {
            effects * 0x540
                + sub * 0x3f24
                + sinks * 0x130
                + dest * 0x360
                + voices * (splitters * 0x50 + if r >= 8 { 0x284 } else { 0x250 })
                + (voices + sub + effects + sinks + 0x65) * 0x28
                + 0x2c4
        } else {
            0x18000
        };
        Some(align(size + commands + 0x7e, 0x1000))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_parameter_without_a_revision_is_not_sized() {
        let mut p = Parameter { sample_rate: 32000, sample_count: 160, effects: 2, ..Default::default() };
        assert_eq!((p.effect_count(), p.service_work_size()), (None, None));
        p.revision = u32::from_le_bytes(*b"REV<");
        assert_eq!(p.effect_count(), Some(2));
        assert_eq!(p.service_work_size().unwrap() % 0x1000, 0);
        p.voices = -1;
        assert_eq!(p.service_work_size(), None);
    }
}
