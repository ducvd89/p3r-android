# Vietnamese translation

`vi.bin` is the Vietnamese translation of Persona 3 Reload by **Tổ Mèo Cam** (https://tomeocam.vn/game/persona-3-reload/), version 1.0.8.

It belongs to Tổ Mèo Cam and is used here with their permission (24 December 2026). It is not under this project's GPL licence: ask them before you use it anywhere else.

The file holds only what they changed in the game's English texts and in three fonts. It is no use without the game: the app reads the game's own part from the player's game file and joins the two on the device (`crates/p3r-pack/src/translation.rs`). Movies are not translated, and neither are ten text files that differ between the PC and the Switch 2 version.

A new version is made with `cargo run --release -p p3r-pack --example translation`; the top of that file says how.
