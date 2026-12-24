//! Where a controller model's setup is kept: under its own key, and under the key AYN's mapping service re-sends it by.

use super::{AYN, ayn_own, trim};

/// A controller model as Android reports it: its vendor and product ID and its name.
pub struct Model<'a> {
    pub vendor: i32,
    pub product: i32,
    pub name: &'a str,
}

/// What the setup is kept under.
const WHAT: &str = "setup:";

/// The vendor and product ID as "vvvv:pppp".
fn ids(vendor: i32, product: i32) -> String {
    format!("{:04x}:{:04x}", vendor & 0xffff, product & 0xffff)
}

/// Whether AYN's mapping service re-sends this one: AYN's vendor ID with another controller's name.
fn sent_on(vendor: i32, name: &str) -> bool {
    vendor == AYN && !ayn_own(name)
}

/// Where the setup a re-sent pad shares with the pad as it comes direct is kept, None without a name.
fn sent_key(name: &str) -> Option<String> {
    let n = trim(name);
    if n.is_empty() {
        return None;
    }
    Some(format!("sent:{n}"))
}

/// The key a setup had before it was kept per vendor, product and name: the name alone, the IDs without one.
fn old_key(vendor: i32, product: i32, name: &str) -> String {
    let n = trim(name);
    if n.is_empty() { ids(vendor, product) } else { n.to_string() }
}

/// The model's key: the IDs with its name, or the sent key for a pad AYN's service re-sends, or the IDs alone.
fn key(m: &Model) -> String {
    let n = trim(m.name);
    if n.is_empty() {
        return ids(m.vendor, m.product);
    }
    if sent_on(m.vendor, n) {
        return format!("sent:{n}");
    }
    format!("{}:{}", ids(m.vendor, m.product), n)
}

/// What is kept for the model: the copy its re-sent self changed last, else its own, else what was kept under the old key
///.
pub fn read(get: &dyn Fn(&str) -> Option<String>, m: &Model) -> Option<String> {
    let own = key(m);
    let sent = sent_key(m.name);
    if let Some(sent) = &sent {
        // The model that came direct last: a re-sent copy's change is taken to be its
        let by = get(&format!("by:{WHAT}{sent}"));
        if own != *sent && get(&format!("last:{WHAT}{sent}")).as_deref() == Some("sent") && by.is_none_or(|b| b == own) {
            if let Some(s) = get(&format!("{WHAT}{sent}")) {
                return Some(s);
            }
        }
    }
    get(&format!("{WHAT}{own}")).or_else(|| get(&format!("{WHAT}{}", old_key(m.vendor, m.product, m.name))))
}

