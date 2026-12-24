//! The npad state the game reads: what each source holds, which player is on which npad, and the
//! state composed from them at each read.
//!
//! Sources publish whole states from their own threads: the on-screen controls (with the phone's
//! shake), the control file's key presses, and one per controller. Each has its own path, so none
//! overwrites what another holds; a read ORs the buttons and takes the stick deflected furthest.
//! Press edges are latched until the game's next read, so a short press is not lost.
//!
//! Player 1 is the Handheld npad in handheld mode and No1 docked; player n is always No n (games take
//! Handheld and No1 both for player 1, so a second controller on No1 would act as player 1 again).

use super::motion::Shake;
use super::{PLAYERS, btn, clock};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering::SeqCst};

pub const NPAD_NO1: u32 = 0;
pub const NPAD_HANDHELD: u32 = 0x20;
const NPAD_OTHER: u32 = 0x10;

pub const STYLE_FULLKEY: u32 = 1 << 0;
pub const STYLE_HANDHELD: u32 = 1 << 1;
pub const STYLE_JOYDUAL: u32 = 1 << 2;
pub const STYLE_JOYLEFT: u32 = 1 << 3;
pub const STYLE_JOYRIGHT: u32 = 1 << 4;

const ATTR_CONNECTED: u32 = 1 << 0;
const ATTR_WIRED: u32 = 1 << 1;
const ATTR_LEFT_CONN: u32 = 1 << 2;
const ATTR_LEFT_WIRED: u32 = 1 << 3;
const ATTR_RIGHT_CONN: u32 = 1 << 4;
const ATTR_RIGHT_WIRED: u32 = 1 << 5;

/// A stick this far over counts as its direction bit (16..23).
const STICK_THRESH: i32 = 0x4000;
const ALL_PLAYERS: u32 = (1 << PLAYERS) - 1;

/// `nn::hid::Npad{FullKey,Handheld,JoyDual,JoyLeft,JoyRight}State`.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct NpadState {
    pub sampling: i64,
    pub buttons: u64,
    pub lx: i32,
    pub ly: i32,
    pub rx: i32,
    pub ry: i32,
    pub attributes: u32,
    pad: u32,
}
const _: () = assert!(std::mem::size_of::<NpadState>() == 0x28);

/// Four i16 axes in one word.
fn pack(a: [i32; 4]) -> u64 {
    a.iter().enumerate().fold(0, |w, (i, &v)| w | u64::from(v as u16) << (16 * i))
}

fn unpack(w: u64) -> [i32; 4] {
    std::array::from_fn(|i| i32::from((w >> (16 * i)) as u16 as i16))
}

/// Whichever of two sources is deflected more.
fn pick(a: [i32; 4], b: [i32; 4]) -> [i32; 4] {
    std::array::from_fn(|i| if a[i].unsigned_abs() >= b[i].unsigned_abs() { a[i] } else { b[i] })
}

struct Source {
    buttons: AtomicU64,
    axes: AtomicU64,
    latch: AtomicU64,
}

impl Source {
    const fn new() -> Self {
        Source { buttons: AtomicU64::new(0), axes: AtomicU64::new(0), latch: AtomicU64::new(0) }
    }

    fn set(&self, buttons: u64, axes: [i32; 4]) {
        let old = self.buttons.swap(buttons, SeqCst);
        self.latch.fetch_or(buttons & !old, SeqCst);
        self.axes.store(pack(axes), SeqCst);
    }

    /// What it holds, plus what was pressed and let go since the last read.
    fn take(&self) -> u64 {
        self.buttons.load(SeqCst) | self.latch.swap(0, SeqCst)
    }
}

pub struct Npad {
    touch: Source,
    script: Source,
    pads: [Source; PLAYERS],
    /// Bit p: player p + 1 has a controller. Player 1 always does.
    players: AtomicU32,
    /// Bit id for No1..No8, bit 8 Handheld, bit 9 Other: all of them until the game says.
    ids: AtomicU32,
    styles_supported: AtomicU32,
    /// The game has set its styles (or read a state): until then no npad has a style, as hid keeps an
    /// application's npads empty until it asks.
    styles_set: AtomicBool,
    sampling: AtomicI64,
    merged_said: AtomicU32,
    pub shake: Shake,
}

