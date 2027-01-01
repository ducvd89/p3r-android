//! The rules of [`crate::ue_memory`]: how many of the game's unused pages go back to Android, and how much
//! memory its textures may take. No system calls.

pub const MIB: u64 = 1 << 20;

/// Seconds a page count is looked at before what stayed unused goes back.
const WINDOW: usize = 10;
/// Unused bytes the game keeps, so that its next allocations need no new pages.
const KEEP: u64 = 64 * MIB;
/// ... while Android is short of memory.
const KEEP_PRESSED: u64 = 16 * MIB;
/// The most one turn gives back: about a millisecond of work, a few turns a second.
pub const TURN: u64 = 8 * MIB;
/// Giving pages back can split Android's list of mappings: none past this share of the most it takes.
const MAPS_PCT: i64 = 45;

/// The game's unused bytes, once a second.
#[derive(Default)]
pub struct Unused {
    seen: [u64; WINDOW],
    n: usize,
}

impl Unused {
    pub const fn new() -> Self {
        Unused { seen: [0; WINDOW], n: 0 }
    }

    pub fn look(&mut self, bytes: u64) {
        self.seen[self.n % WINDOW] = bytes;
        self.n += 1;
    }

    /// What goes back now, `held` being unused at this moment: only what stayed unused the whole window,
    /// less what is kept.
    pub fn turn(&self, held: u64, pressed: bool) -> u64 {
        if self.n < WINDOW {
            return 0;
        }
        let low = self.seen.iter().copied().min().unwrap_or(0).min(held);
        let give = low.saturating_sub(if pressed { KEEP_PRESSED } else { KEEP }).min(TURN);
        // not worth a turn
        if give < MIB { 0 } else { give }
    }

    /// `bytes` went back: they were in every look.
    pub fn gave(&mut self, bytes: u64) {
        for s in &mut self.seen {
            *s = s.saturating_sub(bytes);
        }
    }
}

/// Whether Android's list of mappings has room for more pieces. Nothing counted yet: no.
pub fn maps_room(count: i32, max: i32) -> bool {
    count > 0 && max > 0 && i64::from(count) * 100 < MAPS_PCT * i64::from(max)
}

/// Free memory the textures leave to everything else.
const SPARE_MB: i64 = 768;
/// The least the textures get: about 700 MB of them never stream and count as well.
const LEAST_MB: i64 = 760;
const STEP_MB: i64 = 16;
/// The budget falls when this many looks (one a second) say so, and rises only after many more: a texture
/// that comes and goes is worse than a soft one.
const FALL: usize = 5;
const RISE: usize = 30;

/// Unreal's texture budget (`r.Streaming.PoolSize`, MB) for the memory that is free.
pub struct Textures {
    looks: [i64; RISE],
    n: usize,
}

impl Default for Textures {
    fn default() -> Self {
        Self::new()
    }
}

impl Textures {
    pub const fn new() -> Self {
        Textures { looks: [0; RISE], n: 0 }
    }

    /// The budget from now on. `set`: what it is, `own`: the game's own value, which it never passes;
    /// `used`: the textures' memory now; `free`: what Android could still give. All in MB.
    pub fn look(&mut self, set: i64, own: i64, used: i64, free: i64) -> i64 {
        // a texture is in the game's memory and, for the GPU, in an image
        let room = (free - SPARE_MB) / 2;
        let least = LEAST_MB.min(own);
        let want = (used + room).clamp(least, own);
        self.looks[self.n % RISE] = want;
        self.n += 1;
        let (n, looks) = (self.n, self.looks);
        let last = |k: usize| (1..=k.min(n)).map(move |i| looks[(n - i) % RISE]);
        let step = |v: i64| if v >= own { own } else { (v - v % STEP_MB).max(least) };
        let (most, lowest) = (last(FALL).max().unwrap_or(own), last(RISE).min().unwrap_or(own));
        if free < SPARE_MB / 2 && want < set {
            return step(want);
        }
        if self.n >= FALL && most < set {
            return step(most);
        }
        if self.n >= RISE && (lowest >= set + 2 * STEP_MB || lowest >= own) && lowest > set {
            return step(lowest);
        }
        set
    }
}

/// The bytes that `[start, size]` ranges cover together.
pub fn covered(mut ranges: Vec<(u64, u64)>) -> u64 {
    ranges.sort_unstable();
    let (mut sum, mut end) = (0, 0);
    for (at, size) in ranges {
        let to = at + size;
        sum += to.saturating_sub(at.max(end));
        end = end.max(to);
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_stayed_unused_goes_back() {
        let mut u = Unused::new();
        for _ in 0..WINDOW - 1 {
            u.look(500 * MIB);
            assert_eq!(u.turn(500 * MIB, false), 0, "not looked at long enough");
        }
        u.look(70 * MIB);
        // the game used most of it a moment ago
        assert_eq!(u.turn(500 * MIB, false), 6 * MIB);
        assert_eq!(u.turn(500 * MIB, true), TURN);
        // and now has less than that
        assert_eq!(u.turn(64 * MIB, false), 0);
    }

    #[test]
    fn giving_back_ends_at_what_is_kept() {
        let mut u = Unused::new();
        let mut held = 500 * MIB;
        for _ in 0..WINDOW {
            u.look(held);
        }
        let mut turns = 0;
        loop {
            let give = u.turn(held, false);
            if give == 0 {
                break;
            }
            held -= give;
            u.gave(give);
            turns += 1;
        }
        assert_eq!((held, turns), (KEEP, 55));
    }

    #[test]
    fn mappings_near_the_limit_stop_it() {
        assert!(maps_room(21_304, 65_530));
        assert!(!maps_room(30_000, 65_530));
        assert!(!maps_room(0, 65_530) && !maps_room(10, 0), "not counted yet");
    }

    fn run(t: &mut Textures, set: &mut i64, looks: usize, own: i64, used: i64, free: i64) {
        for _ in 0..looks {
            *set = t.look(*set, own, used, free);
        }
    }

    #[test]
    fn with_memory_free_the_game_s_own_budget_stays() {
        let (mut t, mut set) = (Textures::new(), 2000);
        run(&mut t, &mut set, 100, 2000, 1500, 4700);
        assert_eq!(set, 2000);
    }

    #[test]
    fn it_falls_when_memory_stays_short_and_comes_back_slowly() {
        let (mut t, mut set) = (Textures::new(), 2000);
        run(&mut t, &mut set, FALL - 1, 2000, 1200, 800);
        assert_eq!(set, 2000, "a moment is not enough");
        run(&mut t, &mut set, 1, 2000, 1200, 800);
        assert_eq!(set, 1216);
        run(&mut t, &mut set, RISE - 1, 2000, 1200, 4000);
        assert_eq!(set, 1216, "not yet");
        run(&mut t, &mut set, 1, 2000, 1200, 4000);
        assert_eq!(set, 2000);
    }

    #[test]
    fn almost_nothing_left_acts_at_once_and_the_least_stays() {
        let (mut t, mut set) = (Textures::new(), 2000);
        run(&mut t, &mut set, 1, 2000, 900, 100);
        assert_eq!(set, LEAST_MB);
        // a game that asks for less than the least keeps its own
        let (mut t, mut set) = (Textures::new(), 500);
        run(&mut t, &mut set, 50, 500, 900, 100);
        assert_eq!(set, 500);
    }

    #[test]
    fn memory_shared_by_textures_counts_once() {
        assert_eq!(covered(vec![(100, 50), (0, 20), (120, 80), (10, 5)]), 120);
        assert_eq!(covered(Vec::new()), 0);
    }
}
