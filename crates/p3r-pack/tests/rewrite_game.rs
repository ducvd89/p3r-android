//! The three modules of the player's own game file against the Python rewriter's files, byte for byte.
//! Skipped unless `P3R_GAME` (the game file), `P3R_PLANS` (the folder of plans), `P3R_REF` (the Python's
//! files) and `P3R_OUT` (a private folder to write into: the output is game content) are all set.

use p3r_pack::input::dump::Game;
use p3r_pack::rewrite;
use std::path::PathBuf;

const FILES: [&str; 8] = [
    "patched.bin",
    "fixups.tsv",
    "gates.tsv",
    "sites.tsv",
    "cuts.tsv",
    "changed.tsv",
    "obs.tsv",
    "orig.bin",
];

#[test]
fn the_games_modules_rewrite_as_the_python_does() {
    let var = |name| std::env::var_os(name).map(PathBuf::from);
    let (Some(game), Some(plans), Some(reference), Some(out)) = (
        var("P3R_GAME"),
        var("P3R_PLANS"),
        var("P3R_REF"),
        var("P3R_OUT"),
    ) else {
        return;
    };
    let game = Game::open(game.as_os_str().as_encoded_bytes()).unwrap();
    for name in rewrite::MODULES {
        let plan =
            rewrite::parse(&std::fs::read(plans.join(format!("{name}.plan"))).unwrap()).unwrap();
        rewrite::rewrite(&game.module(name).unwrap(), &plan, &out).unwrap();
        for ext in FILES {
            let file = format!("{name}.{ext}");
            // the contents are not printed: they are the game's
            assert!(
                std::fs::read(out.join(&file)).unwrap()
                    == std::fs::read(reference.join(&file)).unwrap(),
                "{file} differs"
            );
        }
    }
}