fn id_bit(id: u32) -> u32 {
    match id {
        _ if (id as usize) < PLAYERS => 1 << id,
        NPAD_HANDHELD => 1 << 8,
        NPAD_OTHER => 1 << 9,
        _ => 0,
    }
}

/// The npad player 1 is on.
pub fn connected_id(handheld: bool) -> u32 {
    if handheld { NPAD_HANDHELD } else { NPAD_NO1 }
}

impl Npad {
    pub const fn new() -> Self {
        Npad {
            touch: Source::new(),
            script: Source::new(),
            pads: [const { Source::new() }; PLAYERS],
            players: AtomicU32::new(1),
            ids: AtomicU32::new(0x3ff),
            styles_supported: AtomicU32::new(u32::MAX),
            styles_set: AtomicBool::new(false),
            // starts high so the history entries below the newest keep positive numbers
            sampling: AtomicI64::new(1 << 16),
            merged_said: AtomicU32::new(0),
            shake: Shake::new(),
        }
    }

    fn note_shake(&self) {
        let held = self.touch.buttons.load(SeqCst) | self.script.buttons.load(SeqCst) | self.pads[0].buttons.load(SeqCst);
        self.shake.note(held & btn::SHAKE != 0, clock::guest_ns());
    }

    /// The on-screen controls and the phone's shake.
    pub fn set_touch(&self, buttons: u64, axes: [i32; 4]) {
        self.touch.set(buttons, axes);
        self.note_shake();
    }

    /// The control file's key presses.
    pub fn set_script(&self, buttons: u64, axes: [i32; 4]) {
        self.script.set(buttons, axes);
        self.note_shake();
    }

    /// Player `p`'s controller.
    pub fn set_pad(&self, p: usize, buttons: u64, axes: [i32; 4]) {
        let Some(s) = self.pads.get(p) else { return };
        s.set(buttons, axes);
        if p == 0 {
            self.note_shake();
        }
    }

    fn reported(&self, p: usize) -> bool {
        p == 0 || (self.players.load(SeqCst) >> p & 1 != 0 && self.ids.load(SeqCst) & id_bit(p as u32) != 0)
    }

    /// Players with a controller whose npad the game does not support.
    fn unsupported(&self) -> u32 {
        let players = self.players.load(SeqCst);
        (1..PLAYERS).filter(|&p| players >> p & 1 != 0 && !self.reported(p)).fold(0, |m, p| m | 1 << p)
    }

    /// The game supports no npad past No1.
    fn one_player(&self) -> bool {
        self.ids.load(SeqCst) & (ALL_PLAYERS & !1) == 0
    }

    /// The players whose controllers feed player 1: in a one-player game every one without an npad,
    /// so any controller plays it. Otherwise they are not used, as the console leaves them unconnected.
    pub fn merged(&self) -> u32 {
        if self.one_player() { self.unsupported() } else { 0 }
    }

    /// The reported player on npad `id`.
    pub fn player_of(&self, id: u32, handheld: bool) -> Option<usize> {
        if id == connected_id(handheld) {
            return Some(0);
        }
        let p = id as usize;
        (p > 0 && p < PLAYERS && self.reported(p)).then_some(p)
    }

    fn style_for(&self, id: u32, player: Option<usize>) -> u32 {
        match player {
            Some(_) if self.styles_set.load(SeqCst) => {
                if id == NPAD_HANDHELD { STYLE_HANDHELD } else { STYLE_FULLKEY }
            }
            _ => 0,
        }
    }

    /// The style of the controller on npad `id`, 0 for none.
    pub fn style_of(&self, id: u32, handheld: bool) -> u32 {
        self.style_for(id, self.player_of(id, handheld))
    }

    /// The controllers appear from now on.
    fn styles_now(&self, why: &str) {
        if !self.styles_set.swap(true, SeqCst) {
            crate::log!("hid: controllers reported from now on ({why})");
        }
    }

    pub fn set_styles(&self, styles: u32) {
        if self.styles_supported.swap(styles, SeqCst) != styles {
            crate::log!("hid supported controller styles {styles:#x}");
        }
        if styles != 0 {
            self.styles_now("the game set its supported styles");
        }
    }

