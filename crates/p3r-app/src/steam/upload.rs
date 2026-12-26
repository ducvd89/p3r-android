//! From a save on the phone to one in the cloud: the cloud's saves in a folder, what of the save's DLC the PC does not know, the
//! conversion, and a copy of what is replaced.

use super::{Login, Net, Result, Save, cloud};
use crate::game;
use crate::saves::{fsx, pc};
use crate::wire;
use p3r_pack::overlay::sha1;
use std::fs;
use std::path::Path;

/// In the folder: the cloud's saves as `SaveData001.sav`, and what they are called there.
const SAVES: &str = "saves";
const INDEX: &str = "index";
/// In the backups' folder: which uploads kept DLC that the PC's saves did not know. They say nothing about the PC.
const KEPT: &str = "with-dlc.txt";
const MOST_BACKUPS: usize = 20;

fn hex(sha: &[u8]) -> String {
    sha.iter().map(|b| format!("{b:02x}")).collect()
}

fn read(p: &Path) -> Result<Vec<u8>> {
    fs::read(p).map_err(|e| format!("{} cannot be read ({e})", p.file_name().unwrap_or_default().to_string_lossy()))
}

/// Fills `dir` with the cloud's saves; how many there are.
pub fn fetch(net: &mut dyn Net, login: &Login, dir: &Path) -> Result<usize> {
    fsx::delete_tree(dir);
    let all = cloud::fetch(net, login)?;
    let saves = dir.join(SAVES);
    fsx::make_dirs(&saves)?;
    let mut index = Vec::new();
    for (s, data) in &all {
        fsx::write_whole(&saves.join(format!("{}.sav", pc::slot_name(s.slot))), ".tmp", data)?;
        index.push(wire::record(&[&s.slot.to_string(), &s.name, &hex(&s.sha), &s.time.to_string()]));
    }
    fsx::write_whole(&dir.join(INDEX), ".tmp", index.join("\n").as_bytes())?;
    Ok(all.len())
}

fn index(dir: &Path) -> Vec<Save> {
    let text = fs::read_to_string(dir.join(INDEX)).unwrap_or_default();
    let one = |l: &str| {
        let f = wire::fields(l);
        let sha: Vec<u8> = (0..40).step_by(2).map_while(|i| u8::from_str_radix(f.get(2)?.get(i..i + 2)?, 16).ok()).collect();
        Some(Save { slot: f.first()?.parse().ok()?, name: f.get(1)?.clone(), sha: sha.try_into().ok()?, time: f.get(3)?.parse().ok()? })
    };
    text.lines().filter_map(one).collect()
}

/// The newest save that the PC itself wrote: what it marks is what the PC has.
fn newest(dir: &Path, backups: &Path) -> Result<Vec<u8>> {
    let kept = fs::read_to_string(backups.join(KEPT)).unwrap_or_default();
    let mut all = index(dir);
    all.sort_by_key(|s| (kept.lines().any(|l| l == hex(&s.sha)), std::cmp::Reverse(s.time)));
    let usable = |s: &Save| read(&dir.join(SAVES).join(format!("{}.sav", pc::slot_name(s.slot)))).ok().filter(|d| pc::info(d).is_ok());
    all.iter().find_map(usable).ok_or(cloud::NO_SAVES.into())
}

/// The DLC in the save that the PC's newest save does not know.
#[derive(PartialEq, Debug)]
pub enum Dlc {
    Known,
    /// The sets' names, and how many of their personas the player carries.
    Unknown(Vec<&'static str>, usize),
    /// There is some, and it cannot be taken out.
    Fixed(String),
}

pub fn dlc(dir: &Path, save: &Path, backups: &Path) -> Result<Dlc> {
    let (data, like) = (read(save)?, newest(dir, backups)?);
    pc::export(&data, &like, 1, false)?;
    Ok(match pc::export(&data, &like, 1, true) {
        Ok((_, left)) if left == pc::Left::default() => Dlc::Known,
        Ok((_, left)) => Dlc::Unknown(left.sets.iter().filter_map(|i| game::DLC_SETS.get(*i).copied()).collect(), left.personas),
        Err(why) => Dlc::Fixed(why),
    })
}

/// Converts `save` and puts it into the cloud's `slot`. Returns the name of the replaced save's copy in `backups`, if there was one.
#[allow(clippy::too_many_arguments)]
pub fn run(net: &mut dyn Net, login: &Login, dir: &Path, save: &Path, slot: u32, leave_out: bool, backups: &Path, now: u64) -> Result<Option<String>> {
    if !(1..=pc::SLOTS).contains(&slot) {
        return Err("There is no such slot".into());
    }
    net.show("work", "Converting the save…");
    let (data, like) = (read(save)?, newest(dir, backups)?);
    let (out, _) = pc::export(&data, &like, slot, leave_out)?;
    // the PC gets it only when this app reads it back as the same save
    let (was, is) = (pc::info(&data)?, pc::info(&out)?);
    if (was.month, was.day, was.level, Some(slot)) != (is.month, is.day, is.level, is.slot) {
        return Err("The converted save is not the same as yours. Nothing was uploaded".into());
    }
    fsx::make_dirs(backups)?;
    let before = index(dir).into_iter().find(|s| s.slot == slot);
    let copy = match &before {
        Some(s) => {
            let name = format!("{now}-{}.sav", pc::slot_name(slot));
            fsx::write_whole(&backups.join(&name), ".tmp", &read(&dir.join(SAVES).join(format!("{}.sav", pc::slot_name(slot))))?)?;
            prune(backups);
            Some((name, s.sha))
        }
        None => None,
    };
    if !leave_out && !matches!(dlc(dir, save, backups)?, Dlc::Known) {
        let list = fs::read_to_string(backups.join(KEPT)).unwrap_or_default();
        fsx::write_whole(&backups.join(KEPT), ".tmp", format!("{list}{}\n", hex(&sha1(&out))).as_bytes())?;
    }
    cloud::upload(net, login, slot, &out, copy.as_ref().map(|(_, sha)| *sha), now)?;
    Ok(copy.map(|(name, _)| name))
}

fn prune(backups: &Path) {
    let mut all: Vec<String> = fsx::names(backups).unwrap_or_default().into_iter().filter(|n| n.ends_with(".sav")).collect();
    all.sort();
    for n in all.iter().rev().skip(MOST_BACKUPS) {
        let _ = fs::remove_file(backups.join(n));
    }
}
