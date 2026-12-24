//! The rooms of command memory an empty pool's grants are carved from.
//!
//! A grant made while another room is still open takes its room in another lane, so both can give their
//! tails back. With every lane's room open, the lane granted longest ago is used again and its open room
//! is kept whole. A room is given back only while it is the last one handed out in its lane, so the
//! bytes after an END are no longer the recording's to write.
//!
//! Pure: no Vulkan, no lock, no allocation. One arena per thread, in [`super::cmdmem`].

use std::ffi::c_int;

/// `NVN_CMDARENA_LANES`.
pub const LANES: usize = 4;

/// One lane: `[cur, end)` are the free bytes of its chunk, `room` the start of its open room (null:
/// none), `seq` the arena count at its last grant.
#[derive(Clone, Copy)]
pub struct Lane {
    pub cur: *mut u8,
    pub end: *mut u8,
    pub room: *mut u8,
    pub seq: u64,
}

/// An arena: [`LANES`] lanes and the count every grant takes a number from.
#[derive(Clone, Copy)]
pub struct Arena {
    pub lanes: [Lane; LANES],
    pub seq: u64,
}

/// `align8`.
fn align8(p: *mut u8) -> *mut u8 {
    ((p as usize + 7) & !7usize) as *mut u8
}

impl Arena {
    /// An arena with no chunk in any lane.
    pub const fn new() -> Self {
        const EMPTY: Lane = Lane { cur: std::ptr::null_mut(), end: std::ptr::null_mut(), room: std::ptr::null_mut(), seq: 0 };
        Self { lanes: [EMPTY; LANES], seq: 0 }
    }

    /// `nvn_cmdarena_lane_pick`: the lane for the next grant, one with no open room (the first such),
    /// else the one granted longest ago.
    pub fn lane_pick(&self) -> usize {
        let mut old = 0;
        for i in 0..LANES {
            if self.lanes[i].room.is_null() {
                return i;
            }
            if self.lanes[i].seq < self.lanes[old].seq {
                old = i;
            }
        }
        old
    }

    /// `nvn_cmdarena_take`: a room of `room` bytes at the lane's free start, or null when its chunk has
    /// too little left (the caller adds a chunk with [`Arena::add`] and asks again).
    pub fn take(&mut self, lane: usize, room: usize) -> *mut u8 {
        let l = &mut self.lanes[lane];
        if l.cur.is_null() {
            return std::ptr::null_mut();
        }
        let p = align8(l.cur);
        if p > l.end || (l.end as usize - p as usize) < room {
            return std::ptr::null_mut();
        }
        // SAFETY: p is inside the lane's chunk, which holds `room` bytes from there.
        l.cur = unsafe { p.add(room) };
        l.room = p;
        self.seq = self.seq.wrapping_add(1);
        l.seq = self.seq;
        p
    }

    /// `nvn_cmdarena_add`: a new chunk `[mem, mem + n)` for the lane; what was left of its old one is
    /// dropped, and its grant count stays.
    pub fn add(&mut self, lane: usize, mem: *mut u8, n: usize) {
        let seq = self.lanes[lane].seq;
        // SAFETY: the chunk is [mem, mem + n).
        self.lanes[lane] = Lane { cur: mem, end: unsafe { mem.add(n) }, room: std::ptr::null_mut(), seq };
    }

    /// `nvn_cmdarena_end`: a recording ended at `wp` in the segment that ends at `seg_end`. True when
    /// that segment is a lane's open room, and then its tail after `wp` went back (the caller ends the
    /// command buffer's segment at `wp`).
    pub fn end(&mut self, wp: *mut u8, seg_end: *const u8) -> bool {
        if wp.is_null() {
            return false;
        }
        for i in 0..LANES {
            let l = &mut self.lanes[i];
            if !l.room.is_null() && l.cur.cast_const() == seg_end && wp >= l.room && wp <= l.cur {
                l.cur = wp;
                l.room = std::ptr::null_mut();
                return true;
            }
        }
        false
    }

    /// `nvn_cmdarena_lane_at`: the lane whose free start is `p` with no open room, or -1.
    pub fn lane_at(&self, p: *const u8) -> c_int {
        for i in 0..LANES {
            if self.lanes[i].room.is_null() && !self.lanes[i].cur.is_null() && self.lanes[i].cur.cast_const() == p {
                return i as c_int;
            }
        }
        -1
    }
}

