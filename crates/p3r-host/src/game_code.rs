//! Small changes in main's code, made while it is loaded: a branch in the game's function goes to a few instructions in the
//! unused room behind main's code, and those go back.
//!
//! At the start the game loads 40 costume textures and keeps them. 33 are of costumes that come with a model of their own,
//! whose material loads them again when somebody wears it: they are left out (`DM_UE_COSTUMES_ALL=1` loads them).

use crate::output::{self, Word};
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering::Relaxed};

enum Step {
    Do(u32),
    /// `b <place in main>`
    Go(usize),
    /// `ldr x<n>, <the site's value>`
    Load(u32),
}
use Step::{Do, Go, Load};

/// Where a branch goes in, and the instruction there now.
struct Site {
    at: usize,
    was: u32,
    steps: &'static [Step],
}

/// The loop over the names of the costume textures: x21 is at a name, x23 behind the last of 40.
const COSTUMES: Site = Site {
    at: 0xae_b94c,
    was: 0xb940_0aa8,
    steps: &[
        Do(0xcb15_02f0), // sub x16, x23, x21
        Do(0xd344_fe10), // lsr x16, x16, #4
        Load(17),
        Do(0x9ad0_2631), // lsr x17, x17, x16
        Do(0x3600_0051), // tbz w17, #0, .+8
        Go(0xae_b940),
        Do(0xb940_0aa8), // ldr w8, [x21, #8]: the replaced one
        Go(0xae_b950),
    ],
};
/// The thread that starts the game's frames waits for its time with a timeout in whole milliseconds, rounded
/// down: in the last one it asks the clock again and again, 1 to 1.5 ms of a core in every frame. Rounded up
/// it sleeps, and a frame starts less than a millisecond later.
const FRAME_WAIT: Word = Word { at: 0x1f8_c6f4, was: 0x1e79_0008, now: 0x1e69_0008 }; // fcvtzu w8, d0 -> fcvtpu w8, d0
// The title goes through numbered steps. The first time: content warning 0, flashing lights 1, network question 2, logos 3,
// opening movie 4, added content 13, "press any button" 5. After quitting to it: its scenery 11, 13, 5.

/// `DM_UE_SKIP_WARNINGS`: the first time is taken for a later one.
const SHORT_WAY: Word = Word { at: 0x12b_d1e4, was: 0x3400_0308, now: 0xd503_201f }; // cbz w8, <the warnings> -> nop
/// `DM_UE_SKIP_MOVIE`: the logos are followed by 11, which waits for the black they end in, and not by the movie
/// (14: the expansion's).
const NO_MOVIE: [Word; 2] = [
    Word { at: 0x12b_2034, was: 0x5280_01d3, now: 0x5280_0173 }, // mov w19, #14 -> #11
    Word { at: 0x12b_2068, was: 0x5280_0088, now: 0x5280_0168 }, // mov w8, #4 -> #11
];
/// The warnings left out and the movie not: 11 is followed by the movie once ([`NEXT`]), later by 13 as ever.
const MOVIE_ONCE: Site = Site {
    at: 0x12a_f8a8,
    was: 0x5280_01a8, // mov w8, #13
    steps: &[
        Load(17),
        Do(0xb940_0228), // ldr w8, [x17]
        Do(0x5280_01b0), // mov w16, #13
        Do(0xb900_0230), // str w16, [x17]
        Go(0x12a_f8ac),
    ],
};
/// Behind the calls that fade the title picture and the movie in from black: [`TITLE`] becomes 1.
const SHOWS: [Site; 2] = [
    Site {
        at: 0x12b_497c,
        was: 0x5280_0028,
        steps: &[
            Do(0x5280_0028), // mov w8, #1: the replaced one
            Load(17),
            Do(0xb900_0228), // str w8, [x17]
            Go(0x12b_4980),
        ],
    },
    Site {
        at: 0x12b_3984,
        was: 0xf900_1e60,
        steps: &[
            Do(0xf900_1e60), // str x0, [x19, #0x38]: the replaced one
            Do(0x5280_0028), // mov w8, #1: free here
            Load(17),
            Do(0xb900_0228), // str w8, [x17]
            Go(0x12b_3988),
        ],
    },
];
/// With the warnings left out: 0 until the title or its movie shows, then 1 (the game's code writes it). -1: the
/// warnings are shown, or this is not the known game.
static TITLE: AtomicI32 = AtomicI32::new(-1);
static NEXT: AtomicI32 = AtomicI32::new(4);

