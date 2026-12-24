//! The connected controllers and the on-screen controls: which player each one is, what it holds, and
//! the join screen's result.
//!
//! A connecting controller takes, in this order: a free player whose last holder had its name (the same
//! controller back), player 1 when free, the lowest player nothing has held yet (so a player stays kept
//! for a controller that went away), then the lowest free one. Controllers on players the game does not
//! read move to free ones it reads as they press.

use super::input_map::{key, Map, Pad, Sticks, key_button};
use super::join::{Arg, Join, Owner};
use super::motion::{Calibration, Sources};
use super::npad::Npad;
use super::touch::{Control, Touch, action};
use super::{PLAYERS, btn};

/// A controller's Bluetooth re-listing: the new device is taken for the old one this long.
const BACK_NS: u64 = 3_000_000_000;
/// "Just used": player 1 keeps its place on the join screen this long after its last press.
const KEEP_NS: u64 = 30_000_000_000;
/// The same request this soon after an OK with two or more players is "asked again".
const AGAIN_NS: u64 = 5_000_000_000;
/// How many devices' names and setups are kept.
const DEVICES: usize = 32;
const NAME_MAX: usize = 63;
const DEAD_ZONE: f32 = 0.1;

fn cut(s: &str) -> String {
    let mut n = s.len().min(NAME_MAX);
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    s[..n].to_string()
}

#[derive(Default)]
pub struct Slots {
    pub owner: [Option<Owner>; PLAYERS],
    /// The name of each player's holder, kept after it left.
    pub last: [String; PLAYERS],
    /// Each holder's last button press, 0 for none since it connected.
    pressed: [u64; PLAYERS],
}

impl Slots {
    pub fn of(&self, o: Owner) -> Option<usize> {
        self.owner.iter().position(|&x| x == Some(o))
    }

    pub fn take(&mut self, o: Owner, name: &str) -> Option<usize> {
        if let Some(p) = self.of(o) {
            return Some(p);
        }
        let name = cut(name);
        let free = |p: usize| self.owner[p].is_none();
        let p = (0..PLAYERS)
            .find(|&p| !name.is_empty() && free(p) && self.last[p] == name)
            .or_else(|| free(0).then_some(0))
            .or_else(|| (0..PLAYERS).find(|&p| free(p) && self.last[p].is_empty()))
            .or_else(|| (0..PLAYERS).find(|&p| free(p)))?;
        (self.owner[p], self.last[p], self.pressed[p]) = (Some(o), name, 0);
        Some(p)
    }

    pub fn free(&mut self, o: Owner) -> Option<usize> {
        let p = self.of(o)?;
        (self.owner[p], self.pressed[p]) = (None, 0);
        Some(p)
    }

    pub fn press(&mut self, o: Owner, t: u64) {
        if let Some(p) = self.of(o) {
            self.pressed[p] = t.max(1);
        }
    }

    fn swap(&mut self, a: usize, b: usize) {
        self.owner.swap(a, b);
        self.last.swap(a, b);
        self.pressed.swap(a, b);
    }

    /// Makes `o` player 1, whose holder takes `o`'s player. The second value: where that holder went.
    pub fn first(&mut self, o: Owner, name: &str) -> Option<(usize, Option<usize>)> {
        let p = self.take(o, name)?;
        if p == 0 {
            return Some((0, None));
        }
        let had = self.owner[0].is_some();
        self.swap(0, p);
        Some((0, had.then_some(p)))
    }

    /// Moves a holder on a player the game does not read (only `only`, else the one that pressed last)
    /// to the lowest free player it reads. (from, to)
    pub fn fill(&mut self, usable: u32, only: Option<Owner>) -> Option<(usize, usize)> {
        let to = (0..PLAYERS).find(|&i| usable >> i & 1 != 0 && self.owner[i].is_none())?;
        let mut src: Option<usize> = None;
        for i in 0..PLAYERS {
            if usable >> i & 1 == 0
                && self.owner[i].is_some()
                && only.is_none_or(|o| self.owner[i] == Some(o))
                && src.is_none_or(|s| self.pressed[i] > self.pressed[s])
            {
                src = Some(i);
            }
        }
        let src = src?;
        self.move_to(src, to);
        Some((src, to))
    }

