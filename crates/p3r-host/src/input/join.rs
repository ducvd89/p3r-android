//! The controller applet's join screen: the game's `ControllerSupportArg` and the rules by which
//! controllers become its players.
//!
//! Controllers are numbered in the order they press L and R together. With take-over, those already on
//! players the game reads start on them provisionally, so A keeps them; the first L + R clears them and
//! numbering starts again. A on a joined controller ends it once enough have joined; B cancels, from
//! player 1's controller only. One change from the console: a taken-over player 1 that was just used
//! (it chose the mode that opened the screen) stays player 1 when another controller presses L + R.

use super::{PLAYERS, btn};

/// Who holds a player.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Owner {
    /// The on-screen controls as the console's handheld controller.
    Handheld,
    Device(i32),
}

/// `nn::hid::ControllerSupportArg` (0x430 bytes), as far as the screen uses it.
#[derive(Clone)]
pub struct Arg {
    pub min: i8,
    pub max: i8,
    pub take_over: bool,
    left_justify: bool,
    pub single: bool,
    pub color: Option<[[u8; 4]; PLAYERS]>,
    pub text: Option<[Vec<u8>; PLAYERS]>,
}

impl Arg {
    /// SetDefault's values.
    pub fn default_arg() -> Arg {
        Arg { min: 0, max: 4, take_over: true, left_justify: true, single: false, color: None, text: None }
    }

    /// Reads the game's argument. Older SDKs pass a shorter one while colours and texts are off, so
    /// those bytes are read only when on.
    pub fn read(byte: impl Fn(usize) -> u8) -> Arg {
        Arg {
            min: byte(0) as i8,
            max: byte(1) as i8,
            take_over: byte(2) != 0,
            left_justify: byte(3) != 0,
            single: byte(5) != 0,
            color: (byte(6) != 0).then(|| std::array::from_fn(|p| std::array::from_fn(|c| byte(7 + p * 4 + c)))),
            text: (byte(0x27) != 0).then(|| {
                std::array::from_fn(|p| (0..0x80).map(|i| byte(0x28 + p * 0x81 + i)).take_while(|&c| c != 0).collect())
            }),
        }
    }
}

/// Controllers whose L and R the screen follows at once.
const KEYS: usize = 16;

pub struct Join {
    pub arg: Arg,
    pub max: usize,
    pub min: usize,
    pub player: [Option<Owner>; PLAYERS],
    /// (controller, L held, R held)
    keys: [Option<(Owner, bool, bool)>; KEYS],
    /// 0 open, 1 OK, -1 canceled.
    pub done: i32,
    /// The players are the taken-over ones until the first L + R.
    provisional: bool,
    /// The taken-over player 1 that stays at that L + R.
    pub keep: Option<Owner>,
}

impl Join {
    pub fn closed() -> Join {
        Join {
            arg: Arg::default_arg(),
            max: 0,
            min: 0,
            player: [None; PLAYERS],
            keys: [None; KEYS],
            done: 0,
            provisional: false,
            keep: None,
        }
    }

    /// `held`: who is on each player before the screen; `usable`: the players the game reads.
    pub fn start(arg: Arg, held: &[Option<Owner>; PLAYERS], usable: u32) -> Join {
        let max = if arg.single { 1 } else { i32::from(arg.max).clamp(1, PLAYERS as i32) as usize };
        let min = i32::from(arg.min).clamp(0, max as i32) as usize;
        let mut j = Join { max, min, arg, ..Join::closed() };
        if j.arg.take_over {
            let mut n = 0;
            for (p, o) in held.iter().enumerate() {
                if o.is_some() && usable >> p & 1 != 0 {
                    let q = if j.arg.left_justify { n } else { p };
                    if q < j.max {
                        j.player[q] = *o;
                        n += 1;
                    }
                }
            }
            j.provisional = n > 0;
        }
        j
    }

    /// `o` stays player 1 at another's first L + R, when it is the taken-over player 1 and the game
    /// wants more than one player.
    pub fn keep(&mut self, o: Option<Owner>) {
        self.keep = o.filter(|_| self.provisional && self.max > 1 && self.player[0] == o);
    }

    pub fn count(&self) -> usize {
        self.player.iter().flatten().count()
    }

    pub fn player_of(&self, o: Owner) -> Option<usize> {
        self.player.iter().position(|&x| x == Some(o))
    }

    pub fn can_end(&self) -> bool {
        self.count() >= self.min && self.count() >= 1
    }

    pub fn finish(&mut self) {
        if self.done == 0 && self.can_end() {
            self.done = 1;
        }
    }

    pub fn cancel(&mut self) {
        if self.done == 0 {
            self.done = -1;
        }
    }

