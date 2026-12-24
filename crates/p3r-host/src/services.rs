//! Service sessions the SDK reaches by itself, without the calls the host takes over (`nn::sf::hipc`).
//! The host hands out sessions of its own and answers every request on them: success, the output data
//! zeroed, no objects or handles.
//!
//! A request in the message buffer: the HIPC header {u16 type, descriptor counts; u32 data words, special
//! header flag}, the special header and descriptors, then the data words. Their CMIF part starts 16-byte
//! aligned: in a domain session the domain header {u8 type, u8 objects, u16 size, u32 object, u32 x 2}
//! first, then {"SFCI", version, command, token}. The answer is {u32 objects, u32 x 3} and {"SFCO",
//! version, result, token}.

#[cfg(target_os = "android")]
mod guest;

/// Session handles are `BASE` + slot: outside the kernel handle table.
const BASE: u32 = 0xd0000;
const SESSIONS: usize = 64;

#[derive(Clone, Copy)]
pub struct Session {
    pub name: &'static str,
    pub domain: bool,
    /// A set of the object / command pairs already logged.
    seen: u64,
    /// The next object ID of a domain (1 is the session's own).
    next_object: u32,
}

impl Session {
    /// Whether this is the first request for this object and command (a 64-entry set, for the log).
    pub fn first(&mut self, object: u32, cmd: u32) -> bool {
        let key = (object & 0xff) << 16 | (cmd & 0xffff);
        let bit = 1u64 << (key.wrapping_mul(2_654_435_761) >> 26);
        let first = self.seen & bit == 0;
        self.seen |= bit;
        first
    }
    pub fn new_object(&mut self) -> u32 {
        self.next_object += 1;
        self.next_object - 1
    }
}

pub struct Sessions([Option<Session>; SESSIONS]);

impl Sessions {
    pub const fn new() -> Sessions {
        Sessions([None; SESSIONS])
    }
    /// The handle of a new session in the first free slot; `None` when all are taken.
    pub fn open(&mut self, name: &'static str, domain: bool) -> Option<u32> {
        let i = self.0.iter().position(Option::is_none)?;
        self.0[i] = Some(Session { name, domain, seen: 0, next_object: 2 });
        Some(BASE + i as u32)
    }
    pub fn slot(handle: u32) -> Option<usize> {
        Some(handle.checked_sub(BASE)? as usize).filter(|&i| i < SESSIONS)
    }
    pub fn get(&mut self, handle: u32) -> Option<&mut Session> {
        self.0.get_mut(Self::slot(handle)?)?.as_mut()
    }
    /// A second session to the same service.
    pub fn duplicate(&mut self, handle: u32) -> Option<Option<u32>> {
        let s = *self.get(handle)?;
        Some(self.open(s.name, s.domain))
    }
    pub fn close(&mut self, handle: u32) -> bool {
        Self::slot(handle).is_some_and(|i| self.0[i].take().is_some())
    }
}

/// The services answered this way, matched on the first 8 bytes as `sm` names them.
pub fn served(name: &[u8]) -> Option<&'static str> {
    const NAMES: [&str; 7] = ["olsc:u", "caps:su", "caps:u", "caps:a", "caps:c", "caps:sc", "caps:ss"];
    NAMES.into_iter().find(|n| n.as_bytes() == &name[..name.len().min(8)])
}

/// Kernel ResultInvalidHandle.
pub const RES_BAD_HANDLE: u32 = 0xe401;
/// The answer to HIPC Close: the closed-session result.
pub const RES_SESSION_CLOSED: u32 = 0xf601;