    fn move_to(&mut self, from: usize, to: usize) {
        self.owner[to] = self.owner[from].take();
        self.last[to] = std::mem::take(&mut self.last[from]);
        self.pressed[to] = std::mem::take(&mut self.pressed[from]);
    }

    /// The player `p` a controller just left goes back to one with the same name on a higher player
    /// that connected less than `BACK_NS` ago: Android can list a Bluetooth controller as a new device
    /// while the old one is still there. Returns where it came from.
    pub fn back(&mut self, p: usize, since: &mut [u64; PLAYERS], now: u64) -> Option<usize> {
        if self.owner[p].is_some() || self.last[p].is_empty() {
            return None;
        }
        let q = (p + 1..PLAYERS)
            .find(|&i| self.owner[i].is_some() && self.last[i] == self.last[p] && now.saturating_sub(since[i]) < BACK_NS)?;
        self.move_to(q, p);
        since[p] = since[q];
        Some(q)
    }

    pub fn mask(&self) -> u32 {
        (0..PLAYERS).filter(|&p| self.owner[p].is_some()).fold(0, |m, p| m | 1 << p)
    }
}

/// What a connected device is, so that one the join screen left out comes back as it was.
struct Known {
    device: i32,
    name: String,
    labelled: i32,
}

/// One controller's own setup: its button map and sticks (< 0 / <= 0: the default).
struct Setup {
    device: i32,
    map: Option<Map>,
    dead: [f32; 2],
    range: [f32; 2],
}

/// Everything about one player's controller that moves with it.
#[derive(Clone, Copy, Default)]
struct Held {
    pad: Pad,
    labelled: i32,
    cal: Calibration,
    cal_said: bool,
    since: u64,
}

pub struct Controllers {
    pub slots: Slots,
    held: [Held; PLAYERS],
    known: Vec<Known>,
    setups: Vec<Setup>,
    /// DM_PAD_MAP, the game's button map.
    base: Map,
    dead_zone: f32,
    pub touch: Touch,
    shake_button: u64,
    /// The app's input box is up: controller and touch events are dropped.
    hold: bool,
    pub join: Join,
    pub joining: bool,
    /// The last join screen's end: when, how many players, its bounds.
    ok: (u64, usize, usize, usize),
    again: bool,
}

/// Where the state goes.
pub struct Host<'a> {
    pub npad: &'a Npad,
    pub motion: &'a Sources,
}

impl Controllers {
    pub fn new() -> Self {
        Controllers {
            slots: Slots::default(),
            held: [Held::default(); PLAYERS],
            known: Vec::new(),
            setups: Vec::new(),
            base: Map::default(),
            dead_zone: DEAD_ZONE,
            touch: Touch::new(),
            shake_button: 0,
            hold: false,
            join: Join::closed(),
            joining: false,
            ok: (0, 0, 0, 0),
            again: false,
        }
    }

    pub fn set_base_map(&mut self, m: Map) {
        self.base = m;
    }

    fn setup_of(&self, o: Option<Owner>) -> Option<&Setup> {
        let Some(Owner::Device(d)) = o else { return None };
        self.setups.iter().find(|s| s.device == d)
    }

    fn map_for(&self, o: Option<Owner>) -> Map {
        self.setup_of(o).and_then(|s| s.map).unwrap_or(self.base)
    }

    fn known_of(&self, device: i32) -> Option<&Known> {
        self.known.iter().find(|k| k.device == device)
    }

    fn publish(&mut self, host: &Host, p: usize) {
        let owner = self.slots.owner[p];
        let mut k = Sticks { dead: [self.dead_zone; 2], range: [1.0; 2] };
        if let Some(s) = self.setup_of(owner) {
            for i in 0..2 {
                if s.dead[i] >= 0.0 {
                    k.dead[i] = s.dead[i];
                }
                if s.range[i] > 0.0 {
                    k.range[i] = s.range[i];
                }
            }
        }
        let map = self.map_for(owner);
        let (b, a) = self.held[p].pad.out(&map, &k);
        host.npad.set_pad(p, b, a);
    }

    /// Nothing held on player `p`'s controller.
    fn release(&mut self, host: &Host, p: usize) {
        self.held[p].pad = Pad::default();
        self.publish(host, p);
    }

    /// Player `p` has no controller any more.
    fn empty(&mut self, host: &Host, p: usize) {
        self.held[p] = Held::default();
        host.npad.set_pad(p, 0, [0; 4]);
        host.motion.clear(p);
    }

