//! What the bottom screen's guide reads from the running game: the in-game date, whether a fight is on,
//! and the fight's enemies with their HP.
//!
//! Nothing here writes to the game. The date and the battle units have no fixed address, so they are
//! found by their shape on a worker thread and then read again where they were found.

use crate::guide_data::{parse_enemies, parse_maps, unit, Enemies, REC};
use crate::sys::{self, mem_read};
use crate::{days, env, profile};
use std::fmt::Write as _;
use std::fs;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed, Ordering::SeqCst};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const CHUNK: usize = 1 << 20;
/// Presented frames between two reads.
const REFRESH_EVERY: u64 = 2;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The wall clock as `seconds.milliseconds`: lines up with a screen recording of the game.
fn wall() -> String {
    let t = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    format!("{}.{:03}", t.as_secs(), t.subsec_millis())
}

// ---- where to look ----

/// The read-write ranges of this process whose name holds one of `names`.
fn ranges_named(names: &[&str]) -> Vec<Range<u64>> {
    let maps = fs::read("/proc/self/maps").unwrap_or_default();
    parse_maps(&String::from_utf8_lossy(&maps), names)
}

const HEAP: &str = "[anon:scudo:";
const GUEST: &str = "[anon:nxnative guest]";

/// Reads the ranges a chunk at a time, each with `tail` bytes of the next one, and hands them to `f`
/// with their address. Chunks that are not readable are left out. Stops when `f` returns false.
fn scan(ranges: &[Range<u64>], tail: usize, mut f: impl FnMut(u64, &[u8]) -> bool) {
    let mut buf = vec![0u8; CHUNK + tail];
    for r in ranges {
        for at in r.clone().step_by(CHUNK) {
            let len = ((r.end - at) as usize).min(CHUNK + tail);
            if mem_read(at, &mut buf[..len]) && !f(at, &buf[..len]) {
                return;
            }
        }
    }
}

// ---- the date ----

/// The HUD's date object stands this far after its widget's size, 960 x 540 as two floats. Tables and
/// schedules agree with the calendar too; only the HUD's has this mark.
const HUD_MARK_BEFORE: usize = 0x18;
const HUD_MARK: [u32; 2] = [0x4470_0000, 0x4407_0000];

/// The address of the HUD's date object found last, 0 none.
static DATE_AT: AtomicU64 = AtomicU64::new(0);
static DATE_BUSY: AtomicBool = AtomicBool::new(false);

struct Calendar {
    epoch: Option<i64>,
    polls: u32,
    next: Option<Instant>,
    wait: Duration,
    /// "MM-DD", the date last read; empty before the first.
    date: String,
    live: bool,
}

impl Calendar {
    const fn new() -> Self {
        Calendar { epoch: None, polls: 0, next: None, wait: Duration::ZERO, date: String::new(), live: false }
    }

    fn poll(&mut self) {
        let Some(epoch) = self.epoch else {
            // Off. Looked at again now and then: importing a guide while the game runs sets DM_PN_GUIDE
            if self.polls.is_multiple_of(64) && env::int("DM_PN_GUIDE", 0) == 1 {
                let (y, m, d) = profile::CALENDAR_START;
                self.epoch = Some(days::from_civil(y, m, d));
                log!("[guide] calendar from {y}-{m:02}-{d:02}");
            }
            self.polls = self.polls.wrapping_add(1);
            return;
        };
        let now = Instant::now();
        let at = DATE_AT.load(SeqCst);
        let mut raw = [0u8; 16];
        let read = (at != 0 && mem_read(at, &mut raw)).then(|| days::agrees(epoch, &raw)).flatten();
        self.live = read.is_some();
        if let Some((m, d)) = read {
            self.date = format!("{m:02}-{d:02}");
            self.wait = Duration::ZERO;
        } else if at != 0 {
            DATE_AT.store(0, SeqCst);
        }
        if DATE_BUSY.load(SeqCst) || self.next.is_some_and(|t| now < t) {
            return;
        }
        // Found: searched again every minute, since a loaded save or a new scene makes a new HUD.
        // Not found: 10 s later, then twice as long each time up to a minute.
        let wait = if self.live {
            Duration::from_secs(60)
        } else {
            self.wait = (self.wait * 2).clamp(Duration::from_secs(10), Duration::from_secs(60));
            self.wait
        };
        self.next = Some(now + wait);
        spawn(&DATE_BUSY, "p3r-date", move || find_date(epoch));
    }
}

