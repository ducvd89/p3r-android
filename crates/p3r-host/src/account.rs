//! The console's users (`nn::account`). The launcher names them: `DM_USERS=<uid>:<name>,...` (uid: 32 hex
//! digits, the Uid's two words; name: UTF-8, percent-encoded, at most 32 bytes) and `DM_USER=<uid>`, the
//! one the game starts with. Without `DM_USERS` there is one user named Player.

#[cfg(target_os = "android")]
mod guest;

/// `nn::account::Uid`.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Uid(pub [u64; 2]);
const _: () = assert!(size_of::<Uid>() == 16);

impl Uid {
    /// The user whose save is the game's save folder itself; players' saves are there.
    pub const DEFAULT: Uid = Uid([0x7862_6c00_0000_0001, 0x5357_4e41_5449_5645]);

    pub fn is_zero(self) -> bool {
        self.0 == [0, 0]
    }

    /// 32 hex digits, the first word first; `None` when they are not, or name the zero user.
    pub fn parse(s: &[u8]) -> Option<Uid> {
        let mut w = [0u64; 2];
        for i in 0..32 {
            w[i / 16] = w[i / 16] << 4 | u64::from(hex(*s.get(i)?)?);
        }
        Some(Uid(w)).filter(|u| !u.is_zero())
    }

    pub fn hex(self) -> String {
        format!("{:016x}{:016x}", self.0[0], self.0[1])
    }
}

fn hex(c: u8) -> Option<u8> {
    (c as char).to_digit(16).map(|d| d as u8)
}

/// The console's limit.
pub const USERS_MAX: usize = 8;
const NAME_MAX: usize = 32;

pub struct User {
    pub uid: Uid,
    /// UTF-8 as given, NUL-padded: what `GetNickname` copies out.
    pub name: [u8; NAME_MAX + 1],
}

impl User {
    pub fn name_bytes(&self) -> &[u8] {
        let n = self.name.iter().position(|&c| c == 0).unwrap_or(NAME_MAX);
        &self.name[..n]
    }
}

pub struct Users {
    pub list: Vec<User>,
    /// Index of the user the game starts with.
    pub start: usize,
}

impl Users {
    pub fn index(&self, uid: Uid) -> Option<usize> {
        self.list.iter().position(|u| u.uid == uid)
    }

    /// The users `DM_USERS` and `DM_USER` describe.
    pub fn parse(users: Option<&str>, start: Option<&str>) -> Users {
        let mut list: Vec<User> = Vec::new();
        let mut rest = users.unwrap_or("").as_bytes();
        while !rest.is_empty() && list.len() < USERS_MAX {
            let len = rest.iter().position(|&c| c == b',').unwrap_or(rest.len());
            let entry = &rest[..len];
            rest = rest.get(len + 1..).unwrap_or(&[]);
            match (len > 33 && entry[32] == b':').then(|| Uid::parse(entry)).flatten() {
                Some(uid) if list.iter().any(|u| u.uid == uid) => {
                    log!("[RED] account: DM_USERS names user {} twice: the second is left out", uid.hex());
                }
                Some(uid) => list.push(User { uid, name: decode_name(&entry[33..]) }),
                None => log!(
                    "[RED] account: DM_USERS entry \"{}\" is not <32 hex digits>:<name>: left out",
                    String::from_utf8_lossy(&entry[..len.min(60)])
                ),
            }
        }
        if list.is_empty() {
            let mut name = [0; NAME_MAX + 1];
            name[..6].copy_from_slice(b"Player");
            list.push(User { uid: Uid::DEFAULT, name });
        }
        for (k, u) in list.iter_mut().enumerate() {
            if u.name[0] == 0 {
                crate::cstr::put(&mut u.name, format!("Player {}", k + 1).as_bytes());
            }
        }
        let mut all = Users { list, start: 0 };
        if let Some((s, uid)) = start.and_then(|s| Some((s, Uid::parse(s.as_bytes())?))) {
            match all.index(uid) {
                Some(k) => all.start = k,
                None => log!("[RED] account: DM_USER {s} is none of the {} users: the first starts", all.list.len()),
            }
        }
        all
    }

