//! How much memory the texture cache's images may take, and when one is evicted (`vka_texlimit.h`,
//! vka_tex.c `vka_tex_prune_locked`).
//!
//! The limit is the most image memory the device can hold without pushing the game or the system out of
//! RAM, measured not guessed: the images' own bytes plus what the process could still allocate (the
//! smaller of Android's MemAvailable less a reserve and the image heap's budget, less what else uses that
//! heap), never under a floor, and no more than what is not the working set while the system stalls on
//! memory. `DM_VK_IMG_LIMIT_MB`, when set, replaces it. Eviction is least recently used first and never
//! takes an image used in the current or the previous frame: when everything over the limit is in use the
//! cache stays over it (a working set larger than the limit would otherwise be uploaded again every
//! frame).

use std::cmp::Ordering;

/// `VKTL_MIB`.
const MIB: u64 = 1 << 20;
/// `VKTL_FLOOR`: the limit is never under this.
pub const FLOOR: u64 = 512 * MIB;
/// `VKTL_12GB`: the 12 GB class, whose reserve rule differs while the system stalls.
const TWELVE_GB: u64 = 12 * 1024 * MIB;
/// `VKTL_PSI_HOLD` / `VKTL_PSI_EASE` / `VKTL_PSI_SHRINK`, percent.
const PSI_HOLD: f64 = 10.0;
const PSI_EASE: f64 = 3.0;
const PSI_SHRINK: f64 = 25.0;
/// `VKTL_PSI_STEP`: give back at most an eighth of what is not the working set in one update.
const PSI_STEP: u64 = 8;
/// `VKTL_KEEP_FRAMES`: an image used in the current or the previous frame stays.
const KEEP_FRAMES: u64 = 2;
/// `VKTL_WS_FRAMES`: an image used within this many frames is the scene's working set.
const WS_FRAMES: u64 = 8;
/// `VKTL_GPU_FRAMES`: a GPU-only image goes after this many unused frames when the system stalls hard.
const GPU_FRAMES: u64 = 120;

/// `VKTL_PSI_SOME` / `VKTL_PSI_FULL`: the /proc/pressure/memory lines the reserve reads.
pub const PSI_SOME: &str = "some avg10=";
pub const PSI_FULL: &str = "full avg10=";

/// `vktl_in`: what the limit is measured from.
#[derive(Clone, Copy, Default)]
pub struct In {
    /// /proc/meminfo MemTotal and MemAvailable (0 = not known).
    pub mem_total: u64,
    pub mem_avail: u64,
    /// The image memory type's heap (0 = not known).
    pub heap_size: u64,
    /// VK_EXT_memory_budget for that heap (budget 0 = not available).
    pub heap_budget: u64,
    pub heap_usage: u64,
    /// The cache's own image bytes now.
    pub img_bytes: u64,
    /// The bytes of the working set's images.
    pub ws_bytes: u64,
    /// /proc/pressure/memory "some avg10", percent (< 0 = not known).
    pub psi_some10: f64,
}

/// `vktl_cfg`: the switches. `DM_VK_IMG_RESERVE_MB` picks the reserve's rule, `DM_VK_IMG_PSI` the
/// pressure policy and its three marks.
#[derive(Clone, Copy)]
pub struct Cfg {
    /// `DM_VK_IMG_RESERVE_MB`: > 0 fixes the RAM reserve to that many MiB.
    pub mb: i32,
    /// `DM_VK_IMG_PSI`: the pressure policy on (the default) or off.
    pub psi: bool,
    pub hold: f64,
    pub ease: f64,
    pub shrink: f64,
}

impl Default for Cfg {
    fn default() -> Cfg {
        Cfg { mb: 0, psi: true, hold: PSI_HOLD, ease: PSI_EASE, shrink: PSI_SHRINK }
    }
}