/// Starts a worker unless one is under way; `busy` is cleared when it ends.
fn spawn(busy: &'static AtomicBool, name: &str, f: impl FnOnce() + Send + 'static) {
    if busy.swap(true, SeqCst) {
        return;
    }
    let started = thread::Builder::new().name(name.into()).spawn(move || {
        f();
        busy.store(false, SeqCst);
    });
    if started.is_err() {
        busy.store(false, SeqCst);
    }
}

fn find_date(epoch: i64) {
    let t0 = Instant::now();
    let mut ranges = ranges_named(&[GUEST, HEAP]);
    ranges.extend(sys::modules().iter().filter(|m| m.loaded.load(SeqCst) != 0).map(|m| m.base_addr()..m.base_addr() + m.size as u64));
    let (mut agree, mut marked) = (0u32, 0u32);
    let mut best: Option<(u32, u64)> = None;
    scan(&ranges, 16, |at, b| {
        for o in (HUD_MARK_BEFORE..CHUNK.min(b.len().saturating_sub(15))).step_by(4) {
            // the month first: most words fail it
            if !(1..=12).contains(&days::read_u32(b, o + 4)) || days::agrees(epoch, &b[o..o + 16]).is_none() {
                continue;
            }
            agree += 1;
            let mark = o - HUD_MARK_BEFORE;
            if [days::read_u32(b, mark), days::read_u32(b, mark + 4)] != HUD_MARK {
                continue;
            }
            marked += 1;
            // Earlier HUDs keep their days: the latest day is today, since the calendar only goes forward
            let n = days::read_u32(b, o);
            if best.is_none_or(|(most, _)| n > most) {
                best = Some((n, at + o as u64));
            }
        }
        true
    });
    let (m, d) = best.map_or((0, 0), |(n, _)| days::to_month_day(epoch + i64::from(n)));
    if let Some((_, at)) = best {
        DATE_AT.store(at, SeqCst);
    }
    log!("[guide] calendar: {agree} object(s) agree with it, {marked} with the HUD's mark; today {m}/{d} ({} ms)", t0.elapsed().as_millis());
}

static ENEMIES: OnceLock<Enemies> = OnceLock::new();

// ---- the units of the fight ----

const MAX_UNITS: usize = 16;

/// What the search found last.
struct Found {
    units: Vec<u64>,
    /// The heap mappings the last units were in: a new fight's records come from the same pool.
    hot: Vec<Range<u64>>,
}
static FOUND: Mutex<Found> = Mutex::new(Found { units: Vec::new(), hot: Vec::new() });
static UNITS_BUSY: AtomicBool = AtomicBool::new(false);
/// Records of the shape with another header, in the last full search: an enemy kind the header check would miss.
static NEAR: AtomicU32 = AtomicU32::new(0);
/// Searches of a fight that found only such records, logged so far.
static NEAR_LOGGED: AtomicU32 = AtomicU32::new(0);