    /// A controller's state follows it after the slots moved it.
    fn follow(&mut self, host: &Host, from: usize, to: usize) {
        self.held[to] = self.held[from];
        self.empty(host, from);
        host.npad.set_players(self.slots.mask());
        self.publish(host, to);
    }

    /// Moves controllers on players the game does not read to free ones it reads (only `only` on its
    /// own press; all, last pressed first, when the supported npads change).
    pub fn fill(&mut self, host: &Host, only: Option<Owner>) {
        while let Some((from, to)) = self.slots.fill(host.npad.usable(), only) {
            self.follow(host, from, to);
            crate::log!(
                "input: {} moves from player {} to player {}: the game reads no player {}",
                self.describe(self.slots.owner[to]),
                from + 1,
                to + 1,
                from + 1
            );
        }
    }

    fn describe(&self, o: Option<Owner>) -> String {
        match o {
            Some(Owner::Device(d)) => format!("device {d} ({})", self.name_of(o)),
            _ => self.name_of(o),
        }
    }

    /// The device's player, connecting it if it has none; None with every player taken.
    pub fn take(&mut self, host: &Host, device: i32, name: Option<&str>, labelled: i32, now: u64) -> Option<usize> {
        let o = Owner::Device(device);
        let had = self.slots.of(o).is_some();
        let (mut name, mut labelled) = (name.map(str::to_string), labelled);
        if !had {
            match &name {
                Some(n) => {
                    let n = cut(if n.is_empty() { "unnamed" } else { n });
                    self.known.retain(|k| k.device != device);
                    if self.known.len() < DEVICES {
                        self.known.push(Known { device, name: n, labelled });
                    }
                }
                // back after the join screen left it out: as it was
                None => {
                    if let Some(k) = self.known_of(device) {
                        (name, labelled) = (Some(k.name.clone()), k.labelled);
                    }
                }
            }
        }
        let Some(p) = self.slots.take(o, name.as_deref().unwrap_or("")) else {
            if !had {
                crate::log!("[RED] input: device {device} ({}): every player is taken", name.as_deref().unwrap_or("?"));
            }
            return None;
        };
        if !had {
            self.held[p] = Held { labelled, since: now, ..Held::default() };
            host.npad.set_players(self.slots.mask());
            let how = match labelled {
                1 => ", face buttons by label",
                2 => ", A and B by label, X and Y by position",
                _ => "",
            };
            let name = name.as_deref().filter(|n| !n.is_empty()).unwrap_or("unnamed");
            crate::log!("input: device {device} ({name}) is player {}{how}", p + 1);
        }
        Some(p)
    }

    pub fn removed(&mut self, host: &Host, device: i32, now: u64) {
        let o = Owner::Device(device);
        if let Some(p) = self.slots.free(o) {
            self.empty(host, p);
            host.npad.set_players(self.slots.mask());
            crate::log!("input: device {device} (player {}) removed", p + 1);
            let mut since: [u64; PLAYERS] = std::array::from_fn(|i| self.held[i].since);
            // the same controller listed again as a new device a moment before this one went
            if let Some(q) = self.slots.back(p, &mut since, now) {
                self.follow(host, q, p);
                crate::log!(
                    "input: {} moves from player {} to player {}: the same controller, listed again before device {device} went",
                    self.describe(self.slots.owner[p]),
                    q + 1,
                    p + 1
                );
            }
        }
        if self.joining {
            self.join.gone(o);
        }
        self.known.retain(|k| k.device != device);
        self.setups.retain(|s| s.device != device);
    }

    /// The device becomes player 1. Some(0), or None with every player taken.
    pub fn first(&mut self, host: &Host, device: i32, name: Option<&str>, now: u64) -> Option<usize> {
        let p = self.take(host, device, name, 0, now)?;
        if p == 0 {
            return Some(0);
        }
        // the labels go with the controllers; their buttons start released
        let (a, b) = (self.held[0], self.held[p]);
        (self.held[0], self.held[p]) = (b, a);
        let (_, moved) = self.slots.first(Owner::Device(device), name.unwrap_or(""))?;
        for q in [0, p] {
            self.release(host, q);
        }
        host.npad.set_players(self.slots.mask());
        let name = name.filter(|n| !n.is_empty()).unwrap_or("unnamed");
        match moved {
            Some(m) => crate::log!("input: device {device} ({name}) is player 1; player 1's device moves to player {}", m + 1),
            None => crate::log!("input: device {device} ({name}) is player 1"),
        }
        Some(0)
    }

