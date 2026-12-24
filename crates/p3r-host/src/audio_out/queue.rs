//! One AudioOut's blocks: the pending queue the output side reads and the released queue the game
//! takes back. Each queue has one writer and one reader, so the sound card's callback takes no lock.

use crate::audio_mix;
use std::mem::{offset_of, size_of};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::atomic::{AtomicU32, Ordering::Acquire, Ordering::Relaxed, Ordering::Release};

/// Blocks in flight. The game must take a block back before it can append it again, so the released
/// queue has the same limit as the pending one.
pub const QUEUE_MAX: usize = 64;

/// The front of the guest's `AudioOutBuffer`, as `SetAudioOutBufferInfo` writes it.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct GuestBuffer {
    pub ptr: *const u8,
    pub capacity: u64,
    pub size: u64,
}

const _: () = {
    assert!(size_of::<GuestBuffer>() == 24);
    assert!(offset_of!(GuestBuffer, capacity) == 8);
    assert!(offset_of!(GuestBuffer, size) == 16);
};

struct Ring {
    slot: [AtomicUsize; QUEUE_MAX],
    head: AtomicU32,
    tail: AtomicU32,
}

impl Ring {
    const fn new() -> Self {
        Ring { slot: [const { AtomicUsize::new(0) }; QUEUE_MAX], head: AtomicU32::new(0), tail: AtomicU32::new(0) }
    }

    /// The writer's side; false when full.
    fn push(&self, v: usize) -> bool {
        let t = self.tail.load(Relaxed);
        if t.wrapping_sub(self.head.load(Acquire)) as usize >= QUEUE_MAX {
            return false;
        }
        self.slot[t as usize % QUEUE_MAX].store(v, Relaxed);
        self.tail.store(t.wrapping_add(1), Release);
        true
    }

    /// The reader's side: the oldest entry, left in place.
    fn front(&self) -> Option<usize> {
        let h = self.head.load(Relaxed);
        (h != self.tail.load(Acquire)).then(|| self.slot[h as usize % QUEUE_MAX].load(Relaxed))
    }

    fn pop(&self) {
        self.head.store(self.head.load(Relaxed).wrapping_add(1), Release);
    }
}

pub struct Queue {
    pending: Ring,
    released: Ring,
    /// Bytes already played of the front block.
    pos: AtomicU64,
    started: AtomicBool,
    channels: usize,
    /// Times the queue was empty while the output was started and needed data.
    pub underruns: AtomicU64,
    /// Bytes of silence played because of them, counted in the game's channels.
    pub underrun_bytes: AtomicU64,
}

/// The frames of one pass of the six-channel downmix.
const BLOCK: usize = 128;