/// For the app's start page, which stays until the title shows.
pub fn title() -> i32 {
    TITLE.load(Relaxed)
}

/// What a start leaves out, and where [`TITLE`] and [`NEXT`] are.
#[derive(Clone, Copy, Default)]
pub struct Intro {
    pub warnings: bool,
    pub movie: bool,
    pub title: u64,
    pub next: u64,
}

/// The field's minimap is brought up to date here in every frame that it is there for: it is in x0.
const MINIMAP_UPDATE: Site = Site {
    at: 0x110_ebc8,
    was: 0xd503_237f,
    steps: &[
        Do(0xd503_237f), // pacibsp: the replaced one
        Load(16),
        Do(0xf900_0200), // str x0, [x16]
        Go(0x110_ebcc),
    ],
};
static MINIMAP: AtomicU64 = AtomicU64::new(0);

/// The minimap's address, when the game updated it since the last call.
pub fn minimap() -> Option<u64> {
    Some(MINIMAP.swap(0, Relaxed)).filter(|&a| a != 0)
}

const NAMES: u32 = 40;
/// The one texture per player character (`T_PC000<n>_C102_00_Col`) that stays.
const KEPT: [u32; 7] = [0, 3, 8, 11, 14, 19, 24];

/// A bit per name left out, by its distance from the list's end.
fn left_out() -> u64 {
    (0..NAMES).filter(|i| !KEPT.contains(i)).fold(0, |m, i| m | 1 << (NAMES - i))
}

/// The bridges are at the room's end; `layers` has its start.
const ROOM: usize = 0x200;

fn branch(from: usize, to: usize) -> u32 {
    0x1400_0000 | (to.wrapping_sub(from) >> 2) as u32 & 0x03ff_ffff
}

fn site(s: &Site, value: u64, room: &mut usize, out: &mut Vec<Word>) {
    out.push(Word { at: s.at, was: s.was, now: branch(s.at, *room) });
    let from = *room;
    let literal = (from + 4 * s.steps.len()).next_multiple_of(8);
    for (i, step) in s.steps.iter().enumerate() {
        let at = from + 4 * i;
        let now = match *step {
            Do(w) => w,
            Go(to) => branch(at, to),
            Load(r) => 0x5800_0000 | (((literal - at) / 4) as u32) << 5 | r,
        };
        out.push(Word { at, was: 0, now });
    }
    out.push(Word { at: literal, was: 0, now: value as u32 });
    out.push(Word { at: literal + 4, was: 0, now: (value >> 32) as u32 });
    *room = literal + 8;
}

/// Everything to change in main, whose room behind the code ends at `ro_off`.
pub fn words(ro_off: usize, all_costumes: bool, skip: Intro) -> Vec<Word> {
    let (mut room, mut out) = (ro_off - ROOM, vec![FRAME_WAIT]);
    if !all_costumes {
        site(&COSTUMES, left_out(), &mut room, &mut out);
    }
    site(&MINIMAP_UPDATE, MINIMAP.as_ptr() as u64, &mut room, &mut out);
    if skip.warnings {
        out.push(SHORT_WAY);
        SHOWS.iter().for_each(|s| site(s, skip.title, &mut room, &mut out));
        if !skip.movie {
            site(&MOVIE_ONCE, skip.next, &mut room, &mut out);
        }
    }
    if skip.movie {
        out.extend(NO_MOVIE);
    }
    debug_assert!(room <= ro_off);
    out
}