    pub fn player(&self, device: i32) -> Option<usize> {
        self.slots.of(Owner::Device(device))
    }

    /// What a controller's key means on the app's own screens: 1 confirms, as the key that presses A in the game does, 2 goes back
    /// as B, 0 neither. When no key presses one of them, the A or B key that is left does.
    pub fn meaning(&self, device: i32, code: i32) -> i32 {
        const KEYS: std::ops::RangeInclusive<i32> = key::BUTTON_A..=key::BUTTON_SELECT;
        if !KEYS.contains(&code) {
            return 0;
        }
        let map = self.map_for(Some(Owner::Device(device)));
        let labelled = self.player(device).map(|p| self.held[p].labelled).or_else(|| self.known_of(device).map(|k| k.labelled)).unwrap_or(0);
        let button = |k| map.button(k, labelled);
        match button(code) {
            btn::A => return 1,
            btn::B => return 2,
            _ => {}
        }
        let has = |b| KEYS.into_iter().any(|k| button(k) == b);
        let confirm = (!has(btn::A)).then(|| if button(key::BUTTON_A) == btn::B { key::BUTTON_B } else { key::BUTTON_A });
        let back = (!has(btn::B)).then(|| {
            if button(key::BUTTON_B) == btn::A || confirm == Some(key::BUTTON_B) { key::BUTTON_A } else { key::BUTTON_B }
        });
        if confirm == Some(code) { 1 } else if back == Some(code) { 2 } else { 0 }
    }

    /// A key event. True when the key is a pad's (the app consumes it).
    pub fn key(&mut self, host: &Host, device: i32, code: i32, down: bool, now: u64) -> bool {
        let o = Owner::Device(device);
        let map = self.map_for(Some(o));
        if key_button(code, 0) == 0 && !map.has_key(code) {
            return false;
        }
        if self.joining {
            // L, R, A and B as the game's buttons go to the screen, nothing to the game
            let q = self.slots.of(o).or_else(|| self.take(host, device, None, 0, now));
            let b = map.button(code, q.map_or(0, |q| self.held[q].labelled));
            if (b == btn::L || b == btn::R || b == btn::A || b == btn::B)
                && let Some(p) = self.join.key(o, b, down)
            {
                let name = self.known_of(device).map_or("unnamed", |k| k.name.as_str());
                crate::log!("controller applet: device {device} ({name}) joins as player {}", p + 1);
            }
            return true;
        }
        if self.hold {
            return true;
        }
        let Some(mut p) = self.take(host, device, None, 0, now) else { return true };
        if down {
            // on a player the game does not read, a press takes a free one it reads and goes on there
            self.slots.press(o, now);
            if host.npad.usable() >> p & 1 == 0 {
                self.fill(host, Some(o));
                p = self.slots.of(o).unwrap_or(p);
            }
        }
        let labelled = self.held[p].labelled;
        if self.held[p].pad.key(&map, code, down, labelled) {
            self.publish(host, p);
        }
        true
    }

    /// One motion event's axes. True when any is a pad's.
    pub fn axes(&mut self, host: &Host, device: i32, events: impl Iterator<Item = (i32, f32)> + Clone, now: u64) -> bool {
        if !Pad::default().axes(events.clone()) {
            return false;
        }
        if self.hold {
            return true;
        }
        // a known controller without a player connects again on a button, not on a stick
        if self.slots.of(Owner::Device(device)).is_none() && self.known_of(device).is_some() {
            return true;
        }
        if let Some(p) = self.take(host, device, None, 0, now) {
            self.held[p].pad.axes(events);
            self.publish(host, p);
        }
        true
    }