impl Default for Arena {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A chunk of `n` bytes at a fixed address, so the tests can name the rooms by hand.
    fn chunk(n: usize) -> *mut u8 {
        // SAFETY: a block of n bytes, aligned to 16 and never freed while the test reads it.
        unsafe { std::alloc::alloc(std::alloc::Layout::from_size_align(n, 16).unwrap()) }
    }

    /// `m + off`, for the addresses the tests name by hand.
    fn at(m: *mut u8, off: usize) -> *mut u8 {
        // SAFETY: m is a chunk of at least off bytes.
        unsafe { m.add(off) }
    }

    #[test]
    fn lane_pick_takes_the_first_lane_with_no_room_then_the_oldest() {
        let mut a = Arena::new();
        let m = chunk(4096);
        assert_eq!(a.lane_pick(), 0);
        a.add(0, m, 4096);
        assert_eq!(a.take(0, 64), m); // lane 0 now has an open room
        assert_eq!(a.lane_pick(), 1);
        a.add(1, at(m, 8192), 4096);
        assert_eq!(a.take(1, 64), at(m, 8192));
        assert_eq!(a.lane_pick(), 2);
        // A lane with no chunk answers null and opens no room, so it is still the one picked.
        assert!(a.take(2, 64).is_null());
        assert!(a.lanes[2].room.is_null());
        assert_eq!(a.lane_pick(), 2);
        a.add(2, at(m, 16384), 4096);
        assert_eq!(a.take(2, 64), at(m, 16384));
        assert_eq!(a.lane_pick(), 3);
        a.add(3, at(m, 24576), 4096);
        assert_eq!(a.take(3, 64), at(m, 24576));
        // Every lane open: the one granted longest ago, lane 0 (seq 1).
        assert_eq!(a.lane_pick(), 0);
    }

    #[test]
    fn take_aligns_and_counts_and_stops_at_the_end() {
        let mut a = Arena::new();
        let m = chunk(64);
        a.add(0, at(m, 1), 63); // the chunk starts unaligned: the first room is at m + 8
        assert_eq!(a.take(0, 8), at(m, 8));
        assert_eq!(a.lanes[0].cur, at(m, 16));
        assert_eq!(a.lanes[0].room, at(m, 8));
        assert_eq!(a.seq, 1);
        assert_eq!(a.lanes[0].seq, 1);
        // 48 bytes left of the chunk, from m + 16 to m + 64: a room of 49 does not fit.
        assert!(a.take(0, 49).is_null());
        assert_eq!(a.lanes[0].cur, at(m, 16));
        assert_eq!(a.take(0, 48), at(m, 16));
        assert!(a.take(0, 1).is_null()); // nothing left at all
        // A lane with no chunk answers null and changes nothing.
        assert!(a.take(3, 8).is_null());
    }

    #[test]
    fn add_drops_the_old_chunk_and_keeps_the_grant_count() {
        let mut a = Arena::new();
        let m = chunk(4096);
        a.add(0, m, 4096);
        a.take(0, 64);
        assert_eq!(a.lanes[0].seq, 1);
        a.add(0, at(m, 8192), 1024);
        assert_eq!(a.lanes[0].cur, at(m, 8192));
        assert_eq!(a.lanes[0].end, at(m, 9216));
        assert!(a.lanes[0].room.is_null());
        assert_eq!(a.lanes[0].seq, 1); // the count of grants stays
    }

    #[test]
    fn end_gives_the_tail_back_only_in_the_lanes_open_room() {
        let mut a = Arena::new();
        let m = chunk(4096);
        a.add(0, m, 4096);
        let room = a.take(0, 64);
        // The segment does not end at the lane's free start: nothing goes back.
        assert!(!a.end(at(room, 8), at(m, 4096)));
        assert_eq!(a.lanes[0].cur, at(m, 64));
        // The segment ends at the lane's free start and wp is inside the room: the tail goes back.
        a.lanes[0].cur = at(room, 32);
        assert!(a.end(at(room, 8), at(room, 32)));
        assert_eq!(a.lanes[0].cur, at(room, 8));
        assert!(a.lanes[0].room.is_null());
        // A null write pointer never ends a room.
        assert!(!a.end(std::ptr::null_mut(), at(room, 32)));
        // A room of another lane is not touched by a write pointer outside it.
        a.add(1, at(m, 8192), 4096);
        let r1 = a.take(1, 64);
        assert!(!a.end(at(m, 8), at(m, 8192 + 64)));
        assert_eq!(a.lanes[1].cur, at(m, 8192 + 64));
        // Its own room, ended at its own free start: it goes back.
        assert!(a.end(at(r1, 8), at(m, 8192 + 64)));
        assert_eq!(a.lanes[1].cur, at(r1, 8));
    }

