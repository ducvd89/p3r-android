//! The Steam client's connection: a web socket that carries protobuf messages with a small header.

use super::proto::{Fields, Msg};
use super::{Net, Result};
use crate::json;
use crate::saves::zip;
use std::collections::VecDeque;
use std::io::Read;

const PROTOBUF: u32 = 0x8000_0000;
const MULTI: u32 = 1;
const CALL: u32 = 151;
const ANSWER: u32 = 147;
const LOGOFF: u32 = 706;
const LOGON_ANSWER: u32 = 751;
const LOGON: u32 = 5514;
const HELLO: u32 = 9805;
const VERSION: u64 = 65580;
const SERVERS: &str = "https://api.steampowered.com/ISteamDirectory/GetCMListForConnect/v1?cellid=0&cmtype=websockets&realm=steamglobal&maxcount=20";
/// EResult.
pub const OK: u64 = 1;
/// A player of the public Steam, whose number is not known yet.
const SOMEBODY: u64 = 1 << 56 | 1 << 52 | 1 << 32;
/// No message of these calls comes near it.
const LARGEST: usize = 16 << 20;

pub fn random<const N: usize>() -> Result<[u8; N]> {
    let mut b = [0; N];
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).map_err(|e| format!("no random numbers: {e}"))?;
    Ok(b)
}

fn base64(data: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    data.chunks(3)
        .flat_map(|c| {
            let n = (0..3).fold(0, |n, i| n << 8 | usize::from(c.get(i).copied().unwrap_or(0)));
            (0..4).map(move |i| if i <= c.len() { ABC[n >> (18 - 6 * i) & 63] as char } else { '=' })
        })
        .collect()
}

/// The servers to try, the ones on the usual port first: some networks let nothing else through.
fn servers(list: &str) -> Vec<(String, u16)> {
    let Ok(v) = json::parse(list) else { return Vec::new() };
    let found = v.get("response").and_then(|r| r.list("serverlist")).unwrap_or_default().iter();
    let mut out: Vec<(String, u16)> = found
        .filter_map(|s| s.text_or("endpoint", "").rsplit_once(':'))
        // the sign-in goes there
        .filter(|(host, _)| host.ends_with(".steamserver.net") && host.bytes().all(|c| c.is_ascii_alphanumeric() || b".-".contains(&c)))
        .filter_map(|(host, port)| Some((host.to_string(), port.parse().ok()?)))
        .collect();
    out.sort_by_key(|(_, port)| *port != 443);
    out
}

pub struct Link<'a> {
    net: &'a mut dyn Net,
    buf: Vec<u8>,
    waiting: VecDeque<(u32, Fields, Vec<u8>)>,
    steam_id: u64,
    session: u64,
    jobs: u64,
}

impl Drop for Link<'_> {
    fn drop(&mut self) {
        let _ = self.send(LOGOFF, &[], Msg::default());
        self.net.close();
    }
}

impl<'a> Link<'a> {
    pub fn open(net: &'a mut dyn Net) -> Result<Link<'a>> {
        let list = net.http("GET", SERVERS, &[], &[])?;
        let mut why = "Steam named no server".to_string();
        let mut opened = None;
        for (host, port) in servers(&String::from_utf8_lossy(&list)).into_iter().take(3) {
            match net.open(&host, port) {
                Ok(()) => {
                    opened = Some((host, port));
                    break;
                }
                Err(e) => why = e,
            }
        }
        let (host, port) = opened.ok_or(why)?;
        let mut link = Link { net, buf: Vec::new(), waiting: VecDeque::new(), steam_id: 0, session: 0, jobs: 0 };
        let key = base64(&random::<16>()?);
        link.net.write(
            format!("GET /cmsocket/ HTTP/1.1\r\nHost: {host}:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n").as_bytes(),
        )?;
        let end = loop {
            if let Some(at) = link.buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break at;
            }
            if link.buf.len() > 16 << 10 {
                return Err("Steam's server gave no usable answer".into());
            }
            link.more()?;
        };
        if !link.buf.starts_with(b"HTTP/1.1 101") {
            return Err("Steam's server refused the connection".into());
        }
        link.buf.drain(..end + 4);
        link.send(HELLO, &Msg::default().int(1, VERSION).done(), Msg::default())?;
        Ok(link)
    }

    fn more(&mut self) -> Result<()> {
        let b = self.net.read()?;
        if b.is_empty() {
            return Err("Steam closed the connection".into());
        }
        self.buf.extend(b);
        Ok(())
    }

    fn take(&mut self, n: usize) -> Result<Vec<u8>> {
        while self.buf.len() < n {
            self.more()?;
        }
        let rest = self.buf.split_off(n);
        Ok(std::mem::replace(&mut self.buf, rest))
    }

    fn frame(&mut self, kind: u8, data: &[u8]) -> Result<()> {
        let mask = random::<4>()?;
        let mut out = vec![0x80 | kind];
        match data.len() {
            n @ 0..126 => out.push(0x80 | n as u8),
            n @ 126..65536 => {
                out.push(0x80 | 126);
                out.extend((n as u16).to_be_bytes());
            }
            n => {
                out.push(0x80 | 127);
                out.extend((n as u64).to_be_bytes());
            }
        }
        out.extend(mask);
        out.extend(data.iter().enumerate().map(|(i, b)| b ^ mask[i & 3]));
        self.net.write(&out)
    }

