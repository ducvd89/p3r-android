//! Against a stand-in for Steam that speaks the server's side of the connection.

use super::proto::{Fields, Msg};
use super::cloud::{fetch, upload};
use super::upload::Dlc;
use super::*;
use crate::saves::pc;
use crate::saves::tests::pc::{pc_save, real_words};
use p3r_pack::overlay::sha1;
use std::collections::{BTreeMap, VecDeque};

const FOLDER: &str = "SEGA/P3R/Steam/1/";

#[derive(Default)]
struct Steam {
    files: BTreeMap<String, Vec<u8>>,
    from_app: Vec<u8>,
    to_app: VecDeque<Vec<u8>>,
    greeted: bool,
    /// Results that differ from OK, by the call's name.
    refuse: BTreeMap<&'static str, u64>,
    upload: Option<(String, Vec<u8>)>,
    calls: Vec<String>,
    shown: Vec<String>,
    polls: u32,
    broken_storage: bool,
    without_game: bool,
    /// Steam ends a token that logs off without having asked to be remembered.
    remembers: bool,
    ended: bool,
}

fn frame(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x82, 127];
    out.extend((data.len() as u64).to_be_bytes());
    out.extend(data);
    out
}

fn message(kind: u32, head: Msg, body: Msg) -> Vec<u8> {
    let (head, body) = (head.done(), body.done());
    [&(kind | 1 << 31).to_le_bytes()[..], &(head.len() as u32).to_le_bytes(), &head, &body].concat()
}

/// A gzip block of stored bytes.
fn gzip(data: &[u8]) -> Vec<u8> {
    let n = data.len() as u16;
    let sum = data.iter().fold(!0u32, |c, b| (0..8).fold(c ^ u32::from(*b), |c, _| c >> 1 ^ (c & 1) * 0xedb8_8320));
    [&[0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3, 1][..], &n.to_le_bytes(), &(!n).to_le_bytes(), data, &(!sum).to_le_bytes(), &u32::from(n).to_le_bytes()].concat()
}

impl Steam {
    fn with(slots: &[u32]) -> Steam {
        let files = slots.iter().map(|s| (format!("SaveData{s:03}.sav"), vec![*s as u8; 300])).collect();
        Steam { files, ..Steam::default() }
    }

    fn call(&mut self, name: &str, r: &Fields) -> Msg {
        let short = |full: String| full.trim_start_matches("%Win%").trim_start_matches(FOLDER).to_string();
        match name {
            "Cloud.GetAppFileChangelist#1" => {
                assert_eq!(r.number(1), Some(2_161_700));
                let mut m = Msg::default().bytes(4, "%Other%").bytes(4, format!("%Win%{FOLDER}"));
                for (name, data) in &self.files {
                    m = m.bytes(2, Msg::default().bytes(1, name).bytes(2, sha1(data)).int(3, 7).int(4, 300).int(7, 1).done());
                }
                m.bytes(2, Msg::default().bytes(1, "SaveData009.sav").bytes(2, [0; 20]).int(5, 2).int(7, 1).done())
                    .bytes(2, Msg::default().bytes(1, "Settings.ini").bytes(2, [0; 20]).int(7, 0).done())
            }
            "Player.GetOwnedGames#1" => {
                assert_eq!((r.number(1), r.number(4), r.number(9)), (Some(42), Some(2_161_700), Some(1)), "asks for this player and this game, the family's too");
                let games: &[u64] = if self.without_game { &[] } else { &[2_161_700] };
                games.iter().fold(Msg::default().int(1, games.len() as u64), |m, g| m.bytes(2, Msg::default().int(1, *g).done()))
            }
            "Cloud.ClientFileDownload#1" => {
                Msg::default().int(2, 9).int(3, 300).bytes(7, "store.example").bytes(8, format!("/get/{}", short(r.text(2)))).int(9, 1).bytes(10, Msg::default().bytes(1, "X-Key").bytes(2, "k").done())
            }
            "Cloud.BeginAppUploadBatch#1" => {
                assert!(r.text(3).starts_with("%Win%SEGA/"));
                Msg::default().int(1, 77)
            }
            "Cloud.ClientBeginFileUpload#1" => {
                assert_eq!((r.number(13), r.number(2), r.number(3)), (Some(77), r.number(3), r.number(2)));
                self.upload = Some((short(r.text(6)), Vec::new()));
                let n = r.number(2).unwrap();
                let part = |at: u64, n: u64| Msg::default().bytes(1, "store.example").bytes(2, "/put").int(3, 0).int(4, 4).int(6, at).int(7, n).done();
                Msg::default().bytes(2, part(0, 100)).bytes(2, part(100, n - 100))
            }
            "Cloud.ClientCommitFileUpload#1" => {
                let (name, data) = self.upload.take().unwrap();
                let good = r.number(1) == Some(1) && r.bytes(3) == Some(&sha1(&data)) && short(r.text(4)) == name;
                if good {
                    self.files.insert(name, data);
                }
                Msg::default().int(1, good.into())
            }
            _ => Msg::default(),
        }
    }

