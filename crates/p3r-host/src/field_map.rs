//! What the second screen's map follows: the area the player is in, where they stand, and in the tower the floor's
//! rooms. Read from the game's own minimap, which `game_code` tells of; nothing here writes to the game. `guide`
//! brings the way to the game's memory.

use std::fmt::Write as _;

/// The minimap's pixels in a unit of the game's world.
const PIXELS: f32 = 0.065;

// in the minimap's object
const PLAYER_ANGLE: u64 = 0x104;
const PLAYER_AT: u64 = 0x664;
const VELVET_DOOR: u64 = 0x3950;
/// The sprite numbers of three marks the minimap keeps ready made: kinds 1, 3 and 4.
const READY: [(usize, u64); 3] = [(1, 0xb94), (3, 0xca4), (4, 0xa64)];
/// The area wanted, then the area its pictures were loaded for: three numbers each.
const AREAS: u64 = 0xee78;

/// In main: the tower's object. In it: whether the player is on one of its floors, and the floor.
const TOWER: u64 = 0x796_ff30;
const IN_TOWER: u64 = 0x288;
const FLOOR: u64 = 0x340;
const FLOOR_SIZE: usize = 0x110;
/// In main: the engine; from it the view, the world and the game instance, which has the flags of what a scan shows.
const ENGINE: u64 = 0x85f_7f68;
const VIEW: u64 = 0x780;
const VIEW_WORLD: u64 = 0x78;
const VIEW_GAME: u64 = 0x80;
const WORLD_GAME: u64 = 0x218;
const SCANNED: u64 = 0x4614;
/// The expansion's areas, whose tower has rooms of its own.
const EXPANSION: u32 = 400;
/// The tower's entrance: a floor is known there already while the game loads it.
const ENTRANCE: u32 = 201;

const ROOM: usize = 0x70;
const THING: usize = 0x40;
/// More than any floor has.
const MOST: usize = 256;
/// Looks at the game between two at the floor's rooms.
const FLOOR_EVERY: u32 = 6;

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn f32_at(b: &[u8], at: usize) -> f32 {
    f32::from_bits(u32_at(b, at))
}

/// Copies the game's memory; false when it is not there.
pub type Read = fn(u64, &mut [u8]) -> bool;

fn read<const N: usize>(copy: Read, at: u64) -> Option<[u8; N]> {
    let mut b = [0; N];
    copy(at, &mut b).then_some(b)
}

fn pointer(copy: Read, at: u64) -> Option<u64> {
    read(copy, at).map(u64::from_le_bytes).filter(|&p| p != 0)
}

/// The array (address, count) at `at` of a record, whole.
fn array(copy: Read, floor: &[u8], at: usize, each: usize) -> Vec<u8> {
    let (from, n) = (u64::from_le_bytes(floor[at..at + 8].try_into().unwrap()), u32_at(floor, at + 8) as usize);
    if from == 0 || n == 0 || n > MOST {
        return Vec::new();
    }
    let mut b = vec![0; n * each];
    if copy(from, &mut b) { b } else { Vec::new() }
}

/// A rotation's turn about the up axis, in degrees.
fn yaw(b: &[u8]) -> f32 {
    let [x, y, z, w] = [0, 4, 8, 12].map(|i| f32_at(b, i));
    (2.0 * (w * z + x * y)).atan2(1.0 - 2.0 * (y * y + z * z)).to_degrees()
}

/// A place in the world in the map's pixels; None for one that cannot be.
fn place(b: &[u8]) -> Option<[f32; 2]> {
    let at = [f32_at(b, 0), f32_at(b, 4)];
    at.iter().all(|v| v.is_finite() && v.abs() < 1e7).then(|| at.map(|v| v * PIXELS))
}

/// The floor's arrays as read.
#[derive(Default)]
struct Floor {
    record: Vec<u8>,
    rooms: Vec<u8>,
    /// Each room's walled-up ways: their turns.
    walls: Vec<Vec<f32>>,
    marks: Vec<u8>,
    chests: Vec<u8>,
    friends: Vec<u8>,
    stairs: Vec<u8>,
    /// The flags of what shows in rooms the player has not been in, and the sprites of the marks' five kinds.
    scanned: u32,
    kinds: [u32; 5],
}

