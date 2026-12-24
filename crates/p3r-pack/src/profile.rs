//! The game's profile: `game.tsv` (key, then values, tab separated) and the tables beside it.

use std::path::{Path, PathBuf};

/// The rows of a tab separated table: comment and empty lines left out, each cell trimmed.
pub fn rows(text: &str) -> impl Iterator<Item = Vec<&str>> {
    text.lines()
        .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
        .map(|l| l.split('\t').map(str::trim).collect())
}

pub struct Profile {
    rows: Vec<(String, Vec<String>)>,
    /// Where `load` found it, and the tables beside it.
    pub folder: PathBuf,
}

impl Profile {
    pub fn parse(text: &str) -> Profile {
        let rows = rows(text).map(|c| (c[0].to_string(), c[1..].iter().map(|v| v.to_string()).collect())).collect();
        Profile { rows, folder: PathBuf::new() }
    }

    pub fn load(folder: &Path) -> crate::Result<Profile> {
        let file = folder.join("game.tsv");
        let text = std::fs::read_to_string(&file).map_err(|e| format!("cannot read {}: {e}", file.display()))?;
        Ok(Profile { folder: folder.to_path_buf(), ..Profile::parse(&text) })
    }

    /// Every row, in the file's order.
    pub fn all(&self) -> impl Iterator<Item = (&str, &[String])> {
        self.rows.iter().map(|(k, v)| (k.as_str(), v.as_slice()))
    }

    /// Every row of `key`.
    pub fn values<'a>(&'a self, key: &'a str) -> impl Iterator<Item = &'a [String]> + 'a {
        self.rows.iter().filter(move |(k, _)| k == key).map(|(_, v)| v.as_slice())
    }

    /// The first row of `key`, its cells joined by tabs.
    pub fn get(&self, key: &str) -> Option<String> {
        self.rows.iter().find(|(k, _)| k == key).map(|(_, v)| v.join("\t"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_skip_comments_and_keys_repeat() {
        let p = Profile::parse("# c\n\n title_id \t 01 \nbuild\tv1\tx\nbuild\tv2\ty\n  # d\n");
        assert_eq!(p.get("title_id").as_deref(), Some("01"));
        assert_eq!(p.get("build").as_deref(), Some("v1\tx"));
        assert_eq!(p.values("build").count(), 2);
        assert_eq!(p.get("none"), None);
    }
}