    pub fn styles(&self) -> u32 {
        self.styles_supported.load(SeqCst)
    }

    fn note_merged(&self) {
        let (m, one) = (self.unsupported(), self.one_player());
        let now = m | u32::from(one) << 31;
        if self.merged_said.swap(now, SeqCst) == now {
            return;
        }
        for p in (1..PLAYERS).filter(|&p| m >> p & 1 != 0) {
            if one {
                crate::log!("hid: player {}'s controller feeds player 1: the game supports one player (no npad {p})", p + 1);
            } else {
                crate::log!("hid: player {}'s controller is not used: the game supports no npad {p}", p + 1);
            }
        }
    }

    /// Which players have a controller (bit p: player p + 1).
    pub fn set_players(&self, mask: u32) {
        let mask = (mask | 1) & ALL_PLAYERS;
        let old = self.players.swap(mask, SeqCst);
        for p in 1..PLAYERS {
            // a controller that went away leaves nothing pressed
            if (old ^ mask) >> p & 1 != 0 && mask >> p & 1 == 0 {
                self.set_pad(p, 0, [0; 4]);
            }
        }
        self.note_merged();
    }

    /// SetSupportedNpadIdType; true when the set changed.
    pub fn set_ids(&self, ids: impl Iterator<Item = u32>) -> bool {
        let m = ids.fold(0, |m, id| m | id_bit(id));
        if self.ids.swap(m, SeqCst) == m {
            return false;
        }
        crate::log!("hid supported controller ids {m:#x} (bit n: No n+1, bit 8 Handheld, bit 9 Other)");
        self.note_merged();
        true
    }

    /// The players the game reads (bit p), for moving controllers onto them.
    pub fn usable(&self) -> u32 {
        if self.one_player() {
            return ALL_PLAYERS;
        }
        let ids = self.ids.load(SeqCst);
        (1..PLAYERS).filter(|&p| ids & id_bit(p as u32) != 0).fold(1, |m, p| m | 1 << p)
    }

    /// How many players the game reads a controller for.
    pub fn reported_count(&self) -> usize {
        (0..PLAYERS).filter(|&p| self.reported(p)).count()
    }

    /// No player but the first has a controller.
    pub fn alone(&self) -> bool {
        self.players.load(SeqCst) & !1 == 0
    }

    /// The next sampling number, which the npad, mouse and keyboard states share.
    pub fn next_sample(&self) -> i64 {
        self.sampling.fetch_add(1, SeqCst) + 1
    }

    /// One read of npad `id` in `style`; attributes 0 when no controller of that id and style is there.
    pub fn fill(&self, id: u32, style: u32, handheld: bool) -> NpadState {
        // a game that reads a controller without ever setting its styles gets them from here on
        if !self.styles_set.load(SeqCst) {
            self.styles_now("[RED] the game reads a controller's state without having set its supported styles");
        }
        let mut s = NpadState { sampling: self.next_sample(), ..Default::default() };
        let player = self.player_of(id, handheld);
        if self.style_for(id, player) & style == 0 {
            return s;
        }
        let Some(player) = player else { return s };
        // player 1: the on-screen controls, the control file, its controller and those merged into it
        let src = if player == 0 { 1 | self.merged() } else { 1 << player };
        let (mut b, mut a) = (0, [0; 4]);
        if player == 0 {
            b = self.touch.take();
            a = unpack(self.touch.axes.load(SeqCst));
        }
        for (p, source) in self.pads.iter().enumerate() {
            if src >> p & 1 != 0 {
                b |= source.take();
                a = pick(a, unpack(source.axes.load(SeqCst)));
            }
        }
        if player == 0 {
            b |= self.script.take();
            a = pick(a, unpack(self.script.axes.load(SeqCst)));
        }
        [s.lx, s.ly, s.rx, s.ry] = a;
        b &= 0xffff;
        for (over, bit) in [
            (s.lx < -STICK_THRESH, 16),
            (s.ly > STICK_THRESH, 17),
            (s.lx > STICK_THRESH, 18),
            (s.ly < -STICK_THRESH, 19),
            (s.rx < -STICK_THRESH, 20),
            (s.ry > STICK_THRESH, 21),
            (s.rx > STICK_THRESH, 22),
            (s.ry < -STICK_THRESH, 23),
        ] {
            if over {
                b |= 1 << bit;
            }
        }
        s.buttons = b;
        s.attributes = ATTR_CONNECTED | ATTR_LEFT_CONN | ATTR_RIGHT_CONN;
        if id == NPAD_HANDHELD {
            s.attributes |= ATTR_WIRED | ATTR_LEFT_WIRED | ATTR_RIGHT_WIRED;
        }
        s
    }
}