/// A mark that is not a finite positive percent would press and ease on the same reading, so the default
/// fills in for it. (NaN and infinity fail both comparisons.)
fn mark_ok(v: f64) -> bool {
    v > 0.0 && v < 1e9
}

impl Cfg {
    /// The values an env switch gave, made safe. The C normalises a `psi` that is neither 0 nor 1 to 1;
    /// a `bool` cannot express that, so it is left as the caller set it.
    pub fn check(self) -> Cfg {
        let mut c = self;
        if !mark_ok(c.hold) {
            c.hold = PSI_HOLD;
        }
        if !mark_ok(c.ease) {
            c.ease = PSI_EASE;
        }
        if !mark_ok(c.shrink) {
            c.shrink = PSI_SHRINK;
        }
        if c.ease >= c.hold {
            c.hold = PSI_HOLD;
            c.ease = PSI_EASE;
        }
        c
    }
}

/// `vktl_sub`: a minus b, never under zero.
fn sub(a: u64, b: u64) -> u64 {
    a.saturating_sub(b)
}

/// `vktl_reserve`: what RAM keeps free for the game's own growth, the rest of the process and the system.
///
/// A 32nd, at least 512 MiB, and an eighth on a device of 12 GB or less while the system stalls on
/// memory. The eighth is the protection the 12 GB class needs from lmkd; with the pressure term off it is
/// permanent on that class, as it was before this rule.
pub fn reserve(mem_total: u64, c: &Cfg, pressed: bool) -> u64 {
    let mut small = mem_total / 32;
    if small < 512 * MIB {
        small = 512 * MIB;
    }
    if c.mb > 0 {
        return (c.mb as u64) << 20;
    }
    if !c.psi {
        return if mem_total != 0 && mem_total <= TWELVE_GB { mem_total / 8 } else { small };
    }
    if pressed && mem_total != 0 && mem_total <= TWELVE_GB {
        let big = mem_total / 8;
        if big > small {
            return big;
        }
    }
    small
}

/// `vktl_psi`: the hysteresis' state, carried between limit updates.
#[derive(Clone, Copy, Default)]
pub struct Psi {
    pub pressed: bool,
}

impl Psi {
    /// Enter pressure at hold; leave it under ease, and only with some RAM actually free again (the
    /// reserve in force plus 256 MiB), so a cache that gave RAM back is not eased into a system that has
    /// none. `psi < 0` (not known) holds the state it had.
    pub fn update(&mut self, c: &Cfg, psi: f64, mem_total: u64, mem_avail: u64) -> bool {
        if !c.psi {
            self.pressed = false;
            return false;
        }
        if psi < 0.0 {
            return self.pressed;
        }
        if !self.pressed {
            if psi >= c.hold {
                self.pressed = true;
            }
            return self.pressed;
        }
        if psi < c.ease && mem_avail >= reserve(mem_total, c, false).wrapping_add(256 * MIB) {
            self.pressed = false;
        }
        self.pressed
    }
}

/// The pressure term: past the shrink mark the cache gives back an eighth of what is not the working set
/// at each update, never under the floor. Growth needs no term of its own: entering pressure is what
/// raises the reserve.
fn pressure_limit(mut lim: u64, i: &In, c: &Cfg, pressed: bool) -> u64 {
    if !pressed || i.psi_some10 < c.shrink || i.img_bytes <= i.ws_bytes {
        return lim;
    }
    let l = i.img_bytes - (i.img_bytes - i.ws_bytes) / PSI_STEP;
    if l < lim {
        lim = l;
    }
    if lim < FLOOR {
        FLOOR
    } else {
        lim
    }
}

