//! The releases a driver zip can be downloaded from, read from GitHub's answer.

use crate::json::{self, Value};

/// The largest zip an install takes.
pub const MAX_ZIP: u64 = 512 << 20;

/// One .zip asset of a release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asset {
    pub tag: String,
    pub name: String,
    pub url: String,
    pub size: u64,
}

/// The address of a repository's releases.
pub fn list_url(repo: &str) -> String {
    format!("https://api.github.com/repos/{repo}/releases?per_page=30")
}

/// The .zip assets of the releases that are no drafts, in the order of the answer.
pub fn assets(json: &str) -> Option<Vec<Asset>> {
    let releases = match json::parse(json) {
        Ok(v) if v.as_list().is_some() => v,
        _ => return None,
    };
    let mut out = Vec::new();
    for r in releases.as_list()? {
        if matches!(r.get("draft"), Some(Value::Bool(true))) {
            continue;
        }
        let tag = tag_of(r);
        for a in r.list("assets").unwrap_or_default() {
            let name = a.text_or("name", "");
            let url = a.text_or("browser_download_url", "");
            if !name.to_ascii_lowercase().ends_with(".zip") || !url.starts_with("https://github.com/") {
                continue;
            }
            out.push(Asset {
                tag: tag.clone(),
                name: name.to_string(),
                url: url.to_string(),
                size: size_of(a),
            });
        }
    }
    Some(out)
}

/// The release's tag, else its name, else "?".
fn tag_of(r: &Value) -> String {
    let tag = r.text_or("tag_name", "");
    if !tag.is_empty() {
        return tag.to_string();
    }
    let name = r.text_or("name", "");
    if name.is_empty() { "?".to_string() } else { name.to_string() }
}

/// A size that is missing or below 0 counts as 0.
fn size_of(a: &Value) -> u64 {
    match a.get("size") {
        Some(Value::Number(n)) => n.parse::<i64>().ok().filter(|&n| n > 0).unwrap_or(0) as u64,
        _ => 0,
    }
}

/// What an answer's status code means for the player.
pub fn answer(code: i32) -> Result<(), &'static str> {
    match code {
        200 => Ok(()),
        403 | 429 => Err("GitHub allows no more requests from this network for now. Try again later."),
        404 => Err("The drivers are not there any more."),
        _ => Err("GitHub has a problem. Try again later."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_and_codes() {
        assert_eq!(list_url("a/b"), "https://api.github.com/repos/a/b/releases?per_page=30");
        assert!(answer(200).is_ok());
        assert_eq!(answer(403).unwrap_err(), "GitHub allows no more requests from this network for now. Try again later.");
        assert_eq!(answer(429).unwrap_err(), "GitHub allows no more requests from this network for now. Try again later.");
        assert_eq!(answer(404).unwrap_err(), "The drivers are not there any more.");
        assert_eq!(answer(500).unwrap_err(), "GitHub has a problem. Try again later.");
        assert_eq!(MAX_ZIP, 512 * 1024 * 1024);
    }

    #[test]
    fn reads_the_assets() {
        let json = concat!(
            r#"[{"tag_name":"t1","draft":false,"assets":["#,
            r#"{"name":"a.ZIP","browser_download_url":"https://github.com/o/r/releases/download/t1/a.zip","size":10},"#,
            r#"{"name":"b.txt","browser_download_url":"https://github.com/o/r/releases/download/t1/b.txt","size":1},"#,
            r#"{"name":"c.zip","browser_download_url":"https://example.com/c.zip","size":1},"#,
            r#"{"name":"d.zip","browser_download_url":"http://github.com/d.zip"},"#,
            r#"{"name":"e.zip","browser_download_url":"https://github.com/e.zip","size":-3}]},"#,
            r#"{"tag_name":"t2","draft":true,"assets":[{"name":"f.zip","browser_download_url":"https://github.com/f.zip"}]},"#,
            r#"{"name":"t3","assets":[{"name":"g.zip","browser_download_url":"https://github.com/g.zip","size":2}]},"#,
            r#"{"tag_name":"t4"},"#,
            r#"5,"#,
            r#"{"tag_name":"t5","assets":[{"name":"h.zip","browser_download_url":"HTTPS://github.com/h.zip"}]}]"#
        );
        let got = assets(json).unwrap();
        assert_eq!(
            got,
            vec![
                Asset {
                    tag: "t1".into(),
                    name: "a.ZIP".into(),
                    url: "https://github.com/o/r/releases/download/t1/a.zip".into(),
                    size: 10
                },
                Asset {
                    tag: "t1".into(),
                    name: "e.zip".into(),
                    url: "https://github.com/e.zip".into(),
                    size: 0
                },
                Asset {
                    tag: "t3".into(),
                    name: "g.zip".into(),
                    url: "https://github.com/g.zip".into(),
                    size: 2
                },
            ]
        );
        assert!(assets("not a list").is_none());
        assert!(assets("{}").is_none());
        assert_eq!(assets("[]").unwrap(), Vec::new());
    }

    #[test]
    fn tag_falls_back() {
        let json = r#"[{"assets":[{"name":"a.zip","browser_download_url":"https://github.com/a.zip"}]}]"#;
        assert_eq!(assets(json).unwrap()[0].tag, "?");
        let json = r#"[{"name":"n","assets":[{"name":"a.zip","browser_download_url":"https://github.com/a.zip"}]}]"#;
        assert_eq!(assets(json).unwrap()[0].tag, "n");
    }
}
