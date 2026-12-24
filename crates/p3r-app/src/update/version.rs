//! The version numbers of releases and of the app itself, as four numbers compared part by part.

use std::fmt;

/// A version: major, minor, patch and hotfix, in that order.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Version(pub [u32; 4]);

impl Version {
    /// The version of a release tag: `vX.Y.Z`, `vX.Y.Z.W`, the v optional, each number 1 to 6 digits, and
    /// optionally a `-<number>` of 1 to 4 digits that is not part of the version. Nothing else is a release.
    pub fn of_tag(tag: &str) -> Option<Version> {
        let mut c = Cursor::new(trim(tag));
        c.letter();
        let a = c.digit(6)?;
        c.byte(b'.')?;
        let b = c.digit(6)?;
        c.byte(b'.')?;
        let p = c.digit(6)?;
        let mut h = 0;
        if c.at(b'.') {
            c.byte(b'.')?;
            h = c.digit(6)?;
        }
        if c.at(b'-') {
            c.byte(b'-')?;
            c.digit(4)?;
        }
        c.done().then_some(Version([a, b, p, h]))
    }

    /// The app's own version (its versionName): `X.Y.Z` or `X.Y.Z.W`, optionally followed by anything but a
    /// digit. A name that carries no version at all is not one.
    pub fn of_app(name: &str) -> Option<Version> {
        let mut c = Cursor::new(trim(name));
        c.letter();
        let a = c.digit(6)?;
        c.byte(b'.')?;
        let b = c.digit(6)?;
        c.byte(b'.')?;
        let p = c.digit(6)?;
        let mut h = 0;
        if c.at(b'.') {
            c.byte(b'.')?;
            h = c.digit(6)?;
        }
        c.free().then_some(Version([a, b, p, h]))
    }
}

/// Every character up to U+0020 goes at both ends, and nothing else.
fn trim(s: &str) -> &str {
    s.trim_matches(|c: char| c <= '\u{20}')
}

/// A version read one number at a time, from the left of a name.
struct Cursor<'a> {
    s: &'a str,
}

impl<'a> Cursor<'a> {
    fn new(s: &'a str) -> Self {
        Cursor { s }
    }

    /// A number of at most `max` digits; none there, or the first is no digit, is no number.
    fn digit(&mut self, max: usize) -> Option<u32> {
        let mut end = 0;
        for (i, c) in self.s.char_indices().take(max) {
            if !c.is_ascii_digit() {
                break;
            }
            end = i + c.len_utf8();
        }
        if end == 0 {
            return None;
        }
        let n: u32 = self.s[..end].parse().ok()?;
        self.s = &self.s[end..];
        Some(n)
    }

    fn at(&self, b: u8) -> bool {
        self.s.as_bytes().first() == Some(&b)
    }

    /// The v of a tag or a name, which is optional.
    fn letter(&mut self) {
        if self.at(b'v') || self.at(b'V') {
            self.s = &self.s[1..];
        }
    }

    fn byte(&mut self, b: u8) -> Option<()> {
        self.at(b).then(|| {
            self.s = &self.s[1..];
        })
    }

    fn done(&self) -> bool {
        self.s.is_empty()
    }

    /// Only a digit may follow: a name goes on with words, a tag ends.
    fn free(&self) -> bool {
        !self.at_digit()
    }

    fn at_digit(&self) -> bool {
        self.s.as_bytes().first().is_some_and(u8::is_ascii_digit)
    }
}

