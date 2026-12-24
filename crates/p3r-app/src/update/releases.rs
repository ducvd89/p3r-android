//! Where the releases of this app are published, and which of them this app may take.

use crate::json::{self, Value};
use crate::update::problem::{Problem, Why};
use crate::update::version::Version;

/// The file a release lists: its name, its download address, its size and its SHA-256.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Want {
    pub tag: String,
    pub name: String,
    pub url: String,
    pub size: u64,
    pub sha256: String,
}

/// An update this app may take: the release's version and its file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Offer {
    pub version: Version,
    pub want: Want,
}

/// The releases list of a repository, with a fresh token for every check so that no cache answers.
pub fn list_url(repo: &str, token: &str) -> String {
    format!("https://api.github.com/repos/{}/releases?per_page=10&_={}", repo, token)
}

/// The newest release above `current`, or none. Drafts and pre-releases are skipped, the highest version
/// wins whatever the list's order, a tie goes to the first in the list, and a release whose first .apk
/// cannot be taken is skipped like one without an .apk.
pub fn newest(json: &str, current: Version) -> Result<Option<Offer>, Problem> {
    let root = json::parse(json).map_err(|_| Problem::new(Why::List, "not a list of releases"))?;
    let releases = root.as_list().ok_or_else(|| Problem::new(Why::List, "not a list of releases"))?;
    let mut best: Option<Offer> = None;
    for r in releases {
        if truth(r, "draft") || truth(r, "prerelease") {
            continue;
        }
        let tag = r.text_or("tag_name", "");
        let version = match Version::of_tag(tag) {
            Some(v) => v,
            None => continue,
        };
        if version <= current {
            continue;
        }
        if let Some(b) = &best {
            if version <= b.version {
                continue;
            }
        }
        let want = match apk(r, tag) {
            Some(w) => w,
            None => continue,
        };
        best = Some(Offer { version, want });
    }
    Ok(best)
}

/// The first asset of a release that is an APK this app may take, or none.
fn apk(release: &Value, tag: &str) -> Option<Want> {
    for a in release.list("assets")? {
        let name = a.text_or("name", "");
        if !name.to_ascii_lowercase().ends_with(".apk") {
            continue;
        }
        let url = a.text_or("browser_download_url", "");
        if !allowed(&url) {
            continue;
        }
        let size = number(a, "size").unwrap_or(0);
        if size == 0 {
            continue;
        }
        let Some(sha256) = sha256(text(a, "digest")) else {
            continue;
        };
        return Some(Want {
            tag: tag.to_string(),
            name: name.to_string(),
            url: url.to_string(),
            size,
            sha256,
        });
    }
    None
}

/// A field that is true and no other kind.
fn truth(v: &Value, key: &str) -> bool {
    matches!(v.get(key), Some(Value::Bool(true)))
}

/// A field as a number, or None when it is no number or is too big.
fn number(v: &Value, key: &str) -> Option<u64> {
    match v.get(key)? {
        Value::Number(n) => n.parse().ok(),
        _ => None,
    }
}

/// A field as its text, or None when it is no text.
fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    match v.get(key)? {
        Value::Text(s) => Some(s),
        _ => None,
    }
}

/// A digest as a lower-case SHA-256, or None: no digest, another algorithm, or one that is not 64 hex
/// digits cannot be checked against.
fn sha256(digest: Option<&str>) -> Option<String> {
    let d = digest?.trim();
    if d.is_empty() {
        return None;
    }
    let c = d.find(':')?;
    if !d[..c].trim().eq_ignore_ascii_case("sha256") {
        return None;
    }
    let hex = d[c + 1..].trim();
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(hex.to_ascii_lowercase())
}

/// The hosts an APK may be asked for, also after a redirect.
const HOSTS: [&str; 3] = ["github.com", "objects.githubusercontent.com", "release-assets.githubusercontent.com"];

/// Whether the APK may be asked for at this address.
pub fn allowed(url: &str) -> bool {
    let Some(rest) = strip_scheme(url, "https://") else {
        return false;
    };
    let authority = match rest.find(['/', '?', '#']) {
        Some(i) => &rest[..i],
        None => rest,
    };
    if authority.is_empty() {
        return false;
    }
    // no user part: an address that names one is not an address of a host alone
    if authority.contains('@') {
        return false;
    }
    let host = match authority.find(':') {
        Some(i) => {
            let port = &authority[i + 1..];
            if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) || port != "443" {
                return false;
            }
            &authority[..i]
        }
        None => authority,
    };
    if host.is_empty() || !host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.') {
        return false;
    }
    HOSTS.iter().any(|h| host.eq_ignore_ascii_case(h))
}

