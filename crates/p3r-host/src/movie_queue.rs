//! The state of one movie decoder, as the game sees it: MediaCodec's protocol, which the SDK's
//! `movie::Decoder` wraps.
//!
//! The game takes a free input index, fills that buffer and sends it. Whenever an output slot is
//! free the oldest packet is decoded, its input index comes free, and a picture joins the output
//! queue. The game acquires output indices, reads each and releases it. While it holds every slot,
//! packets stay queued and their input indices are not handed out.

use std::collections::VecDeque;
use std::sync::Arc;

pub const INPUTS: usize = 4;
pub const INPUT_CAP: usize = 4 << 20;
/// Output slots. A player that takes every picture it is offered gets this far ahead of the screen.
pub const OUTPUTS: usize = 16;
/// How long an input the game held across a flush stays withheld.
pub const STALE_NS: u64 = 250_000_000;
/// MediaCodec's `BUFFER_FLAG_END_OF_STREAM`.
pub const FLAG_EOS: u32 = 4;

#[derive(Default)]
pub struct Slot {
    pub used: bool,
    /// `frame` holds this output's picture.
    pub pic: bool,
    /// Acquired by the game and not released.
    held: bool,
    /// Written into the game's texture, waiting for the game's release.
    rendered: bool,
    pub pts: i64,
    pub flags: u32,
    pub frame: Arc<Vec<u8>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Packet {
    pub input: usize,
    pub off: usize,
    pub size: usize,
    pub pts: i64,
    pub flags: u32,
}

/// What `send` did with an input.
#[derive(Debug, PartialEq, Eq)]
pub enum Sent {
    /// Queued. `first`: the first packet since creation or a reset, so the output format is now
    /// announced. `claimed`: the game sent an index a flush had already taken back.
    Queued { first: bool, claimed: bool },
    /// After the end of the stream: the buffer came back without being decoded.
    AfterEnd,
    /// Refused, with why when it is worth a line.
    Refused(Option<&'static str>),
}

/// The decoding thread's next piece of work.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    /// End of stream: a queued picture, else the closing output, into `slot`.
    Drain { slot: usize },
    /// No packet is waiting: a picture the decoder already has, if any, into `slot`.
    Ahead { slot: usize },
    Decode { slot: usize, packet: Packet },
    Idle,
}

#[derive(Default)]
pub struct Queue {
    /// Picture size; 0 until configured or the first packet. Fixed once a packet was sent.
    pub width: usize,
    pub height: usize,
    format_sent: bool,
    pub started: bool,
    /// An end-of-stream packet was sent: no input until a flush or stop.
    in_eos: bool,
    /// Free input indices, oldest first.
    free: VecDeque<usize>,
    /// Acquired by the game and not sent.
    owned: [bool; INPUTS],
    /// When a flush found the input held by the game (it may still send it).
    stale: [Option<u64>; INPUTS],
    outputs: VecDeque<usize>,
    pending: VecDeque<Packet>,
    pub slots: [Slot; OUTPUTS],
    /// The game releases what was written into its texture itself.
    releases_rendered: bool,
    /// Draining after the end-of-stream packet; its time.
    drain: Option<i64>,
}

impl Queue {
    pub fn new() -> Self {
        Self { free: (0..INPUTS).collect(), ..Self::default() }
    }

    /// The picture size the game is told; 1920 x 1080 while unknown.
    pub fn size(&self) -> (usize, usize) {
        let or = |v, d| if v > 0 { v } else { d };
        (or(self.width, 1920), or(self.height, 1080))
    }

    pub fn configure(&mut self, width: i32, height: i32) {
        if width > 0 && height > 0 && !self.format_sent {
            (self.width, self.height) = (width as usize, height as usize);
        }
    }

    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    pub fn draining(&self) -> bool {
        self.drain.is_some()
    }

