//! Which gamepad is player 1: the rank of every device Android reports, and the players they take as they connect and as they are pressed.

use super::{AYN, ayn_own};

/// What Android reports of an input device: its id, descriptor, name, isExternal, whether it has gamepad buttons and a stick, and its vendor ID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pad {
    pub id: i32,
    pub key: String,
    pub name: String,
    pub external: bool,
    pub full: bool,
    pub vendor: i32,
}

/// The host's players.
pub trait Players {
    /// The player a device gets, 0..7, or -1 with every player taken.
    fn add(&mut self, p: &Pad) -> i32;
    /// It becomes player 1, and player 1's device takes its old player: 0, or -1.
    fn first(&mut self, p: &Pad) -> i32;
    /// The player a device has, -1 for none.
    fn player(&self, id: i32) -> i32;
    /// It lets its player go, and gets one again from its next input.
    fn release(&mut self, id: i32);
}

/// What a device is worth as a player, best first: the one chosen, the handheld's own controls, an external controller, another external device,
/// the handheld's own controls at a TV, the rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rank {
    Chosen,
    Own,
    Controller,
    External,
    BuiltIn,
    Other,
}

/// "Just used": a press in the last 30 s, as the Players window keeps player 1.
const USED_MS: i64 = 30_000;

/// The handheld's own controls: a built-in gamepad with buttons, a stick and a vendor ID, or AYN's own.
pub fn own(p: &Pad) -> bool {
    p.full && p.vendor != 0 && (!p.external || (p.vendor == AYN && ayn_own(&p.name)))
}

/// What a device ranks as, with the chosen descriptor and whether the game is on a TV.
fn rank(p: &Pad, chosen: &str, tv: bool) -> Rank {
    if !chosen.is_empty() && chosen == p.key {
        return Rank::Chosen;
    }
    if own(p) {
        return if tv { Rank::BuiltIn } else { Rank::Own };
    }
    if p.external {
        return if p.full { Rank::Controller } else { Rank::External };
    }
    Rank::Other
}

/// Whether a device gets a player when it connects, rather than from its first input.
fn at_connect(p: &Pad, chosen: &str, tv: bool) -> bool {
    let r = rank(p, chosen, tv);
    r == Rank::Chosen || (p.external && r != Rank::BuiltIn)
}

/// One joystick event's values: true when one is pushed past half, not a resting stick's noise.
pub fn wakes(values: &[f32]) -> bool {
    values.iter().any(|v| v.abs() > 0.5)
}

/// Which devices play, and which of them is player 1.
pub struct Order {
    /// The gamepad-like devices connected, in the order they came (a device put again keeps its place and takes the new data).
    pads: Vec<Pad>,
    /// Those that have a player, in the order they took one.
    playing: Vec<i32>,
    chosen: String,
    tv: bool,
    /// Each device's last press, as the milliseconds it was pressed.
    used: Vec<(i32, i64)>,
}

impl Order {
    /// A new order: the descriptor chosen as player 1 ("" for automatic), and whether the game is on a TV or monitor.
    pub fn new(chosen: &str, tv: bool) -> Order {
        Order {
            pads: Vec::new(),
            playing: Vec::new(),
            chosen: chosen.to_string(),
            tv,
            used: Vec::new(),
        }
    }

    /// The devices connected at the start, best rank first and then by id.
    pub fn start(&mut self, host: &mut dyn Players, now_ms: i64, list: Vec<Pad>) {
        let mut l = list;
        l.sort_by(|a, b| rank(a, &self.chosen, self.tv).cmp(&rank(b, &self.chosen, self.tv)).then(a.id.cmp(&b.id)));
        for p in l {
            self.connected(host, now_ms, &p);
        }
    }

