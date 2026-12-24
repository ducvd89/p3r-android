//! What Java asks about updates, over the record text.

use crate::update::problem::{Next, Problem, Why};
use crate::update::releases::{self, Want};
use crate::update::version::Version;
use crate::wire;
use std::path::{Path, PathBuf};

const APK: &str = "update.apk";

fn next(n: Next) -> &'static str {
    match n {
        Next::Retry => "retry",
        Next::Page => "page",
        Next::Anyway => "anyway",
        Next::Storage => "storage",
        Next::Again => "again",
    }
}

fn failed(p: &Problem) -> String {
    wire::record(&["error", p.why.title(), &p.text, next(p.why.next()), &p.detail])
}

/// `offer tag name url size sha256`, "" when up to date, or `error title text`.
pub fn find(json: &str, version: &str) -> String {
    let bad = |p: Problem| wire::record(&["error", p.why.title(), &p.text]);
    let Some(current) = Version::of_app(version) else {
        return bad(Problem::new(Why::List, "the app's version cannot be read"));
    };
    match releases::newest(json, current) {
        Ok(None) => String::new(),
        Ok(Some(o)) => wire::record(&["offer", &o.want.tag, &o.want.name, &o.want.url, &o.want.size.to_string(), &o.want.sha256]),
        Err(p) => bad(p),
    }
}

fn want(offer: &str) -> Result<Want, Problem> {
    let f = wire::fields(offer);
    match f.as_slice() {
        [word, tag, name, url, size, sha256] if word == "offer" => {
            let size = size.parse().map_err(|_| Problem::new(Why::List, "no size"))?;
            Ok(Want {
                tag: tag.clone(),
                name: name.clone(),
                url: url.clone(),
                size,
                sha256: sha256.clone(),
            })
        }
        _ => Err(Problem::new(Why::List, "no offer")),
    }
}

fn result(done: Result<PathBuf, Problem>) -> String {
    match done {
        Ok(path) => wire::record(&["ok", &path.to_string_lossy()]),
        Err(p) => failed(&p),
    }
}

/// `ok path`, or `error title text next detail`.
pub fn run(offer: &str, download: impl FnOnce(&Want) -> Result<PathBuf, Problem>) -> String {
    result(want(offer).and_then(|w| download(&w)))
}

pub fn verify(dir: &str, offer: &str) -> String {
    let apk = Path::new(dir).join(APK);
    result(want(offer).and_then(|w| super::download::verify(&apk, &w).map(|()| apk.clone())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_offer_goes_out_and_comes_back() {
        let sha = "a".repeat(64);
        let url = "https://github.com/o/r/releases/download/v2.0.0/x.apk";
        let json = format!(r#"[{{"tag_name":"v2.0.0","assets":[{{"name":"x.apk","browser_download_url":"{url}","size":3,"digest":"sha256:{sha}"}}]}}]"#);
        let offer = find(&json, "1.0.0");
        assert_eq!(offer, format!("offer\tv2.0.0\tx.apk\t{url}\t3\t{sha}"));
        assert_eq!(find(&json, "2.0.0"), "");
        assert!(find("x", "1.0.0").starts_with("error\t"));
        assert!(run(&offer, |w| Ok(PathBuf::from(&w.name))).starts_with("ok\tx.apk"));
        assert!(verify("/nonexistent", &offer).starts_with("error\tThe download is damaged\t"));
        assert!(run("nothing", |_| unreachable!()).starts_with("error\t"));
    }
}
