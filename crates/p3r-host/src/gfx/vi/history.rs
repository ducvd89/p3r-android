//! The layer's frame history: the last [`VFH`] frames the game queued, newest first, each with whether it
//! reached the screen.
//!
//! Unreal Engine's Switch RHI tracks its flips by it: its viewport thread waits for each vsync, asks how
//! many entries there are (a null buffer: [`VFH`], the history's size), reads them and takes the first one
//! shown as the latest flip, which completes the frame-end fences that wait for the swap chain. With no
//! history no flip ever came, and the first `FlushRenderingCommands` — which waits for every fence — waited
//! for ever after the opening logo.
//!
//! A frame is shown once the present has handed it on and the system did not drop it. Its present time is
//! the one the present reports, else the guest time it was first seen handed on, which then stays.

/// The history's size: what `ListFrameHistory` answers with a null buffer, and how far back it looks.
pub const VFH: usize = 8;
/// Words of `nn::vi::FrameInfo` per frame: status, frame number, the queue tick, the present tick twice.
pub const FRAME_WORDS: usize = 5;
/// The system counter runs at 31.25 MHz on the guest clock.
const NS_PER_TICK: u64 = 32;

/// One queued frame. `seen_ns` is the guest time it was first read as shown without a present time.
#[derive(Clone, Copy, Default)]
struct Entry {
    frame: u64,
    ticket: u64,
    queued_ns: u64,
    seen_ns: u64,
}

#[derive(Default)]
pub struct History {
    ent: [Entry; VFH],
}

impl History {
    pub const fn new() -> History {
        History { ent: [Entry { frame: 0, ticket: 0, queued_ns: 0, seen_ns: 0 }; VFH] }
    }

    /// A frame the game queued at this present, with the present queue's ticket for it.
    pub fn queue(&mut self, frame: u64, ticket: u64, queued_ns: u64) {
        self.ent[frame as usize % VFH] = Entry { frame, ticket, queued_ns, seen_ns: 0 };
    }