/// Makes the changes in main's code before it is sealed; false when it is not the known code.
pub fn install(text: &mut [u32], known_build: bool) -> bool {
    let skip = Intro {
        warnings: crate::env::on("DM_UE_SKIP_WARNINGS", false),
        movie: crate::env::on("DM_UE_SKIP_MOVIE", false),
        title: TITLE.as_ptr() as u64,
        next: NEXT.as_ptr() as u64,
    };
    let done = known_build && output::apply(text, &words(text.len() * 4, crate::env::on("DM_UE_COSTUMES_ALL", false), skip));
    if done && skip.warnings {
        TITLE.store(0, Relaxed);
    }
    if done && (skip.warnings || skip.movie) {
        crate::log!("main: the title opens without {}", match (skip.warnings, skip.movie) {
            (true, true) => "the warnings, the logos and the movie",
            (true, false) => "the warnings and the logos",
            _ => "the movie",
        });
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    const RO: usize = 0x563_9000;
    const TEXT_END: usize = 0x563_8120;
    /// The most room: every bridge.
    const WARNINGS: Intro = Intro { warnings: true, movie: false, title: 0x1234_5678_9abc, next: 0x1234_5678_9ac0 };

    #[test]
    fn the_bridges_fit_behind_those_of_the_picture_s_shape() {
        let mine = words(RO, false, WARNINGS);
        let first = mine.iter().map(|w| w.at).filter(|&a| a >= TEXT_END).min().unwrap();
        let last = mine.iter().map(|w| w.at).max().unwrap();
        let theirs = crate::layers::words((1240, 1080), 0, TEXT_END).iter().map(|w| w.at).max().unwrap();
        assert!(theirs < first && last < RO, "{theirs:#x} {first:#x} {last:#x}");
        let mut at: Vec<_> = mine.iter().map(|w| w.at).collect();
        at.sort_unstable();
        at.dedup();
        assert_eq!(at.len(), mine.len());
    }

    /// Runs a bridge's few kinds of instructions from `at` until it leaves the room; the place it goes back to.
    fn run(code: &HashMap<usize, u32>, mut at: usize, x: &mut [u64; 32]) -> usize {
        let sx = |v: u32, bits: u32| ((v << (32 - bits)) as i32 >> (32 - bits)) as isize * 4;
        for _ in 0..32 {
            let w = code[&at];
            let (d, n, m) = ((w & 31) as usize, (w >> 5 & 31) as usize, (w >> 16 & 31) as usize);
            let mut next = at + 4;
            if w >> 26 == 5 {
                next = at.wrapping_add_signed(sx(w & 0x3ff_ffff, 26));
            } else if w >> 24 == 0x58 {
                let p = at.wrapping_add_signed(sx(w >> 5 & 0x7_ffff, 19));
                x[d] = u64::from(code[&p]) | u64::from(code[&(p + 4)]) << 32;
            } else if w == 0xb940_0aa8 {
                x[8] = 0x57;
            } else if w >> 25 == 0x1b {
                if (x[d] >> (w >> 19 & 31) & 1) as u32 == w >> 24 & 1 {
                    next = at.wrapping_add_signed(sx(w >> 5 & 0x3fff, 14));
                }
            } else if w >> 21 == 0x658 {
                x[d] = x[n] - x[m];
            } else if w == 0xd344_fe10 {
                x[16] >>= 4;
            } else if w == 0x9ad0_2631 {
                x[17] >>= x[16];
            } else if w == 0x5280_0028 {
                x[8] = 1;
            } else if w == 0x5280_01b0 {
                x[16] = 13;
            } else if w == 0xb940_0228 {
                x[8] = 4;
            } else if w == 0xb900_0228 || w == 0xb900_0230 {
                (x[30], x[29]) = (x[17], x[d]);
            } else if w == 0xd503_237f {
            } else if w == 0xf900_0200 {
                (x[30], x[29]) = (x[16], x[0]);
            } else if w == 0xf900_1e60 {
                x[19] = x[0];
            } else {
                panic!("{w:#x} at {at:#x}");
            }
            at = next;
            if at < TEXT_END {
                return at;
            }
        }
        panic!("no way back");
    }

    fn code() -> HashMap<usize, u32> {
        words(RO, false, WARNINGS).iter().map(|w| (w.at, w.now)).collect()
    }

    #[test]
    fn seven_costume_textures_are_loaded_at_the_start() {
        let c = code();
        let (list, end) = (0x795_0c28, 0x795_0ea8);
        let loaded: Vec<u32> = (0..NAMES)
            .filter(|i| {
                let mut x = [0; 32];
                (x[21], x[23]) = (list + 16 * u64::from(*i), end);
                match run(&c, COSTUMES.at, &mut x) {
                    0xae_b950 => x[8] == 0x57,
                    0xae_b940 => false,
                    to => panic!("{to:#x}"),
                }
            })
            .collect();
        assert_eq!(loaded, KEPT);
        assert!(words(RO, true, Intro::default()).iter().all(|w| w.at != COSTUMES.at));
    }

    #[test]
    fn the_title_tells_when_it_shows() {
        let (c, mut x) = (code(), [0; 32]);
        assert_eq!(run(&c, SHOWS[0].at, &mut x), SHOWS[0].at + 4);
        // where it was written, what, and what the game goes on with
        assert_eq!((x[30], x[29], x[8]), (WARNINGS.title, 1, 1));
        let mut x = [0; 32];
        assert_eq!(run(&c, SHOWS[1].at, &mut x), SHOWS[1].at + 4);
        assert_eq!((x[30], x[29]), (WARNINGS.title, 1));
        // the start's screens are shown unless it is asked for
        assert_eq!(title(), -1);
    }

    #[test]
    fn the_minimap_is_told_once_an_update() {
        let (c, mut x) = (code(), [0; 32]);
        x[0] = 0x7f00_1234;
        assert_eq!(run(&c, MINIMAP_UPDATE.at, &mut x), MINIMAP_UPDATE.at + 4);
        assert_eq!((x[30], x[29]), (MINIMAP.as_ptr() as u64, 0x7f00_1234));
        MINIMAP.store(5, Relaxed);
        assert_eq!((minimap(), minimap()), (Some(5), None));
    }

    #[test]
    fn the_movie_follows_the_scenery_once() {
        let (c, mut x) = (code(), [0; 32]);
        assert_eq!(run(&c, MOVIE_ONCE.at, &mut x), MOVIE_ONCE.at + 4);
        // read from there, and 13 written back for the next time
        assert_eq!((x[8], x[30], x[29]), (4, WARNINGS.next, 13));
    }

    #[test]
    fn warnings_and_movie_are_left_out_on_their_own() {
        let at = |warnings, movie| {
            let skip = Intro { warnings, movie, ..WARNINGS };
            words(RO, true, skip).iter().map(|w| w.at).filter(|&a| a < TEXT_END).skip(2).collect::<Vec<_>>()
        };
        assert!(at(false, false).is_empty());
        assert_eq!(at(false, true), NO_MOVIE.map(|w| w.at));
        assert_eq!(at(true, false), [SHORT_WAY.at, SHOWS[0].at, SHOWS[1].at, MOVIE_ONCE.at]);
        assert_eq!(at(true, true), [SHORT_WAY.at, SHOWS[0].at, SHOWS[1].at, NO_MOVIE[0].at, NO_MOVIE[1].at]);
    }

    #[test]
    fn another_build_is_left_alone() {
        let mut text = vec![0u32; RO / 4];
        assert!(!install(&mut text, true));
        assert!(text.iter().all(|&w| w == 0));
        for w in words(RO, false, WARNINGS) {
            text[w.at / 4] = w.was;
        }
        assert!(!install(&mut text, false));
        assert!(install(&mut text, true));
        assert_eq!(text[COSTUMES.at / 4], branch(COSTUMES.at, RO - ROOM));
    }
}