    /// A controller's own button map (None or "": the game's) and sticks, live.
    pub fn setup(&mut self, host: &Host, device: i32, spec: &str, dead: [f32; 2], range: [f32; 2]) {
        let had = self.setups.iter().position(|s| s.device == device);
        if had.is_none() && self.setups.len() >= DEVICES {
            crate::log!("[RED] input: device {device}: no room for its own setup ({DEVICES} devices have one)");
            return;
        }
        let (own, took, bad) = Map::parse(spec);
        // over the game's map: a button the controller's map does not name keeps the game's
        let map = (took > 0).then(|| self.base.over(&own));
        let s = Setup { device, map, dead, range };
        match had {
            Some(i) => self.setups[i] = s,
            None => self.setups.push(s),
        }
        let player = self.player(device);
        if let Some(p) = player {
            self.publish(host, p);
        }
        crate::log!(
            "input: device {device}'s own setup: {}{}, dead zones {:.2} and {:.2}, range {:.2} and {:.2}{}",
            if map.is_some() { "button map " } else { "the default buttons" },
            if map.is_some() { spec } else { "" },
            dead[0],
            dead[1],
            range[0],
            range[1],
            if player.is_some() { ", on its player now" } else { "" }
        );
        if let Some(bad) = bad {
            crate::log!("[RED] input: device {device}'s button map: \"{bad}\" is not <Android button>=<Switch button>: left out");
        }
    }

    /// A sample of a controller's own sensors (m/s², rad/s).
    pub fn motion(&mut self, host: &Host, device: i32, acc: [f32; 3], gyro: [f32; 3], now: u64) {
        let Some(p) = self.player(device) else { return };
        if self.hold {
            return;
        }
        let (a, w) = self.held[p].cal.feed(acc, gyro, now);
        if !std::mem::replace(&mut self.held[p].cal_said, true) {
            crate::log!("input: player {}: six-axis sensor from the controller's own gyroscope and accelerometer", p + 1);
        }
        host.motion.pad(p, a, w, now);
    }

    // ---- on-screen controls ----

    fn publish_touch(&mut self, host: &Host) {
        let (b, a) = self.touch.pad();
        host.npad.set_touch(b | self.shake_button, a);
    }

    pub fn touch_event(&mut self, host: &Host, what: i32, id: i32, x: f32, y: f32, size: f32) {
        if !self.hold && self.touch.event(what, id, x, y, size) {
            self.publish_touch(host);
        }
    }

    fn touch_release(&mut self, host: &Host) {
        self.touch.event(action::CANCEL, 0, 0.0, 0.0, 0.0);
        self.publish_touch(host);
    }

    pub fn touch_enable(&mut self, host: &Host, on: bool) {
        if self.touch.enabled != on {
            self.touch_release(host);
            self.touch.enabled = on;
        }
    }

    pub fn touch_layout(&mut self, host: &Host, c: &[Control]) -> usize {
        if self.touch.set_layout(c) {
            self.publish_touch(host);
        }
        self.touch.controls().len()
    }

    /// The phone being shaken.
    pub fn shake(&mut self, host: &Host, on: bool) {
        let want = if on { btn::SHAKE } else { 0 };
        if want != self.shake_button {
            self.shake_button = want;
            self.publish_touch(host);
        }
    }

    // ---- the app's own screens ----

    /// Holds the input while the app's input box or join screen is up, which never gets the releases
    /// of what the game saw held: everything is let go.
    pub fn hold(&mut self, host: &Host, on: bool) {
        self.hold = on;
        for p in 0..PLAYERS {
            if self.slots.owner[p].is_some() {
                self.release(host, p);
            }
        }
        self.touch_release(host);
    }

    /// The app leaves the screen: nothing stays stuck down.
    pub fn let_go(&mut self, host: &Host) {
        for p in 0..PLAYERS {
            if self.slots.owner[p].is_some() {
                self.held[p].pad = Pad::default();
                host.npad.set_pad(p, 0, [0; 4]);
            }
        }
        self.touch_release(host);
    }

    pub fn open_join(&mut self, host: &Host, arg: Arg, handheld: bool, now: u64) {
        let mut held = self.slots.owner;
        // with no controller on player 1, the on-screen controls are its controller
        if held[0].is_none() && self.touch.enabled {
            held[0] = Some(Owner::Handheld);
        }
        self.join = Join::start(arg, &held, host.npad.usable());
        self.joining = true;
        let at = self.slots.pressed[0];
        let just_used = held[0] == Some(Owner::Handheld) || (at != 0 && now.saturating_sub(at) < KEEP_NS);
        self.join.keep(held[0].filter(|_| just_used));
        let (ok_ns, players, min, max) = self.ok;
        self.again = handheld && players >= 2 && now.saturating_sub(ok_ns) < AGAIN_NS && (self.join.min, self.join.max) == (min, max);
        crate::log!(
            "controller applet: the join screen opens for {} to {} players{}, {} already joined{}",
            self.join.min,
            self.join.max,
            if self.join.arg.take_over { "" } else { " (no take over)" },
            self.join.count(),
            if self.join.keep.is_some() { ", player 1 stays (just used)" } else { "" }
        );
    }