impl Floor {
    fn read(copy: Read, at: u64, scanned: u32, kinds: [u32; 5]) -> Option<Floor> {
        let record = read::<FLOOR_SIZE>(copy, at)?.to_vec();
        let of = |at, each| array(copy, &record, at, each);
        let rooms = of(0x20, ROOM);
        let walls = rooms.chunks_exact(ROOM).map(|r| array(copy, r, 0x40, 0x30).chunks_exact(0x30).take(8).map(yaw).collect()).collect();
        Some(Floor { walls, rooms, marks: of(0x40, THING), chests: of(0x50, THING), friends: of(0xe0, THING), stairs: of(0x100, THING), scanned, kinds, record })
    }

    /// The player has been in this room. One that is not in the list does not hide what is in it, as in the game.
    fn seen(&self, room: u16) -> bool {
        self.rooms.chunks_exact(ROOM).nth(room.into()).is_none_or(|r| r[0] & 2 != 0)
    }

    /// The lines of a floor made of rooms; empty for one with a picture of its own.
    fn lines(&self, tower: char) -> String {
        let mut out = String::new();
        let r = &self.record;
        if r[0] > 1 || self.rooms.is_empty() {
            return out;
        }
        let _ = write!(out, "map_floor={tower},{}\nmap_rooms=", r[1]);
        for (room, walls) in self.rooms.chunks_exact(ROOM).zip(&self.walls).filter(|(b, _)| b[0] & 2 != 0) {
            let Some([x, y]) = place(&room[0x20..]) else { continue };
            let _ = write!(out, "{},{},{x:.1},{y:.1},{:.1}", room[4], room[5], yaw(&room[0x10..]));
            for w in walls {
                let _ = write!(out, ",{w:.1}");
            }
            out.push(';');
        }
        out.push_str("\nmap_marks=");
        let mut put = |b: &[u8], sprite: u32| {
            if let Some([x, y]) = place(&b[0x20..]) {
                let _ = write!(out, "{sprite},{x:.1},{y:.1};");
            }
        };
        // friends who went their own ways, wherever they are
        self.friends.chunks_exact(THING).for_each(|b| put(b, 3));
        // `flags`: those that show it from afar
        let mut mark = |b: &[u8], sprite: u32, flags: u32| {
            if self.scanned & flags != 0 || self.seen(u16::from_le_bytes([b[0], b[1]])) {
                put(b, sprite);
            }
        };
        // the sprites of the game's second icon sheet
        for b in self.marks.chunks_exact(THING) {
            if let Some(&sprite) = self.kinds.get(usize::from(b[2])) {
                mark(b, sprite, [0, 1, 1 << 1 | 1 << 13, 0, 0][usize::from(b[2])]);
            }
        }
        for b in self.chests.chunks_exact(THING) {
            let (sprite, flag) = match b[2] {
                0 | 2 | 3 => (13, 1 << 30),
                4..=9 => (27, 1 << 29),
                _ => (14, 0),
            };
            mark(b, if b[3] != 0 { 15 } else { sprite }, flag);
        }
        for (at, sprite) in [(0x60, 4), (0xa0, 2)] {
            if r[at + 2] != 0 {
                mark(&r[at..at + THING], sprite, 0);
            }
        }
        for b in self.stairs.chunks_exact(THING) {
            let scan = 1 << 28;
            match u16::from_le_bytes([b[2], b[3]]) {
                0 => mark(b, 144, scan), // 44 of the first sheet
                1 => mark(b, 24, scan),
                2 | 3 => mark(b, 23, scan),
                _ => {}
            }
        }
        out.push('\n');
        out
    }
}

/// The flags of what a scan of the floor shows; none when the way there is not as known.
fn scanned(copy: Read, main: u64) -> Option<u32> {
    let view = pointer(copy, pointer(copy, main + ENGINE)? + VIEW)?;
    let game = pointer(copy, pointer(copy, view + VIEW_WORLD)? + WORLD_GAME)?;
    // the view names the game instance itself too
    if pointer(copy, view + VIEW_GAME)? != game {
        return None;
    }
    read(copy, game + SCANNED).map(u32::from_le_bytes)
}

fn floor(copy: Read, main: u64, map: u64, area: u32) -> Option<String> {
    if area == ENTRANCE {
        return None;
    }
    let tower = pointer(copy, main + TOWER)?;
    if read::<1>(copy, tower + IN_TOWER)?[0] == 0 {
        return None;
    }
    let mut kinds = [7, 0, 17, 0, 0];
    for (kind, at) in READY {
        kinds[kind] = read(copy, map + at).map_or(0, u32::from_le_bytes);
    }
    Some(Floor::read(copy, tower + FLOOR, scanned(copy, main).unwrap_or(0), kinds)?.lines(if area >= EXPANSION { 'a' } else { 't' }))
}

