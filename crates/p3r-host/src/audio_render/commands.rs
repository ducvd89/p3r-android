//! The renderer's command list, as the SDK generates it, read for one command: the device sink, which
//! the CPU processor does nothing with. Its input mix buffers (32-bit samples in 16-bit range) are
//! what is to be heard.
//!
//! List: +0x04 command count, +0x08 mix buffers, +0x14 samples a frame, +0x18 sample rate, commands
//! from +0x20. Command: +0x00 magic, +0x04 enabled, +0x05 ID, +0x06 size. Device sink: 0x148 bytes,
//! +0x130 input count, +0x134 input mix buffer indices (s16).

use crate::audio_mix::{self, Upsampler3to2};

const MAGIC: u32 = 0xcafebabe;
const FIRST: usize = 0x20;
const SINK_SIZE: usize = 0x148;
/// The most frames of one rendered block.
pub const FRAME_MAX: usize = audio_mix::UP_MAX;

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn i16_at(b: &[u8], at: usize) -> i16 {
    i16::from_le_bytes([b[at], b[at + 1]])
}

pub struct Command<'a> {
    pub id: u8,
    pub enabled: bool,
    pub bytes: &'a [u8],
}

pub struct List<'a> {
    b: &'a [u8],
}

#[derive(Debug, PartialEq, Eq)]
pub struct Sink {
    pub inputs: u32,
    /// Mix buffer indices of the first six inputs.
    pub buffers: [i16; 6],
}

impl<'a> List<'a> {
    /// None unless every command of the list is whole: an early list can end in a zeroed command.
    pub fn parse(b: &'a [u8]) -> Option<List<'a>> {
        if b.len() < FIRST {
            return None;
        }
        let mut at = FIRST;
        for _ in 0..u32_at(b, 4) {
            if b.len() - at < 8 || u32_at(b, at) != MAGIC {
                return None;
            }
            let size = i16_at(b, at + 6);
            if size < 8 || size as usize > b.len() - at {
                return None;
            }
            at += size as usize;
        }
        Some(List { b })
    }

    pub fn count(&self) -> u32 {
        u32_at(self.b, 4)
    }
    pub fn mix_buffers(&self) -> u64 {
        u64::from(u32_at(self.b, 8)) | u64::from(u32_at(self.b, 12)) << 32
    }
    pub fn samples(&self) -> u32 {
        u32_at(self.b, 0x14)
    }
    pub fn sample_rate(&self) -> u32 {
        u32_at(self.b, 0x18)
    }

    pub fn commands(&self) -> impl Iterator<Item = Command<'a>> {
        let b = self.b;
        let mut at = FIRST;
        (0..self.count()).map(move |_| {
            let size = i16_at(b, at + 6) as usize;
            let c = Command { id: b[at + 5], enabled: b[at + 4] != 0, bytes: &b[at..at + size] };
            at += size;
            c
        })
    }

    /// The device sink's ID: `expected`, or, when no command has that ID, that of the one command with
    /// a sink's size and 1 to 6 inputs. None when there is neither.
    pub fn sink_id(&self, expected: u8) -> Option<u8> {
        if self.commands().any(|c| c.id == expected) {
            return Some(expected);
        }
        let mut found = self.commands().filter(|c| c.bytes.len() == SINK_SIZE && (1..=6).contains(&u32_at(c.bytes, 0x130)));
        match (found.next(), found.next()) {
            (Some(c), None) => Some(c.id),
            _ => None,
        }
    }

    /// The first enabled device sink.
    pub fn sink(&self, id: u8) -> Option<Sink> {
        let c = self.commands().find(|c| c.id == id && c.enabled && c.bytes.len() >= SINK_SIZE)?;
        Some(Sink { inputs: u32_at(c.bytes, 0x130), buffers: std::array::from_fn(|i| i16_at(c.bytes, 0x134 + 2 * i)) })
    }
}

/// The sink's inputs to the stereo frames to play at 48 kHz, in `out`; returns how many. `inputs` are
/// the mix buffers it names (at most six), `samples` long each. Six or more are downmixed, fewer give
/// their first two (one goes to both sides). `stereo` is room for a whole block.
pub fn sink_output(
    inputs: &[&[i32]],
    samples: usize,
    rate: u32,
    up: &mut Upsampler3to2,
    stereo: &mut [[i32; 2]; FRAME_MAX + 1],
    out: &mut [[i16; 2]],
) -> usize {
    let most = match rate {
        48000 => FRAME_MAX,
        32000 => FRAME_MAX * 2 / 3 - 1,
        _ => return 0,
    };
    if inputs.is_empty() || samples > most {
        return 0;
    }
    for (s, f) in stereo[..samples].iter_mut().enumerate() {
        *f = if inputs.len() >= 6 {
            let (l, r) = audio_mix::downmix_frame(std::array::from_fn(|c| i64::from(inputs[c][s])));
            [l as i32, r as i32]
        } else {
            let l = inputs[0][s];
            [l, inputs.get(1).map_or(l, |c| c[s])]
        };
    }
    let n = if rate == 48000 { samples } else { up.run(stereo, samples) };
    for (o, f) in out[..n].iter_mut().zip(&stereo[..n]) {
        *o = f.map(|v| v.clamp(-32768, 32767) as i16);
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(id: u8, size: usize) -> Vec<u8> {
        let mut c = vec![0; size];
        c[..4].copy_from_slice(&MAGIC.to_le_bytes());
        c[4] = 1;
        c[5] = id;
        c[6..8].copy_from_slice(&(size as i16).to_le_bytes());
        c
    }

    fn list(commands: &[Vec<u8>]) -> Vec<u8> {
        let mut l = vec![0; FIRST];
        l[4..8].copy_from_slice(&(commands.len() as u32).to_le_bytes());
        l[0x18..0x1c].copy_from_slice(&32000u32.to_le_bytes());
        commands.iter().for_each(|c| l.extend_from_slice(c));
        l
    }

    #[test]
    fn finds_the_sink_and_refuses_broken_lists() {
        let mut sink = command(0x14, SINK_SIZE);
        sink[0x130] = 2;
        sink[0x136] = 1;
        let good = list(&[command(1, 16), sink]);
        let l = List::parse(&good).unwrap();
        assert_eq!((l.count(), l.sample_rate()), (2, 32000));
        assert_eq!((l.sink_id(0x14), l.sink_id(0x13)), (Some(0x14), Some(0x14)));
        assert_eq!(l.sink(0x14), Some(Sink { inputs: 2, buffers: [0, 1, 0, 0, 0, 0] }));
        assert!(List::parse(&good[..good.len() - 1]).is_none());
        let mut zeroed = good.clone();
        zeroed[FIRST] = 0;
        assert!(List::parse(&zeroed).is_none());
    }

    #[test]
    fn sink_inputs_become_stereo() {
        let (a, b) = (vec![40000i32; 160], vec![-5i32; 160]);
        let mut up = Upsampler3to2::new();
        let mut st = [[0; 2]; FRAME_MAX + 1];
        let mut out = [[0i16; 2]; FRAME_MAX];
        assert_eq!(sink_output(&[&a, &b], 160, 48000, &mut up, &mut st, &mut out), 160);
        assert_eq!(out[0], [32767, -5]);
        assert_eq!(sink_output(&[&b], 160, 32000, &mut up, &mut st, &mut out), 240);
        assert_eq!(out[239], [-5, -5]);
        assert_eq!(sink_output(&[&b], 160, 44100, &mut up, &mut st, &mut out), 0);
    }
}
