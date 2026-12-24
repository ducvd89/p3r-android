//! While the app is in the background its memory goes to Android's compressed swap.
//!
//! A paused game holds several GB, and Android ends whole rows of apps, one marked to stay last, when little is free as the phone
//! wakes for a moment in its sleep (seen on an AYANEO Pocket DMG: two minutes after the screen went off). The game's threads stand
//! still then, so what they use can be compressed, to about a quarter; each page comes back by itself when it is used again.
//! What the graphics driver holds cannot be moved and stays.

use crate::env;
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
use std::time::{Duration, Instant};

/// Counts the moves to and from the background: a run that finds another number stops.
static TURN: AtomicU32 = AtomicU32::new(0);
/// A quick look at another app is over before this.
const WAIT: Duration = Duration::from_secs(4);
/// Memory offered to the kernel at a time, so that coming back never waits for long.
const STEP: u64 = 16 << 20;

/// Memory of this process alone that no file stands behind, from a line of `/proc/self/maps`. Code stays, and so does room that is
/// only reserved.
fn movable(line: &str) -> Option<(u64, u64)> {
    let mut f = line.split_ascii_whitespace();
    let (span, perm) = (f.next()?, f.next()?);
    let inode = f.nth(2)?;
    let name = f.next().unwrap_or("");
    if !perm.starts_with('r') || !perm.ends_with('p') || perm.contains('x') || inode != "0" || !(name.is_empty() || name.starts_with("[anon:")) {
        return None;
    }
    let (a, b) = span.split_once('-')?;
    Some((u64::from_str_radix(a, 16).ok()?, u64::from_str_radix(b, 16).ok()?))
}

/// Whether the swap still has room: a quarter of it is left to the others.
fn room(meminfo: &str) -> bool {
    let kb = |key| crate::gfx::tex::evict::meminfo(meminfo, key);
    kb("SwapFree:") * 4 > kb("SwapTotal:")
}

fn meminfo() -> String {
    std::fs::read_to_string("/proc/meminfo").unwrap_or_default()
}

#[cfg(target_os = "android")]
fn offer(from: u64, to: u64) -> bool {
    const MADV_PAGEOUT: i32 = 21;
    // SAFETY: advice about where pages are kept; their contents stay. A range that is gone or cannot be moved is refused.
    let r = unsafe { libc::madvise(from as *mut _, (to - from) as usize, MADV_PAGEOUT) };
    r == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::EINVAL)
}
#[cfg(not(target_os = "android"))]
fn offer(_: u64, _: u64) -> bool {
    true
}

/// Offers `ranges` in steps while `go` says so. Returns how much, and whether it came to the end.
fn run(ranges: &[(u64, u64)], mut go: impl FnMut() -> bool, mut offer: impl FnMut(u64, u64) -> bool) -> (u64, bool) {
    let (mut done, mut refused) = (0, 0);
    for &(from, to) in ranges {
        let mut at = from;
        while at < to {
            if !go() {
                return (done, false);
            }
            let end = to.min(at + STEP);
            if offer(at, end) {
                done += end - at;
            } else {
                // a mapping the kernel never moves; a kernel without this advice refuses the first ones all
                refused += 1;
                if done == 0 && refused > 32 {
                    return (0, false);
                }
                break;
            }
            at = end;
        }
    }
    (done, true)
}

/// The app went to the background (`true`) or is back.
pub fn background(on: bool) {
    let turn = TURN.fetch_add(1, SeqCst) + 1;
    if !on || !env::on("DM_SLEEP_SWAP", true) {
        return;
    }
    let work = move || {
        std::thread::sleep(WAIT);
        let still = || TURN.load(SeqCst) == turn;
        let before = meminfo();
        if !still() || !room(&before) {
            return;
        }
        let start = Instant::now();
        let maps = std::fs::read_to_string("/proc/self/maps").unwrap_or_default();
        let ranges: Vec<_> = maps.lines().filter_map(movable).collect();
        drop(maps);
        let (_, all) = run(&ranges, || still() && room(&meminfo()), offer);
        let after = meminfo();
        let mb = |t: &str, key| crate::gfx::tex::evict::meminfo(t, key) >> 10;
        crate::log!(
            "[lifecycle] background: {} MiB of memory compressed in {:.1} s{}; free {} -> {} MiB, swap free {} -> {} MiB",
            mb(&before, "SwapFree:").saturating_sub(mb(&after, "SwapFree:")),
            start.elapsed().as_secs_f32(),
            if all { "" } else { " (stopped early)" },
            mb(&before, "MemFree:"),
            mb(&after, "MemFree:"),
            mb(&before, "SwapFree:"),
            mb(&after, "SwapFree:"),
        );
    };
    if let Err(e) = std::thread::Builder::new().name("p3r-asleep".into()).spawn(work) {
        crate::log!("[lifecycle] background: no thread to compress memory ({e})");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_processes_own_memory_moves() {
        let yes = ["7a00000000-7a00200000 rw-p 00000000 00:00 0", "7a00000000-7a00200000 r--p 00000000 00:00 0   [anon:scudo:primary]"];
        for l in yes {
            assert_eq!(movable(l), Some((0x7a_0000_0000, 0x7a_0020_0000)), "{l}");
        }
        for l in [
            "7a00000000-7a00200000 ---p 00000000 00:00 0",
            "7a00000000-7a00200000 r-xp 00000000 00:00 0",
            "7a00000000-7a00200000 rwxp 00000000 00:00 0 [anon:dalvik-jit]",
            "7a00000000-7a00200000 rw-s 00000000 00:05 1234 /dev/kgsl-3d0",
            "7a00000000-7a00200000 rw-p 00001000 fe:2c 991 /data/app/lib/arm64/libnxhost.so",
            "7a00000000-7a00200000 rw-p 00000000 00:00 0 [stack]",
            "7a00000000-7a00200000 r--p 00000000 00:00 0 [vvar]",
            "",
            "nonsense",
        ] {
            assert_eq!(movable(l), None, "{l}");
        }
    }

    #[test]
    fn others_keep_a_quarter_of_the_swap() {
        let t = |free| format!("MemFree: 1 kB\nSwapTotal: 4000 kB\nSwapFree: {free} kB\n");
        assert!(room(&t(1001)) && !room(&t(1000)) && !room(&t(0)));
        assert!(!room("SwapTotal: 0 kB\nSwapFree: 0 kB\n") && !room(""), "a phone without swap");
    }

    #[test]
    fn it_works_in_steps_and_stops_when_the_player_is_back() {
        let ranges = [(0, 3 * STEP / 2), (1 << 40, (1 << 40) + 10)];
        let mut seen = Vec::new();
        assert_eq!(run(&ranges, || true, |a, b| { seen.push((a, b)); true }), (3 * STEP / 2 + 10, true));
        assert_eq!(seen, [(0, STEP), (STEP, 3 * STEP / 2), (1 << 40, (1 << 40) + 10)]);
        let mut left = 1;
        assert_eq!(run(&ranges, || { left -= 1; left >= 0 }, |_, _| true), (STEP, false));
        // one refused range is passed over; refusing everything ends it
        assert_eq!(run(&ranges, || true, |a, _| a > 0), (10, true));
        let mut n = 0;
        assert_eq!(run(&[(0, 1); 100], || true, |_, _| { n += 1; false }), (0, false));
        assert_eq!(n, 33);
    }
}