pub enum Reply {
    /// The result of the send itself; the message stays as it is.
    Refused(u32, &'static str),
    /// The send succeeds and these bytes replace the start of the message buffer.
    Answered { message: Vec<u8>, command: Option<(u32, u32)> },
}

/// The answer to the request in `m` (the start of a message buffer of `size` bytes, at least 0x40).
pub fn answer(m: &[u8], size: u64, domain_session: bool) -> Reply {
    let word = |at: usize| m.get(at..at + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let (h0, h1) = (word(0), word(4));
    let kind = h0 & 0xffff;
    let statics = (h0 >> 16 & 15) as usize;
    let buffers = ((h0 >> 20 & 15) + (h0 >> 24 & 15) + (h0 >> 28 & 15)) as usize;
    let data_words = (h1 & 0x3ff) as usize;
    let mut at = 8;
    if h1 >> 31 != 0 {
        // Special header: process ID, copied and moved handles
        let special = word(at);
        at += 4 + if special & 1 != 0 { 8 } else { 0 };
        at += 4 * ((special >> 1 & 15) + (special >> 5 & 15)) as usize;
    }
    let data = at + 8 * statics + 12 * buffers;
    let cmif = (data + 15) & !15;
    let domain = domain_session && (kind == 4 || kind == 6);
    let header = cmif + if domain { 16 } else { 0 };
    if header as u64 + 16 > size || (data + 4 * data_words) as u64 > size {
        return Reply::Refused(RES_BAD_HANDLE, "the request does not fit its buffer");
    }
    if kind == 2 {
        return Reply::Refused(RES_SESSION_CLOSED, "");
    }
    if kind != 4 && kind != 6 {
        return Reply::Refused(RES_BAD_HANDLE, "HIPC message type not served");
    }
    let (domain_kind, object) = if domain { (word(cmif) & 0xff, word(cmif + 4)) } else { (1, 0) };
    if domain_kind == 2 {
        // A domain object closed: nothing to answer
        return Reply::Answered { message: vec![0; 16], command: None };
    }
    if word(header) != u32::from_le_bytes(*b"SFCI") {
        return Reply::Refused(RES_BAD_HANDLE, "request without SFCI");
    }
    let (version, cmd) = (word(header + 4), word(header + 8));
    // No descriptors and no handles, so the data words start at +8; everything after the headers up to
    // the buffer's end reads as zero
    let end = size.min(0x1000) as usize;
    let mut out = vec![0; end];
    let mut put = |at: usize, v: u32| out[at..at + 4].copy_from_slice(&v.to_le_bytes());
    put(4, ((end - 8) / 4).min(0x3ff) as u32);
    let sfco = if domain { 0x20 } else { 0x10 };
    put(sfco, u32::from_le_bytes(*b"SFCO"));
    put(sfco + 4, version);
    Reply::Answered { message: out, command: Some((object, cmd)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_live_until_closed_and_slots_are_reused() {
        let mut s = Sessions::new();
        let a = s.open("olsc:u", false).unwrap();
        let b = s.duplicate(a).unwrap().unwrap();
        assert_eq!((a, b), (0xd0000, 0xd0001));
        s.get(a).unwrap().domain = true;
        let c = s.duplicate(a).unwrap().unwrap();
        assert!(s.get(c).unwrap().domain && !s.get(b).unwrap().domain);
        assert_eq!([s.get(a).unwrap().new_object(), s.get(a).unwrap().new_object()], [2, 3]);
        assert!(s.close(a));
        assert!(!s.close(a) && s.get(a).is_none() && s.duplicate(a).is_none());
        assert_eq!(s.open("caps:u", false), Some(a));
        assert_eq!(s.get(a).unwrap().new_object(), 2);
        assert!(!s.close(5) && !s.close(BASE + 64) && s.get(BASE - 1).is_none());
        while s.open("x", false).is_some() {}
        assert_eq!(s.duplicate(a), Some(None));
    }

    #[test]
    fn names_match_on_eight_bytes() {
        assert_eq!(served(b"caps:su"), Some("caps:su"));
        assert_eq!(served(b"olsc:u"), Some("olsc:u"));
        assert_eq!(served(b"olsc:s"), None);
        assert_eq!(served(b"bt"), None);
    }

    fn message(words: &[u32]) -> Vec<u8> {
        let mut m: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        m.resize(0x100, 0xee);
        m
    }
    fn words(b: &[u8]) -> Vec<u32> {
        b.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
    }
    const SFCI: u32 = u32::from_le_bytes(*b"SFCI");
    const SFCO: u32 = u32::from_le_bytes(*b"SFCO");

    #[test]
    fn a_request_is_answered_with_success_and_zeroes() {
        let Reply::Answered { message: out, command } = answer(&message(&[4, 8, 0, 0, SFCI, 1, 7, 0]), 0x100, false) else { panic!() };
        assert_eq!(command, Some((0, 7)));
        let w = words(&out);
        assert_eq!(w[..8], [0, (0x100 - 8) / 4, 0, 0, SFCO, 1, 0, 0]);
        assert!(w[8..].iter().all(|&v| v == 0) && out.len() == 0x100);
    }

    #[test]
    fn domain_requests_and_closes() {
        let m = message(&[4, 12, 0, 0, 1, 1, 0, 0, SFCI, 0, 3, 0]);
        let Reply::Answered { message: out, command } = answer(&m, 0x100, true) else { panic!() };
        assert_eq!(command, Some((1, 3)));
        assert_eq!(words(&out)[8..11], [SFCO, 0, 0]);
        let Reply::Answered { message: out, command: None } = answer(&message(&[4, 8, 0, 0, 2, 5]), 0x100, true) else { panic!() };
        assert_eq!(out, [0; 16]);
        assert!(matches!(answer(&message(&[2, 0]), 0x100, false), Reply::Refused(RES_SESSION_CLOSED, _)));
        assert!(matches!(answer(&message(&[5, 8]), 0x100, false), Reply::Refused(RES_BAD_HANDLE, _)));
        assert!(matches!(answer(&message(&[4, 0x3ff]), 0x100, false), Reply::Refused(RES_BAD_HANDLE, _)));
    }
}