/// `vktl_limit`: the limit in bytes; the floor when nothing is known.
pub fn limit(i: &In, c: &Cfg, pressed: bool) -> u64 {
    let mut lim = u64::MAX;
    if i.mem_total != 0 && i.mem_avail != 0 {
        let l = i.img_bytes.wrapping_add(sub(i.mem_avail, reserve(i.mem_total, c, pressed)));
        if l < lim {
            lim = l;
        }
    }
    if i.heap_budget != 0 {
        // the budget is the process's whole share of the heap: what else uses it is not the cache's
        let other = sub(i.heap_usage, i.img_bytes);
        let l = sub(i.heap_budget - i.heap_budget / 16, other);
        if l < lim {
            lim = l;
        }
    } else if i.heap_size != 0 {
        // no budget: half the heap, which on a unified-memory phone is the RAM
        let l = i.heap_size / 2;
        if l < lim {
            lim = l;
        }
    }
    if lim == u64::MAX || lim < FLOOR {
        lim = FLOOR;
    }
    if c.psi {
        lim = pressure_limit(lim, i, c, pressed);
    }
    lim
}

/// `vktl_target`: prune down to this once over the limit. Under pressure no margin: the 16th exists so
/// one new image does not start another prune, but while the cache holds at what it has, a 16th of it
/// pruned at every new image is the thrash the hold was meant to avoid. Never under the working set.
pub fn target(limit: u64, ws_bytes: u64, c: &Cfg, pressed: bool) -> u64 {
    let t = if c.psi && pressed { limit } else { limit - limit / 16 };
    if ws_bytes > t {
        ws_bytes
    } else {
        t
    }
}

/// `vktl_keep_bytes`: the bytes the shipped policy will not prune under.
fn keep_bytes(ws_bytes: u64) -> u64 {
    if ws_bytes > FLOOR {
        ws_bytes
    } else {
        FLOOR
    }
}

/// `vktl_ws_active`: whether the working set is protected at all.
fn ws_active(c: &Cfg, pinned: bool) -> bool {
    c.psi && !pinned
}

/// `vktl_keep_ws`: whether this image is the working set.
fn keep_ws(cur_frame: u64, last_frame: u64) -> bool {
    last_frame != 0 && cur_frame >= last_frame && cur_frame - last_frame <= WS_FRAMES
}

/// `vktl_skip_ws`: whether the prune may not take this image out of the working set's exclusion.
pub fn skip_ws(c: &Cfg, pinned: bool, cur: u64, last: u64) -> bool {
    ws_active(c, pinned) && keep_ws(cur, last)
}

/// `vktl_guard_ws`: whether taking evict_bytes out would leave less than what the policy keeps.
pub fn guard_ws(c: &Cfg, pinned: bool, total: u64, evict: u64, ws: u64) -> bool {
    ws_active(c, pinned) && sub(total, evict) < keep_bytes(ws)
}

/// `vktl_prune_due`: whether a prune is due now.
pub fn prune_due(total: u64, limit: u64, target: u64, more: bool) -> bool {
    limit != 0 && (total > limit || (more && total > target))
}

/// `vktl_budget_spent`: whether the eviction loop stops before candidate k: the frame's budget (0: none)
/// spent, counting this prune's time. The clock is read every 8 evictions, and the first is always made.
pub fn budget_spent(budget_ns: u64, k: i32, spent_ns: u64) -> bool {
    budget_ns != 0 && k != 0 && (k & 7) == 0 && spent_ns >= budget_ns
}

/// An image's use, for the eviction decisions.
#[derive(Clone, Copy)]
pub struct Use {
    /// The current frame.
    pub cur: u64,
    /// The frame it was last used (0 = never, kept: it was just made).
    pub last: u64,
    /// Its content is only the GPU's (rendered, not uploaded).
    pub gpu_owned: bool,
}

