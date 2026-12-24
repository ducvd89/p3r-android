use super::*;

fn screen(width: f32, height: f32, density: f32) -> Screen {
    Screen {
        width,
        height,
        density,
        left: 0.0,
        top: 0.0,
        right: 0.0,
        bottom: 0.0,
        corner: 0.0,
    }
}

const SCREENS: [(f32, f32, f32); 8] = [
    (1920.0, 1080.0, 2.625),
    (2400.0, 1080.0, 2.75),
    (2400.0, 1080.0, 3.0),
    (1280.0, 960.0, 2.0),
    (2560.0, 1600.0, 2.0),
    (1080.0, 2400.0, 3.0),
    (2176.0, 1812.0, 2.625),
    (1280.0, 720.0, 2.0),
];

fn overlaps(placed: &[f32]) -> Vec<(&'static str, &'static str)> {
    let rows: Vec<_> = placed.chunks_exact(ROW).enumerate().filter(|(_, r)| r[3] != 0.0).collect();
    let mut out = Vec::new();
    for (k, &(i, a)) in rows.iter().enumerate() {
        for &(j, b) in &rows[k + 1..] {
            if (a[0] - b[0]).hypot(a[1] - b[1]) < a[2] + b[2] {
                out.push((CONTROLS[i].0, CONTROLS[j].0));
            }
        }
    }
    out
}

#[test]
fn default_controls_are_large_apart_and_on_screen() {
    for (w, h, d) in SCREENS {
        let p = arrange(screen(w, h, d), 100, &unchanged());
        assert_eq!(overlaps(&p), [], "{w}x{h} at {d}");
        for (i, r) in p.chunks_exact(ROW).enumerate() {
            assert!(r[2] * 2.0 >= 48.0 * d, "{} too small on {w}x{h}: {}", CONTROLS[i].0, r[2] * 2.0 / d);
            assert!(
                r[0] - r[2] >= -0.5 && r[0] + r[2] <= w + 0.5 && r[1] - r[2] >= -0.5 && r[1] + r[2] <= h + 0.5,
                "{}",
                CONTROLS[i].0
            );
        }
    }
}

#[test]
fn every_size_keeps_the_controls_apart() {
    for (w, h, d) in SCREENS {
        for size in [60, 80, 120, 150] {
            assert_eq!(overlaps(&arrange(screen(w, h, d), size, &unchanged())), [], "{w}x{h} at {d}, {size} %");
        }
    }
}

#[test]
fn insets_and_round_corners_push_controls_inwards() {
    let mut s = screen(2400.0, 1080.0, 3.0);
    let plain = arrange(s, 100, &unchanged());
    (s.left, s.corner) = (120.0, 100.0);
    let p = arrange(s, 100, &unchanged());
    assert!(p[0] - p[2] >= 120.0 && p[0] > plain[0]); // zl clears the cut-out
    assert!(p[2 * ROW] + p[2 * ROW + 2] <= 2400.0 - 30.0 && p[2 * ROW] < plain[2 * ROW]); // zr clears the corner
}

#[test]
fn the_host_gets_the_shown_controls_without_the_menu() {
    let p = arrange(screen(1920.0, 1080.0, 2.625), 100, &unchanged());
    let h = host_controls(&p, 1920.0, 1080.0);
    assert_eq!(h.len(), 13 * 6);
    assert_eq!(&h[..3], &[0.0, 256.0, 0.0]);
    let mut change = unchanged();
    change[13 * ROW + 3] = 1.0; // l3 shown
    change[3] = 0.0; // zl hidden
    let h = host_controls(&arrange(screen(1920.0, 1080.0, 2.625), 100, &change), 1920.0, 1080.0);
    assert_eq!(h.len(), 13 * 6);
    assert_eq!(h[1], 64.0);
}