/// The address without its scheme, or None when it is no https address.
fn strip_scheme<'a>(url: &'a str, scheme: &str) -> Option<&'a str> {
    let rest = url.strip_prefix(scheme)?;
    // a backslash, a blank, a control character or anything not ASCII anywhere means no
    if !rest.bytes().all(|b| b.is_ascii() && b >= 0x21 && b != b'\\') {
        return None;
    }
    Some(rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    const V012: Version = Version([0, 1, 2, 0]);

    fn rel(tag: &str, draft: bool, prerelease: bool, assets: &str) -> String {
        format!(r#"{{"tag_name":"{}","draft":{},"prerelease":{},"assets":[{}]}}"#, tag, draft, prerelease, assets)
    }

    fn apk(name: &str, url: &str, size: u64, digest: &str) -> String {
        format!(r#"{{"name":"{}","browser_download_url":"{}","size":{},"digest":"{}"}}"#, name, url, size, digest)
    }

    fn list(body: &str) -> String {
        format!("[{}]", body)
    }

    /// A digest as GitHub gives it: the algorithm, then the hex.
    fn sha(s: &str) -> String {
        format!("sha256:{}", "a".repeat(64 - s.len()) + s)
    }

    #[test]
    fn the_list_address_carries_a_fresh_token() {
        assert_eq!(
            list_url("igawa6/p3r-android", "tok-1"),
            "https://api.github.com/repos/igawa6/p3r-android/releases?per_page=10&_=tok-1"
        );
        assert_eq!(list_url("a/b", "tok-2"), "https://api.github.com/repos/a/b/releases?per_page=10&_=tok-2");
    }

    #[test]
    fn nothing_newest() {
        assert_eq!(newest("[]", V012).unwrap(), None);
        // the same version is not newer
        let same = list(&rel("v0.1.2", false, false, &apk("a.apk", "https://github.com/a.apk", 5, &sha("0"))));
        assert_eq!(newest(&same, V012).unwrap(), None);
        let older = list(&rel("v0.1.1", false, false, &apk("a.apk", "https://github.com/a.apk", 5, &sha("0"))));
        assert_eq!(newest(&older, V012).unwrap(), None);
    }

    #[test]
    fn one_release_offered() {
        let j = list(&rel(
            "v0.1.3",
            false,
            false,
            &apk("P3R.apk", "https://github.com/igawa6/p3r-android/releases/download/v0.1.3/P3R.apk", 42, &sha("b")),
        ));
        let o = newest(&j, V012).unwrap().unwrap();
        assert_eq!(o.version, Version([0, 1, 3, 0]));
        assert_eq!(o.want.tag, "v0.1.3");
        assert_eq!(o.want.name, "P3R.apk");
        assert_eq!(o.want.size, 42);
        assert_eq!(o.want.sha256, "a".repeat(63) + "b");
        assert!(o.want.url.ends_with("/P3R.apk"));
    }

    #[test]
    fn drafts_and_prereleases_are_skipped() {
        let j = list(&format!(
            "{},{}",
            rel("v0.9.0", true, false, &apk("a.apk", "https://github.com/a.apk", 5, &sha("0"))),
            rel("v0.8.0", false, true, &apk("a.apk", "https://github.com/a.apk", 5, &sha("0")))
        ));
        assert_eq!(newest(&j, V012).unwrap(), None);
    }

    #[test]
    fn the_highest_version_wins_whatever_the_order() {
        let j = list(&format!(
            "{},{},{}",
            rel("v0.1.3", false, false, &apk("a.apk", "https://github.com/a.apk", 5, &sha("0"))),
            rel("v0.1.11", false, false, &apk("a.apk", "https://github.com/a.apk", 5, &sha("0"))),
            rel("v0.1.10", false, false, &apk("a.apk", "https://github.com/a.apk", 5, &sha("0")))
        ));
        assert_eq!(newest(&j, V012).unwrap().unwrap().version, Version([0, 1, 11, 0]));
    }

    #[test]
    fn a_tie_goes_to_the_first_in_the_list() {
        let j = list(&format!(
            "{},{}",
            rel("v0.1.3", false, false, &apk("first.apk", "https://github.com/first.apk", 5, &sha("0"))),
            rel("v0.1.3", false, false, &apk("second.apk", "https://github.com/second.apk", 6, &sha("0")))
        ));
        let o = newest(&j, V012).unwrap().unwrap();
        assert_eq!(o.want.name, "first.apk");
        assert_eq!(o.want.size, 5);
    }

    #[test]
    fn a_release_without_a_takable_file_is_skipped() {
        // no .apk at all
        let j = list(&rel("v0.1.3", false, false, &apk("notes.txt", "https://github.com/n.txt", 5, &sha("0"))));
        assert_eq!(newest(&j, V012).unwrap(), None);
        // an .apk on a host that is not allowed
        let j = list(&rel("v0.1.3", false, false, &apk("a.apk", "https://evil.test/a.apk", 5, &sha("0"))));
        assert_eq!(newest(&j, V012).unwrap(), None);
        // no size, and a size of 0 or less
        for size in [r#","size":0"#.to_string(), r#","size":-1"#.to_string(), String::new()] {
            let a = format!(r#"{{"name":"a.apk","browser_download_url":"https://github.com/a.apk"{},"digest":"{}"}}"#, size, sha("0"));
            let j = list(&rel("v0.1.3", false, false, &a));
            assert_eq!(newest(&j, V012).unwrap(), None, "size {}", size);
        }
        // no digest, another algorithm, a malformed one
        for digest in ["", "md5:abc", "sha256:", "sha256:zz"] {
            let a = format!(r#"{{"name":"a.apk","browser_download_url":"https://github.com/a.apk","size":5,"digest":"{}"}}"#, digest);
            let j = list(&rel("v0.1.3", false, false, &a));
            assert_eq!(newest(&j, V012).unwrap(), None, "digest {}", digest);
        }
        // and the next release is still offered
        let j = list(&format!(
            "{},{}",
            rel("v0.1.4", false, false, &apk("a.apk", "https://github.com/a.apk", 5, "")),
            rel("v0.1.3", false, false, &apk("a.apk", "https://github.com/a.apk", 5, &sha("0")))
        ));
        assert_eq!(newest(&j, V012).unwrap().unwrap().version, Version([0, 1, 3, 0]));
    }

    #[test]
    fn the_first_apk_of_a_release_is_the_one() {
        let j = list(&rel(
            "v0.1.3",
            false,
            false,
            &format!(
                "{},{}",
                apk("notes.txt", "https://github.com/n.txt", 5, &sha("0")),
                apk("a.APK", "https://github.com/a.apk", 5, &sha("0"))
            ),
        ));
        assert_eq!(newest(&j, V012).unwrap().unwrap().want.name, "a.APK");
    }

    #[test]
    fn text_that_is_no_list() {
        for bad in ["", "null", "3", "\"a\"", "{}", "[", "{"] {
            let e = newest(bad, V012).unwrap_err();
            assert_eq!(e.why, Why::List, "{}", bad);
            assert_eq!(e.text, Why::List.text());
        }
        // a list of things that are no releases: nothing is offered, and nothing fails
        assert_eq!(newest("[1,2,\"a\",null]", V012).unwrap(), None);
        assert_eq!(newest("[{}]", V012).unwrap(), None);
    }

    #[test]
    fn addresses_may_be_asked_for() {
        for ok in [
            "https://github.com/a.apk",
            "https://GITHUB.com/a.apk",
            "https://github.com:443/a.apk",
            "https://objects.githubusercontent.com/a.apk?sig=x",
            "https://release-assets.githubusercontent.com/a.apk",
            "https://RELEASE-ASSETS.GITHUBUSERCONTENT.COM/a.apk",
        ] {
            assert!(allowed(ok), "{}", ok);
        }
    }

    #[test]
    fn addresses_may_not() {
        for no in [
            "https://github.com@evil.test/",
            "https://github.com.evil.test/",
            "https://evil.test/https://github.com/",
            "https://github.com:444/",
            "https://github.com\\@evil.test/",
            "http://github.com/",
            "https:github.com/",
            "https:///github.com/",
            "https://",
            "https://:443/",
            "https://github.com:443x/",
            "https://github.com:/",
            "https://user@github.com/",
            "https://github.com /a",
            "https://githu\u{b}b.com/",
            "https://github.c\u{f}om/",
            "https://gith\u{7}ub.com/",
            "https://github.com/a\u{7}pk",
            "https://github.com/\u{e}vic",
            "https://github.c\u{3a2}m/",
            "https://github.com/\u{e}t",
            "",
        ] {
            assert!(!allowed(no), "{}", no);
        }
        // the host ends at the first /, ? or #
        assert!(allowed("https://github.com?x=1"));
        assert!(allowed("https://github.com#f"));
        assert!(allowed("https://github.com#@evil.test/"));
        assert!(!allowed("https://github.com.evil.test?a=1"));
    }

    #[test]
    fn an_apk_without_a_checksum_does_not_hide_the_next() {
        let url = "https://github.com/o/r/releases/download/v2.0.0/";
        let sha = "ab".repeat(32);
        let json = format!(
            r#"[{{"tag_name":"v2.0.0","assets":[{{"name":"a.apk","browser_download_url":"{url}a.apk","size":5}},
            {{"name":"b.apk","browser_download_url":"{url}b.apk","size":5,"digest":"sha256:{sha}"}}]}}]"#
        );
        assert_eq!(newest(&json, Version([1, 0, 0, 0])).unwrap().unwrap().want.name, "b.apk");
    }
}