    fn take(&mut self, packet: &[u8]) {
        let word = |at: usize| u32::from_le_bytes(packet[at..at + 4].try_into().unwrap());
        let end = 8 + word(4) as usize;
        let (head, body) = (Fields::read(&packet[8..end]).unwrap(), Fields::read(&packet[end..]).unwrap());
        match word(0) & !(1 << 31) {
            9805 => self.greeted = true,
            5514 => {
                assert!(self.greeted && body.text(50) == "someone" && head.number(1) == Some(0x0110_0001_0000_0000));
                let e = if body.text(108) == "token" && !self.ended { 1 } else { 5 };
                self.remembers = body.number(8) == Some(1);
                let answer = message(751, Msg::default().fixed(1, 42).int(2, 6), Msg::default().int(1, e));
                // packed together with something nobody asked for
                let both: Vec<u8> = [message(5, Msg::default(), Msg::default()), answer].iter().flat_map(|m| [&(m.len() as u32).to_le_bytes()[..], m].concat()).collect();
                let multi = message(1, Msg::default(), Msg::default().int(1, both.len() as u64).bytes(2, gzip(&both)));
                self.to_app.push_back([&[0x89, 1, b'p'][..], &frame(&multi)].concat());
            }
            151 => {
                assert_eq!((head.number(1), head.number(2)), (Some(42), Some(6)), "speaks as the player signed in");
                let name = head.text(12);
                self.calls.push(name.clone());
                let e = self.refuse.iter().find(|(n, _)| name.contains(*n)).map_or(1, |(_, e)| *e);
                let body = if e == 1 { self.call(&name, &body) } else { Msg::default() };
                if name.contains("Complete") {
                    self.calls.push(format!("closed {e}"));
                }
                let answer = message(147, Msg::default().fixed(11, head.number(10).unwrap()).int(13, e), body);
                self.to_app.push_back(frame(&answer));
            }
            706 => {
                self.calls.push("off".into());
                self.ended |= !self.remembers;
            }
            kind => panic!("{kind}"),
        }
    }
}

