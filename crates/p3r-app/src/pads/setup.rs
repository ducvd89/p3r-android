//! One controller model's own setup: its layout, its button map, its sticks and its rumble, as the app keeps and reads it back.

/// The rumble strength by index: off, weak, normal, strong.
pub const RUMBLE: [f32; 4] = [0.0, 0.5, 1.0, 1.5];
/// What the page calls each rumble strength.
pub const RUMBLE_NAMES: [&str; 4] = ["Off", "Weak", "Normal", "Strong"];

/// One controller model's setup, as PadSetup's fields.
#[derive(Clone, Debug, PartialEq)]
pub struct Setup {
    /// The layout its face buttons are labelled in (0 unknown, 1 Xbox, 2 Nintendo, 3 PlayStation).
    pub layout: i32,
    /// A is the button labelled A (or the bottom one) rather than the one on the right, as on a Switch.
    pub a_by_label: bool,
    /// The button map in the host's DM_PAD_MAP form, "" for the default.
    pub map: String,
    /// Each stick's dead zone, 0..0.9, or -1 for the default (10 %).
    pub dead_left: f32,
    pub dead_right: f32,
    /// Each stick's range, 0.5..1.5.
    pub range_left: f32,
    pub range_right: f32,
    /// The rumble strength, 0..3.
    pub rumble: i32,
    /// The set-up ran to its end.
    pub set_up: bool,
}

impl Default for Setup {
    fn default() -> Self {
        Setup {
            layout: 0,
            a_by_label: true,
            map: String::new(),
            dead_left: -1.0,
            dead_right: -1.0,
            range_left: 1.0,
            range_right: 1.0,
            rumble: 2,
            set_up: false,
        }
    }
}

impl Setup {
    /// The factor on the game's rumble this setup rumbles at.
    pub fn rumble_gain(&self) -> f32 {
        RUMBLE[self.rumble.clamp(0, 3) as usize]
    }

    /// What the page calls this rumble strength.
    pub fn rumble_name(&self) -> &'static str {
        RUMBLE_NAMES[self.rumble.clamp(0, 3) as usize]
    }

    /// The stored form, "v1;…".
    pub fn encode(&self) -> String {
        format!(
            "v1;{};{};{:.2};{:.2};{:.2};{:.2};{};{};{}",
            self.layout,
            i32::from(self.a_by_label),
            self.dead_left,
            self.dead_right,
            self.range_left,
            self.range_right,
            self.rumble,
            i32::from(self.set_up),
            self.map
        )
    }

    /// A stored setup; the defaults when it cannot be read.
    pub fn decode(s: &str) -> Setup {
        Self::read(s).unwrap_or_default()
    }

    fn read(s: &str) -> Option<Setup> {
        // the map comes last and holds whatever is left
        let f: Vec<&str> = s.strip_prefix("v1;")?.splitn(9, ';').collect();
        let &[layout, a_by_label, dead_left, dead_right, range_left, range_right, rumble, set_up, map] = f.as_slice() else {
            return None;
        };
        Some(Setup {
            layout: layout.parse().ok()?,
            a_by_label: a_by_label != "0",
            map: map.to_string(),
            dead_left: dead_zone(dead_left)?,
            dead_right: dead_zone(dead_right)?,
            range_left: range(range_left)?,
            range_right: range(range_right)?,
            rumble: rumble.parse::<i32>().ok()?.clamp(0, 3),
            set_up: set_up == "1",
        })
    }
}

/// Any negative value stands for the default.
fn dead_zone(s: &str) -> Option<f32> {
    let v: f32 = s.parse().ok()?;
    Some(if v < 0.0 { -1.0 } else { v.min(0.9) })
}

fn range(s: &str) -> Option<f32> {
    Some(s.parse::<f32>().ok()?.max(0.5).min(1.5))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_setup_keeps_its_stored_form() {
        assert_eq!(Setup::default().encode(), "v1;0;1;-1.00;-1.00;1.00;1.00;2;0;");
        for stored in [
            "v1;0;1;-1.00;-1.00;1.00;1.00;2;0;",
            "v1;2;0;0.15;0.90;0.50;1.50;3;1;BUTTON_A=A,BUTTON_B=B",
            "v1;1;1;0.05;0.10;1.25;0.75;0;0;a;b",
        ] {
            assert_eq!(Setup::decode(stored).encode(), stored);
        }
    }

    #[test]
    fn values_out_of_range_are_cut() {
        let s = Setup::decode("v1;9;1;-0.30;2.00;0.10;9.00;7;1;");
        assert_eq!((s.dead_left, s.dead_right, s.range_left, s.range_right, s.rumble), (-1.0, 0.9, 0.5, 1.5, 3));
        assert_eq!(Setup::decode("v1;0;1;0;0;1;1;-4;0;").rumble_name(), "Off");
    }

    #[test]
    fn what_cannot_be_read_gives_the_defaults() {
        for stored in [
            "",
            "v2;0;1;0;0;1;1;2;0;",
            "v1;0;1;0;0;1;1;2;0",
            "v1;x;1;0;0;1;1;2;0;",
            "v1;0;1;;0;1;1;2;0;",
            "v1;0;1;0;0;1;1;2.5;0;m",
        ] {
            assert_eq!(Setup::decode(stored), Setup::default(), "{stored}");
        }
    }

    #[test]
    fn rumble() {
        let s = Setup { rumble: 1, ..Setup::default() };
        assert_eq!((s.rumble_gain(), s.rumble_name()), (0.5, "Weak"));
    }
}
