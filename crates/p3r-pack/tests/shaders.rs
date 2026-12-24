//! Reads the selected shaders out of the player's own game file when `P3R_GAME` names it, and is skipped
//! without it. Nothing of the file is printed.

use p3r_pack::build::job;
use p3r_pack::input::dump::Game;
use p3r_pack::profile::Profile;
use p3r_pack::shaders::{self, facts, pairs, source};
use std::collections::BTreeSet;
use std::path::Path;

#[test]
fn every_selected_shader_loads_and_makes_a_job() {
    let Some(path) = std::env::var_os("P3R_GAME") else {
        return;
    };
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../legacy/dm/games/040091C0232EE000");
    let profile = Profile::load(&folder).unwrap();
    let rows = source::load_map(&folder).unwrap();
    let all: BTreeSet<&str> = rows.iter().map(|r| r.key.as_str()).collect();
    let seen = std::fs::read_to_string(folder.join("shader_seen.tsv")).unwrap();
    let want: BTreeSet<&str> = pairs::selection(&seen, &all).into_iter().collect();
    let paired = pairs::Pairs::load(&folder).unwrap();
    let keys = paired.build_keys(&want, &all);
    let answers = facts::load(&folder).unwrap();
    let game = Game::open(path.as_encoded_bytes()).unwrap();
    // `load` checks each shader's key against its bytes
    let loaded = shaders::load(&game, &profile, &keys).unwrap();
    assert_eq!(loaded.len(), keys.len());
    for (shader, key) in loaded.iter().zip(&keys) {
        assert_eq!(shader.key, *key);
        // the table says what the control section says
        assert_eq!(answers.get(*key).copied(), facts::of_control(shader).unwrap());
        job::make(shader, answers.get(*key), format!("{key}.bin")).unwrap();
    }
}
