//! Where the on-screen guide's two panels go. The game's picture may be any shape, with bars or without,
//! and its HUD scales with the picture, so everything here is measured in the game's own lines.

use crate::game::HudRoom;

/// The view the panels are in and the picture the game draws into it.
#[derive(Clone, Copy, Debug)]
pub struct Screen {
    pub view: (i32, i32),
    pub density: f32,
    pub output: (i32, i32),
    /// What the HUD leaves free at either side for a camera, in the output's pixels.
    pub cutout: i32,
}

/// In the view's pixels: from its right edge, from its top (`Panels::day`) or bottom (`Panels::fight`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub right: i32,
    pub edge: i32,
    pub wide: i32,
    pub highest: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Panels {
    /// Under the date.
    pub day: Place,
    /// Between the command wheel and the party list, as low as it can be.
    pub fight: Place,
}

/// Wider than this they are no easier to read (dp).
const DAY_WIDEST: f32 = 230.0;
const FIGHT_WIDEST: f32 = 300.0;

pub fn panels(s: Screen, hud: &HudRoom) -> Panels {
    let (vw, vh) = (s.view.0.max(1) as f32, s.view.1.max(1) as f32);
    let (ow, oh) = (s.output.0.max(1) as f32, s.output.1.max(1) as f32);
    let scale = (vw / ow).min(vh / oh);
    let (pw, ph) = (ow * scale, oh * scale);
    let (side, bar) = ((vw - pw) / 2.0, (vh - ph) / 2.0);
    // one line of the game's 1920 x 1080
    let line = scale * (ow / 1920.0).min(oh / 1080.0);
    let right = side + s.cutout.max(0) as f32 * scale;
    let place = |right: f32, edge: f32, wide: f32, highest: f32| Place {
        right: right.round() as i32,
        edge: edge.round() as i32,
        wide: wide.max(1.0).round() as i32,
        highest: highest.round() as i32,
    };
    // the wheel stays with the middle of the picture, the party list with its right edge
    let wheel = side + (pw - 1920.0 * line) / 2.0 + hud.wheel_right * line;
    let party = right + hud.party_wide * line;
    Panels {
        day: place(right + 20.0 * line, bar + hud.date_bottom * line, (576.0 * line).min(DAY_WIDEST * s.density), 0.42 * ph),
        fight: place(party, (100.0 * line - bar).max(8.0 * s.density), (vw - party - wheel).min(FIGHT_WIDEST * s.density), 0.42 * ph + bar),
    }
}

/// `w x h` as the host reads it; the game's own size without one.
fn output(text: Option<&str>) -> (i32, i32) {
    let size = text.and_then(|t| t.split_once('x')).and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)));
    size.filter(|&(w, h)| w > 0 && h > 0).unwrap_or((1920, 1080))
}

/// For Java, of the running game: right, top, width and greatest height of the day's panel, then right, bottom,
/// width and greatest height of the fight's.
pub fn text(view: (i32, i32), density: f32) -> String {
    let var = |name: &str| std::env::var(name).ok();
    let cutout = var("DM_UE_OUTPUT_CUTOUT").and_then(|c| c.parse().ok()).unwrap_or(0);
    let p = panels(Screen { view, density, output: output(var("DM_UE_OUTPUT").as_deref()), cutout }, &crate::game::HUD_ROOM);
    [p.day, p.fight].map(|p| format!("{}\t{}\t{}\t{}", p.right, p.edge, p.wide, p.highest)).join("\t")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::HUD_ROOM;
    use crate::settings::table::output_size;

    #[test]
    fn on_the_pocket_dmg() {
        let s = Screen { view: (1240, 1080), density: 2.25, output: (1240, 1080), cutout: 0 };
        let p = panels(s, &HUD_ROOM);
        assert_eq!(p.day, Place { right: 13, edge: 107, wide: 372, highest: 454 });
        assert_eq!(p.fight, Place { right: 178, edge: 65, wide: 462, highest: 454 });
        // 16:9 with bars: the date is lower by the bar, and the enemies go down into the other bar
        let p = panels(Screen { output: (1920, 1080), ..s }, &HUD_ROOM);
        assert_eq!((p.day.edge, p.day.wide), (298, 372));
        assert_eq!(p.fight.edge, 18);
    }

    /// On every shape, size, density and output: in the view, clear of the date, the wheel and the party.
    #[test]
    fn every_screen() {
        let mut seen = 0;
        for lines in [480, 720, 1080, 1440, 2160] {
            for (a, b) in [(1, 1), (31, 27), (4, 3), (3, 2), (16, 10), (16, 9), (18, 9), (20, 9), (21, 9), (32, 9)] {
                let view = (lines * a / b, lines);
                for choice in [0, 1080, 720, 480] {
                    let output = output_size(view, choice).unwrap_or((1920, 1080));
                    for density in [1.0, 2.25, 3.5] {
                        for cutout in [0, 90] {
                            let cutout = if choice == 0 { cutout } else { 0 };
                            check(Screen { view, density, output, cutout });
                            seen += 1;
                        }
                    }
                }
            }
        }
        assert_eq!(seen, 1200);
    }

    fn check(s: Screen) {
        let p = panels(s, &HUD_ROOM);
        let (vw, vh) = (s.view.0 as f32, s.view.1 as f32);
        let scale = (vw / s.output.0 as f32).min(vh / s.output.1 as f32);
        let line = scale * (s.output.0 as f32 / 1920.0).min(s.output.1 as f32 / 1080.0);
        let (side, bar) = ((vw - s.output.0 as f32 * scale) / 2.0, (vh - s.output.1 as f32 * scale) / 2.0);
        let near = |a: f32, b: f32| a >= b - 1.5;
        let camera = s.cutout as f32 * scale;
        let left = |p: Place| vw - (p.right + p.wide) as f32;
        for q in [p.day, p.fight] {
            assert!(q.right >= 0 && left(q) >= 0.0 && q.wide > 0, "{s:?} {q:?}");
            assert!(q.edge >= 0 && q.edge + q.highest <= s.view.1, "{s:?} {q:?}");
            assert!(near(q.right as f32, side + camera), "{s:?} {q:?}");
        }
        assert!(near(p.day.edge as f32, bar + HUD_ROOM.date_bottom * line), "{s:?} {p:?}");
        assert!(near(p.fight.right as f32, side + camera + HUD_ROOM.party_wide * line), "{s:?} {p:?}");
        assert!(near(left(p.fight), vw / 2.0 + (HUD_ROOM.wheel_right - 960.0) * line), "{s:?} {p:?}");
        // room to read: a third of the game's width without the camera's part, or all that helps
        assert!(p.fight.wide as f32 >= (600.0 * line - camera - 1.0).min(299.0 * s.density), "{s:?} {p:?}");
    }

    #[test]
    fn the_output_as_text() {
        assert_eq!(output(Some("1240x1080")), (1240, 1080));
        for none in [None, Some(""), Some("1240"), Some("0x5"), Some("axb")] {
            assert_eq!(output(none), (1920, 1080));
        }
        assert_eq!(text((1920, 1080), 2.0).split('\t').count(), 8);
    }
}