    fn packet(&mut self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        loop {
            let head = self.take(2)?;
            let n = match head[1] & 127 {
                126 => u64::from(u16::from_be_bytes(self.take(2)?.try_into().unwrap_or_default())),
                127 => u64::from_be_bytes(self.take(8)?.try_into().unwrap_or_default()),
                n => n.into(),
            };
            let n = usize::try_from(n).ok().filter(|n| n + out.len() <= LARGEST).ok_or("Steam sent something too large")?;
            let data = self.take(n)?;
            match head[0] & 15 {
                0..=2 => out.extend(data),
                8 => return Err("Steam closed the connection".into()),
                9 => {
                    self.frame(10, &data)?;
                    continue;
                }
                _ => continue,
            }
            if head[0] & 0x80 != 0 {
                return Ok(out);
            }
        }
    }

    fn send(&mut self, kind: u32, body: &[u8], more: Msg) -> Result<()> {
        let mut head = Msg::default().fixed(1, self.steam_id).int(2, self.session).done();
        head.extend(more.done());
        let mut out = (kind | PROTOBUF).to_le_bytes().to_vec();
        out.extend((head.len() as u32).to_le_bytes());
        out.extend(head);
        out.extend(body);
        self.frame(2, &out)
    }

    /// Puts what a packet holds into `waiting`. Messages of the old kind, without protobuf, are none of ours.
    fn sort(&mut self, packet: &[u8]) -> Option<()> {
        let word = |b: &[u8], at: usize| Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?));
        let kind = word(packet, 0)?;
        if kind & PROTOBUF == 0 {
            return Some(());
        }
        let body = 8usize.checked_add(word(packet, 4)? as usize)?;
        let (head, body) = (Fields::read(packet.get(8..body)?)?, packet.get(body..)?);
        if kind & !PROTOBUF != MULTI {
            self.waiting.push_back((kind & !PROTOBUF, head, body.to_vec()));
            return Some(());
        }
        let multi = Fields::read(body)?;
        let size = multi.number(1).unwrap_or(0) as usize;
        let inner = multi.bytes(2)?;
        let all = if size > 0 { zip::gunzip(inner, size).ok()? } else { inner.to_vec() };
        let mut rest = all.as_slice();
        while !rest.is_empty() {
            let (one, next) = rest.get(4..)?.split_at_checked(word(rest, 0)? as usize)?;
            // one inside another does not happen, and must not lead on and on
            if word(one, 0)? != MULTI | PROTOBUF {
                self.sort(one)?;
            }
            rest = next;
        }
        Some(())
    }

    fn next(&mut self) -> Result<(u32, Fields, Vec<u8>)> {
        loop {
            if let Some(m) = self.waiting.pop_front() {
                return Ok(m);
            }
            if self.net.stopped() {
                return Err("Stopped".into());
            }
            let packet = self.packet()?;
            self.sort(&packet).ok_or("Steam sent something this app does not understand")?;
        }
    }

    /// Signs in with the token of the QR code. The result is Steam's.
    pub fn sign_in(&mut self, account: &str, token: &str, device: &str) -> Result<u64> {
        self.steam_id = SOMEBODY;
        const ANDROID: u64 = -500i32 as u32 as u64;
        // 8: remember. Without it Steam ends the token once the connection logs off, and a kept sign-in is refused the next time.
        // A player who does not stay signed in is signed out by `sign_out`.
        let body = Msg::default().int(1, VERSION).bytes(6, "english").int(7, ANDROID).int(8, 1).bytes(50, account).bytes(96, device).int(102, 1).bytes(108, token);
        self.send(LOGON, &body.done(), Msg::default())?;
        loop {
            let (kind, head, body) = self.next()?;
            if kind == LOGON_ANSWER {
                self.steam_id = head.number(1).unwrap_or(self.steam_id);
                self.session = head.number(2).unwrap_or(0);
                return Ok(Fields::read(&body).and_then(|b| b.number(1)).unwrap_or(2));
            }
        }
    }

    /// Calls one of Steam's services: its result and answer.
    pub fn call(&mut self, name: &str, body: Msg) -> Result<(u64, Fields)> {
        self.jobs += 1;
        let job = self.jobs;
        self.send(CALL, &body.done(), Msg::default().fixed(10, job).bytes(12, name))?;
        loop {
            let (kind, head, body) = self.next()?;
            if kind == ANSWER && head.number(11) == Some(job) {
                return Ok((head.number(13).unwrap_or(2), Fields::read(&body).unwrap_or_default()));
            }
        }
    }

    /// A request beside the connection, to where Steam keeps the files.
    pub fn http(&mut self, method: &str, url: &str, headers: &[(String, String)], body: &[u8]) -> Result<Vec<u8>> {
        self.net.http(method, url, headers, body)
    }

    /// The number of the player who signed in.
    pub fn player(&self) -> u64 {
        self.steam_id
    }

    pub fn show(&mut self, text: &str) {
        self.net.show("work", text);
    }

    /// For a bar: how many of how many.
    pub fn part(&mut self, done: usize, all: usize) {
        self.net.show("part", &format!("{done} {all}"));
    }

    pub fn stopped(&mut self) -> bool {
        self.net.stopped()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_of_64() {
        for (a, b) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64(a.as_bytes()), b);
        }
    }

    #[test]
    fn only_steams_servers() {
        let e = |h: &str| format!("{{\"endpoint\":\"{h}\"}}");
        let list = [e("cm1.steamserver.net:27018"), e("evil.example:443"), e("a/b.steamserver.net:443"), e("cm2.steamserver.net:443"), e("x")].join(",");
        let found = servers(&format!("{{\"response\":{{\"serverlist\":[{list}]}}}}"));
        assert_eq!(found, [("cm2.steamserver.net".to_string(), 443), ("cm1.steamserver.net".to_string(), 27018)]);
        assert!(servers("<html>").is_empty());
    }
}