    /// A free input index and how many remain. `Err` holds the time at which a withheld input comes
    /// back, when only withheld ones are free: input is to be announced then.
    ///
    /// No input while stopped (a late input event would post a decoder the game is about to destroy)
    /// or after the end of the stream (a player that answers every input with another end-of-stream
    /// packet would never stop). An input held across a flush is withheld for a while, or the game
    /// could be given one buffer twice.
    pub fn acquire_input(&mut self, now: u64) -> Result<(usize, usize), Option<u64>> {
        if !self.started || self.in_eos {
            return Err(None);
        }
        let ready = |x: usize| self.stale[x].is_none_or(|t| now.saturating_sub(t) >= STALE_NS);
        match self.free.iter().position(|&x| ready(x)) {
            Some(k) => {
                let i = self.free.remove(k).ok_or(None)?;
                self.owned[i] = true;
                self.stale[i] = None;
                Ok((i, self.free.len()))
            }
            None => Err(self.free.iter().filter_map(|&x| self.stale[x]).min().map(|t| t + STALE_NS)),
        }
    }

    pub fn send(&mut self, input: usize, off: usize, size: usize, pts: i64, flags: u32) -> Sent {
        if self.pending.iter().any(|p| p.input == input) {
            return Sent::Refused(Some("an input index sent twice, the second packet is dropped"));
        }
        // As MediaCodec: inputs acquired before the end of the stream may still arrive, with or
        // without the flag. Take the buffer back once; decode and signal nothing.
        if self.in_eos {
            if !self.owned[input] && self.stale[input].is_none() {
                return Sent::Refused(None);
            }
            if self.owned[input] {
                self.free.push_back(input);
            }
            (self.owned[input], self.stale[input]) = (false, None);
            return Sent::AfterEnd;
        }
        if self.pending.len() == INPUTS {
            return Sent::Refused(Some("more packets pending than input buffers, one dropped"));
        }
        // An index acquired before a flush and sent after it is in the free list again: claim it,
        // or two packets would share the buffer.
        let claimed = match self.free.iter().position(|&x| x == input) {
            Some(k) => self.free.remove(k).is_some(),
            None => false,
        };
        (self.owned[input], self.stale[input]) = (false, None);
        let first = !self.format_sent;
        if first {
            self.format_sent = true;
            if self.width == 0 {
                (self.width, self.height) = (1920, 1080);
            }
        }
        self.pending.push_back(Packet { input, off, size, pts, flags });
        self.in_eos = flags & FLAG_EOS != 0;
        Sent::Queued { first, claimed }
    }

    /// The oldest ready output: index, time, flags, and how many remain.
    pub fn acquire_output(&mut self) -> Option<(usize, i64, u32, usize)> {
        if !self.started {
            return None;
        }
        let i = self.outputs.pop_front()?;
        self.slots[i].held = true;
        Some((i, self.slots[i].pts, self.slots[i].flags, self.outputs.len()))
    }

    fn free_slot(&mut self, i: usize) {
        let s = &mut self.slots[i];
        (s.used, s.pic, s.held, s.rendered) = (false, false, false, false);
    }

    /// The game gives an output back. One it does not hold (released already, or taken back by a
    /// flush) is left alone: the slot may have been filled again. True when it was held.
    pub fn release(&mut self, i: usize) -> bool {
        let held = self.slots[i].held;
        if held {
            self.releases_rendered |= self.slots[i].rendered;
            self.free_slot(i);
        }
        held
    }

    /// Output `i` was written into the game's texture. The SDK returns it to its decoder at once,
    /// but a game may also release it afterwards, and here the slot would be filled again in
    /// between. So it waits: for its release once the game has released one rendered slot, else
    /// (a game that never releases them would run out of slots) until the next output is rendered.
    /// Returns how many slots came free.
    pub fn rendered(&mut self, i: usize) -> usize {
        let mut n = 0;
        if !self.releases_rendered {
            for k in 0..OUTPUTS {
                if k != i && self.slots[k].rendered && self.slots[k].held {
                    self.free_slot(k);
                    n += 1;
                }
            }
        }
        if self.slots[i].held {
            self.slots[i].rendered = true;
        }
        n
    }

    /// Takes back every input and output and drops what is queued. With `close` (stop, reset) the
    /// pictures go too; a flush keeps each slot's last picture, which the game may still read.
    pub fn reset(&mut self, close: bool, now: u64) {
        self.free = (0..INPUTS).collect();
        for i in 0..INPUTS {
            self.stale[i] = self.owned[i].then_some(now);
            self.owned[i] = false;
        }
        self.outputs.clear();
        self.pending.clear();
        self.drain = None;
        self.in_eos = false;
        for s in &mut self.slots {
            (s.used, s.held, s.rendered) = (false, false, false);
            s.pic &= !close;
        }
    }