fn find_units(t: &'static Enemies, full: bool) {
    let ranges = if full { ranges_named(&[HEAP]) } else { lock(&FOUND).hot.clone() };
    let (mut units, mut hot, mut near) = (Vec::new(), Vec::<Range<u64>>::new(), 0);
    let mut others = String::new();
    scan(&ranges, 0x200, |at, b| {
        for o in (0..CHUNK.min((b.len() + 1).saturating_sub(REC))).step_by(4) {
            match unit(t, &b[o..o + REC]) {
                Some(u) if u.live && u.exact => {
                    units.push(at + o as u64);
                    let r = ranges.iter().find(|r| r.contains(&at)).cloned();
                    hot.extend(r.filter(|r| hot.len() < 4 && !hot.contains(r)));
                    if units.len() == MAX_UNITS {
                        return false;
                    }
                }
                Some(u) if u.live => {
                    near += 1;
                    if near <= 8 {
                        let _ = write!(others, " {:#x} {:#x} id {} HP {};", days::read_u32(b, o), days::read_u32(b, o + 4), u.id, u.hp);
                    }
                }
                _ => {}
            }
        }
        true
    });
    let mut f = lock(&FOUND);
    if full {
        NEAR.store(near, Relaxed);
        if units.is_empty() && near > 0 && NEAR_LOGGED.fetch_add(1, Relaxed) < 8 {
            log!("[guide] battle: no unit found; of the shape with another header:{others}");
        }
    }
    // A search of the hot mappings that finds nothing leaves the list to the next refresh's checks
    if full || !units.is_empty() {
        f.units = units;
    }
    if !hot.is_empty() {
        f.hot = hot;
    }
}

// ---- the fight ----

#[derive(PartialEq)]
enum Follow {
    Unread,
    Off,
    /// The app makes the table on a new player's first run, while the game runs: looked for every 5 s.
    Waiting(Instant),
    On,
}

struct Battle {
    follow: Follow,
    /// The u32 the game adds one to when it starts a scene step, and the u64 that is not 0 while a fight is on.
    seq: Option<u64>,
    core: Option<u64>,
    last_seq: Option<u32>,
    fight: bool,
    entered: u32,
    ids: String,
    hp: String,
    fast_until: Option<Instant>,
    next: Option<Instant>,
    next_full: Option<Instant>,
}

impl Battle {
    const fn new() -> Self {
        Battle {
            follow: Follow::Unread,
            seq: None,
            core: None,
            last_seq: None,
            fight: false,
            entered: 0,
            ids: String::new(),
            hp: String::new(),
            fast_until: None,
            next: None,
            next_full: None,
        }
    }

    /// Reads the table; false when it is not there yet.
    fn load(&mut self) -> bool {
        let Some(path) = env::non_empty("DM_PN_ENEMIES") else { return false };
        let Ok(text) = fs::read(&path) else { return false };
        let t = parse_enemies(&String::from_utf8_lossy(&text));
        if t.count == 0 {
            return false;
        }
        let build = sys::module("main").map_or("", |m| m.build_id());
        for s in t.signals.iter().filter(|s| build.starts_with(&s.build)) {
            let Some(m) = sys::module(&s.module).filter(|m| s.off + 8 <= m.size as u64) else { continue };
            match s.name.as_str() {
                "seq" => self.seq = Some(m.base_addr() + s.off),
                "core" => self.core = Some(m.base_addr() + s.off),
                _ => continue,
            }
            log!("[guide] battle: signal {} at {}+{:#x}", s.name, s.module, s.off);
        }
        log!("[guide] battle: {} enemies from the table", t.count);
        ENEMIES.set(t).is_ok()
    }

    fn poll(&mut self) {
        let now = Instant::now();
        match self.follow {
            Follow::Off => return,
            Follow::On => {}
            Follow::Unread => {
                self.follow = if env::non_empty("DM_PN_ENEMIES").is_none() {
                    Follow::Off
                } else if self.load() {
                    Follow::On
                } else {
                    Follow::Waiting(now + Duration::from_secs(5))
                };
            }
            Follow::Waiting(at) if now >= at => {
                self.follow = if self.load() {
                    log!("[guide] battle: the enemy table came while the game runs: fights are followed from now on");
                    Follow::On
                } else {
                    Follow::Waiting(now + Duration::from_secs(5))
                };
            }
            Follow::Waiting(_) => {}
        }
        let (Follow::On, Some(table)) = (&self.follow, ENEMIES.get()) else { return };
        self.read_signals(now);
        self.read_units(table);
        self.search(table, now);
    }