impl Use {
    /// `vktl_evictable`: whether an image may be evicted now: not held from outside the recording thread,
    /// not a playing video's, its last submission done, unused for KEEP_FRAMES frames. A GPU-owned image
    /// is never a candidate unless the policy is pressed past its shrink mark and it has gone GPU_FRAMES
    /// unused frames.
    pub fn evictable(&self, holds: i32, video_playing: bool, fence_pending: bool, allow_gpu: bool) -> bool {
        if holds != 0 || video_playing || fence_pending || self.last == 0 || self.cur <= self.last {
            return false;
        }
        if self.gpu_owned {
            return allow_gpu && self.cur - self.last >= GPU_FRAMES;
        }
        self.cur - self.last >= KEEP_FRAMES
    }

    /// `vktl_dead_kind`: whether a GPU-written image is dead. 0 = live, 1 = orphaned (the texture object
    /// no longer holds its serial), 2 = superseded (a newer image over the same storage was used after
    /// this one). Never before GPU_FRAMES unused frames, while busy or before its last submission is done.
    pub fn dead_kind(&self, busy: bool, fence_pending: bool, newer_used: bool, owner_gone: bool) -> i32 {
        if !self.gpu_owned
            || busy
            || fence_pending
            || self.last == 0
            || self.cur <= self.last
            || self.cur - self.last < GPU_FRAMES
        {
            return 0;
        }
        if newer_used {
            2
        } else if owner_gone {
            1
        } else {
            0
        }
    }
}

/// `vktl_order`: eviction order: images that can be uploaded again before GPU-only ones, then least
/// recently used first.
pub fn order(gpu_a: bool, last_a: u64, gpu_b: bool, last_b: u64) -> Ordering {
    if gpu_a != gpu_b {
        return if gpu_a { Ordering::Greater } else { Ordering::Less };
    }
    last_a.cmp(&last_b)
}

/// The end index of the plain decimal strtod takes from `b[i..]` (the first byte is a digit), or None.
fn strtod_end(b: &[u8], mut i: usize) -> Option<usize> {
    let mut ndig = 0;
    while i < b.len() && b[i].is_ascii_digit() {
        ndig += 1;
        i += 1;
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
        while i < b.len() && b[i].is_ascii_digit() {
            ndig += 1;
            i += 1;
        }
    }
    if ndig == 0 {
        return None;
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        let mut j = i + 1;
        if j < b.len() && (b[j] == b'+' || b[j] == b'-') {
            j += 1;
        }
        if j < b.len() && b[j].is_ascii_digit() {
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            i = j;
        }
    }
    Some(i)
}

/// The next occurrence of `needle` in `hay` at `from` or later: its place in `hay`.
fn find_sub(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || needle.len() > hay.len() {
        return None;
    }
    let last = hay.len() - needle.len();
    (from..=last).find(|&i| &hay[i..i + needle.len()] == needle)
}