impl Queue {
    pub fn new(channels: usize) -> Self {
        Queue {
            pending: Ring::new(),
            released: Ring::new(),
            pos: AtomicU64::new(0),
            started: AtomicBool::new(false),
            channels,
            underruns: AtomicU64::new(0),
            underrun_bytes: AtomicU64::new(0),
        }
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    /// The channels the device gets: six are downmixed to two.
    pub fn device_channels(&self) -> usize {
        if self.channels == 6 { 2 } else { self.channels }
    }

    pub fn started(&self) -> bool {
        self.started.load(Ordering::Acquire)
    }

    /// Returns whether it was started before.
    pub fn set_started(&self, on: bool) -> bool {
        self.started.swap(on, Ordering::AcqRel)
    }

    /// The game's side, one caller at a time. False when the queue is full, as on the console.
    ///
    /// # Safety
    /// `buffer` points to a `GuestBuffer` that stays readable, with its samples, until it is released.
    pub unsafe fn append(&self, buffer: usize) -> bool {
        self.pending.push(buffer)
    }

    /// The game's side, one caller at a time: a played block, 0 when there is none.
    pub fn take_released(&self) -> usize {
        match self.released.front() {
            Some(b) => {
                self.released.pop();
                b
            }
            None => 0,
        }
    }

    /// The output side. Copies queued samples into `dst`. With `pad` the whole of `dst` is filled, with
    /// silence past what is queued, which counts as an underrun while started; without it only what is
    /// queued is taken. Returns the bytes taken or filled and whether any block was released.
    pub fn pull(&self, dst: &mut [u8], pad: bool) -> (usize, bool) {
        let mut done = 0;
        let mut released = false;
        while done < dst.len() {
            let front = self.pending.front();
            let started = self.started();
            let Some(at) = front.filter(|_| started) else {
                if pad {
                    let left = dst.len() - done;
                    if front.is_none() && started {
                        self.underruns.fetch_add(1, Relaxed);
                        self.underrun_bytes.fetch_add(left as u64, Relaxed);
                    }
                    dst[done..].fill(0);
                    done = dst.len();
                }
                break;
            };
            // SAFETY: append's contract. The guest owns the memory, so it is read without a reference.
            let b = unsafe { std::ptr::read_volatile(at as *const GuestBuffer) };
            let pos = self.pos.load(Relaxed);
            let k = b.size.saturating_sub(pos).min((dst.len() - done) as u64) as usize;
            if k > 0 {
                // SAFETY: append's contract: `size` bytes are readable at `ptr`; `k` fits both sides.
                unsafe { std::ptr::copy_nonoverlapping(b.ptr.add(pos as usize), dst[done..].as_mut_ptr(), k) };
            }
            done += k;
            self.pos.store(pos + k as u64, Relaxed);
            if pos + k as u64 >= b.size {
                assert!(self.released.push(at), "AudioOut released queue overflow");
                self.pending.pop();
                self.pos.store(0, Relaxed);
                released = true;
            }
        }
        (done, released)
    }

    /// The output side, in device channels: `pull`, with six channels downmixed through a block on the
    /// stack. Returns the samples made (whole frames) and whether any block was released.
    pub fn pull_device(&self, dst: &mut [i16], pad: bool) -> (usize, bool) {
        if self.channels != 6 {
            let (bytes, released) = self.pull(as_bytes(dst), pad);
            return (bytes / 2 / self.channels * self.channels, released);
        }
        let mut six = [0i16; BLOCK * 6];
        let mut done = 0;
        let mut released = false;
        for out in dst.chunks_mut(BLOCK * 2) {
            let n = out.len() / 2;
            let (bytes, r) = self.pull(as_bytes(&mut six[..n * 6]), pad);
            released |= r;
            let got = audio_mix::downmix_51(&six[..bytes / 12 * 6], out);
            done += got * 2;
            // Fewer than asked: nothing more is queued, these are the last frames.
            if got < n {
                break;
            }
        }
        (done, released)
    }

    /// Returns every pending block, the partly played one too: the game may wait for these releases
    /// before it joins its output thread. The caller has stopped the output side and holds the game's.
    /// Returns whether there was any.
    pub fn release_pending(&self) -> bool {
        let mut any = false;
        while let Some(b) = self.pending.front() {
            assert!(self.released.push(b), "AudioOut released queue overflow while stopping");
            self.pending.pop();
            any = true;
        }
        self.pos.store(0, Relaxed);
        any
    }
}

fn as_bytes(s: &mut [i16]) -> &mut [u8] {
    // SAFETY: the same memory, any bit pattern is a valid i16, and u8 needs no alignment.
    unsafe { std::slice::from_raw_parts_mut(s.as_mut_ptr().cast(), std::mem::size_of_val(s)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(samples: &[i16]) -> GuestBuffer {
        let size = std::mem::size_of_val(samples) as u64;
        GuestBuffer { ptr: samples.as_ptr().cast(), capacity: size, size }
    }

    #[test]
    fn blocks_are_released_when_played_and_underruns_counted() {
        let (a, b) = ([1i16, 2, 3, 4], [5i16, 6]);
        let (ga, gb) = (block(&a), block(&b));
        let q = Queue::new(2);
        // SAFETY: the blocks outlive the queue.
        unsafe {
            assert!(q.append(&raw const ga as usize));
            assert!(q.append(&raw const gb as usize));
        }
        let mut out = [9i16; 2];
        // Not started: silence, no underrun, nothing consumed.
        assert_eq!(q.pull_device(&mut out, true), (2, false));
        assert_eq!((out, q.underruns.load(Relaxed)), ([0, 0], 0));
        q.set_started(true);
        assert_eq!(q.pull_device(&mut out, true), (2, false));
        assert_eq!((out, q.take_released()), ([1, 2], 0));
        let mut out = [9i16; 6];
        assert_eq!(q.pull_device(&mut out, true), (6, true));
        assert_eq!(out, [3, 4, 5, 6, 0, 0]);
        assert_eq!((q.underruns.load(Relaxed), q.underrun_bytes.load(Relaxed)), (1, 4));
        assert_eq!(q.take_released(), &raw const ga as usize);
        assert_eq!(q.take_released(), &raw const gb as usize);
        assert_eq!(q.take_released(), 0);
    }

    #[test]
    fn without_padding_only_what_is_queued_is_taken() {
        let a = [100i16, 200, 0, 0, 0, 0];
        let ga = block(&a);
        let q = Queue::new(6);
        q.set_started(true);
        // SAFETY: the block outlives the queue.
        assert!(unsafe { q.append(&raw const ga as usize) });
        let mut out = [7i16; 8];
        assert_eq!(q.pull_device(&mut out, false), (2, true));
        assert_eq!(out, [100, 200, 7, 7, 7, 7, 7, 7]);
        assert_eq!(q.underruns.load(Relaxed), 0);
    }

    #[test]
    fn full_at_the_limit_and_stop_returns_everything() {
        let a = [0i16; 2];
        let ga = block(&a);
        let q = Queue::new(2);
        q.set_started(true);
        // SAFETY: the block outlives the queue.
        unsafe {
            for _ in 0..QUEUE_MAX {
                assert!(q.append(&raw const ga as usize));
            }
            assert!(!q.append(&raw const ga as usize));
        }
        let mut half = [0i16; 1];
        q.pull(as_bytes(&mut half), true);
        assert!(q.release_pending());
        assert!(!q.release_pending());
        assert_eq!((0..QUEUE_MAX + 1).filter(|_| q.take_released() != 0).count(), QUEUE_MAX);
    }
}