    fn read_signals(&mut self, now: Instant) {
        if let Some(at) = self.core {
            let mut b = [0u8; 8];
            let on = mem_read(at, &mut b) && b != [0; 8];
            if on != self.fight {
                self.fight = on;
                log!("[guide] battle: a fight {} at {}", if on { "is on" } else { "is over" }, wall());
            }
        }
        let mut b = [0u8; 4];
        if let Some(at) = self.seq
            && mem_read(at, &mut b)
        {
            let q = u32::from_le_bytes(b);
            let was = self.last_seq.replace(q);
            if was.is_some_and(|w| w != q) && !self.fight && self.ids.is_empty() {
                self.entered += 1;
                // The units come 2 to 3 s later: searched every 50 ms until then
                self.fast_until = Some(now + Duration::from_secs(8));
                log!("[guide] battle: a scene step (seq {} -> {q}, #{}) at {}", was.unwrap_or(0), self.entered, wall());
            }
        }
    }

    /// No fight on, by the game's own word: a record still alive is an escaped fight's.
    fn no_fight(&self) -> bool {
        self.core.is_some() && !self.fight
    }

    fn read_units(&mut self, t: &Enemies) {
        let (mut ids, mut hps, mut detail) = (String::new(), String::new(), String::new());
        {
            let mut f = lock(&FOUND);
            f.units.sort_unstable();
            let none = self.no_fight();
            f.units.retain(|&at| {
                let mut raw = [0u8; REC];
                let Some(u) = mem_read(at, &mut raw).then(|| unit(t, &raw)).flatten().filter(|u| u.live && u.exact) else { return false };
                if !none {
                    let comma = if ids.is_empty() { "" } else { "," };
                    let _ = write!(ids, "{comma}{}", u.id);
                    let _ = write!(hps, "{comma}{}", u.hp);
                }
                let _ = write!(detail, " {at:#x} id {} HP {}/{};", u.id, u.hp, t.rows[u.id as usize].1);
                true
            });
        }
        if ids != self.ids {
            log!("[guide] battle: units [{ids}]{detail} (of the shape with another header: {}) at {}", NEAR.load(Relaxed), wall());
        }
        (self.ids, self.hp) = (ids, hps);
    }

    fn search(&mut self, t: &'static Enemies, now: Instant) {
        if self.no_fight() || UNITS_BUSY.load(SeqCst) || self.next.is_some_and(|n| now < n) {
            return;
        }
        let fast = self.ids.is_empty() && self.fast_until.is_some_and(|u| now < u);
        let full = self.next_full.is_none_or(|n| now >= n) || lock(&FOUND).hot.is_empty();
        if full {
            self.next_full = Some(now + Duration::from_secs(if fast { 1 } else { 4 }));
        }
        self.next = Some(now + Duration::from_millis(if fast { 50 } else { 250 }));
        spawn(&UNITS_BUSY, "p3r-battle", move || find_units(t, full));
    }
}

// ---- for the app ----

struct Guide {
    frames: u64,
    calendar: Calendar,
    battle: Battle,
}
static GUIDE: Mutex<Guide> = Mutex::new(Guide { frames: 0, calendar: Calendar::new(), battle: Battle::new() });

/// Once per presented frame, on the thread that presents.
pub fn frame() {
    let mut g = lock(&GUIDE);
    g.frames += 1;
    if g.frames.is_multiple_of(REFRESH_EVERY) {
        g.calendar.poll();
        g.battle.poll();
    }
}

/// `key=value` lines, as `dev.peanuts.Bridge.values` reads them.
pub fn snapshot() -> String {
    let g = lock(&GUIDE);
    let mut s = String::new();
    let _ = writeln!(s, "frames={}\nbuild={}", g.frames, sys::module("main").map_or("", |m| m.build_id()));
    if !g.calendar.date.is_empty() {
        let _ = writeln!(s, "guide_date={}\nguide_date_live={}", g.calendar.date, i32::from(g.calendar.live));
    }
    let b = &g.battle;
    if !b.ids.is_empty() {
        let _ = writeln!(s, "battle_ids={}\nbattle_hp={}", b.ids, b.hp);
    }
    if b.seq.is_some() {
        let _ = writeln!(s, "battle_enter={}\nbattle_core={}", b.entered, i32::from(b.fight));
    }
    s
}