pub struct FieldMap {
    /// The area, the player and the floor below are the game's.
    known: bool,
    looks: u32,
    area: [u32; 3],
    /// x, y and the way the player faces: degrees to the right from up.
    me: [f32; 3],
    velvet: bool,
    floor: String,
}

impl FieldMap {
    pub const fn new() -> FieldMap {
        FieldMap { known: false, looks: 0, area: [0; 3], me: [0.0; 3], velvet: false, floor: String::new() }
    }

    /// `map`: the minimap, when the game brought it up to date since the last look. `main`: the game's first address.
    pub fn poll(&mut self, copy: Read, main: u64, map: Option<u64>) {
        let Some(map) = map else { return };
        let (Some(areas), Some(at), Some(angle)) = (read::<24>(copy, map + AREAS), read::<12>(copy, map + PLAYER_AT), read::<4>(copy, map + PLAYER_ANGLE)) else { return };
        let (wanted, loaded) = ([0, 4, 8].map(|i| u32_at(&areas, i)), [12, 16, 20].map(|i| u32_at(&areas, i)));
        // while an area loads the minimap has the old pictures and no player
        if wanted != loaded || !(1..1000).contains(&wanted[0]) || at[..8] == [0; 8] {
            return;
        }
        let (Some([x, y]), turn) = (place(&at), f32_at(&angle, 0)) else { return };
        if !turn.is_finite() {
            return;
        }
        if self.area != wanted {
            crate::log!("[guide] map: area {} {} {}", wanted[0], wanted[1], wanted[2]);
            (self.area, self.looks) = (wanted, 0);
            self.floor.clear();
        }
        self.known = true;
        self.me = [x, y, turn];
        if self.looks.is_multiple_of(FLOOR_EVERY) {
            self.velvet = read::<1>(copy, map + VELVET_DOOR).is_some_and(|b| b[0] != 0);
            let floor = floor(copy, main, map, self.area[0]).unwrap_or_default();
            if floor.lines().next() != self.floor.lines().next() {
                crate::log!("[guide] map: {}", floor.lines().next().unwrap_or("no floor of rooms"));
            }
            self.floor = floor;
        }
        self.looks = self.looks.wrapping_add(1);
    }

