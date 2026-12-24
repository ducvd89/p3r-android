//! The guides the player imported: `<dir>/<name>.json`, its title beside it in `<name>.title`.

use super::{Guide, file_name};
use crate::wire;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// `ok name title`, the name the guide is to be saved under (".json" added by Java), or `error why`.
pub fn import(json: &str) -> String {
    match Guide::problem(json).map_or_else(|| Guide::parse(json), Err) {
        Ok(g) => wire::record(&["ok", &file_name(g.title()), g.title()]),
        Err(why) => wire::record(&["error", &why]),
    }
}

/// The one guide of an earlier version, `<dir>.json`, moves into the folder; one that cannot be read or
/// written stays where it is.
fn adopt(dir: &Path) {
    let old = PathBuf::from(format!("{}.json", dir.display()));
    let Ok(json) = std::fs::read_to_string(&old) else { return };
    let Ok(guide) = Guide::parse(&json) else { return };
    let name = file_name(guide.title());
    let (file, part) = (dir.join(format!("{name}.json")), dir.join(format!("{name}.json.tmp")));
    let moved = std::fs::create_dir_all(dir)
        .and_then(|()| std::fs::write(&part, &json))
        .and_then(|()| std::fs::rename(&part, &file))
        .and_then(|()| std::fs::write(dir.join(format!("{name}.title")), guide.title()));
    if moved.is_ok() {
        let _ = std::fs::remove_file(old);
    }
}

/// `name title newest` for each guide, by title.
pub fn list(dir: &Path) -> Vec<String> {
    adopt(dir);
    let mut found: Vec<(String, String, SystemTime)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            let name = path.file_name()?.to_str()?.strip_suffix(".json")?.to_string();
            let title = std::fs::read_to_string(dir.join(format!("{name}.title"))).map_or_else(|_| name.clone(), |t| t.trim().to_string());
            Some((name, title, e.metadata().ok()?.modified().ok()?))
        })
        .collect();
    found.sort_by_key(|g| g.1.to_lowercase());
    let newest = found.iter().max_by_key(|g| g.2).map(|g| g.0.clone());
    found
        .iter()
        .map(|g| wire::record(&[&g.0, &g.1, if Some(&g.0) == newest.as_ref() { "1" } else { "0" }]))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const GUIDE: &str = r#"{"game":"G","author":"A","by_date":{"main":{"04-01":[]}},"entries":{}}"#;

    #[test]
    fn an_import_names_the_file_after_the_title() {
        assert_eq!(import(GUIDE), "ok\tg-by-a\tG by A");
        assert!(import("{}").starts_with("error\t"));
    }

    #[test]
    fn the_old_single_guide_moves_in_and_the_newest_is_marked() {
        let top = std::env::temp_dir().join(format!("p3r-guides-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        std::fs::create_dir_all(&top).unwrap();
        let dir = top.join("T");
        std::fs::write(top.join("T.json"), GUIDE).unwrap();
        assert_eq!(list(&dir), ["g-by-a\tG by A\t1"]);
        assert!(!top.join("T.json").exists());
        std::fs::write(dir.join("zz.json"), GUIDE).unwrap();
        let later = SystemTime::now() + std::time::Duration::from_secs(60);
        std::fs::File::options().write(true).open(dir.join("zz.json")).unwrap().set_modified(later).unwrap();
        assert_eq!(list(&dir), ["g-by-a\tG by A\t0", "zz\tzz\t1"]);
        std::fs::remove_dir_all(&top).unwrap();
    }
}