impl Default for Npad {
    fn default() -> Self {
        Self::new()
    }
}

pub static NPAD: Npad = Npad::new();

#[cfg(test)]
mod tests {
    use super::*;

    fn read(n: &Npad) -> NpadState {
        n.fill(NPAD_HANDHELD, STYLE_HANDHELD, true)
    }

    fn set_up() -> Npad {
        let n = Npad::new();
        n.set_styles(STYLE_HANDHELD | STYLE_FULLKEY);
        n
    }

    #[test]
    fn samples_are_numbered_and_short_presses_are_kept_for_one_read() {
        let n = set_up();
        n.set_pad(0, btn::A, [0; 4]);
        n.set_pad(0, 0, [0; 4]);
        let (a, b) = (read(&n), read(&n));
        assert_eq!((a.buttons, b.buttons), (btn::A, 0));
        assert_eq!((a.sampling, b.sampling), ((1 << 16) + 1, (1 << 16) + 2));
        assert_eq!(a.attributes, 0x3f);
    }

    #[test]
    fn sources_are_ored_and_the_furthest_stick_wins() {
        let n = set_up();
        n.set_touch(btn::X, [20000, 0, 0, -100]);
        n.set_pad(0, btn::Y | btn::SHAKE, [-30000, 0, 0, 50]);
        n.set_script(btn::L, [100, 16385, 0, 0]);
        let s = read(&n);
        assert_eq!([s.lx, s.ly, s.rx, s.ry], [-30000, 16385, 0, -100]);
        assert_eq!(s.buttons, btn::X | btn::Y | btn::L | 1 << 16 | 1 << 17);
    }

    #[test]
    fn npads_follow_the_operation_mode() {
        let n = set_up();
        assert_eq!(n.fill(NPAD_HANDHELD, STYLE_HANDHELD, false).attributes, 0);
        assert_eq!(n.fill(NPAD_NO1, STYLE_FULLKEY, false).attributes, 0x15);
        assert_eq!(n.fill(NPAD_NO1, STYLE_FULLKEY, true).attributes, 0);
        assert_eq!(n.fill(NPAD_HANDHELD, STYLE_FULLKEY, true).attributes, 0);
        assert_eq!(n.style_of(1, true), 0);
    }

    #[test]
    fn a_one_player_game_takes_every_controller_and_others_keep_them_apart() {
        let n = set_up();
        n.set_players(0b101);
        n.set_pad(2, btn::B, [0; 4]);
        assert_eq!(read(&n).buttons, 0);
        assert_eq!(n.fill(2, STYLE_FULLKEY, true).buttons, btn::B);
        assert!(n.set_ids([NPAD_NO1, NPAD_HANDHELD].into_iter()));
        assert_eq!((n.merged(), n.usable()), (0b100, 0xff));
        assert_eq!(read(&n).buttons, btn::B);
        assert!(n.set_ids([0, 1, NPAD_HANDHELD].into_iter()));
        assert_eq!((n.merged(), n.usable(), read(&n).buttons), (0, 0b11, 0));
        // a controller that goes away leaves nothing pressed
        n.set_players(1);
        assert!(n.set_ids([0].into_iter()));
        assert_eq!(read_docked(&n), 0);
    }

    fn read_docked(n: &Npad) -> u64 {
        n.fill(NPAD_NO1, STYLE_FULLKEY, false).buttons
    }

    #[test]
    fn no_style_until_the_game_asks() {
        let n = Npad::new();
        assert_eq!(n.style_of(NPAD_HANDHELD, true), 0);
        n.set_styles(0);
        assert_eq!(n.style_of(NPAD_HANDHELD, true), 0);
        assert_eq!(read(&n).attributes, 0x3f);
        assert_eq!(n.style_of(NPAD_HANDHELD, true), STYLE_HANDHELD);
    }
}
