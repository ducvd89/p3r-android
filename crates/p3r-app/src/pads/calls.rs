//! What Java asks about controllers, over the record text.

use super::map::{face, has_face, with_face};
use super::players::{Order, Pad, Players};
use super::store::{self, Model};
use super::{setup::Setup, trim};
use crate::game;
use crate::settings::store::{LAUNCHER, Stored};
use crate::wire;

const FILE: &str = "controllers";

fn ids(text: &str) -> Option<(i32, i32)> {
    let (v, p) = text.split_once(':')?;
    let hex = |s: &str| (s.len() == 4).then(|| i32::from_str_radix(s, 16).ok()).flatten();
    Some((hex(v)?, hex(p)?))
}

/// The vendor and product a setup of this name was saved under: the one that came direct last, else the first.
fn saved_ids(s: &Stored, name: &str) -> Option<(i32, i32)> {
    let name = trim(name);
    let of = |key: &str| {
        let rest = key.strip_prefix("setup:")?;
        ids(rest.get(..9)?).filter(|_| rest.get(9..).and_then(|r| r.strip_prefix(':')) == Some(name))
    };
    let by = s.str(FILE, &format!("by:setup:sent:{name}")).and_then(|b| ids(b.get(..9)?));
    by.or_else(|| s.keys(FILE).find_map(|k| of(k)))
}

/// `map dead-left dead-right range-left range-right rumble`: a controller's saved setup, the menu's button
/// layout over its face buttons.
pub fn setup(stored: &str, name: &str, descriptor: &str) -> String {
    let s = Stored::parse(stored);
    let (vendor, product) = ids(descriptor).or_else(|| saved_ids(&s, name)).unwrap_or((0, 0));
    let get = |key: &str| s.str(FILE, key).map(String::from);
    let saved = store::read(&get, &Model { vendor, product, name }).or_else(|| get(&format!("setup:sent:{}", trim(name))));
    let setup = saved.map(|v| Setup::decode(&v)).unwrap_or_default();
    let mut map = setup.map.clone();
    // the layout chosen in the menu is the game's; a controller's own face buttons must not undo it
    let chosen = s.str(LAUNCHER, &format!("pad_map@{}", game::TITLE_ID)).and_then(face);
    if let Some(chosen) = chosen
        && has_face(&map)
    {
        map = with_face(&map, chosen);
    }
    let n = |v: f32| v.to_string();
    wire::record(&[
        &map,
        &n(setup.dead_left),
        &n(setup.dead_right),
        &n(setup.range_left),
        &n(setup.range_right),
        &setup.rumble.to_string(),
    ])
}

/// Notes what the order hands to the host.
#[derive(Default)]
struct Taken(Vec<i32>);

impl Players for Taken {
    fn add(&mut self, p: &Pad) -> i32 {
        self.0.push(p.id);
        self.0.len() as i32 - 1
    }

    fn first(&mut self, p: &Pad) -> i32 {
        self.0.retain(|&id| id != p.id);
        self.0.insert(0, p.id);
        0
    }

    fn player(&self, id: i32) -> i32 {
        self.0.iter().position(|&x| x == id).map_or(-1, |i| i as i32)
    }

    fn release(&mut self, id: i32) {
        self.0.retain(|&x| x != id);
    }
}

/// Pads as `id key name external full vendor [on-tv]`: returned in the order to add them, each with
/// `joins` (0: it waits for a button) after its six fields.
pub fn order(stored: &str, pads: &[String]) -> Vec<String> {
    let s = Stored::parse(stored);
    let mut tv = false;
    let list: Vec<(Pad, Vec<String>)> = pads
        .iter()
        .filter_map(|line| {
            let f = wire::fields(line);
            let [id, key, name, external, full, vendor, rest @ ..] = f.as_slice() else {
                return None;
            };
            tv |= rest.first().is_some_and(|v| v == "1");
            let pad = Pad {
                id: id.parse().ok()?,
                key: key.clone(),
                name: name.clone(),
                external: external == "1",
                full: full == "1",
                vendor: vendor.parse().ok()?,
            };
            Some((pad, f[..6].to_vec()))
        })
        .collect();
    let mut taken = Taken::default();
    Order::new(s.str(LAUNCHER, "pad_first").unwrap_or(""), tv).start(&mut taken, 0, list.iter().map(|p| p.0.clone()).collect());
    let joined = taken.0.iter().filter_map(|&id| list.iter().find(|p| p.0.id == id)).map(|p| (p, "1"));
    let waiting = list.iter().filter(|p| !taken.0.contains(&p.0.id)).map(|p| (p, "0"));
    joined
        .chain(waiting)
        .map(|(p, joins)| wire::record(&p.1.iter().map(String::as_str).chain([joins]).collect::<Vec<_>>()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(file: &str, key: &str, value: &str) -> String {
        wire::record(&[file, key, "s", value])
    }

    #[test]
    fn a_setup_is_found_by_ids_or_by_name() {
        let stored = line(FILE, "setup:054c:0ce6:Pad", "v1;3;1;0.20;0.30;1.20;1.00;1;1;BUTTON_L1=ZL");
        let want = "BUTTON_L1=ZL\t0.2\t0.3\t1.2\t1\t1";
        assert_eq!(setup(&stored, "Pad", "054c:0ce6"), want);
        assert_eq!(setup(&stored, "Pad", "0123456789abcdef"), want);
        assert_eq!(setup(&stored, "Other", ""), "\t-1\t-1\t1\t1\t2");
    }

    #[test]
    fn the_menus_layout_wins_over_a_controllers_face_buttons() {
        let own = line(FILE, "setup:054c:0ce6:Pad", "v1;0;1;-1;-1;1;1;2;1;BUTTON_A=B,BUTTON_B=A,BUTTON_X=Y,BUTTON_Y=X");
        let game = line(LAUNCHER, &format!("pad_map@{}", game::TITLE_ID), "BUTTON_A=A,BUTTON_B=B,BUTTON_X=X,BUTTON_Y=Y");
        assert!(setup(&format!("{own}\n{game}"), "Pad", "").starts_with("BUTTON_A=A,BUTTON_B=B"));
        assert!(setup(&own, "Pad", "").starts_with("BUTTON_A=B,BUTTON_B=A"));
    }

    #[test]
    fn a_controller_goes_before_the_devices_own_buttons() {
        let pads = ["1\ta\tbuiltin\t0\t1\t8224".to_string(), "2\tb\tWireless\t1\t1\t1356".to_string(), "bad".to_string()];
        let out = order("", &pads);
        assert_eq!(out.len(), 2);
        assert!(out.iter().all(|l| wire::fields(l).len() == 7));
        assert!(out[0].ends_with("\t1"));
        // the chosen one first
        let chosen = order(&line(LAUNCHER, "pad_first", "a"), &pads);
        assert!(chosen[0].starts_with("1\ta"), "{chosen:?}");
    }
}
