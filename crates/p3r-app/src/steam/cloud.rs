//! Sign-in, and the game's saves in the player's Steam Cloud.

use super::link::{Link, OK, random};
use super::proto::{Fields, Msg};
use super::{Net, Result, qr};
use crate::game;
use crate::json;
use crate::saves::{pc, zip};
use p3r_pack::overlay::sha1;

const LOGIN: &str = "https://api.steampowered.com/IAuthenticationService/";
/// How the player sees this app in the list of signed-in devices.
const DEVICE: &str = "P3R-Android";
/// The code is given up after this long.
const PATIENCE_MS: u64 = 5 * 60_000;
/// EResult: Steam already has these bytes.
const SAME: u64 = 29;
const LARGEST: u64 = 8 << 20;
pub const SIGN_IN_AGAIN: &str = "Steam no longer accepts this sign-in. Sign in again";
pub const NO_SAVES: &str = "You have the game, but Steam has no save of it yet. Save once in the PC version, close it, and try again";

#[derive(Clone, PartialEq, Debug)]
pub struct Login {
    pub account: String,
    pub token: String,
}

/// A save in the cloud.
#[derive(Clone, PartialEq, Debug)]
pub struct Save {
    pub slot: u32,
    /// Its full name there.
    pub name: String,
    pub sha: [u8; 20],
    /// Unix seconds.
    pub time: u64,
}

fn form(v: &str) -> String {
    v.bytes().map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

fn ask(net: &mut dyn Net, what: &str, args: &[(&str, &str)]) -> Result<json::Value> {
    let body: Vec<String> = args.iter().map(|(k, v)| format!("{k}={}", form(v))).collect();
    let kind = [("Content-Type".to_string(), "application/x-www-form-urlencoded".to_string())];
    let answer = net.http("POST", &format!("{LOGIN}{what}/v1"), &kind, body.join("&").as_bytes())?;
    json::parse(&String::from_utf8_lossy(&answer)).map_err(|_| "Steam gave no usable answer".into())
}

/// Shows a QR code until the player has scanned it with Steam's app and agreed there.
pub fn sign_in(net: &mut dyn Net) -> Result<Login> {
    let device = format!("{{\"device_friendly_name\":\"{DEVICE}\",\"platform_type\":1,\"os_type\":-500}}");
    let begin = format!("{{\"device_friendly_name\":\"{DEVICE}\",\"platform_type\":1,\"device_details\":{device}}}");
    let v = ask(net, "BeginAuthSessionViaQR", &[("input_json", &begin)])?;
    let r = v.get("response").ok_or("Steam gave no code")?;
    let (mut client, request) = (r.text_or("client_id", "").to_string(), r.text_or("request_id", "").to_string());
    let show = |net: &mut dyn Net, link: &str| {
        // the code is shown as Steam's, so it is one
        let ok = link.starts_with("https://s.team/q/") && qr::encode(link).is_some();
        if ok {
            net.show("qr", &format!("{link}\n{}", qr::text(link)));
        }
        ok
    };
    if client.is_empty() || !show(net, r.text_or("challenge_url", "")) {
        return Err("Steam gave no code".into());
    }
    const STEP_MS: u64 = 4000;
    for _ in 0..PATIENCE_MS / STEP_MS {
        net.sleep(STEP_MS);
        if net.stopped() {
            return Err("Stopped".into());
        }
        // a weak connection may miss one
        let Ok(v) = ask(net, "PollAuthSessionStatus", &[("client_id", &client), ("request_id", &request)]) else { continue };
        let Some(r) = v.get("response") else { continue };
        let (token, account) = (r.text_or("refresh_token", ""), r.text_or("account_name", ""));
        if !token.is_empty() {
            return Ok(Login { account: account.into(), token: token.into() });
        }
        client = r.text_or("new_client_id", &client).to_string();
        show(net, r.text_or("new_challenge_url", ""));
    }
    Err("Nobody scanned the code in time".into())
}

fn signed_in<'a>(net: &'a mut dyn Net, login: &Login) -> Result<Link<'a>> {
    net.show("work", "Connecting to Steam…");
    let mut link = Link::open(net)?;
    match link.sign_in(&login.account, &login.token, DEVICE)? {
        OK => Ok(link),
        // InvalidPassword, Expired, Revoked, AccessDenied, InvalidSignature
        e @ (5 | 15 | 26 | 27 | 121) => Err(format!("{SIGN_IN_AGAIN} (result {e})")),
        20 | 84 | 87 => Err("Steam is busy. Try again in a few minutes".into()),
        e => Err(format!("Steam refused the sign-in (result {e})")),
    }
}