    /// Stop followed by Reset: the next packet announces the output format again.
    pub fn forget_format(&mut self) {
        self.format_sent = false;
    }

    /// The buffer to fill for a claimed slot, taken out while it is filled. A picture a flush left in
    /// the slot stays there (the game may still read it), so then it is a new one.
    pub fn take_frame(&mut self, slot: usize) -> Arc<Vec<u8>> {
        let s = &mut self.slots[slot];
        if s.pic {
            Arc::default()
        } else {
            std::mem::take(&mut s.frame)
        }
    }

    /// Puts the buffer back; not over a picture a flush left when nothing new was decoded.
    pub fn put_frame(&mut self, slot: usize, frame: Arc<Vec<u8>>, filled: bool) {
        let s = &mut self.slots[slot];
        if filled || !s.pic {
            s.frame = frame;
        }
    }

    fn claim_slot(&mut self) -> Option<usize> {
        let i = self.slots.iter().position(|s| !s.used)?;
        self.slots[i].used = true;
        Some(i)
    }

    /// `decoder`: a decoder exists, so it may have pictures of its own to give.
    pub fn step(&mut self, decoder: bool) -> Step {
        if self.drain.is_some() {
            return self.claim_slot().map_or(Step::Idle, |slot| Step::Drain { slot });
        }
        if self.pending.is_empty() {
            // Pictures can come late from the hardware, several at once; left to the packets they
            // would stay queued behind them for the whole stream.
            if decoder && self.started && !self.in_eos {
                return self.claim_slot().map_or(Step::Idle, |slot| Step::Ahead { slot });
            }
            return Step::Idle;
        }
        match self.claim_slot() {
            Some(slot) => match self.pending.pop_front() {
                Some(packet) => Step::Decode { slot, packet },
                None => Step::Idle,
            },
            None => Step::Idle,
        }
    }

    fn ready(&mut self, slot: usize, pic: bool, pts: i64, flags: u32) {
        let s = &mut self.slots[slot];
        (s.pic, s.pts, s.flags) = (pic, pts, flags);
        self.outputs.push_back(slot);
    }

    /// `picture`: the time of the picture now in the slot. Without one this output ends the stream.
    pub fn drained(&mut self, slot: usize, picture: Option<i64>) {
        match picture {
            Some(pts) => self.ready(slot, true, pts, 0),
            None => {
                let pts = self.drain.take().unwrap_or(0);
                self.ready(slot, false, pts, FLAG_EOS);
            }
        }
    }

    /// True when the slot holds a new output.
    pub fn ahead(&mut self, slot: usize, picture: Option<i64>) -> bool {
        match picture {
            Some(pts) => self.ready(slot, true, pts, 0),
            None => self.slots[slot].used = false,
        }
        picture.is_some()
    }

    /// A packet is decoded: its input comes free. Returns whether to announce input, and output.
    ///
    /// An end-of-stream packet takes the first queued picture, the rest follow (`drain`), and only
    /// an output without a picture carries the flag: a player may drop a picture flagged so and
    /// then wait for it for good.
    pub fn decoded(&mut self, slot: usize, packet: Packet, picture: Option<i64>) -> (bool, bool) {
        self.free.push_back(packet.input);
        let eos = packet.flags & FLAG_EOS != 0;
        let more = eos && picture.is_some();
        let ready = eos || picture.is_some();
        if ready {
            let flags = if more { packet.flags & !FLAG_EOS } else { packet.flags };
            self.ready(slot, picture.is_some(), picture.unwrap_or(packet.pts), flags);
        } else {
            self.slots[slot].used = false;
        }
        if more {
            self.drain = Some(packet.pts);
        }
        (!self.in_eos, ready)
    }
}

/// Events to signal from a guest thread later: which decoder, which event, when.
pub struct Deferred {
    list: [(u64, usize, u64); Self::CAP],
    n: usize,
}

impl Deferred {
    const CAP: usize = 64;

    pub const fn new() -> Self {
        Self { list: [(0, 0, 0); Self::CAP], n: 0 }
    }