    /// The user selector's choice without asking anyone: `Ok(Some)` when there is nothing to ask,
    /// `Ok(None)` when the picker decides, `Err` when the game excludes every user.
    pub fn choose(&self, offered: &[bool], skip: bool) -> Result<Option<usize>, ()> {
        let n = offered.iter().filter(|&&o| o).count();
        let last = offered.iter().rposition(|&o| o).ok_or(())?;
        Ok((self.list.len() == 1 || (n == 1 && skip)).then_some(last))
    }
}

/// Percent-decoded, so that a comma or a colon in a name cannot end the entry.
fn decode_name(s: &[u8]) -> [u8; NAME_MAX + 1] {
    let mut out = [0; NAME_MAX + 1];
    let (mut i, mut o) = (0, 0);
    while i < s.len() && o < NAME_MAX {
        let escaped = (s[i] == b'%' && i + 2 < s.len()).then(|| Some(hex(s[i + 1])? << 4 | hex(s[i + 2])?)).flatten();
        out[o] = escaped.unwrap_or(s[i]);
        i += if escaped.is_some() { 3 } else { 1 };
        o += 1;
    }
    out
}

/// The save folder of `uid` under the game's save folder `base`, and whether it is `base` itself (the
/// default user, or no user: the device's save).
pub fn save_dir(uid: Option<Uid>, base: &[u8]) -> (Vec<u8>, bool) {
    match uid {
        Some(u) if u != Uid::DEFAULT && !u.is_zero() => ([base, b"_user_", u.hex().as_bytes()].concat(), false),
        _ => (base.to_vec(), true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "0123456789abcdef0000000000000002";

    #[test]
    fn without_users_there_is_the_default_one() {
        let u = Users::parse(None, None);
        assert_eq!(u.list.len(), 1);
        assert_eq!(u.list[0].uid, Uid::DEFAULT);
        assert_eq!(u.list[0].name_bytes(), b"Player");
    }

    #[test]
    fn users_from_the_launcher() {
        // "<uid>:" alone is no entry, and neither is the zero user
        let list = format!("{A}:Aki%2C%3A,bad,{A}:again,{}:,{}:x,{}:x%4", "e".repeat(32), "0".repeat(32), "f".repeat(32));
        let u = Users::parse(Some(&list), Some(&"F".repeat(32)));
        assert_eq!(u.list.len(), 2);
        assert_eq!(u.list[0].uid, Uid([0x0123_4567_89ab_cdef, 2]));
        assert_eq!(u.list[0].name_bytes(), b"Aki,:");
        assert_eq!(u.list[1].name_bytes(), b"x%4");
        assert_eq!(u.start, 1);
    }

    #[test]
    fn names_are_cut_to_32_bytes() {
        let u = Users::parse(Some(&format!("{A}:{}", "n".repeat(40))), None);
        assert_eq!(u.list[0].name_bytes().len(), 32);
    }

    #[test]
    fn save_folders_are_where_they_were() {
        let base = b"/data/save";
        assert_eq!(save_dir(None, base), (base.to_vec(), true));
        assert_eq!(save_dir(Some(Uid::DEFAULT), base), (base.to_vec(), true));
        assert_eq!(save_dir(Some(Uid([0, 0])), base), (base.to_vec(), true));
        assert_eq!(save_dir(Uid::parse(A.as_bytes()), base), (format!("/data/save_user_{A}").into_bytes(), false));
        assert_eq!(Uid::DEFAULT.hex(), "78626c000000000153574e4154495645");
    }

    #[test]
    fn the_selector_asks_only_when_there_is_a_choice() {
        let two = Users::parse(Some(&format!("{A}:a,{}:b", "1".repeat(32))), None);
        assert_eq!(two.choose(&[true, true], true), Ok(None));
        assert_eq!(two.choose(&[false, true], true), Ok(Some(1)));
        assert_eq!(two.choose(&[false, true], false), Ok(None));
        assert_eq!(two.choose(&[false, false], true), Err(()));
    }
}
