//! The buffers made once: zeros, a write sink, the support buffer and the default vertex attribute.

use crate::gfx::bind::vka_support_fill;
use crate::gfx::shader::types::Span;

pub const ZERO_SIZE: u64 = 65536;
pub const SUPPORT_SIZE: u64 = 2048;
/// What a vertex shader input no enabled attribute feeds reads: (0, 0, 0, 1.0f), for every input type.
pub const DEFAULT_ATTR: [u32; 4] = [0, 0, 0, 0x3f80_0000];

/// Host-visible memory that lives as long as the process.
pub trait Api {
    fn alloc(&mut self, n: u64, align: u64) -> Option<Span>;
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum State {
    Untried = 0,
    Made = 1,
    Failed = 2,
}

/// Valid as zero bytes.
pub struct Statics {
    state: State,
    pub zero: Span,
    pub sink: Span,
    pub support: Span,
    pub vdef: Span,
}

impl Statics {
    /// Makes the buffers at the first call; a failure is remembered.
    pub fn make(&mut self, api: &mut impl Api, ub_align: u64, sb_align: u64) -> bool {
        if self.state == State::Untried {
            self.state = if self.fill(api, ub_align, sb_align).is_some() { State::Made } else { State::Failed };
        }
        self.state == State::Made
    }

    fn fill(&mut self, api: &mut impl Api, ub_align: u64, sb_align: u64) -> Option<()> {
        self.zero = api.alloc(ZERO_SIZE, ub_align.max(sb_align))?;
        self.sink = api.alloc(ZERO_SIZE, sb_align)?;
        self.support = api.alloc(SUPPORT_SIZE, ub_align)?;
        self.vdef = api.alloc(16, 16)?;
        // SAFETY: each block is mapped memory of at least the bytes written.
        unsafe {
            std::ptr::write_bytes(self.zero.ptr, 0, ZERO_SIZE as usize);
            std::ptr::write_bytes(self.sink.ptr, 0, ZERO_SIZE as usize);
            vka_support_fill(self.support.ptr, SUPPORT_SIZE as usize);
            std::ptr::copy_nonoverlapping(DEFAULT_ATTR.as_ptr().cast::<u8>(), self.vdef.ptr, 16);
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::vk::VkBuffer;

    struct Fake {
        calls: Vec<(u64, u64)>,
        fail_at: usize,
        blocks: Vec<Vec<u8>>,
    }

    impl Api for Fake {
        fn alloc(&mut self, n: u64, align: u64) -> Option<Span> {
            self.calls.push((n, align));
            if self.calls.len() == self.fail_at {
                return None;
            }
            self.blocks.push(vec![0xee; n as usize]);
            Some(Span { buf: VkBuffer(self.blocks.len() as u64), ptr: self.blocks.last_mut().unwrap().as_mut_ptr(), off: 0 })
        }
    }

    #[test]
    fn made_once_with_their_contents() {
        let mut d = crate::gfx::draw::Draw::boxed();
        let mut f = Fake { calls: Vec::new(), fail_at: 0, blocks: Vec::new() };
        assert!(d.statics.make(&mut f, 64, 16));
        assert!(d.statics.make(&mut f, 64, 16));
        assert_eq!(f.calls, [(65536, 64), (65536, 16), (2048, 64), (16, 16)]);
        assert!(f.blocks[0].iter().all(|&b| b == 0));
        assert!(f.blocks[1].iter().all(|&b| b == 0));
        assert_eq!(f.blocks[2][..4], [0; 4]);
        assert_eq!(f.blocks[2][192..196], 1.0f32.to_le_bytes());
        assert_eq!(f.blocks[3], [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x80, 0x3f]);
    }

    #[test]
    fn a_failure_is_remembered_and_stops_the_rest() {
        let mut d = crate::gfx::draw::Draw::boxed();
        let mut f = Fake { calls: Vec::new(), fail_at: 2, blocks: Vec::new() };
        assert!(!d.statics.make(&mut f, 16, 256));
        assert!(!d.statics.make(&mut f, 16, 256));
        assert_eq!(f.calls, [(65536, 256), (65536, 256)]);
    }
}
