//! The console's users as far as saves need them: each has a save of their own, the first one's is the
//! save folder itself. The app no longer edits the list; one made by an older version is still honoured.

use super::USER_SUFFIX;
use std::path::{Path, PathBuf};

/// The host's fixed first user.
pub const FIRST: &str = "78626c000000000153574e4154495645";
const MAX: usize = 8;
const NEW_NAME: &str = "Player";

pub struct User {
    pub uid: String,
    pub name: String,
}

pub fn is_uid(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

/// The stored list (lines `uid TAB name`), the fixed user always first.
pub fn parse(stored: &str) -> Vec<User> {
    let mut out: Vec<User> = Vec::new();
    for line in stored.split('\n') {
        let Some((uid, name)) = line.split_once('\t') else { continue };
        if is_uid(uid) && out.len() < MAX && !out.iter().any(|u| u.uid == uid) {
            out.push(User {
                uid: uid.into(),
                name: name.into(),
            });
        }
    }
    if out.first().is_none_or(|u| u.uid != FIRST) {
        let first = match out.iter().position(|u| u.uid == FIRST) {
            Some(i) => out.remove(i),
            None => User {
                uid: FIRST.into(),
                name: NEW_NAME.into(),
            },
        };
        out.insert(0, first);
        out.truncate(MAX);
    }
    out
}

/// What the start adds to the host's environment, from the stored list and the stored default user.
/// Nothing for one user named Player: that is the host's own default.
pub fn env(stored: &str, default: Option<&str>) -> Vec<(String, String)> {
    let users = parse(stored);
    if users.len() == 1 && users[0].name == NEW_NAME {
        return Vec::new();
    }
    let default = default.filter(|d| users.iter().any(|u| u.uid == *d)).unwrap_or(FIRST);
    let list: Vec<String> = users.iter().map(|u| format!("{}:{}", u.uid, percent(&u.name))).collect();
    vec![("DM_USERS".into(), list.join(",")), ("DM_USER".into(), default.into())]
}

/// The bytes `DM_USERS` cannot carry.
fn percent(name: &str) -> String {
    let mut out = String::new();
    for b in name.bytes() {
        if b < 0x20 || b >= 0x7f || b == b',' || b == b'%' {
            out.push_str(&format!("%{b:02X}"));
        } else {
            out.push(b as char);
        }
    }
    out
}

/// The user a save folder belongs to: `<save>_user_<uid>` is that user's, any other folder the first's.
pub fn user_of(save: &Path) -> String {
    let name = save.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    match name.rsplit_once(USER_SUFFIX) {
        Some((base, uid)) if !base.is_empty() && is_uid(uid) => uid.into(),
        _ => FIRST.into(),
    }
}

/// Another user's save is their account save alone: the device save stays the game's.
pub fn account_only(save: &Path) -> bool {
    user_of(save) != FIRST
}

/// The other users' save folders beside `base`.
pub fn others(base: &Path) -> Vec<PathBuf> {
    let absolute = std::path::absolute(base).unwrap_or_else(|_| base.to_path_buf());
    let (Some(dir), Some(name)) = (absolute.parent(), absolute.file_name().and_then(|n| n.to_str())) else {
        return Vec::new();
    };
    let prefix = format!("{name}{USER_SUFFIX}");
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_str().and_then(|n| n.strip_prefix(&prefix)).is_some_and(is_uid))
        .map(|e| e.path())
        .filter(|d| d.is_dir())
        .collect();
    found.sort();
    found
}
