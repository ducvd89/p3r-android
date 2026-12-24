//! Button maps: the host's DM_PAD_MAP text, and the face layouts the menu swaps between.

use super::trim;

/// The Android button names a map can name, in the host's order.
const SOURCES: [&str; 18] = [
    "BUTTON_A",
    "BUTTON_B",
    "BUTTON_X",
    "BUTTON_Y",
    "BUTTON_L1",
    "BUTTON_R1",
    "BUTTON_L2",
    "BUTTON_R2",
    "BUTTON_THUMBL",
    "BUTTON_THUMBR",
    "BUTTON_START",
    "BUTTON_SELECT",
    "DPAD_UP",
    "DPAD_DOWN",
    "DPAD_LEFT",
    "DPAD_RIGHT",
    "BUTTON_C",
    "BUTTON_Z",
];
/// The host's default by position: Android's bottom / right / left / top are the Switch's B / A / Y / X; C and Z press nothing.
const BY_POSITION: [i32; 18] = [1, 0, 3, 2, 6, 7, 8, 9, 4, 5, 10, 11, 13, 15, 12, 14, -1, -1];
/// The Switch buttons a map can name, by DM_BTN_* bit.
const SWITCH: [&str; 16] = ["A", "B", "X", "Y", "LS", "RS", "L", "R", "ZL", "ZR", "PLUS", "MINUS", "LEFT", "UP", "RIGHT", "DOWN"];
/// The face buttons, as the menu's face layout swaps them.
const FACE: [&str; 4] = ["BUTTON_A", "BUTTON_B", "BUTTON_X", "BUTTON_Y"];
/// The android.view.KeyEvent numbers of SOURCES.
const KEYCODES: [i32; 18] = [96, 97, 99, 100, 102, 103, 104, 105, 106, 107, 108, 109, 19, 20, 21, 22, 98, 101];
/// The A / B keys of the confirm-back pair.
const KEY_A: i32 = 96;
const KEY_B: i32 = 97;

/// The face-button map of an Xbox-labelled pad.
pub const MAP_XBOX: &str = "BUTTON_A=A,BUTTON_B=B,BUTTON_X=X,BUTTON_Y=Y";
/// The face-button map of a Nintendo-labelled pad.
pub const MAP_NINTENDO: &str = "BUTTON_A=B,BUTTON_B=A,BUTTON_X=Y,BUTTON_Y=X";

/// Java's String.split(","): the parts, without the empty ones at the end.
fn split(s: &str) -> Vec<&str> {
    let mut parts: Vec<&str> = s.split(',').collect();
    while parts.last() == Some(&"") {
        parts.pop();
    }
    parts
}

fn source(name: &str) -> Option<usize> {
    SOURCES.iter().position(|s| *s == name)
}

/// The target of a name: NONE for "NONE", its bit for a Switch button, None for a name that is not one.
fn switch_button(name: &str) -> Option<i32> {
    if name == "NONE" {
        return Some(-1);
    }
    SWITCH.iter().position(|s| *s == name).map(|i| i as i32)
}

/// A map: each source's target, and whether the spec gave it one.
struct Map {
    target: [i32; 18],
    set: [bool; 18],
}

/// The default the host applies without a map: by position, or with labelled 1 or 2 (Xbox button label swap) A and B by label, and with 1 also X and Y.
fn defaults(labelled: i32) -> Map {
    let mut m = Map {
        target: BY_POSITION,
        set: [false; 18],
    };
    if labelled == 1 || labelled == 2 {
        m.target[0] = 0;
        m.target[1] = 1;
    }
    if labelled == 1 {
        m.target[2] = 2;
        m.target[3] = 3;
    }
    m
}

/// A stored spec over the default for labelled: entries it cannot read are left out.
fn parse(spec: &str, labelled: i32) -> Map {
    let mut m = defaults(labelled);
    for e in split(spec) {
        let Some(eq) = e.find('=') else { continue };
        let (Some(s), Some(t)) = (source(trim(&e[..eq])), switch_button(trim(&e[eq + 1..]))) else {
            continue;
        };
        m.target[s] = t;
        m.set[s] = true;
    }
    m
}

/// The keys that press a D-pad direction, which the confirm-back pair skips.
fn is_dpad(k: i32) -> bool {
    k == 19 || k == 20 || k == 21 || k == 22
}

/// The A / B keys the in-game panel confirms and goes back with: the first source that presses the Switch's A and then B, each falling back to the other
/// when the map gives none.
pub fn confirm_back(spec: &str) -> [i32; 2] {
    let m = parse(spec, 0);
    let mut a = -1;
    let mut b = -1;
    for (i, &k) in KEYCODES.iter().enumerate() {
        if is_dpad(k) || k == 102 || k == 103 {
            continue; // the D-pad and the shoulder keys are not a confirm / back pair
        }
        if m.target[i] == 0 && a < 0 {
            a = k;
        }
        if m.target[i] == 1 && b < 0 {
            b = k;
        }
    }
    if a < 0 {
        a = if b != KEY_B { KEY_B } else { KEY_A };
    }
    if b < 0 {
        b = if a != KEY_A { KEY_A } else { KEY_B };
    }
    [a, b]
}

