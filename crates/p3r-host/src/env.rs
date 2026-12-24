//! Settings the launcher hands the host as `DM_*` / `PN_*` environment variables.
//!
//! `std::env` keeps its own lock over the environment, which the C code (and the live settings, which
//! call `setenv`) does not take. Everything here goes through libc's `getenv`, as the C does.

use std::ffi::{CStr, CString};

/// The variable's value; `None` when it is not set. Bytes that are not UTF-8 are replaced.
pub fn get(name: &str) -> Option<String> {
    let n = CString::new(name).ok()?;
    // SAFETY: getenv returns NULL or a NUL-terminated string; it is copied at once.
    unsafe {
        let p = libc::getenv(n.as_ptr());
        (!p.is_null()).then(|| CStr::from_ptr(p).to_string_lossy().into_owned())
    }
}

/// The value when it is set and not empty.
pub fn non_empty(name: &str) -> Option<String> {
    get(name).filter(|v| !v.is_empty())
}

pub fn is_set(name: &str) -> bool {
    get(name).is_some()
}

/// C's `atoi` of the value: leading spaces, a sign, digits; 0 for anything else. `default` when not set.
pub fn int(name: &str, default: i32) -> i32 {
    get(name).map_or(default, |v| atoi(&v))
}

/// Whether `atoi` of the value is not 0; `default` when not set.
pub fn on(name: &str, default: bool) -> bool {
    get(name).map_or(default, |v| atoi(&v) != 0)
}

pub fn atoi(s: &str) -> i32 {
    let s = s.trim_start();
    let (neg, digits) = match s.as_bytes().first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    let mut v = 0i64;
    for b in digits.bytes().take_while(u8::is_ascii_digit) {
        v = (v * 10 + i64::from(b - b'0')).min(1 << 40);
    }
    (if neg { -v } else { v }).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

#[cfg(test)]
mod tests {
    use super::atoi;

    #[test]
    fn atoi_reads_as_c_does() {
        assert_eq!(atoi("12"), 12);
        assert_eq!(atoi("  -7x"), -7);
        assert_eq!(atoi("+3 "), 3);
        assert_eq!(atoi("on"), 0);
        assert_eq!(atoi(""), 0);
        assert_eq!(atoi("99999999999999999999"), i32::MAX);
    }
}