#[test]
fn a_changed_layout_is_stored_and_read_back() {
    let mut change = unchanged();
    change[..ROW].copy_from_slice(&[0.25, 0.5, 1.3, 0.0]);
    change[6] = 1.1;
    let back = decode(&encode(&change));
    assert_eq!(encode(&back), encode(&change));
    assert_eq!(&back[..ROW], &[0.25, 0.5, 1.3, 0.0]);
    assert!(back[4].is_nan() && back[6] == 1.1);
    assert_eq!(encode(&unchanged()), "");
}

#[test]
fn an_earlier_layout_carries_over_from_the_closest_screen() {
    let all = r#"{"format":"peanuts-controls","version":1,"screens":{
        "20x9":{"controls":[{"id":"a","x":0.5,"y":0.25,"size":1.5,"shown":true},{"id":"home","x":0.1,"y":0.2,"shown":true},{"id":"extra1","x":0,"y":0}]},
        "8x6":{"controls":[{"id":"a","x":0.9,"y":0.9,"shown":false}]},
        "9x20":{"controls":[]}}}"#;
    let wide = carry("", all, 2400.0, 1080.0).unwrap();
    assert_eq!(&wide[9 * ROW..10 * ROW], &[0.5, 0.25, 1.5, 1.0]);
    assert_eq!(&wide[15 * ROW..15 * ROW + 2], &[0.1, 0.2]);
    assert_eq!(&carry("", all, 1280.0, 960.0).unwrap()[9 * ROW..10 * ROW], &[0.9, 0.9, 1.0, 0.0]);
    assert!(carry("", "not a layout", 2400.0, 1080.0).is_none());
}

/// Writes the default layout for the picture renderer: `P3R_TOUCH_DUMP=<folder>`.
#[test]
fn dump() {
    let Ok(dir) = std::env::var("P3R_TOUCH_DUMP") else { return };
    for (w, h, d) in SCREENS {
        for size in [100, 150] {
            let p = arrange(screen(w, h, d), size, &unchanged());
            let text = p.map(|v| v.to_string()).join(" ");
            std::fs::write(format!("{dir}/{w}x{h}_{d}_{size}.txt"), text).unwrap();
        }
    }
}

/// The Switch's button numbers (HidNpadButton), and the order `dev.p3r.touch.Painter` draws in.
#[test]
fn each_control_presses_its_own_button() {
    let want = [
        ("a", 0),
        ("b", 1),
        ("x", 2),
        ("y", 3),
        ("l3", 4),
        ("r3", 5),
        ("l", 6),
        ("r", 7),
        ("zl", 8),
        ("zr", 9),
        ("plus", 10),
        ("minus", 11),
    ];
    for (name, bit) in want {
        let c = CONTROLS.iter().find(|c| c.0 == name).unwrap();
        assert_eq!((c.1, c.2), (BUTTON, 1 << bit), "{name}");
    }
    assert_eq!(CONTROLS.iter().find(|c| c.0 == "dpad").unwrap().2, 0xf << 12);
    let drawn = ["zl", "l", "zr", "r", "minus", "plus", "stick_l", "dpad", "stick_r", "a", "b", "x", "y", "l3", "r3", "menu"];
    assert_eq!(CONTROLS.map(|c| c.0), drawn);
}

#[test]
fn the_host_gets_fractions_of_the_screen() {
    let mut placed = [0.0; COUNT * ROW];
    placed[9 * ROW..10 * ROW].copy_from_slice(&[1500.0, 250.0, 50.0, 1.0]);
    assert_eq!(host_controls(&placed, 2000.0, 1000.0), [0.0, 1.0, 0.0, 0.75, 0.25, 0.05]);
}

#[test]
fn a_layout_made_for_the_other_orientation_is_not_carried() {
    let doc = r#"{"screens":{"9x16":{"controls":[{"id":"a","x":0.5,"y":0.5}]}}}"#;
    assert!(carry("", doc, 900.0, 1600.0).is_some());
    assert!(carry("", doc, 1010.0, 1000.0).is_none());
}