/// The face-button layout a map puts the four face buttons in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Face {
    Xbox,
    Nintendo,
}

impl Face {
    /// The map that says it.
    pub fn map(self) -> &'static str {
        match self {
            Face::Xbox => MAP_XBOX,
            Face::Nintendo => MAP_NINTENDO,
        }
    }
}

/// A map's entries, in the order they come: a key that comes twice keeps its first place and takes the later value.
fn entries(map: &str) -> Vec<(&str, &str)> {
    let mut e: Vec<(&str, &str)> = Vec::new();
    for kv in split(map) {
        let Some(i) = kv.find('=') else { continue };
        if i == 0 {
            continue; // "=B" names no key
        }
        let (k, v) = (trim(&kv[..i]), trim(&kv[i + 1..]));
        match e.iter_mut().find(|(ek, _)| *ek == k) {
            Some(slot) => *slot = (k, v),
            None => e.push((k, v)),
        }
    }
    e
}

fn value_of<'a>(e: &[(&'a str, &'a str)], k: &str) -> Option<&'a str> {
    e.iter().find(|(ek, _)| *ek == k).map(|(_, v)| *v)
}

/// Whether the map names any of the four face buttons.
pub fn has_face(map: &str) -> bool {
    let e = entries(map);
    FACE.iter().any(|k| value_of(&e, k).is_some())
}

/// MAP_XBOX or MAP_NINTENDO when the map's face buttons are one of them ("" or none set: the positional default, Nintendo), else None.
pub fn face(map: &str) -> Option<Face> {
    if !has_face(map) {
        return Some(Face::Nintendo);
    }
    let e = entries(map);
    for f in [Face::Xbox, Face::Nintendo] {
        let w = entries(f.map());
        if FACE.iter().all(|k| value_of(&w, k) == value_of(&e, k)) {
            return Some(f);
        }
    }
    None
}

/// The map with its face buttons replaced by those of f, its other entries kept after them.
pub fn with_face(map: &str, f: Face) -> String {
    let mut e = entries(map);
    e.retain(|(k, _)| !FACE.contains(k));
    let mut s = String::new();
    for (k, v) in entries(f.map()) {
        if !s.is_empty() {
            s.push(',');
        }
        s.push_str(k);
        s.push('=');
        s.push_str(v);
    }
    for (k, v) in e {
        s.push(',');
        s.push_str(k);
        s.push('=');
        s.push_str(v);
    }
    s
}