    #[test]
    fn lane_at_finds_the_free_start_with_no_room() {
        let mut a = Arena::new();
        let m = chunk(4096);
        a.add(2, m, 4096);
        assert_eq!(a.lane_at(m), 2);
        a.take(2, 64);
        assert_eq!(a.lane_at(m), -1); // the lane has an open room now
        a.end(at(m, 8), at(m, 64));
        assert_eq!(a.lane_at(at(m, 8)), 2); // the tail went back: the free start is m + 8
        assert_eq!(a.lane_at(at(m, 128)), -1);
    }

    /// A xorshift, so the run is the same every time and needs no crate.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
    }

    /// One lane of the plain model: its chunk, and every room handed out of it.
    struct Model {
        cur: usize,
        end: usize,
        room: Option<usize>,
        rooms: Vec<(usize, usize)>,
    }

    fn model() -> Model {
        Model { cur: 0, end: 0, room: None, rooms: Vec::new() }
    }

    /// 100,000 random steps of the arena beside a plain model of rooms that never overlap: every room
    /// the arena hands out is inside its lane's chunk and past every room before it, and at the end
    /// every lane's free start and open room are the model's.
    #[test]
    fn a_hundred_thousand_random_steps_match_a_plain_model() {
        const CH: usize = 64 << 10;
        let mut a = Arena::new();
        let mut m: [Model; LANES] = std::array::from_fn(|_| model());
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        let mut grants = 0u64;
        let mut backs = 0u64;
        for _ in 0..100_000 {
            let lane = (rng.next() % LANES as u64) as usize;
            match rng.next() % 4 {
                0 => {
                    // A new chunk for the lane, at an address the model knows.
                    let mem = chunk(CH);
                    a.add(lane, mem, CH);
                    m[lane] = Model { cur: mem as usize, end: (mem as usize) + CH, room: None, rooms: Vec::new() };
                }
                1 | 2 => {
                    let room = 8 + (rng.next() % 512) as usize;
                    let p = a.take(lane, room);
                    let mm = &mut m[lane];
                    if p.is_null() {
                        // The model says the same: no chunk, or too little left.
                        assert_eq!(mm.cur == 0 || mm.end - mm.cur < room, true);
                        continue;
                    }
                    grants += 1;
                    assert!(p as usize >= mm.cur && (p as usize) + room <= mm.end);
                    for &(s, e) in &mm.rooms {
                        assert!(e <= p as usize || s >= (p as usize) + room);
                    }
                    mm.cur = (p as usize) + room;
                    mm.room = Some(p as usize);
                    mm.rooms.push((p as usize, (p as usize) + room));
                }
                _ => {
                    // A recording ended in the lane's open room: its tail goes back.
                    let (cur, room) = (m[lane].cur, m[lane].room);
                    let Some(r) = room else { continue };
                    let wp = r + 8 + (rng.next() % 64) as usize;
                    if wp > cur {
                        continue;
                    }
                    if a.end(at(r as *mut u8, wp - r), at(cur as *mut u8, 0)) {
                        backs += 1;
                        m[lane].cur = wp;
                        m[lane].room = None;
                        // The room keeps only the bytes the recording wrote; the tail is free again.
                        m[lane].rooms.last_mut().unwrap().1 = wp;
                    }
                }
            }
        }
        assert!(grants > 0 && backs > 0);
        for l in 0..LANES {
            assert_eq!(a.lanes[l].cur as usize, m[l].cur);
            assert_eq!(a.lanes[l].room as usize, m[l].room.unwrap_or(0));
        }
    }
}