    /// A gamepad-like device connected; true when it has a player now. At a TV AYN's own controls, which say they are external, take one only with no
    /// controller connected: there is nothing else to play with, and the first controller then takes it from them.
    pub fn connected(&mut self, host: &mut dyn Players, now_ms: i64, p: &Pad) -> bool {
        if self.pad(p.id).is_some() && self.plays(p.id) {
            return true;
        }
        let first = self.tv && rank(p, &self.chosen, self.tv) == Rank::Controller && !self.controller();
        self.put(p);
        if first {
            self.for_first_controller(host, now_ms);
        }
        let joins = at_connect(p, &self.chosen, self.tv) || (p.external && rank(p, &self.chosen, self.tv) == Rank::BuiltIn && !self.controller());
        joins && self.join(host, p, false)
    }

    /// Input from a gamepad-like device: it gets a player if it had none. True when it has one.
    pub fn active(&mut self, host: &mut dyn Players, p: &Pad) -> bool {
        if self.plays(p.id) {
            return true;
        }
        self.put(p);
        self.join(host, p, true)
    }

    /// The game went to a TV or monitor, or back into the hands. At the TV the handheld's own controls let their player go when a controller is
    /// connected, and player 1 goes to the best-ranked one; back in the hands nothing moves until someone presses on them.
    pub fn tv(&mut self, host: &mut dyn Players, on: bool) {
        if self.tv == on {
            return;
        }
        self.tv = on;
        if !on || !self.controller() {
            return;
        }
        let ids: Vec<i32> = self.pads.iter().map(|p| p.id).collect();
        for id in ids {
            let Some(p) = self.pad(id) else { continue };
            if rank(p, &self.chosen, true) == Rank::BuiltIn && self.stop_playing(id) {
                host.release(id);
            }
        }
        let chosen = self.chosen.clone();
        self.choose(host, &chosen);
    }

    /// The Player 1 choice: a descriptor ("" = automatic). The chosen device, if it is connected, becomes player 1; automatic gives it to the best-ranked one.
    pub fn choose(&mut self, host: &mut dyn Players, key: &str) {
        self.chosen = key.to_string();
        let mut best: Option<i32> = None;
        for p in &self.pads {
            if !self.plays(p.id) && !at_connect(p, &self.chosen, self.tv) {
                continue;
            }
            let better = match best.and_then(|b| self.pad(b)) {
                None => true,
                Some(b) => rank(p, &self.chosen, self.tv) < rank(b, &self.chosen, self.tv),
            };
            if better {
                best = Some(p.id);
            }
        }
        let Some(best) = best else { return };
        let Some(p) = self.pad(best).cloned() else { return };
        if !self.plays(best) {
            self.join(host, &p, false);
        } else {
            self.take_first(host, &p, false);
        }
    }

    /// A press of a device that plays.
    pub fn used(&mut self, id: i32, now_ms: i64) {
        match self.used.iter_mut().find(|(u, _)| *u == id) {
            Some(slot) => slot.1 = now_ms,
            None => self.used.push((id, now_ms)),
        }
    }

    /// A device went away.
    pub fn removed(&mut self, id: i32) {
        self.pads.retain(|p| p.id != id);
        self.playing.retain(|x| *x != id);
        self.used.retain(|(u, _)| *u != id);
    }

    /// Whether the device's events go to the host: it has a player.
    pub fn plays(&self, id: i32) -> bool {
        self.playing.contains(&id)
    }

    /// The gamepad-like devices connected, for the Player 1 choice, in the order they came.
    pub fn known(&self) -> &[Pad] {
        &self.pads
    }

    /// The device on player 1, None for none.
    pub fn first(&self, host: &dyn Players) -> Option<&Pad> {
        self.holder_of_first(host)
    }

    /// The device's place in the connected list, keeping it when it is put again.
    fn put(&mut self, p: &Pad) {
        match self.pads.iter_mut().find(|x| x.id == p.id) {
            Some(place) => *place = p.clone(),
            None => self.pads.push(p.clone()),
        }
    }

    fn pad(&self, id: i32) -> Option<&Pad> {
        self.pads.iter().find(|p| p.id == id)
    }