impl Net for Steam {
    fn http(&mut self, method: &str, url: &str, headers: &[(String, String)], body: &[u8]) -> Result<Vec<u8>> {
        if url.contains("GetCMList") {
            return Ok(br#"{"response":{"serverlist":[{"endpoint":"cm.steamserver.net:443"}]}}"#.to_vec());
        }
        if url.contains("BeginAuthSessionViaQR") {
            return Ok(br#"{"response":{"client_id":"1","request_id":"a+/=","challenge_url":"https://s.team/q/1/2"}}"#.to_vec());
        }
        if url.contains("PollAuthSessionStatus") {
            self.polls += 1;
            return match (self.polls, body) {
                (1, b"client_id=1&request_id=a%2B%2F%3D") => Ok(br#"{"response":{"new_client_id":"5","new_challenge_url":"https://s.team/q/1/3"}}"#.to_vec()),
                (2, _) => Err("offline".into()),
                (3, b"client_id=5&request_id=a%2B%2F%3D") => Ok(br#"{"response":{"refresh_token":"token","account_name":"someone"}}"#.to_vec()),
                b => panic!("{b:?}"),
            };
        }
        if let Some(name) = url.strip_prefix("https://store.example/get/") {
            assert!(method == "GET" && headers == [("X-Key".to_string(), "k".to_string())]);
            let mut zip = crate::saves::zip::Writer::new(Vec::new());
            zip.entry("z", &mut self.files[name].as_slice()).unwrap();
            return Ok(zip.finish().unwrap());
        }
        assert_eq!((method, url), ("PUT", "https://store.example/put"));
        if self.broken_storage {
            return Err("The server answered 500".into());
        }
        self.upload.as_mut().unwrap().1.extend(body);
        Ok(Vec::new())
    }

    fn open(&mut self, host: &str, port: u16) -> Result<()> {
        assert_eq!((host, port), ("cm.steamserver.net", 443));
        (self.greeted, self.from_app) = (false, Vec::new());
        self.to_app.clear();
        Ok(())
    }

    fn write(&mut self, data: &[u8]) -> Result<()> {
        if data.starts_with(b"GET /cmsocket/ ") {
            self.to_app.push_back(b"HTTP/1.1 101 Switching\r\nA: b\r\n\r\n".to_vec());
            return Ok(());
        }
        self.from_app.extend(data);
        let b = std::mem::take(&mut self.from_app);
        let (at, n) = match b[1] & 127 {
            126 => (4, usize::from(u16::from_be_bytes([b[2], b[3]]))),
            n => (2, n.into()),
        };
        assert!(b[1] & 0x80 != 0 && b.len() == at + 4 + n, "one masked frame");
        let data: Vec<u8> = b[at + 4..].iter().enumerate().map(|(i, c)| c ^ b[at + (i & 3)]).collect();
        match b[0] & 15 {
            2 => self.take(&data),
            10 => assert_eq!(data, b"p"),
            k => panic!("{k}"),
        }
        Ok(())
    }

    /// In small pieces, as a slow network does.
    fn read(&mut self) -> Result<Vec<u8>> {
        let mut b = self.to_app.pop_front().expect("the app waits for nothing");
        if b.len() > 50 {
            self.to_app.push_front(b.split_off(50));
        }
        Ok(b)
    }

    fn close(&mut self) {}

    fn show(&mut self, what: &str, text: &str) {
        self.shown.push(format!("{what} {}", text.lines().next().unwrap_or("")));
    }

    fn sleep(&mut self, _: u64) {}

    fn stopped(&mut self) -> bool {
        false
    }
}

fn login() -> Login {
    Login { account: "someone".into(), token: "token".into() }
}

#[test]
fn a_scanned_code_signs_in() {
    let mut s = Steam::default();
    assert_eq!(sign_in(&mut s).unwrap(), login());
    assert_eq!(s.shown, ["qr https://s.team/q/1/2", "qr https://s.team/q/1/3"]);
}

#[test]
fn saves_come_from_the_cloud() {
    let mut s = Steam::with(&[1, 3]);
    let got = fetch(&mut s, &login()).unwrap();
    assert_eq!(got.iter().map(|(s, d)| (s.slot, s.name.as_str(), s.time, d.clone())).collect::<Vec<_>>(), [
        (1, "%Win%SEGA/P3R/Steam/1/SaveData001.sav", 7, vec![1; 300]),
        (3, "%Win%SEGA/P3R/Steam/1/SaveData003.sav", 7, vec![3; 300]),
    ]);
    assert_eq!(s.calls.last().unwrap(), "off");
    let old = Login { token: "old".into(), ..login() };
    assert!(fetch(&mut s, &old).unwrap_err().contains("Sign in again (result 5)"));
}

#[test]
fn an_account_without_the_game_is_told() {
    let mut s = Steam { without_game: true, ..Steam::with(&[1]) };
    let why = fetch(&mut s, &login()).unwrap_err();
    assert!(why.starts_with("Persona 3 Reload is not in the Steam library"), "{why}");
    assert!(!s.calls.iter().any(|c| c.contains("Cloud")), "and nothing else is asked");
    // the game without a save, and a Steam that does not answer, are something else
    assert!(fetch(&mut Steam::default(), &login()).unwrap_err().contains("You have the game, but"));
    s.refuse = BTreeMap::from([("GetOwnedGames", 2)]);
    assert!(fetch(&mut s, &login()).unwrap_err().contains("Try again later"));
}

#[test]
fn a_save_goes_to_the_cloud() {
    let new: Vec<u8> = (0..=255).cycle().take(1000).collect();
    let mut s = Steam::with(&[1, 3]);
    upload(&mut s, &login(), 3, &new, Some(sha1(&[3; 300])), 9).unwrap();
    upload(&mut s, &login(), 12, &new, None, 9).unwrap();
    assert_eq!(s.files.keys().collect::<Vec<_>>(), ["SaveData001.sav", "SaveData003.sav", "SaveData012.sav"]);
    assert!(s.files["SaveData003.sav"] == new && s.files["SaveData012.sav"] == new && s.files["SaveData001.sav"] == [1; 300]);
}

#[test]
fn nothing_is_replaced_unseen_or_half() {
    let mut s = Steam::with(&[1, 3]);
    let kept = s.files.clone();
    let (new, seen) = ([9; 400], Some(sha1(&[3; 300])));
    for before in [None, Some([0; 20])] {
        assert!(upload(&mut s, &login(), 3, &new, before, 9).unwrap_err().contains("changed on Steam"));
    }
    assert!(!s.calls.iter().any(|c| c.contains("Upload")));
    assert!(upload(&mut Steam::with(&[]), &login(), 3, &new, None, 9).unwrap_err().contains("no save"));
    assert!(upload(&mut s, &login(), 16, &new, None, 9).is_err());
    s.broken_storage = true;
    assert!(upload(&mut s, &login(), 3, &new, seen, 9).unwrap_err().contains("500"));
    assert!(s.calls.iter().any(|c| c == "closed 1") && s.files == kept);
    s.broken_storage = false;
    for (call, says) in [("BeginAppUploadBatch", "no upload now"), ("BeginFileUpload", "did not take"), ("CommitFile", "did not keep")] {
        s.refuse = BTreeMap::from([(call, 8)]);
        let why = upload(&mut s, &login(), 3, &new, seen, 9).unwrap_err();
        assert!(why.contains(says), "{why}");
        assert_eq!(s.files, kept);
    }
    // Steam has the bytes already, but not in this slot
    s.refuse = BTreeMap::from([("BeginFileUpload", 29)]);
    assert!(upload(&mut s, &login(), 3, &new, seen, 9).unwrap_err().contains("does not show"));
    upload(&mut s, &login(), 3, &[3; 300], seen, 9).unwrap();
}

#[test]
fn a_kept_sign_in_is_good_the_next_time() {
    let mut s = Steam::with(&[1]);
    for _ in 0..3 {
        fetch(&mut s, &login()).unwrap();
        assert_eq!(s.calls.last().unwrap(), "off");
    }
}

#[test]
fn signing_out_is_confirmed_by_steam() {
    let mut s = Steam::default();
    sign_out(&mut s, &login()).unwrap();
    s.refuse = BTreeMap::from([("RevokeToken", 2)]);
    assert!(sign_out(&mut s, &login()).unwrap_err().contains("did not confirm"));
}

/// The way of the app: fetch, look at the DLC, convert, upload.
#[test]
fn a_save_of_the_phone_becomes_the_pcs() {
    let dir = std::env::temp_dir().join(format!("p3r-steam-{}", std::process::id()));
    crate::saves::fsx::delete_tree(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (cloud, backups, save) = (dir.join("cloud"), dir.join("backups"), dir.join("SaveData005"));
    // with or without the mark of the set at place 4
    let words = |dlc: bool| -> Vec<(u32, u32)> { real_words(77).into_iter().map(|(i, w)| (i, if dlc && w == 0x1F00 { 0x1F08 } else { w })).collect() };
    let plain = pc_save("SaveData003", 9, &words(false));
    std::fs::write(&save, pc::convert(&pc_save("SaveData005", 21, &words(true)), 5, 1234).unwrap()).unwrap();

    let mut s = Steam::default();
    s.files.insert("SaveData003.sav".into(), plain.clone());
    assert_eq!(upload::fetch(&mut s, &login(), &cloud), Ok(1));
    assert_eq!(pc::list(&cloud.join("saves")).len(), 1);
    assert_eq!(upload::dlc(&cloud, &save, &backups), Ok(Dlc::Unknown(vec!["P5R Persona Set 2"], 0)));

    // kept: the marks go along, and the save is no witness of what the PC has
    let copy = upload::run(&mut s, &login(), &cloud, &save, 3, false, &backups, 50).unwrap().unwrap();
    assert!(std::fs::read(backups.join(copy)).unwrap() == plain);
    assert!(s.files["SaveData003.sav"] == pc_save("SaveData003", 21, &words(true)));
    s.files.insert("SaveData001.sav".into(), pc_save("SaveData001", 9, &words(false)));
    upload::fetch(&mut s, &login(), &cloud).unwrap();
    assert!(matches!(upload::dlc(&cloud, &save, &backups), Ok(Dlc::Unknown(..))));

    // left out, into an empty slot
    assert_eq!(upload::run(&mut s, &login(), &cloud, &save, 7, true, &backups, 51), Ok(None));
    assert!(s.files["SaveData007.sav"] == pc_save("SaveData007", 21, &words(false)));
    // what the player saw is no longer there
    assert!(upload::run(&mut s, &login(), &cloud, &save, 7, true, &backups, 52).unwrap_err().contains("changed on Steam"));
    crate::saves::fsx::delete_tree(&dir);
}

/// Over curl and openssl, for the test below.
struct Real(Option<std::process::Child>, Vec<String>);

impl Net for Real {
    fn http(&mut self, method: &str, url: &str, headers: &[(String, String)], body: &[u8]) -> Result<Vec<u8>> {
        let mut c = std::process::Command::new("curl");
        c.args(["-sSf", "-m", "20", "-A", "P3R-Android", "-X", method, url]);
        for (k, v) in headers {
            c.args(["-H", &format!("{k}: {v}")]);
        }
        if !body.is_empty() {
            c.args(["--data-binary", std::str::from_utf8(body).unwrap()]);
        }
        let out = c.output().unwrap();
        out.status.success().then_some(out.stdout).ok_or(String::from_utf8_lossy(&out.stderr).into_owned())
    }

    fn open(&mut self, host: &str, port: u16) -> Result<()> {
        use std::process::Stdio;
        let to = format!("{host}:{port}");
        let mut c = std::process::Command::new("openssl");
        c.args(["s_client", "-quiet", "-verify_return_error", "-servername", host, "-connect", &to]);
        self.0 = Some(c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|e| e.to_string())?);
        Ok(())
    }

    fn write(&mut self, data: &[u8]) -> Result<()> {
        use std::io::Write;
        let to = self.0.as_mut().unwrap().stdin.as_mut().unwrap();
        to.write_all(data).and_then(|()| to.flush()).map_err(|e| e.to_string())
    }

    fn read(&mut self) -> Result<Vec<u8>> {
        use std::io::Read;
        let mut b = vec![0; 4096];
        let n = self.0.as_mut().unwrap().stdout.as_mut().unwrap().read(&mut b).map_err(|e| e.to_string())?;
        b.truncate(n);
        Ok(b)
    }

    fn close(&mut self) {
        if let Some(mut c) = self.0.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    fn show(&mut self, what: &str, text: &str) {
        self.1.push(format!("{what} {}", text.lines().next().unwrap_or("")));
    }

    fn sleep(&mut self, ms: u64) {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }

    /// After one question whether the code was scanned.
    fn stopped(&mut self) -> bool {
        self.1.push("asked".into());
        self.1.iter().filter(|s| *s == "asked").count() > 2
    }
}

/// The real Steam, with nobody's account: it gives a code, and answers a sign-in of nobody with a refusal.
#[test]
#[ignore = "needs the network"]
fn the_real_steam_answers() {
    let mut r = Real(None, Vec::new());
    assert_eq!(sign_in(&mut r).unwrap_err(), "Stopped");
    assert!(r.1[0].starts_with("qr https://s.team/q/"), "{:?}", r.1);
    let nobody = Login { account: String::new(), token: String::new() };
    let why = fetch(&mut Real(None, Vec::new()), &nobody).unwrap_err();
    println!("nobody: {why}");
    assert!(why.contains("result") || why.starts_with(SIGN_IN_AGAIN), "{why}");
}