    /// Fills `out` with the last `want` frames, newest first, and returns how many. `done` is the ticket
    /// the present has handed on and `presented` asks it for a frame's time; `gnow` and `hnow` are the
    /// guest and the host clock in nanoseconds.
    pub fn list(
        &mut self,
        out: &mut [u64],
        want: usize,
        latest: u64,
        done: u64,
        gnow: u64,
        hnow: u64,
        presented: impl Fn(u64) -> f64,
    ) -> usize {
        let mut k = 0;
        let mut f = latest;
        while f > 0 && latest - f < VFH as u64 && k < want {
            let i = f as usize % VFH;
            let e = self.ent[i];
            if e.frame == f {
                // A frame the present has not reached yet, or dropped, is not shown. One shown with no
                // present time keeps the time it was first seen, so it does not move while it waits.
                let pt = if e.ticket <= done { presented(e.ticket) } else { -1.0 };
                let shown = if pt > 0.0 {
                    let ago = hnow.saturating_sub((pt * 1e9) as u64);
                    if gnow > ago { gnow - ago } else { 1 }
                } else if pt == 0.0 {
                    if self.ent[i].seen_ns == 0 {
                        self.ent[i].seen_ns = gnow;
                    }
                    self.ent[i].seen_ns
                } else {
                    0
                };
                let o = &mut out[k * FRAME_WORDS..][..FRAME_WORDS];
                o[0] = if shown != 0 { 2 } else { 1 };
                o[1] = f;
                o[2] = e.queued_ns / NS_PER_TICK;
                o[3] = if shown != 0 { shown / NS_PER_TICK } else { 0 };
                o[4] = o[3];
                k += 1;
            }
            f -= 1;
        }
        k
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `frames` queued in a row, each with its own ticket; `done` is the last one's.
    fn filled(frames: &[u64]) -> (History, u64) {
        let mut h = History::new();
        for &f in frames {
            h.queue(f, f, 0);
        }
        (h, frames.last().copied().unwrap_or(0))
    }

    #[test]
    fn nothing_presented_yet_answers_no_entries() {
        let (mut h, done) = filled(&[]);
        assert_eq!(h.list(&mut [0; VFH * FRAME_WORDS], 8, 0, done, 1000, 1000, |_| 0.0), 0);
    }

    #[test]
    fn more_than_the_history_is_cut_to_the_last_eight() {
        let (mut h, done) = filled(&(1..=20).collect::<Vec<_>>());
        let mut out = [0u64; VFH * FRAME_WORDS];
        assert_eq!(h.list(&mut out, 8, 20, done, 1000, 1000, |_| 0.0), 8);
        for (i, f) in (13..=20).rev().enumerate() {
            assert_eq!(out[i * FRAME_WORDS], 2, "frame {f}");
            assert_eq!(out[i * FRAME_WORDS + 1], f);
        }
    }

    #[test]
    fn a_shorter_request_returns_fewer() {
        let (mut h, done) = filled(&(1..=20).collect::<Vec<_>>());
        let mut out = [0u64; VFH * FRAME_WORDS];
        assert_eq!(h.list(&mut out, 3, 20, done, 1000, 1000, |_| 0.0), 3);
        assert_eq!(out[1], 20);
        assert_eq!(out[FRAME_WORDS + 1], 19);
    }

    #[test]
    fn a_zero_request_returns_no_entries() {
        let (mut h, done) = filled(&(1..=20).collect::<Vec<_>>());
        assert_eq!(h.list(&mut [0; VFH * FRAME_WORDS], 0, 20, done, 1000, 1000, |_| 0.0), 0);
    }

    #[test]
    fn a_frame_the_present_has_not_reached_is_queued_not_shown() {
        let mut h = History::new();
        h.queue(7, 9, 320); // ticket 9 is past the present's done 8
        let mut out = [0u64; VFH * FRAME_WORDS];
        assert_eq!(h.list(&mut out, 8, 7, 8, 1000, 1000, |_| 0.0), 1);
        assert_eq!(out[0], 1);
        assert_eq!(out[1], 7);
        assert_eq!(out[2], 320 / NS_PER_TICK);
        assert_eq!((out[3], out[4]), (0, 0));
    }

    #[test]
    fn a_dropped_frame_is_not_shown() {
        let mut h = History::new();
        h.queue(3, 1, 0);
        let mut out = [0u64; VFH * FRAME_WORDS];
        assert_eq!(h.list(&mut out, 8, 3, 5, 1000, 1000, |_| -1.0), 1);
        assert_eq!(out[0], 1);
        assert_eq!((out[3], out[4]), (0, 0));
    }

    #[test]
    fn a_shown_frame_carries_its_present_time() {
        let mut h = History::new();
        h.queue(4, 2, 640);
        // shown half a second of host time ago, on a host clock of 10 s: guest time 9.5 s
        let mut out = [0u64; VFH * FRAME_WORDS];
        assert_eq!(h.list(&mut out, 8, 4, 5, 10_000_000_000, 10_000_000_000, |_| 9.5), 1);
        assert_eq!(out[0], 2);
        assert_eq!(out[2], 640 / NS_PER_TICK);
        assert_eq!(out[3], (10_000_000_000 - 500_000_000) / NS_PER_TICK);
        assert_eq!(out[4], out[3]);
    }

    #[test]
    fn a_shown_frame_with_no_time_keeps_the_time_it_was_first_seen() {
        let mut h = History::new();
        h.queue(5, 1, 0);
        let mut out = [0u64; VFH * FRAME_WORDS];
        assert_eq!(h.list(&mut out, 8, 5, 5, 4000, 4000, |_| 0.0), 1);
        assert_eq!(out[0], 2);
        assert_eq!(out[3], 4000 / NS_PER_TICK);
        // later, with the clock gone on: the same time again
        assert_eq!(h.list(&mut out, 8, 5, 5, 9000, 9000, |_| 0.0), 1);
        assert_eq!(out[3], 4000 / NS_PER_TICK);
    }

    #[test]
    fn a_frame_shown_before_the_guest_clock_reaches_it_is_one_tick() {
        let mut h = History::new();
        h.queue(6, 1, 0);
        let mut out = [0u64; VFH * FRAME_WORDS];
        assert_eq!(h.list(&mut out, 8, 6, 5, 100, 100, |_| 1e9), 1);
        assert_eq!(out[0], 2);
        assert_eq!(out[3], 100 / NS_PER_TICK);
    }

    #[test]
    fn a_queued_frame_overwrites_its_slot() {
        let mut h = History::new();
        h.queue(8, 1, 32);
        h.queue(16, 2, 64); // the same slot
        let mut out = [0u64; VFH * FRAME_WORDS];
        assert_eq!(h.list(&mut out, 8, 16, 5, 1000, 1000, |_| 0.0), 1);
        assert_eq!(out[1], 16);
        assert_eq!(out[2], 64 / NS_PER_TICK);
    }
}