/// Two maps joined, an empty one left out: the second's entries come last and win, as in the host.
pub fn over(first: &str, own: &str) -> String {
    if first.is_empty() {
        return own.to_string();
    }
    if own.is_empty() {
        return first.to_string();
    }
    format!("{first},{own}")
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- trim and split, as Java does them

    #[test]
    fn trim_cuts_every_character_up_to_u_0020() {
        assert_eq!(trim("\u{1f} x \u{1f}"), "x");
        assert_eq!(trim("\t\n x\r "), "x");
        assert_eq!(trim(" x "), " x "); // U+00A0 is above U+0020, so Java's trim leaves it
        assert_eq!(trim(""), "");
    }

    #[test]
    fn split_drops_the_empty_parts_at_the_end() {
        assert_eq!(split("a,b"), vec!["a", "b"]);
        assert_eq!(split("a,b,"), vec!["a", "b"]);
        assert_eq!(split("a,,b"), vec!["a", "", "b"]);
        assert_eq!(split(","), Vec::<&str>::new());
        assert_eq!(split(""), Vec::<&str>::new());
        assert_eq!(split(",a"), vec!["", "a"]);
    }

    // ---- confirm_back

    #[test]
    fn confirm_back_is_a_and_b_without_a_map() {
        // The default by position: BUTTON_B presses the Switch's A and BUTTON_A presses its B
        assert_eq!(confirm_back(""), [97, 96]);
        assert_eq!(confirm_back("BUTTON_L1=L"), [97, 96]);
    }

    #[test]
    fn confirm_back_takes_the_first_source_that_presses_a_and_then_b() {
        // BUTTON_C is the seventeenth source: it presses A only when no earlier one does
        assert_eq!(confirm_back("BUTTON_A=NONE,BUTTON_B=NONE,BUTTON_X=NONE,BUTTON_Y=NONE,BUTTON_C=A"), [98, 96]);
        assert_eq!(confirm_back("BUTTON_A=NONE,BUTTON_B=NONE,BUTTON_X=NONE,BUTTON_Y=NONE,BUTTON_C=NONE,BUTTON_Z=B"), [97, 101]);
    }

    #[test]
    fn confirm_back_skips_the_dpad_and_the_shoulders() {
        // DPAD_UP presses A and BUTTON_START presses B, but neither is a confirm / back key
        assert_eq!(confirm_back("BUTTON_A=NONE,BUTTON_B=NONE,DPAD_UP=A,BUTTON_START=B"), [97, 108]);
        assert_eq!(confirm_back("BUTTON_A=NONE,BUTTON_B=NONE,BUTTON_L1=A,BUTTON_R1=B"), [97, 96]);
    }

    #[test]
    fn confirm_back_falls_back_to_the_other_key() {
        // No source presses A: B is taken for A, and then A for B
        assert_eq!(confirm_back("BUTTON_A=NONE,BUTTON_B=NONE"), [97, 96]);
        // No source presses B: A is taken for B
        assert_eq!(confirm_back("BUTTON_A=A,BUTTON_B=NONE"), [96, 97]);
    }

    #[test]
    fn confirm_back_skips_what_it_cannot_read() {
        // A source that is not one, a target that is not one, no '=' at all, and an empty entry
        assert_eq!(confirm_back("BUTTON_Q=A,=B,DPAD_UP=A,BUTTON_A="), [97, 96]);
        assert_eq!(confirm_back("BUTTON_A = A"), [96, 97]); // spaces are trimmed
        assert_eq!(confirm_back("BUTTON_A=A,BUTTON_A=B"), [97, 96]); // the later entry wins
    }

    // ---- entries, as SoloMenu's do

    #[test]
    fn entries_keep_the_first_place_and_the_later_value() {
        let e = entries("BUTTON_A=A,BUTTON_B=B,BUTTON_A=X");
        assert_eq!(e, vec![("BUTTON_A", "X"), ("BUTTON_B", "B")]);
    }

    #[test]
    fn entries_leave_out_what_has_no_key() {
        assert_eq!(entries(""), Vec::<(&str, &str)>::new());
        assert_eq!(entries("=A"), Vec::<(&str, &str)>::new());
        assert_eq!(entries("BUTTON_A"), Vec::<(&str, &str)>::new());
        assert_eq!(entries("BUTTON_A="), vec![("BUTTON_A", "")]);
        assert_eq!(entries(" BUTTON_A = A "), vec![("BUTTON_A", "A")]);
    }

    // ---- the face layout

    #[test]
    fn face_is_nintendo_without_a_face_button() {
        assert_eq!(face(""), Some(Face::Nintendo));
        assert_eq!(face("BUTTON_L1=L"), Some(Face::Nintendo));
        // A face button that is named but not as in either map is neither
        assert_eq!(face("BUTTON_A="), None);
    }

    #[test]
    fn face_reads_the_two_maps() {
        assert_eq!(face(MAP_XBOX), Some(Face::Xbox));
        assert_eq!(face(MAP_NINTENDO), Some(Face::Nintendo));
        // Other entries do not matter, and spaces are trimmed
        assert_eq!(face("BUTTON_L1=L,BUTTON_A = A,BUTTON_B=B,BUTTON_X=X,BUTTON_Y=Y"), Some(Face::Xbox));
        // A face button left out is not the map's
        assert_eq!(face("BUTTON_A=A,BUTTON_B=B,BUTTON_X=X"), None);
        assert_eq!(face("BUTTON_A=A,BUTTON_B=A,BUTTON_X=X,BUTTON_Y=Y"), None);
    }

    #[test]
    fn has_face_needs_one_of_the_four() {
        assert!(has_face("BUTTON_Y=Y"));
        assert!(!has_face("BUTTON_C=Z")); // C and Z are not face buttons
        assert!(!has_face("BUTTON_L1=L"));
        assert!(!has_face(""));
    }

    #[test]
    fn with_face_puts_the_face_first_and_keeps_the_rest() {
        assert_eq!(with_face("BUTTON_L1=L", Face::Xbox), "BUTTON_A=A,BUTTON_B=B,BUTTON_X=X,BUTTON_Y=Y,BUTTON_L1=L");
        assert_eq!(
            with_face("BUTTON_A=Z,BUTTON_L1=L", Face::Nintendo),
            "BUTTON_A=B,BUTTON_B=A,BUTTON_X=Y,BUTTON_Y=X,BUTTON_L1=L"
        );
        assert_eq!(with_face("", Face::Xbox), MAP_XBOX);
    }

    #[test]
    fn over_joins_and_leaves_out_an_empty_one() {
        assert_eq!(over("BUTTON_A=A", "BUTTON_B=B"), "BUTTON_A=A,BUTTON_B=B");
        assert_eq!(over("", "BUTTON_B=B"), "BUTTON_B=B");
        assert_eq!(over("BUTTON_A=A", ""), "BUTTON_A=A");
        assert_eq!(over("", ""), "");
    }
}
