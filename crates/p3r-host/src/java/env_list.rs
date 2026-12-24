//! The environment the launcher hands over as `KEY=VALUE` strings, and how it reaches the run's log.

use std::ffi::CString;

/// Sets every entry with a name; an entry without `=` or without a name is skipped. `set` is told each
/// one that was set.
pub fn apply(entries: &[String], mut set: impl FnMut(&str, &str)) {
    for entry in entries {
        let Some((key, value)) = entry.split_once('=') else { continue };
        if key.is_empty() {
            continue;
        }
        // an environment string ends at its first NUL
        let value = value.split('\0').next().unwrap_or_default();
        let (Ok(k), Ok(v)) = (CString::new(key), CString::new(value)) else { continue };
        // SAFETY: two NUL-terminated strings. libc's own, as every reader of the host uses getenv.
        if unsafe { libc::setenv(k.as_ptr(), v.as_ptr(), 1) } == 0 {
            set(key, value);
        }
    }
}

/// `text` with every address of a device as `<lan>`: players attach run logs to reports. Loopback,
/// 169.254/16 and 0.0.0.0 name no device and stay, as does a port after an address.
pub fn masked(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let (mut copied, mut i) = (0, 0);
    while i < b.len() {
        match address_at(b, i) {
            Some(n) => {
                out.push_str(&text[copied..i]);
                out.push_str("<lan>");
                i += n;
                copied = i;
            }
            None => i += 1,
        }
    }
    out.push_str(&text[copied..]);
    out
}

/// The length of a device's dotted IPv4 address starting at `at`.
fn address_at(b: &[u8], at: usize) -> Option<usize> {
    // not the tail of a word or of a longer number
    if at > 0 && (b[at - 1].is_ascii_alphanumeric() || b[at - 1] == b'.') {
        return None;
    }
    let mut i = at;
    let mut parts = [0u32; 4];
    for (n, part) in parts.iter_mut().enumerate() {
        let digits = b[i..].iter().take_while(|c| c.is_ascii_digit()).count();
        if digits == 0 || digits > 3 {
            return None;
        }
        *part = b[i..i + digits].iter().fold(0, |v, c| v * 10 + u32::from(c - b'0'));
        if *part > 255 {
            return None;
        }
        i += digits;
        if n < 3 {
            if b.get(i) != Some(&b'.') {
                return None;
            }
            i += 1;
        }
    }
    // five parts are a version number
    if b.get(i) == Some(&b'.') && b.get(i + 1).is_some_and(u8::is_ascii_digit) {
        return None;
    }
    let anonymous = parts[0] == 127 || (parts[0] == 169 && parts[1] == 254) || parts == [0; 4];
    (!anonymous).then_some(i - at)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_addresses_are_masked() {
        assert_eq!(masked("join:192.168.1.20:47600"), "join:<lan>:47600");
        assert_eq!(masked("10.0.0.1,10.0.0.2."), "<lan>,<lan>.");
        assert_eq!(masked("Ünï 8.8.8.8 Ünï"), "Ünï <lan> Ünï");
        for keep in ["127.0.0.1", "169.254.3.4", "0.0.0.0", "1.2.3.4.5", "v1.2.3.4", "1.2.3", "256.1.1.1", "1.2.3.4444", ""] {
            assert_eq!(masked(keep), keep);
        }
    }

    #[test]
    fn entries_with_a_name_are_set() {
        let list = ["P3R_T_NAME=Ünï\u{1F600}=x", "P3R_T_CUT=a\0b", "=nameless", "no sign"].map(String::from);
        let mut set = Vec::new();
        apply(&list, |k, v| set.push(format!("{k}:{v}")));
        assert_eq!(set, ["P3R_T_NAME:Ünï\u{1F600}=x", "P3R_T_CUT:a"]);
        assert_eq!(crate::env::get("P3R_T_NAME").as_deref(), Some("Ünï\u{1F600}=x"));
    }
}