impl fmt::Display for Version {
    /// `0.1.11`; a hotfix of 0 is not written.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.0[0], self.0[1], self.0[2])?;
        if self.0[3] != 0 {
            write!(f, ".{}", self.0[3])?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags() {
        assert_eq!(Version::of_tag("v0.1.3"), Some(Version([0, 1, 3, 0])));
        assert_eq!(Version::of_tag("V0.1.3"), Some(Version([0, 1, 3, 0])));
        assert_eq!(Version::of_tag("0.1.3"), Some(Version([0, 1, 3, 0])));
        assert_eq!(Version::of_tag("v0.1.11.1"), Some(Version([0, 1, 11, 1])));
        // the -<number> suffix is not part of the version
        assert_eq!(Version::of_tag("v0.1.3-1"), Some(Version([0, 1, 3, 0])));
        assert_eq!(Version::of_tag("v0.1.3-1234"), Some(Version([0, 1, 3, 0])));
        assert_eq!(Version::of_tag("v0.1.11.1-2"), Some(Version([0, 1, 11, 1])));
        assert_eq!(Version::of_tag("  v1.2.3  "), Some(Version([1, 2, 3, 0])));
        // names, dates and words are not releases
        assert_eq!(Version::of_tag("v1.2.3-rc1"), None);
        assert_eq!(Version::of_tag("v1.2.3-"), None);
        assert_eq!(Version::of_tag("v1.2.3-12345"), None);
        assert_eq!(Version::of_tag("release-2024-01-01"), None);
        assert_eq!(Version::of_tag("v1.2"), None);
        assert_eq!(Version::of_tag("1.2.3.4.5"), None);
        assert_eq!(Version::of_tag(""), None);
        // six digits is the most, seven is one too many
        assert_eq!(Version::of_tag("v123456.7.8"), Some(Version([123456, 7, 8, 0])));
        assert_eq!(Version::of_tag("v1234567.7.8"), None);
        assert_eq!(Version::of_tag("v1.2345678.8"), None);
    }

    #[test]
    fn app_versions() {
        assert_eq!(Version::of_app("0.1.3"), Some(Version([0, 1, 3, 0])));
        assert_eq!(Version::of_app("v0.1.11.1"), Some(Version([0, 1, 11, 1])));
        assert_eq!(Version::of_app("0.1.3-test"), Some(Version([0, 1, 3, 0])));
        assert_eq!(Version::of_app("0.1.11.1-beta2"), Some(Version([0, 1, 11, 1])));
        assert_eq!(Version::of_app("12.34.56"), Some(Version([12, 34, 56, 0])));
        assert_eq!(Version::of_app("0.1-bringup"), None);
        assert_eq!(Version::of_app("bringup"), None);
        assert_eq!(Version::of_app(""), None);
        // the suffix may itself hold numbers: only a digit right after the version is no suffix
        assert_eq!(Version::of_app("1.2.3.4.5"), Some(Version([1, 2, 3, 4])));
    }

    #[test]
    fn trim_cuts_up_to_space_only() {
        // U+001f and U+0020 go, U+00a0 does not: the tag then starts with a character that is no digit
        assert_eq!(Version::of_tag("\u{1f}v1.2.3\u{20}"), Some(Version([1, 2, 3, 0])));
        assert_eq!(Version::of_tag("\u{a0}v1.2.3"), None);
        assert_eq!(Version::of_tag("v1.2.3\u{a0}"), None);
        assert_eq!(Version::of_tag("\t\n v1.2.3\r\n"), Some(Version([1, 2, 3, 0])));
    }

    #[test]
    fn order_and_text() {
        assert_eq!(Version([0, 1, 10, 0]).cmp(&Version([0, 1, 9, 0])), std::cmp::Ordering::Greater);
        assert_eq!(Version([0, 1, 11, 1]).cmp(&Version([0, 1, 11, 0])), std::cmp::Ordering::Greater);
        assert_eq!(Version([0, 1, 11, 1]).cmp(&Version([0, 1, 12, 0])), std::cmp::Ordering::Less);
        assert_eq!(Version([1, 0, 0, 0]).cmp(&Version([1, 0, 0, 0])), std::cmp::Ordering::Equal);
        assert_eq!(Version([0, 1, 11, 0]).to_string(), "0.1.11");
        assert_eq!(Version([0, 1, 11, 1]).to_string(), "0.1.11.1");
        assert_eq!(Version([0, 0, 0, 0]).to_string(), "0.0.0");
    }
}