/// Whether the PC version is in the player's library, their own or their Steam family's.
fn has_game(link: &mut Link) -> Result<bool> {
    let app = u64::from(game::STEAM_APP);
    let ask = Msg::default().int(1, link.player()).int(3, 1).int(4, app).int(5, 1).int(6, 0).int(9, 1);
    let (e, r) = link.call("Player.GetOwnedGames#1", ask)?;
    if e != OK {
        return Err(format!("Steam did not say which games you have (result {e}). Try again later"));
    }
    Ok(r.all(2).filter_map(Fields::read).any(|g| g.number(1) == Some(app)))
}

fn list(link: &mut Link) -> Result<Vec<Save>> {
    let (e, r) = link.call("Cloud.GetAppFileChangelist#1", Msg::default().int(1, game::STEAM_APP.into()).int(2, 0))?;
    if e != OK {
        return Err(format!("Steam did not list the saves (result {e})"));
    }
    let ahead: Vec<String> = r.all(4).map(|p| String::from_utf8_lossy(p).into_owned()).collect();
    let mut out: Vec<Save> = r
        .all(2)
        .filter_map(Fields::read)
        // 1 and 2: only remembered, deleted
        .filter(|f| f.number(5).unwrap_or(0) == 0)
        .filter_map(|f| {
            let at = usize::try_from(f.number(7).unwrap_or(0)).ok()?;
            let name = format!("{}{}", ahead.get(at).map_or("", String::as_str), f.text(1));
            let slot = pc::slot_of(name.rsplit(['/', '\\', '%']).next()?.strip_suffix(".sav")?)?;
            Some(Save { slot, name, sha: f.bytes(2)?.try_into().ok()?, time: f.number(3).unwrap_or(0) })
        })
        .collect();
    out.sort_by_key(|s| s.slot);
    // two folders: two accounts played on the PC
    let folder = |s: &Save| s.name[..s.name.len() - "SaveData000.sav".len()].to_string();
    if out.windows(2).any(|w| folder(&w[0]) != folder(&w[1])) {
        return Err("The cloud has saves of more than one folder".into());
    }
    Ok(out)
}

/// Always over https, also where Steam leaves the choice.
fn address(r: &Fields, host: u32, path: u32) -> String {
    format!("https://{}{}", r.text(host), r.text(path))
}

fn headers<'a>(all: impl Iterator<Item = &'a [u8]>) -> Vec<(String, String)> {
    all.filter_map(Fields::read).map(|h| (h.text(1), h.text(2))).collect()
}

fn download(link: &mut Link, save: &Save) -> Result<Vec<u8>> {
    let (e, r) = link.call("Cloud.ClientFileDownload#1", Msg::default().int(1, game::STEAM_APP.into()).bytes(2, &save.name))?;
    if e != OK || r.number(11).unwrap_or(0) != 0 || r.number(3).unwrap_or(0) > LARGEST {
        return Err(format!("Steam did not send slot {} (result {e})", save.slot));
    }
    let url = address(&r, 7, 8);
    let got = link.http("GET", &url, &headers(r.all(10)), &[])?;
    let whole = |data: &[u8]| sha1(data) == save.sha;
    if whole(&got) {
        return Ok(got);
    }
    let mut from = zip::Reader::new(got.as_slice());
    let mut data = Vec::new();
    if from.next().is_ok_and(|n| n.is_some()) && from.data(&mut data).is_ok() && whole(&data) {
        return Ok(data);
    }
    Err(format!("Slot {} did not arrive whole", save.slot))
}

/// The game's saves in the cloud, with their bytes.
pub fn fetch(net: &mut dyn Net, login: &Login) -> Result<Vec<(Save, Vec<u8>)>> {
    let mut link = signed_in(net, login)?;
    link.show("Looking for the game in your Steam library…");
    if !has_game(&mut link)? {
        return Err(format!("{} is not in the Steam library of this account. This needs the PC version on Steam", game::NAME));
    }
    let all = list(&mut link)?;
    if all.is_empty() {
        return Err(NO_SAVES.into());
    }
    let mut out = Vec::new();
    for (i, save) in all.iter().enumerate() {
        if link.stopped() {
            return Err("Stopped".into());
        }
        link.show(&format!("Reading your PC saves, {} of {}…", i + 1, all.len()));
        out.push((save.clone(), download(&mut link, save)?));
        link.part(i + 1, all.len());
    }
    Ok(out)
}