    /// A controller's L, R, A or B going down or up. The player it joined on, if it did.
    pub fn key(&mut self, o: Owner, button: u64, down: bool) -> Option<usize> {
        if self.done != 0 {
            return None;
        }
        let shoulder = button == btn::L || button == btn::R;
        let mut s = self.keys.iter().position(|k| k.is_some_and(|k| k.0 == o));
        if s.is_none() && shoulder {
            s = self.keys.iter().position(Option::is_none);
            self.keys[s?] = Some((o, false, false));
        }
        let mut both = false;
        if let Some(k) = s.and_then(|s| self.keys[s].as_mut()) {
            if button == btn::L {
                k.1 = down;
            }
            if button == btn::R {
                k.2 = down;
            }
            both = k.1 && k.2;
        }
        if shoulder && down && both && (self.provisional || self.player_of(o).is_none()) {
            if self.provisional {
                // numbering starts again from this controller, after a kept player 1
                self.player = [None; PLAYERS];
                self.player[0] = self.keep;
                self.provisional = false;
                if self.keep == Some(o) {
                    return Some(0);
                }
            }
            let p = self.player[..self.max].iter().position(Option::is_none)?;
            self.player[p] = Some(o);
            return Some(p);
        }
        if button == btn::A && down && self.player_of(o).is_some() {
            self.finish();
        }
        if button == btn::B && down && self.player_of(o) == Some(0) {
            self.done = -1;
        }
        None
    }

    /// Whether the screen's button can give `o` player 1: it is open, or over the taken-over players.
    pub fn first_free(&self, o: Owner) -> bool {
        self.done == 0 && self.player_of(o).is_none() && (self.player[0].is_none() || self.provisional)
    }

    pub fn first(&mut self, o: Owner) -> bool {
        if !self.first_free(o) {
            return false;
        }
        if self.provisional {
            self.player = [None; PLAYERS];
            (self.provisional, self.keep) = (false, None);
        }
        self.player[0] = Some(o);
        true
    }

    /// A controller disconnected.
    pub fn gone(&mut self, o: Owner) {
        if self.keep == Some(o) {
            self.keep = None;
        }
        if let Some(p) = self.player_of(o) {
            self.player[p] = None;
            if self.arg.left_justify {
                let mut joined = self.player.into_iter().flatten().collect::<Vec<_>>().into_iter();
                self.player = std::array::from_fn(|_| joined.next());
            }
        }
        for k in &mut self.keys {
            if k.is_some_and(|k| k.0 == o) {
                *k = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Owner = Owner::Device(1);
    const B: Owner = Owner::Device(2);

    fn held(o: &[Owner]) -> [Option<Owner>; PLAYERS] {
        std::array::from_fn(|p| o.get(p).copied())
    }

    fn lr(j: &mut Join, o: Owner) -> Option<usize> {
        j.key(o, btn::L, true);
        j.key(o, btn::R, true)
    }

    fn two_players() -> Arg {
        Arg { max: 2, ..Arg::default_arg() }
    }

    #[test]
    fn numbering_starts_again_at_the_first_l_and_r() {
        let mut j = Join::start(two_players(), &held(&[A, B]), 0xff);
        assert_eq!(j.player[..2], [Some(A), Some(B)]);
        assert_eq!(lr(&mut j, B), Some(0));
        assert_eq!(j.player[..2], [Some(B), None]);
        assert_eq!(lr(&mut j, A), Some(1));
        assert_eq!(lr(&mut j, Owner::Device(3)), None);
        j.key(A, btn::B, true);
        assert_eq!(j.done, 0);
        j.key(A, btn::A, true);
        assert_eq!(j.done, 1);
    }

    #[test]
    fn a_just_used_player_one_stays() {
        let mut j = Join::start(two_players(), &held(&[A]), 0xff);
        j.keep(Some(A));
        assert_eq!(lr(&mut j, B), Some(1));
        assert_eq!(j.player[..2], [Some(A), Some(B)]);
        j.gone(A);
        assert_eq!(j.player[..2], [Some(B), None]);
        j.key(B, btn::B, true);
        assert_eq!(j.done, -1);
    }

    #[test]
    fn the_screens_button_gives_the_touch_controls_player_one() {
        let mut j = Join::start(Arg { single: true, ..Arg::default_arg() }, &held(&[A]), 0xff);
        assert_eq!(j.max, 1);
        assert!(j.first(Owner::Handheld));
        assert!(!j.first(B));
        j.finish();
        assert_eq!((j.done, j.player[0]), (1, Some(Owner::Handheld)));
    }

    #[test]
    fn bounds_and_texts_are_read_from_the_argument() {
        let mut b = [0u8; 0x430];
        (b[0], b[1], b[2], b[6], b[7], b[0x27]) = (200, 99, 1, 1, 0xaa, 1);
        b[0x28 + 0x81..0x28 + 0x81 + 3].copy_from_slice(b"P2\t");
        let a = Arg::read(|i| b[i]);
        assert_eq!(a.color.unwrap()[0], [0xaa, 0, 0, 0]);
        assert_eq!(a.text.as_ref().unwrap()[1], b"P2\t");
        let j = Join::start(a, &held(&[]), 0xff);
        assert_eq!((j.min, j.max), (0, 8));
        // nothing past the switches is read while they are off
        let short = Arg::read(|i| {
            assert!(i <= 6 || i == 0x27);
            0
        });
        assert!(short.color.is_none() && short.text.is_none());
    }
}