    /// `map_at` (x, y, angle) before the lines that change only with the place, which are the last.
    pub fn write(&self, out: &mut String) {
        if !self.known {
            return;
        }
        let ([x, y, turn], [a, b, c]) = (self.me, self.area);
        let _ = writeln!(out, "map_at={x:.2},{y:.2},{turn:.1}");
        let _ = writeln!(out, "map_area={a}_{b}_{c:03}");
        if self.velvet {
            out.push_str("map_velvet=1\n");
        }
        out.push_str(&self.floor);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(b: &mut [u8], at: usize, v: &[f32]) {
        for (i, v) in v.iter().enumerate() {
            b[at + 4 * i..][..4].copy_from_slice(&v.to_le_bytes());
        }
    }

    fn room(seen: bool, kind: u8, variant: u8, quat: [f32; 4], at: [f32; 2]) -> Vec<u8> {
        let mut b = vec![0; ROOM];
        (b[0], b[4], b[5]) = (if seen { 3 } else { 1 }, kind, variant);
        put(&mut b, 0x10, &quat);
        put(&mut b, 0x20, &at);
        b
    }

    fn thing(room: u16, kind: u8, more: u8, at: [f32; 2]) -> Vec<u8> {
        let mut b = vec![0; THING];
        b[..2].copy_from_slice(&room.to_le_bytes());
        (b[2], b[3]) = (kind, more);
        put(&mut b, 0x20, &at);
        b
    }

    #[test]
    fn a_floor_shows_the_rooms_the_player_was_in() {
        let half = std::f32::consts::FRAC_1_SQRT_2;
        let mut record = vec![0; FLOOR_SIZE];
        record[1] = 2;
        record[0xa0..0xa0 + THING].copy_from_slice(&thing(0, 1, 0, [2000., 0.]));
        let mut f = Floor {
            record,
            rooms: [room(true, 6, 10, [0., 0., half, half], [1000., -2000.]), room(false, 2, 1, [0., 0., 0., 1.], [0., 0.])].concat(),
            chests: [thing(0, 0, 0, [0., 100.]), thing(0, 1, 1, [0., 200.]), thing(1, 0, 0, [0., 300.]), thing(0, 5, 0, [0., 400.])].concat(),
            friends: thing(1, 0, 0, [0., -100.]),
            stairs: thing(1, 0, 0, [100., 0.]),
            marks: [thing(0, 0, 0, [0., 500.]), thing(1, 1, 0, [0., 600.]), thing(0, 9, 0, [0., 700.])].concat(),
            walls: vec![vec![180.], vec![]],
            kinds: [7, 8, 17, 9, 10],
            ..Floor::default()
        };
        assert_eq!(f.lines('t'), "map_floor=t,2\nmap_rooms=6,10,65.0,-130.0,90.0,180.0;\nmap_marks=3,0.0,-6.5;7,0.0,32.5;13,0.0,6.5;15,0.0,13.0;27,0.0,26.0;2,130.0,0.0;\n");
        // after a scan: the stairs, a mark and a chest of the other room
        f.scanned = 1 << 28 | 1 << 30 | 1;
        let all = f.lines('t');
        assert!(all.contains(";8,0.0,39.0;") && all.contains(";13,0.0,19.5;") && all.ends_with(";144,6.5,0.0;\n"), "{all}");
        let own_picture = Floor { record: [vec![2], f.record[1..].to_vec()].concat(), ..f };
        assert_eq!(own_picture.lines('t'), "");
    }

    #[test]
    fn places_that_cannot_be_are_left_out() {
        let mut b = [0; 8];
        put(&mut b, 0, &[1000., -1000.]);
        assert_eq!(place(&b), Some([65., -65.]));
        for bad in [f32::NAN, f32::INFINITY, 1e9] {
            put(&mut b, 4, &[bad]);
            assert_eq!(place(&b), None);
        }
    }

    /// A game's memory of made-up objects, an address each.
    fn memory(at: u64, out: &mut [u8]) -> bool {
        const MAIN: u64 = 0x1000_0000;
        let words: &[(u64, u64)] = &[
            (MAIN + ENGINE, 0x100_0000),
            (0x100_0000 + VIEW, 0x200_0000),
            (0x200_0000 + VIEW_WORLD, 0x300_0000),
            (0x200_0000 + VIEW_GAME, 0x400_0000),
            (0x300_0000 + WORLD_GAME, 0x400_0000),
            (0x400_0000 + SCANNED, 0x1000_0001),
            (0x500_0000 + PLAYER_ANGLE, u64::from(90f32.to_bits())),
            (0x500_0000 + PLAYER_AT, u64::from(1000f32.to_bits()) | u64::from((-1000f32).to_bits()) << 32),
            (0x500_0000 + AREAS, 102 | 101 << 32),
            (0x500_0000 + AREAS + 8, 1 | 102 << 32),
            (0x500_0000 + AREAS + 16, 101 | 1 << 32),
        ];
        for (i, b) in out.iter_mut().enumerate() {
            let a = at + i as u64;
            *b = words.iter().find(|(w, _)| (*w..*w + 8).contains(&a)).map_or(0, |(w, v)| v.to_le_bytes()[(a - w) as usize]);
        }
        true
    }

    #[test]
    fn the_player_is_followed_while_the_minimap_lives() {
        assert_eq!(scanned(memory, 0x1000_0000), Some(0x1000_0001));
        assert_eq!(scanned(|_, _| false, 0), None);
        let (mut m, mut s) = (FieldMap::new(), String::new());
        m.poll(memory, 0x1000_0000, None);
        m.write(&mut s);
        assert!(s.is_empty());
        m.poll(memory, 0x1000_0000, Some(0x500_0000));
        m.write(&mut s);
        assert_eq!(s, "map_at=65.00,-65.00,90.0\nmap_area=102_101_001\n");
    }

    #[test]
    fn nothing_is_told_before_the_first_look() {
        let (mut m, mut s) = (FieldMap::new(), String::new());
        m.write(&mut s);
        assert!(s.is_empty());
        (m.known, m.area, m.me, m.velvet) = (true, [103, 101, 1], [1.0, -2.5, 90.0], true);
        m.write(&mut s);
        assert_eq!(s, "map_at=1.00,-2.50,90.0\nmap_area=103_101_001\nmap_velvet=1\n");
    }
}