    /// False when the queue is full. An event already due no later is not added again.
    pub fn add(&mut self, decoder: u64, event: usize, due: u64) -> bool {
        if self.list[..self.n].iter().any(|&(d, e, t)| d == decoder && e == event && t <= due) {
            return true;
        }
        if self.n == Self::CAP {
            return false;
        }
        self.list[self.n] = (decoder, event, due);
        self.n += 1;
        true
    }

    pub fn drop_decoder(&mut self, decoder: u64) {
        let mut k = 0;
        for i in 0..self.n {
            if self.list[i].0 != decoder {
                self.list[k] = self.list[i];
                k += 1;
            }
        }
        self.n = k;
    }

    /// The first event due at `now`; else the time of the next one, `None` when there is none.
    pub fn take(&mut self, now: u64) -> Result<(u64, usize), Option<u64>> {
        match self.list[..self.n].iter().position(|&(_, _, t)| t <= now) {
            Some(i) => {
                let (d, e, _) = self.list[i];
                self.list.copy_within(i + 1..self.n, i);
                self.n -= 1;
                Ok((d, e))
            }
            None => Err(self.list[..self.n].iter().map(|&(_, _, t)| t).min()),
        }
    }
}

impl Default for Deferred {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn started() -> Queue {
        let mut q = Queue::new();
        q.configure(64, 32);
        q.started = true;
        q
    }

    fn send(q: &mut Queue, pts: i64, flags: u32) -> usize {
        let (i, _) = q.acquire_input(0).unwrap();
        assert!(matches!(q.send(i, 0, 10, pts, flags), Sent::Queued { .. }));
        i
    }

    fn decode(q: &mut Queue, picture: Option<i64>) -> (usize, (bool, bool)) {
        let Step::Decode { slot, packet } = q.step(true) else { panic!("nothing to decode") };
        (slot, q.decoded(slot, packet, picture))
    }

    #[test]
    fn a_packet_goes_in_and_its_picture_comes_out() {
        let mut q = started();
        let (i, left) = q.acquire_input(0).unwrap();
        assert_eq!((i, left), (0, 3));
        assert_eq!(q.send(i, 0, 10, 33, 0), Sent::Queued { first: true, claimed: false });
        assert_eq!(decode(&mut q, Some(33)), (0, (true, true)));
        assert_eq!(q.acquire_output(), Some((0, 33, 0, 0)));
        assert_eq!(q.acquire_output(), None);
        assert!(q.release(0));
        assert!(!q.release(0));
        assert_eq!(q.step(false), Step::Idle);
        // A picture without its own packet.
        let Step::Ahead { slot } = q.step(true) else { panic!() };
        assert!(!q.ahead(slot, None));
        assert!(!q.slots[slot].used);
    }

    #[test]
    fn nothing_before_start_and_the_size_is_fixed_by_the_first_packet() {
        let mut q = Queue::new();
        assert_eq!(q.acquire_input(0), Err(None));
        assert_eq!(q.acquire_output(), None);
        assert_eq!(q.size(), (1920, 1080));
        q.started = true;
        send(&mut q, 0, 0);
        q.configure(8, 8);
        assert_eq!((q.width, q.height), (1920, 1080));
    }

    #[test]
    fn a_full_game_keeps_packets_queued() {
        let mut q = started();
        for n in 0..OUTPUTS as i64 {
            send(&mut q, n, 0);
            decode(&mut q, Some(n));
        }
        send(&mut q, 99, 0);
        assert_eq!(q.step(true), Step::Idle);
        assert_eq!(q.pending(), 1);
        let (i, ..) = q.acquire_output().unwrap();
        q.release(i);
        assert_eq!(decode(&mut q, Some(99)).0, i);
    }

    #[test]
    fn end_of_stream_drains_then_flags_an_empty_output() {
        let mut q = started();
        let held = q.acquire_input(0).unwrap().0;
        send(&mut q, 100, FLAG_EOS);
        assert_eq!(q.acquire_input(0), Err(None));
        // Inputs acquired before the end come back once, undecoded.
        assert_eq!(q.send(held, 0, 10, 0, 0), Sent::AfterEnd);
        assert_eq!(q.send(held, 0, 10, 0, 0), Sent::Refused(None));
        let (slot, events) = decode(&mut q, Some(66));
        assert_eq!(events, (false, true));
        assert_eq!((q.slots[slot].flags, q.draining()), (0, true));
        let Step::Drain { slot } = q.step(true) else { panic!() };
        q.drained(slot, Some(99));
        let Step::Drain { slot } = q.step(true) else { panic!() };
        q.drained(slot, None);
        assert_eq!((q.slots[slot].pic, q.slots[slot].pts, q.slots[slot].flags), (false, 100, FLAG_EOS));
        assert_eq!(q.step(true), Step::Idle);
    }