/// `vktl_psi_field`: /proc/pressure/memory's text into a percentage: the avg10 of the line that starts
/// with key, or -1 when the buffer, the line or a figure the kernel does not give is not there. The
/// number is what strtod takes of a plain decimal: digits, a point, digits, an exponent; no hex, `inf`
/// or `nan`.
pub fn psi_field(text: &str, key: &str) -> f64 {
    let b = text.as_bytes();
    let k = key.as_bytes();
    if k.is_empty() {
        return -1.0;
    }
    let mut start = 0;
    while let Some(pos) = find_sub(b, k, start) {
        start = pos + k.len();
        if pos != 0 && b[pos - 1] != b'\n' {
            continue; // "notfull avg10=" is not "full avg10="
        }
        let after = pos + k.len();
        if after >= b.len() || !b[after].is_ascii_digit() {
            continue; // the field's number starts here
        }
        let Some(end) = strtod_end(b, after) else { continue };
        let Some(v) = std::str::from_utf8(&b[after..end]).ok().and_then(|s| s.parse::<f64>().ok()) else { continue };
        if end < b.len() && b[end] != b' ' && b[end] != b'\n' && b[end] != b'\r' {
            continue;
        }
        if !(v >= 0.0) || v > 100.0 {
            continue; // a NaN, an infinity or a figure no percentage reaches
        }
        return v;
    }
    -1.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_second_line_is_found_after_a_first_that_does_not_count() {
        assert_eq!(psi_field("notsome avg10=3.00 x\nsome avg10=4.50 avg60=1.00\n", PSI_SOME), 4.5);
        assert_eq!(psi_field("some avg10=x\nsome avg10=x\nsome avg10=7 \n", PSI_SOME), 7.0);
        assert_eq!(psi_field("some avg10=x\nsome avg10=", PSI_SOME), -1.0);
    }

    #[test]
    fn reserve_rules() {
        let c = Cfg::default();
        // adaptive: a 32nd, at least 512 MiB
        assert_eq!(reserve(0, &c, false), 512 * MIB);
        assert_eq!(reserve(1024 * MIB, &c, false), 512 * MIB); // 32 MiB < floor
        assert_eq!(reserve(32 * 1024 * MIB, &c, false), 1024 * MIB); // a 32nd
        // pressure on, not pressed: the 32nd even on the 12 GB class
        assert_eq!(reserve(8 * 1024 * MIB, &c, false), 512 * MIB);
        // 12 GB class, pressed: the eighth when it is above the 32nd
        assert_eq!(reserve(8 * 1024 * MIB, &c, true), 1024 * MIB);
        // pressure off: the eighth is permanent on the 12 GB class
        let c0 = Cfg { psi: false, ..Cfg::default() };
        assert_eq!(reserve(8 * 1024 * MIB, &c0, false), 1024 * MIB);
        // a 16 GB device, pressed: the 32nd (the eighth rule is for the 12 GB class only)
        assert_eq!(reserve(16 * 1024 * MIB, &c, true), 512 * MIB);
        // DM_VK_IMG_RESERVE_MB fixes it
        let c2 = Cfg { mb: 256, ..Cfg::default() };
        assert_eq!(reserve(8 * 1024 * MIB, &c2, false), 256 * MIB);
    }

    #[test]
    fn psi_hysteresis() {
        let c = Cfg::default();
        let mut s = Psi::default();
        assert!(!s.update(&c, 5.0, 8 * 1024 * MIB, 0)); // below hold
        assert!(s.update(&c, 12.0, 8 * 1024 * MIB, 0)); // enters at hold
        assert!(s.update(&c, 5.0, 8 * 1024 * MIB, 0)); // still pressed below ease without free RAM
        // leaves under ease only with RAM free (reserve + 256 MiB)
        assert!(!s.update(&c, 1.0, 8 * 1024 * MIB, reserve(8 * 1024 * MIB, &c, false) + 256 * MIB));
        // psi < 0 holds the state
        let mut s2 = Psi { pressed: true };
        assert!(s2.update(&c, -1.0, 0, 0));
    }

    #[test]
    fn limit_uses_the_smaller_and_the_floor() {
        let c = Cfg { psi: false, ..Cfg::default() };
        let i = In { mem_total: 8 * 1024 * MIB, mem_avail: 1024 * MIB, img_bytes: 0, ..Default::default() };
        // avail - reserve(1 GiB) = 1 GiB - 512 MiB = 512 MiB, the floor
        assert_eq!(limit(&i, &c, false), FLOOR);
        // nothing known: the floor
        assert_eq!(limit(&In::default(), &c, false), FLOOR);
        // heap budget path: budget less a 16th, less what else uses it
        let i2 = In { heap_budget: 1024 * MIB, heap_usage: 256 * MIB, img_bytes: 0, ..Default::default() };
        // 1024 - 64 = 960 MiB, less other (256) = 704 MiB
        assert_eq!(limit(&i2, &c, false), 704 * MIB);
    }

    #[test]
    fn pressure_gives_back_an_eighth() {
        let c = Cfg::default();
        let i = In { img_bytes: 1024 * MIB, ws_bytes: 256 * MIB, psi_some10: 30.0, ..Default::default() };
        // 1024 - (1024-256)/8 = 1024 - 96 = 928 MiB
        let l = pressure_limit(2048 * MIB, &i, &c, true);
        assert_eq!(l, 928 * MIB);
        // not pressed: unchanged
        assert_eq!(pressure_limit(2048 * MIB, &i, &c, false), 2048 * MIB);
    }

    #[test]
    fn target_and_prune() {
        let c = Cfg::default();
        // pressed: no margin
        assert_eq!(target(1024, 0, &c, true), 1024);
        // not pressed: a 16th off
        assert_eq!(target(1024, 0, &c, false), 1024 - 64);
        // never under the working set
        assert_eq!(target(1024, 2000, &c, false), 2000);
        assert!(!prune_due(100, 100, 50, false)); // at the limit, not over
        assert!(prune_due(101, 100, 50, false)); // over the limit
        assert!(prune_due(60, 100, 50, true)); // over target, more
        assert!(!prune_due(60, 100, 50, false));
        assert!(!prune_due(0, 0, 0, true)); // limit 0: never due
    }

    #[test]
    fn evictable_and_dead() {
        let u = Use { cur: 100, last: 10, gpu_owned: false };
        assert!(u.evictable(0, false, false, false)); // 90 >= 2
        assert!(!u.evictable(1, false, false, false)); // held
        assert!(!u.evictable(0, true, false, false)); // video
        assert!(!u.evictable(0, false, true, false)); // fence pending
        let recent = Use { cur: 100, last: 99, gpu_owned: false };
        assert!(!recent.evictable(0, false, false, false)); // 1 < 2
        let gpu = Use { cur: 200, last: 10, gpu_owned: true };
        assert!(!gpu.evictable(0, false, false, false)); // not allowed
        assert!(gpu.evictable(0, false, false, true)); // 190 >= 120
        assert_eq!(gpu.dead_kind(false, false, false, true), 1);
        assert_eq!(gpu.dead_kind(false, false, true, false), 2);
        assert_eq!(gpu.dead_kind(true, false, true, false), 0); // busy
        assert_eq!(Use { cur: 10, last: 0, gpu_owned: true }.dead_kind(false, false, true, true), 0);
    }

    #[test]
    fn order_puts_uploadable_first_then_lru() {
        assert_eq!(order(false, 5, true, 1), Ordering::Less);
        assert_eq!(order(true, 1, false, 5), Ordering::Greater);
        assert_eq!(order(false, 3, false, 7), Ordering::Less);
        assert_eq!(order(false, 7, false, 3), Ordering::Greater);
        assert_eq!(order(false, 3, false, 3), Ordering::Equal);
    }

    #[test]
    fn psi_field_parses() {
        let t = "some avg10=12.50\nfull avg10=3.00\n";
        assert_eq!(psi_field(t, PSI_SOME), 12.5);
        assert_eq!(psi_field(t, PSI_FULL), 3.0);
        // a line not at the start is not the key
        assert_eq!(psi_field("notfull avg10=9.0\n", PSI_FULL), -1.0);
        // no number
        assert_eq!(psi_field("some avg10=\n", PSI_SOME), -1.0);
        // a figure no percentage reaches
        assert_eq!(psi_field("some avg10=150\n", PSI_SOME), -1.0);
        // exponent form
        assert_eq!(psi_field("some avg10=1.5e1 x\n", PSI_SOME), 15.0);
        // trailing junk after the number rejects it
        assert_eq!(psi_field("some avg10=12x\n", PSI_SOME), -1.0);
        // the second match is found: the first is rejected for having no number
        assert_eq!(psi_field("some avg10=\nsome avg10=7.5\n", PSI_SOME), 7.5);
        // and when the first is mid-line, the second at a line start is the one taken
        assert_eq!(psi_field("xsome avg10=1.0\nsome avg10=2.0\n", PSI_SOME), 2.0);
    }
}