    /// Whether a device is a controller: an external one with gamepad buttons and a stick, at its present rank.
    fn controller(&self) -> bool {
        self.pads.iter().any(|p| rank(p, &self.chosen, self.tv) == Rank::Controller)
    }

    /// Takes a player away, and says whether it had one.
    fn stop_playing(&mut self, id: i32) -> bool {
        let had = self.playing.contains(&id);
        self.playing.retain(|x| *x != id);
        had
    }

    /// The first controller at a TV: the handheld's own controls, which played for want of one, let their player go to it, unless someone just pressed them.
    fn for_first_controller(&mut self, host: &mut dyn Players, now_ms: i64) {
        let ids: Vec<i32> = self.pads.iter().map(|p| p.id).collect();
        for id in ids {
            let Some(p) = self.pad(id) else { continue };
            let at = self.used.iter().find(|(u, _)| *u == id).map(|(_, t)| *t);
            if rank(p, &self.chosen, true) == Rank::BuiltIn && at.is_none_or(|t| now_ms - t >= USED_MS) && self.stop_playing(id) {
                host.release(id);
            }
        }
    }

    /// Takes a player, and player 1 when it is free or its device ranks worse.
    fn join(&mut self, host: &mut dyn Players, p: &Pad, by_input: bool) -> bool {
        if host.add(p) < 0 {
            return false;
        }
        if !self.playing.contains(&p.id) {
            self.playing.push(p.id);
        }
        self.take_first(host, p, by_input);
        true
    }

    /// Player 1 for p when it is free or its device ranks worse; joining by its input, also when player 1's device is no controller.
    fn take_first(&mut self, host: &mut dyn Players, p: &Pad, by_input: bool) {
        if host.player(p.id) == 0 {
            return;
        }
        let one = self.holder_of_first(host);
        let r1 = one.map_or(i32::MAX, |p| rank(p, &self.chosen, self.tv) as i32);
        let r = rank(p, &self.chosen, self.tv) as i32;
        if r1 > r || (by_input && r1 >= Rank::BuiltIn as i32 && r1 == r) {
            host.first(p);
        }
    }