    /// The screen has ended: the number of players, or None when canceled.
    pub fn close_join(&mut self, host: &Host, now: u64) -> Option<usize> {
        let count = (self.join.done == 1).then(|| self.join.count());
        if count.is_some() {
            self.join_apply(host);
        }
        self.ok = (now, count.unwrap_or(0), self.join.min, self.join.max);
        self.joining = false;
        count
    }

    /// The joined controllers become the players (the on-screen controls on player 1 leave it empty:
    /// they feed player 1 anyway); the others are not connected until they press.
    fn join_apply(&mut self, host: &Host) {
        let mut slots = Slots::default();
        let mut held = [Held::default(); PLAYERS];
        for p in 0..PLAYERS {
            let Some(o) = self.join.player[p] else { continue };
            let Some(q) = self.slots.of(o) else { continue };
            (slots.owner[p], slots.last[p], slots.pressed[p]) = (Some(o), self.slots.last[q].clone(), self.slots.pressed[q]);
            held[p] = self.held[q];
        }
        for o in self.slots.owner.into_iter().flatten() {
            if slots.of(o).is_none() {
                crate::log!("controller applet: {} did not join: not connected until it presses a button", self.describe(Some(o)));
            }
        }
        (self.slots, self.held) = (slots, held);
        for p in 0..PLAYERS {
            self.release(host, p);
            host.motion.clear(p);
            if let Some(o) = self.join.player[p] {
                crate::log!("controller applet: player {} is {}", p + 1, self.describe(Some(o)));
            }
        }
        host.npad.set_players(self.slots.mask());
    }

    fn name_of(&self, o: Option<Owner>) -> String {
        match o {
            None => String::new(),
            Some(Owner::Handheld) => "On-screen controls".into(),
            Some(o @ Owner::Device(d)) => {
                if let Some(k) = self.known_of(d) {
                    return k.name.clone();
                }
                let slot = self.slots.of(o).map(|q| &self.slots.last[q]).filter(|n| !n.is_empty());
                slot.cloned().unwrap_or_else(|| "Controller".into())
            }
        }
    }

    /// The join screen as text for the app, one line each, fields by tabs (see input_android.h).
    pub fn join_state(&self) -> Vec<u8> {
        let j = &self.join;
        if !self.joining {
            let count = if j.done == 1 { j.count() } else { 0 };
            let touch_first = j.done == 1 && j.player[0] == Some(Owner::Handheld);
            return format!("closed\t{}\t{count}\t{}\n", j.done, i32::from(touch_first)).into_bytes();
        }
        let mut out = format!(
            "open\t{}\t{}\t{}\t{}\t{}\t{}\n",
            j.min,
            j.max,
            i32::from(j.arg.single),
            i32::from(j.can_end()),
            i32::from(j.first_free(Owner::Handheld)),
            i32::from(self.again)
        )
        .into_bytes();
        let tabless = |s: &[u8]| s.iter().map(|&c| if matches!(c, b'\t' | b'\n' | b'\r') { b' ' } else { c }).collect::<Vec<_>>();
        for p in 0..j.max {
            let o = j.player[p];
            let device = match o {
                Some(Owner::Handheld) => -2,
                Some(Owner::Device(d)) => d,
                None => -1,
            };
            let colour = j.arg.color.map_or("-".to_string(), |c| c[p].iter().map(|v| format!("{v:02x}")).collect());
            out.extend(format!("{}\t{device}\t", p + 1).into_bytes());
            out.extend(tabless(cut(&self.name_of(o)).as_bytes()));
            out.extend(format!("\t{colour}\t").into_bytes());
            out.extend(tabless(j.arg.text.as_ref().map_or(&[][..], |t| &t[p])));
            out.push(b'\n');
        }
        out
    }
}

impl Default for Controllers {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::input_map::{axis, key};
    use crate::input::npad::{NPAD_HANDHELD, STYLE_FULLKEY, STYLE_HANDHELD};

    const S: u64 = 1_000_000_000;