/// The entries to put for the model, and for its name as AYN's service re-sends it, with which of the two changed it last,
/// in the order PadPrefs.write puts them.
pub fn write(m: &Model, value: &str) -> Vec<(String, String)> {
    let own = key(m);
    let mut out = vec![(format!("{WHAT}{own}"), value.to_string())];
    let Some(sent) = sent_key(m.name) else { return out };
    out.push((format!("{WHAT}{sent}"), value.to_string()));
    out.push((format!("last:{WHAT}{sent}"), if own == sent { "sent" } else { "direct" }.to_string()));
    if own != sent {
        // A genuine Pro and a clone of one name: only the one that came direct last takes the re-sent copy's changes
        out.push((format!("by:{WHAT}{sent}"), own));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;

    /// The preferences as a map, and every key that was read, in order.
    struct Prefs {
        store: HashMap<String, String>,
        reads: RefCell<Vec<String>>,
    }

    impl Prefs {
        fn new(entries: &[(&str, &str)]) -> Prefs {
            Prefs {
                store: entries.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
                reads: RefCell::new(Vec::new()),
            }
        }
        fn get(&self, k: &str) -> Option<String> {
            self.reads.borrow_mut().push(k.to_string());
            self.store.get(k).cloned()
        }
    }

    fn model(vendor: i32, product: i32, name: &str) -> Model<'_> {
        Model { vendor, product, name }
    }

    // ---- the keys

    #[test]
    fn the_key_is_the_ids_with_the_name() {
        assert_eq!(key(&model(0x057e, 0x2009, "Pro Controller")), "057e:2009:Pro Controller");
        assert_eq!(key(&model(0x045e, 0x02ea, "Xbox Controller")), "045e:02ea:Xbox Controller");
        // The IDs are masked to their low halves and padded
        assert_eq!(key(&model(0x1_057e, 0x1_2009, "Pro")), "057e:2009:Pro");
        assert_eq!(key(&model(5, 6, "x")), "0005:0006:x");
    }

    #[test]
    fn the_key_is_the_ids_alone_without_a_name() {
        assert_eq!(key(&model(0x057e, 0x2009, "")), "057e:2009");
        assert_eq!(key(&model(0x057e, 0x2009, "   ")), "057e:2009"); // spaces are trimmed away
    }

    #[test]
    fn a_pad_ayn_re_sends_keeps_only_its_name() {
        // AYN's vendor ID with another controller's name
        assert_eq!(key(&model(0x2020, 0x0111, "Xbox Wireless Controller")), "sent:Xbox Wireless Controller");
        // AYN's own controls are not re-sent, so they keep their IDs
        assert_eq!(key(&model(0x2020, 0x0111, "Odin Controller")), "2020:0111:Odin Controller");
        assert_eq!(key(&model(0x2020, 0x0111, " odin controller")), "2020:0111:odin controller");
        // And a re-sent one without a name has nothing to keep
        assert_eq!(key(&model(0x2020, 0x0111, "")), "2020:0111");
    }

    #[test]
    fn the_sent_key_needs_a_name() {
        assert_eq!(sent_key("Pro"), Some("sent:Pro".to_string()));
        assert_eq!(sent_key("  Pro  "), Some("sent:Pro".to_string()));
        assert_eq!(sent_key(""), None);
        assert_eq!(sent_key("   "), None);
    }

    #[test]
    fn the_old_key_is_the_name_alone() {
        assert_eq!(old_key(0x057e, 0x2009, "Pro"), "Pro");
        assert_eq!(old_key(0x057e, 0x2009, "  Pro "), "Pro");
        assert_eq!(old_key(0x057e, 0x2009, ""), "057e:2009");
    }

    // ---- read

    #[test]
    fn read_takes_the_model_s_own_setup() {
        let p = Prefs::new(&[("setup:057e:2009:Pro", "v1;2")]);
        assert_eq!(read(&|k| p.get(k), &model(0x057e, 0x2009, "Pro")).as_deref(), Some("v1;2"));
    }

    #[test]
    fn read_falls_back_to_the_old_key() {
        let p = Prefs::new(&[("setup:Pro", "old")]);
        assert_eq!(read(&|k| p.get(k), &model(0x057e, 0x2009, "Pro")).as_deref(), Some("old"));
        // And without a name, to the IDs
        let p = Prefs::new(&[("setup:057e:2009", "ids")]);
        assert_eq!(read(&|k| p.get(k), &model(0x057e, 0x2009, "")).as_deref(), Some("ids"));
        assert_eq!(read(&|k| p.get(k), &model(0x057e, 0x2009, "x")), None);
    }

    #[test]
    fn read_takes_the_re_sent_copy_when_it_changed_last() {
        let p = Prefs::new(&[
            ("setup:sent:Xbox", "sent"),
            ("last:setup:sent:Xbox", "sent"),
            ("by:setup:sent:Xbox", "045e:02ea:Xbox"),
            ("setup:045e:02ea:Xbox", "own"),
        ]);
        // "last:" says the copy under AYN's ID was the one written last, and it was written while this model came direct
        assert_eq!(read(&|k| p.get(k), &model(0x045e, 0x02ea, "Xbox")).as_deref(), Some("sent"));
    }

    #[test]
    fn read_leaves_the_re_sent_copy_when_another_model_came_direct_last() {
        let p = Prefs::new(&[
            ("setup:sent:Xbox", "sent"),
            ("last:setup:sent:Xbox", "sent"),
            ("by:setup:sent:Xbox", "045e:02ea:Other"),
            ("setup:045e:02ea:Xbox", "own"),
        ]);
        assert_eq!(read(&|k| p.get(k), &model(0x045e, 0x02ea, "Xbox")).as_deref(), Some("own"));
    }

    #[test]
    fn read_leaves_the_re_sent_copy_when_it_was_not_the_last_change() {
        let p = Prefs::new(&[("setup:sent:Xbox", "sent"), ("last:setup:sent:Xbox", "direct"), ("setup:045e:02ea:Xbox", "own")]);
        assert_eq!(read(&|k| p.get(k), &model(0x045e, 0x02ea, "Xbox")).as_deref(), Some("own"));
    }

    #[test]
    fn read_takes_the_re_sent_copy_without_a_by_entry() {
        let p = Prefs::new(&[("setup:sent:Xbox", "sent"), ("last:setup:sent:Xbox", "sent")]);
        assert_eq!(read(&|k| p.get(k), &model(0x045e, 0x02ea, "Xbox")).as_deref(), Some("sent"));
    }

    #[test]
    fn read_of_a_re_sent_pad_is_its_own_key() {
        // The pad AYN's service re-sends has its own key as the sent one, so "by:" is read and then its own key
        let p = Prefs::new(&[("setup:sent:Xbox", "sent")]);
        assert_eq!(read(&|k| p.get(k), &model(0x2020, 0x0111, "Xbox")).as_deref(), Some("sent"));
        assert_eq!(p.reads.borrow().as_slice(), ["by:setup:sent:Xbox", "setup:sent:Xbox"]);
    }

    // ---- write

    #[test]
    fn write_puts_the_own_key_and_nothing_else_without_a_name() {
        assert_eq!(write(&model(0x057e, 0x2009, ""), "v"), vec![("setup:057e:2009".to_string(), "v".to_string())]);
    }

    #[test]
    fn write_puts_the_own_key_and_the_sent_one() {
        let out = write(&model(0x045e, 0x02ea, "Xbox"), "v");
        assert_eq!(
            out,
            vec![
                ("setup:045e:02ea:Xbox".to_string(), "v".to_string()),
                ("setup:sent:Xbox".to_string(), "v".to_string()),
                ("last:setup:sent:Xbox".to_string(), "direct".to_string()),
                ("by:setup:sent:Xbox".to_string(), "045e:02ea:Xbox".to_string()),
            ]
        );
    }

    #[test]
    fn write_of_a_re_sent_pad_marks_itself() {
        // Its own key is the sent one, so the same key is put twice, as Java does, and "last:" says "sent"
        let out = write(&model(0x2020, 0x0111, "Xbox"), "v");
        assert_eq!(
            out,
            vec![
                ("setup:sent:Xbox".to_string(), "v".to_string()),
                ("setup:sent:Xbox".to_string(), "v".to_string()),
                ("last:setup:sent:Xbox".to_string(), "sent".to_string()),
            ]
        );
    }
}