    /// The device on player 1, in the order the players took them.
    fn holder_of_first(&self, host: &dyn Players) -> Option<&Pad> {
        for id in &self.playing {
            if host.player(*id) == 0 {
                return self.pad(*id);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A host that gives every device a player in turn and writes down every call.
    struct Fake {
        calls: Vec<String>,
        players: Vec<i32>, // the device on each player, -1 for none
    }

    impl Fake {
        fn new() -> Fake {
            Fake {
                calls: Vec::new(),
                players: vec![-1; 8],
            }
        }
        fn log(&mut self, s: &str) {
            self.calls.push(s.to_string());
        }
    }

    impl Players for Fake {
        fn add(&mut self, p: &Pad) -> i32 {
            match self.players.iter().position(|x| *x == -1) {
                None => {
                    self.log(&format!("add {} -1", p.id));
                    -1
                }
                Some(at) => {
                    self.players[at] = p.id;
                    self.log(&format!("add {} {}", p.id, at));
                    at as i32
                }
            }
        }
        fn first(&mut self, p: &Pad) -> i32 {
            self.log(&format!("first {}", p.id));
            if let Some(at) = self.players.iter().position(|x| *x == p.id) {
                self.players.swap(0, at);
            }
            0
        }
        fn player(&self, id: i32) -> i32 {
            self.players.iter().position(|x| *x == id).map_or(-1, |at| at as i32)
        }
        fn release(&mut self, id: i32) {
            self.log(&format!("release {}", id));
            if let Some(at) = self.players.iter().position(|x| *x == id) {
                self.players[at] = -1;
            }
        }
    }

    fn pad(id: i32, key: &str, external: bool, full: bool, vendor: i32) -> Pad {
        Pad {
            id,
            key: key.to_string(),
            name: String::new(),
            external,
            full,
            vendor,
        }
    }

    /// A controller: external, with buttons and a stick.
    fn controller(id: i32) -> Pad {
        pad(id, &format!("k{id}"), true, true, 0)
    }

    /// A device by AYN's vendor ID, which its mapping service re-sends under its own name.
    fn ayn(id: i32, name: &str) -> Pad {
        Pad {
            id,
            key: format!("k{id}"),
            name: name.to_string(),
            external: true,
            full: true,
            vendor: AYN,
        }
    }

    /// The handheld's own controls.
    fn own_pad(id: i32) -> Pad {
        pad(id, &format!("k{id}"), false, true, 0x1234)
    }

    #[test]
    fn own_is_a_built_in_gamepad_with_a_vendor() {
        assert!(own(&own_pad(1)));
        assert!(!own(&pad(1, "k", false, true, 0))); // no vendor ID
        assert!(!own(&pad(1, "k", false, false, 0x1234))); // no buttons or stick
        assert!(!own(&controller(1)));
        // AYN's own controls say they are external, and only their name tells them
        assert!(own(&ayn(1, "Odin Controller")));
        assert!(own(&ayn(1, " odin controller")));
        assert!(!own(&ayn(1, "Xbox Wireless Controller")));
    }

    #[test]
    fn wakes_is_past_half() {
        assert!(wakes(&[0.6]));
        assert!(wakes(&[-0.6, 0.0]));
        assert!(!wakes(&[0.5, -0.5]));
        assert!(!wakes(&[]));
    }

    #[test]
    fn the_ranks_are_in_the_order_of_the_java() {
        assert!(Rank::Chosen < Rank::Own);
        assert!(Rank::Own < Rank::Controller);
        assert!(Rank::Controller < Rank::External);
        assert!(Rank::External < Rank::BuiltIn);
        assert!(Rank::BuiltIn < Rank::Other);
    }

    #[test]
    fn start_gives_the_controllers_a_player_and_the_own_controls_none() {
        let mut h = Fake::new();
        let mut o = Order::new("", false);
        // The own controls rank best but take no player at the start: only from their first press
        o.start(&mut h, 0, vec![controller(2), own_pad(1), controller(3)]);
        assert_eq!(h.calls, vec!["add 2 0", "add 3 1"]);
        assert_eq!(o.known().iter().map(|p| p.id).collect::<Vec<i32>>(), vec![1, 2, 3]);
        assert_eq!(o.first(&h).map(|p| p.id), Some(2));
    }

    #[test]
    fn start_keeps_the_order_of_the_ids_within_a_rank() {
        let mut h = Fake::new();
        let mut o = Order::new("", false);
        o.start(&mut h, 0, vec![controller(9), controller(4)]);
        assert_eq!(h.calls, vec!["add 4 0", "add 9 1"]);
    }

    #[test]
    fn a_device_of_the_same_rank_does_not_take_player_one_from_its_connection() {
        let mut h = Fake::new();
        let mut o = Order::new("", false);
        o.start(&mut h, 0, vec![controller(1), controller(2)]);
        assert_eq!(h.calls, vec!["add 1 0", "add 2 1"]);
        assert_eq!(o.first(&h).map(|p| p.id), Some(1));
    }

    #[test]
    fn a_press_takes_player_one_from_a_device_of_the_same_rank() {
        let mut h = Fake::new();
        let mut o = Order::new("", false);
        // Two devices that rank last: neither gets a player at the start
        o.start(&mut h, 0, vec![pad(1, "k1", false, false, 0), pad(2, "k2", false, false, 0)]);
        assert_eq!(h.calls, Vec::<String>::new());
        o.active(&mut h, &pad(1, "k1", false, false, 0));
        assert_eq!(h.calls, vec!["add 1 0"]);
        // The one that woke by itself keeps player 1 until the one the player uses presses
        o.active(&mut h, &pad(2, "k2", false, false, 0));
        assert_eq!(h.calls, vec!["add 1 0", "add 2 1", "first 2"]);
        assert_eq!(o.first(&h).map(|p| p.id), Some(2));
    }

    #[test]
    fn a_device_that_is_put_again_keeps_its_place() {
        let mut h = Fake::new();
        let mut o = Order::new("", false);
        o.start(&mut h, 0, vec![own_pad(1), controller(2)]);
        o.connected(&mut h, 0, &pad(1, "k1", false, true, 0x9999));
        assert_eq!(o.known().iter().map(|p| p.id).collect::<Vec<i32>>(), vec![1, 2]);
        assert_eq!(o.known()[0].vendor, 0x9999); // its data is replaced
        assert_eq!(h.calls, vec!["add 2 0"]); // and it is not added again
    }

    #[test]
    fn a_device_that_is_already_playing_is_not_added_again() {
        let mut h = Fake::new();
        let mut o = Order::new("", false);
        o.start(&mut h, 0, vec![controller(1)]);
        assert!(o.connected(&mut h, 0, &controller(1)));
        assert_eq!(h.calls, vec!["add 1 0"]);
    }

    #[test]
    fn a_device_without_a_player_takes_one_from_its_input() {
        let mut h = Fake::new();
        let mut o = Order::new("", false);
        // A phone's own input device: not external and without a vendor ID, so it ranks last and gets no player at the start
        o.start(&mut h, 0, vec![pad(1, "k1", false, false, 0)]);
        assert_eq!(h.calls, Vec::<String>::new());
        assert!(!o.plays(1));
        assert!(o.active(&mut h, &pad(1, "k1", false, false, 0)));
        assert_eq!(h.calls, vec!["add 1 0"]);
    }

    #[test]
    fn a_better_rank_takes_player_one_from_a_worse_one() {
        let mut h = Fake::new();
        let mut o = Order::new("", false);
        o.start(&mut h, 0, vec![pad(1, "k1", false, false, 0)]);
        o.active(&mut h, &pad(1, "k1", false, false, 0));
        o.connected(&mut h, 0, &controller(2));
        assert_eq!(h.calls, vec!["add 1 0", "add 2 1", "first 2"]);
        assert_eq!(o.first(&h).map(|p| p.id), Some(2));
    }

    #[test]
    fn a_worse_rank_does_not_take_player_one() {
        let mut h = Fake::new();
        let mut o = Order::new("", false);
        o.start(&mut h, 0, vec![own_pad(1)]);
        o.active(&mut h, &own_pad(1));
        o.connected(&mut h, 0, &controller(2));
        assert_eq!(h.calls, vec!["add 1 0", "add 2 1"]);
        assert_eq!(o.first(&h).map(|p| p.id), Some(1));
    }

    #[test]
    fn a_device_that_cannot_get_a_player_is_left_out() {
        let mut h = Fake::new();
        let mut o = Order::new("", false);
        for id in 1..=8 {
            o.connected(&mut h, 0, &controller(id));
        }
        assert_eq!(h.calls.len(), 8); // every device takes a player, and none of them trades it
        o.connected(&mut h, 0, &controller(9));
        assert_eq!(h.calls.last().unwrap(), "add 9 -1"); // the ninth finds every player taken
        assert_eq!(h.calls.len(), 9);
        assert!(!o.plays(9));
    }

    #[test]
    fn the_chosen_device_becomes_player_one() {
        let mut h = Fake::new();
        let mut o = Order::new("", false);
        o.start(&mut h, 0, vec![controller(1), controller(2)]);
        o.choose(&mut h, "k2");
        assert_eq!(h.calls, vec!["add 1 0", "add 2 1", "first 2"]);
        // And a descriptor no device has changes nothing
        o.choose(&mut h, "none");
        assert_eq!(h.calls.len(), 3);
    }

    #[test]
    fn the_chosen_device_ranks_first_and_takes_a_player_when_it_connects() {
        let mut h = Fake::new();
        let mut o = Order::new("k2", false);
        o.start(&mut h, 0, vec![controller(1), controller(2)]);
        assert_eq!(h.calls, vec!["add 2 0", "add 1 1"]);
        assert_eq!(o.first(&h).map(|p| p.id), Some(2));
    }

    #[test]
    fn at_a_tv_the_own_controls_let_their_player_go_to_a_controller() {
        let mut h = Fake::new();
        let mut o = Order::new("", false);
        o.start(&mut h, 0, vec![own_pad(1)]);
        o.active(&mut h, &own_pad(1));
        assert_eq!(h.calls, vec!["add 1 0"]);
        o.tv(&mut h, true);
        // No controller is connected, so nothing moves
        assert_eq!(h.calls.len(), 1);
        o.connected(&mut h, 0, &controller(2));
        assert_eq!(h.calls, vec!["add 1 0", "release 1", "add 2 0"]);
        assert_eq!(o.first(&h).map(|p| p.id), Some(2));
    }

    #[test]
    fn at_a_tv_a_device_just_used_keeps_its_player() {
        let mut h = Fake::new();
        let mut o = Order::new("", false);
        o.start(&mut h, 0, vec![own_pad(1)]);
        o.active(&mut h, &own_pad(1));
        o.used(1, 1_000);
        o.tv(&mut h, true);
        o.connected(&mut h, 3_000, &controller(2));
        // The press was less than 30 s before, so the own controls are not let go
        assert_eq!(h.calls, vec!["add 1 0", "add 2 1", "first 2"]);
        // Half a minute later the first controller takes it from them
        let mut h = Fake::new();
        let mut o = Order::new("", false);
        o.start(&mut h, 0, vec![own_pad(1)]);
        o.active(&mut h, &own_pad(1));
        o.used(1, 1_000);
        o.tv(&mut h, true);
        o.connected(&mut h, 40_000, &controller(2));
        assert_eq!(h.calls, vec!["add 1 0", "release 1", "add 2 0"]);
    }

    #[test]
    fn back_into_the_hands_nothing_moves() {
        let mut h = Fake::new();
        let mut o = Order::new("", false);
        o.start(&mut h, 0, vec![own_pad(1), controller(2)]);
        o.tv(&mut h, true);
        let before = h.calls.len();
        o.tv(&mut h, false);
        assert_eq!(h.calls.len(), before);
        // Their next press makes the own controls player 1 again
        o.active(&mut h, &own_pad(1));
        assert_eq!(h.calls.last().unwrap(), "first 1");
    }

    #[test]
    fn removed_forgets_a_device() {
        let mut h = Fake::new();
        let mut o = Order::new("", false);
        o.start(&mut h, 0, vec![controller(1), controller(2)]);
        o.used(1, 5);
        o.removed(1);
        assert!(!o.plays(1));
        assert_eq!(o.known().iter().map(|p| p.id).collect::<Vec<i32>>(), vec![2]);
        // It can come back and take a player again
        o.connected(&mut h, 0, &controller(1));
        assert_eq!(h.calls.last().unwrap(), "add 1 2");
        assert!(o.plays(1));
    }

    #[test]
    fn known_is_in_the_order_the_devices_came() {
        let mut h = Fake::new();
        let mut o = Order::new("", false);
        o.start(&mut h, 0, vec![controller(3), controller(1)]);
        o.connected(&mut h, 0, &controller(2));
        assert_eq!(o.known().iter().map(|p| p.id).collect::<Vec<i32>>(), vec![1, 3, 2]);
    }

    #[test]
    fn first_is_none_without_a_player() {
        let mut h = Fake::new();
        let mut o = Order::new("", false);
        assert_eq!(o.first(&h), None);
        o.start(&mut h, 0, vec![pad(1, "k1", false, false, 0)]);
        assert_eq!(o.first(&h), None);
    }
}