/// The name of a slot's file, beside the others.
fn beside(any: &Save, slot: u32) -> String {
    format!("{}{}.sav", &any.name[..any.name.len() - "SaveData000.sav".len()], pc::slot_name(slot))
}

/// Puts `data` into `slot`. `before` is what the player saw there and agreed to replace: when it changed since, nothing is done.
pub fn upload(net: &mut dyn Net, login: &Login, slot: u32, data: &[u8], before: Option<[u8; 20]>, now: u64) -> Result<()> {
    if !(1..=pc::SLOTS).contains(&slot) {
        return Err("There is no such slot".into());
    }
    let mut link = signed_in(net, login)?;
    let all = list(&mut link)?;
    let there = |all: &[Save]| all.iter().find(|s| s.slot == slot).map(|s| s.sha);
    if there(&all) != before {
        return Err("The save in this slot changed on Steam in the meantime. Nothing was uploaded".into());
    }
    let name = beside(all.first().ok_or(NO_SAVES)?, slot);
    let (app, sha, size) = (u64::from(game::STEAM_APP), sha1(data), data.len() as u64);
    link.show("Uploading the save…");
    let me = u64::from_le_bytes(random::<8>()?) >> 1;
    let (e, batch) = link.call("Cloud.BeginAppUploadBatch#1", Msg::default().int(1, app).bytes(2, DEVICE).bytes(3, &name).int(5, me))?;
    let id = batch.number(1).filter(|_| e == OK).ok_or(format!("Steam takes no upload now (result {e})"))?;
    let sent = send(&mut link, &name, data, sha, size, now, id);
    let end = Msg::default().int(1, app).int(2, id).int(3, if sent.is_ok() { OK } else { 2 });
    let closed = link.call("Cloud.CompleteAppUploadBatchBlocking#1", end);
    sent?;
    closed?;
    // what Steam says now, not what was meant
    if there(&list(&mut link)?) != Some(sha) {
        return Err("Steam does not show the new save. Check the slot on your PC".into());
    }
    Ok(())
}

fn send(link: &mut Link, name: &str, data: &[u8], sha: [u8; 20], size: u64, now: u64, batch: u64) -> Result<()> {
    let app = u64::from(game::STEAM_APP);
    let begin = Msg::default().int(1, app).int(2, size).int(3, size).bytes(4, sha).int(5, now).bytes(6, name).int(7, u32::MAX.into()).int(10, 0).int(13, batch);
    let (e, r) = link.call("Cloud.ClientBeginFileUpload#1", begin)?;
    if e == SAME {
        return Ok(());
    }
    let parts: Vec<Fields> = r.all(2).filter_map(Fields::read).collect();
    if e != OK || parts.is_empty() || r.number(1).unwrap_or(0) != 0 {
        return Err(format!("Steam did not take the save (result {e})"));
    }
    let sent = parts.iter().try_for_each(|p| {
        let (at, n) = (p.number(6).unwrap_or(0) as usize, p.number(7).unwrap_or(0) as usize);
        let piece = match p.bytes(8) {
            Some(own) => own,
            None if n == 0 => data,
            None => at.checked_add(n).and_then(|end| data.get(at..end)).ok_or("Steam asked for more than the save has")?,
        };
        let method = if p.number(4) == Some(3) { "POST" } else { "PUT" };
        link.http(method, &address(p, 1, 2), &headers(p.all(5)), piece).map(drop)
    });
    let commit = Msg::default().int(1, sent.is_ok().into()).int(2, app).bytes(3, sha).bytes(4, name);
    let (e, r) = link.call("Cloud.ClientCommitFileUpload#1", commit)?;
    sent?;
    if e != OK || r.number(1) != Some(1) {
        return Err(format!("Steam did not keep the save (result {e})"));
    }
    Ok(())
}

/// Ends the sign-in at Steam, for good. An error: Steam did not confirm it.
pub fn sign_out(net: &mut dyn Net, login: &Login) -> Result<()> {
    let mut link = signed_in(net, login)?;
    let (e, _) = link.call("Authentication.RevokeToken#1", Msg::default().bytes(1, &login.token).int(2, 1))?;
    if e == OK { Ok(()) } else { Err(format!("Steam did not confirm the sign-out (result {e})")) }
}