    struct Rig {
        npad: Npad,
        motion: Sources,
        c: Controllers,
    }

    impl Rig {
        fn new() -> Self {
            let r = Rig { npad: Npad::new(), motion: Sources::new(), c: Controllers::new() };
            r.npad.set_styles(STYLE_HANDHELD | STYLE_FULLKEY);
            r
        }

        fn add(&mut self, device: i32, name: &str, now: u64) -> Option<usize> {
            self.c.take(&Host { npad: &self.npad, motion: &self.motion }, device, Some(name), 0, now)
        }

        fn remove(&mut self, device: i32, now: u64) {
            self.c.removed(&Host { npad: &self.npad, motion: &self.motion }, device, now);
        }

        fn press(&mut self, device: i32, code: i32, now: u64) -> bool {
            self.c.key(&Host { npad: &self.npad, motion: &self.motion }, device, code, true, now)
        }

        fn buttons(&self) -> u64 {
            self.npad.fill(NPAD_HANDHELD, STYLE_HANDHELD, true).buttons
        }
    }

    #[test]
    fn a_controller_gets_its_player_back() {
        let mut r = Rig::new();
        assert_eq!((r.add(5, "one", S), r.add(6, "two", S)), (Some(0), Some(1)));
        r.remove(5, 10 * S);
        // a new one takes player 1; the old name comes back to the lowest free
        assert_eq!(r.add(7, "three", 10 * S), Some(0));
        r.remove(6, 11 * S);
        assert_eq!(r.add(8, "two", 12 * S), Some(1));
    }

    #[test]
    fn a_relisted_bluetooth_controller_keeps_its_player() {
        let mut r = Rig::new();
        r.add(1, "pad", S);
        r.add(12, "xbox", 10 * S);
        assert_eq!(r.add(13, "xbox", 20 * S), Some(2));
        r.remove(12, 21 * S);
        assert_eq!((r.c.player(13), r.c.slots.mask()), (Some(1), 0b11));
    }

    #[test]
    fn nine_controllers_and_the_first_one() {
        let mut r = Rig::new();
        for d in 0..8 {
            assert_eq!(r.add(d, "p", S), Some(d as usize));
        }
        assert_eq!(r.add(8, "p", S), None);
        let h = Host { npad: &r.npad, motion: &r.motion };
        assert_eq!(r.c.first(&h, 3, Some("p"), S), Some(0));
        assert_eq!((r.c.player(3), r.c.player(0)), (Some(0), Some(3)));
    }

    #[test]
    fn a_press_moves_a_controller_to_a_player_the_game_reads() {
        let mut r = Rig::new();
        r.add(1, "a", S);
        r.add(2, "b", S);
        r.remove(1, 10 * S);
        r.npad.set_ids([0, 2, NPAD_HANDHELD].into_iter());
        assert!(r.press(2, key::BUTTON_B, 11 * S));
        assert_eq!(r.c.player(2), Some(0));
        assert_eq!(r.buttons(), btn::A);
    }

    #[test]
    fn the_app_confirms_with_what_presses_a_in_the_game() {
        let face = |r: &Rig, d| [key::BUTTON_A, key::BUTTON_B, key::BUTTON_X, key::BUTTON_Y].map(|k| r.c.meaning(d, k));
        let mut r = Rig::new();
        r.add(1, "a", S);
        // by position, without any map
        assert_eq!(face(&r, 1), [2, 1, 0, 0]);
        r.c.set_base_map(Map::parse("BUTTON_A=A,BUTTON_B=B,BUTTON_X=X,BUTTON_Y=Y").0);
        assert_eq!(face(&r, 1), [1, 2, 0, 0]);
        // for every setup: a key that means something presses that button in the game
        for (own, want) in [
            ("", [1, 2, 0, 0]),
            ("BUTTON_L1=ZL", [1, 2, 0, 0]),
            ("BUTTON_A=B,BUTTON_B=A,BUTTON_X=Y,BUTTON_Y=X", [2, 1, 0, 0]),
            ("BUTTON_A=X,BUTTON_X=A", [0, 2, 1, 0]),
        ] {
            let h = Host { npad: &r.npad, motion: &r.motion };
            r.c.setup(&h, 1, own, [-1.0; 2], [1.0; 2]);
            assert_eq!(face(&r, 1), want, "{own}");
            for (k, m) in [key::BUTTON_A, key::BUTTON_B, key::BUTTON_X, key::BUTTON_Y].into_iter().zip(want) {
                r.press(1, k, 2 * S);
                let got = r.buttons();
                r.c.key(&Host { npad: &r.npad, motion: &r.motion }, 1, k, false, 2 * S);
                assert_eq!((got & btn::A != 0, got & btn::B != 0), (m == 1, m == 2), "{own} {k}");
            }
        }
        // no key for A or B: the two keys still work the app's screens
        for (own, want) in [("BUTTON_A=NONE,BUTTON_B=NONE", [1, 2, 0, 0]), ("BUTTON_A=B,BUTTON_B=NONE", [2, 1, 0, 0]), ("BUTTON_A=NONE,BUTTON_B=A", [2, 1, 0, 0])] {
            let h = Host { npad: &r.npad, motion: &r.motion };
            r.c.setup(&h, 1, own, [-1.0; 2], [1.0; 2]);
            assert_eq!(face(&r, 1), want, "{own}");
        }
        // a controller that is not known yet follows the game's map; the D-pad only moves
        assert_eq!(face(&r, 9), [1, 2, 0, 0]);
        assert_eq!(r.c.meaning(1, key::DPAD_UP), 0);
    }

