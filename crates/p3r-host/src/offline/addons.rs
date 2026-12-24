//! The add-on contents the player has: the launcher links each readable one into `DM_AOC_DIR` as
//! `<index>`, `<index>.img`, `<index>.nup` or `<index>.nsp`.

/// The add-on index a directory entry stands for.
pub fn index(name: &str) -> Option<i32> {
    let digits = name.bytes().take_while(u8::is_ascii_digit).count();
    let (n, suffix) = name.split_at(digits);
    (!n.starts_with('0') && matches!(suffix, "" | ".img" | ".nup" | ".nsp"))
        .then(|| n.parse().ok())
        .flatten()
        .filter(|&i| i <= 2000)
}

#[cfg(test)]
mod tests {
    #[test]
    fn entry_names() {
        use super::index;
        assert_eq!([index("1"), index("12.nup"), index("2000.nsp"), index("7.img")], [Some(1), Some(12), Some(2000), Some(7)]);
        for name in ["0", "01", "2001", "1.txt", "a1", "", ".nup", "-1", "99999999999"] {
            assert_eq!(index(name), None, "{name}");
        }
    }
}