    #[test]
    fn an_empty_end_of_stream_packet_still_answers() {
        let mut q = started();
        send(&mut q, 5, FLAG_EOS);
        let (slot, events) = decode(&mut q, None);
        assert_eq!(events, (false, true));
        assert_eq!((q.slots[slot].pic, q.slots[slot].flags), (false, FLAG_EOS));
        assert!(!q.draining());
    }

    #[test]
    fn flush_withholds_inputs_the_game_still_holds() {
        let mut q = started();
        let (a, _) = q.acquire_input(0).unwrap();
        send(&mut q, 1, 0);
        decode(&mut q, Some(1));
        q.acquire_output();
        q.reset(false, 1000);
        assert!(q.slots[0].pic && !q.slots[0].used);
        assert!(!q.release(0));
        assert_eq!(q.acquire_output(), None);
        for _ in 0..INPUTS - 1 {
            assert_ne!(q.acquire_input(1001).unwrap().0, a);
        }
        assert_eq!(q.acquire_input(1001), Err(Some(1000 + STALE_NS)));
        // Sent after the flush: claimed back from the free list.
        assert_eq!(q.send(a, 0, 1, 0, 0), Sent::Queued { first: false, claimed: true });
        assert!(matches!(q.send(a, 0, 1, 0, 0), Sent::Refused(Some(_))));
        q.reset(true, 2000);
        assert!(!q.slots[0].pic);
        assert_eq!(q.pending(), 0);
    }

    #[test]
    fn a_picture_left_by_a_flush_stays_until_a_new_one() {
        let mut q = started();
        q.put_frame(0, Arc::new(vec![1]), true);
        send(&mut q, 1, 0);
        decode(&mut q, Some(1));
        q.reset(false, 0);
        let frame = q.take_frame(0);
        assert!(frame.is_empty());
        q.put_frame(0, frame, false);
        assert_eq!(*q.slots[0].frame, [1]);
        q.put_frame(0, Arc::new(vec![2]), true);
        assert_eq!(*q.slots[0].frame, [2]);
    }

    #[test]
    fn a_withheld_input_returns_after_its_time() {
        let mut q = started();
        for _ in 0..INPUTS {
            q.acquire_input(0).unwrap();
        }
        q.reset(false, 10);
        assert_eq!(q.acquire_input(11), Err(Some(10 + STALE_NS)));
        assert!(q.acquire_input(10 + STALE_NS).is_ok());
    }

    #[test]
    fn rendered_outputs() {
        let mut q = started();
        for n in 0..3 {
            send(&mut q, n, 0);
            decode(&mut q, Some(n));
            q.acquire_output();
        }
        // Never released by the game: the next rendered one frees the last.
        assert_eq!(q.rendered(0), 0);
        assert_eq!(q.rendered(1), 1);
        assert!(!q.slots[0].used);
        // Released by the game: from now on they wait for it.
        assert!(q.release(1));
        assert_eq!(q.rendered(2), 0);
        send(&mut q, 3, 0);
        decode(&mut q, Some(3));
        let (i, ..) = q.acquire_output().unwrap();
        assert_eq!(q.rendered(i), 0);
        assert!(q.slots[2].used);
    }

    #[test]
    fn deferred_events() {
        let mut d = Deferred::new();
        assert!(d.add(1, 0, 50));
        assert!(d.add(1, 0, 60)); // already due sooner
        assert!(d.add(2, 1, 40));
        assert!(d.add(1, 0, 10)); // sooner: added
        assert_eq!(d.take(5), Err(Some(10)));
        assert_eq!(d.take(45), Ok((2, 1)));
        d.drop_decoder(1);
        assert_eq!(d.take(100), Err(None));
        for i in 0..Deferred::CAP {
            assert!(d.add(i as u64, 0, 0));
        }
        assert!(!d.add(999, 0, 0));
    }
}