    #[test]
    fn keys_axes_and_a_controllers_own_setup() {
        let mut r = Rig::new();
        assert!(!r.press(1, 4, S));
        assert!(r.press(1, key::BUTTON_A, S));
        assert_eq!(r.buttons(), btn::B);
        let h = Host { npad: &r.npad, motion: &r.motion };
        r.c.setup(&h, 1, "BUTTON_A=X", [0.5, -1.0], [-1.0, 0.0]);
        assert!(r.c.axes(&h, 1, [(axis::X, 0.4), (axis::Z, 0.4)].into_iter(), S));
        assert!(!r.c.axes(&h, 1, [(99, 1.0)].into_iter(), S));
        assert!(r.press(1, key::BUTTON_A, S));
        let s = r.npad.fill(NPAD_HANDHELD, STYLE_HANDHELD, true);
        assert_eq!((s.buttons & btn::X, s.lx), (btn::X, 0));
        assert!(s.rx > 0);
    }

    #[test]
    fn the_input_box_holds_the_input() {
        let mut r = Rig::new();
        r.press(1, key::BUTTON_A, S);
        r.buttons();
        let h = Host { npad: &r.npad, motion: &r.motion };
        r.c.hold(&h, true);
        r.c.touch_event(&h, action::DOWN, 0, 0.935, 0.55, 0.0);
        assert!(r.press(1, key::BUTTON_A, S));
        assert_eq!(r.buttons(), 0);
        let h = Host { npad: &r.npad, motion: &r.motion };
        r.c.hold(&h, false);
        r.c.touch_event(&h, action::DOWN, 0, 0.935, 0.55, 0.0);
        assert_eq!(r.buttons(), btn::A);
    }

    #[test]
    fn the_join_screen_and_its_state_text() {
        let mut r = Rig::new();
        r.add(4, "a\tb", S);
        r.add(5, "other", S);
        let h = Host { npad: &r.npad, motion: &r.motion };
        r.c.open_join(&h, Arg::default_arg(), true, 100 * S);
        assert!(r.c.join_state().starts_with(b"open\t0\t4\t0\t1\t1\t0\n1\t4\ta b\t-\t\n2\t5\tother\t-\t\n3\t-1\t\t-\t\n"));
        for code in [key::BUTTON_L1, key::BUTTON_R1] {
            r.press(5, code, 101 * S);
        }
        r.press(5, key::BUTTON_B, 101 * S); // A by position
        let h = Host { npad: &r.npad, motion: &r.motion };
        assert_eq!(r.c.close_join(&h, 102 * S), Some(1));
        assert_eq!((r.c.player(5), r.c.player(4)), (Some(0), None));
        assert_eq!(r.c.join_state(), b"closed\t1\t1\t0\n");
        // it connects again on a button, not on a stick
        assert!(r.c.axes(&h, 4, [(axis::X, 1.0)].into_iter(), 103 * S));
        assert_eq!(r.c.player(4), None);
        r.press(4, key::BUTTON_A, 103 * S);
        assert_eq!(r.c.player(4), Some(1));
    }
}
