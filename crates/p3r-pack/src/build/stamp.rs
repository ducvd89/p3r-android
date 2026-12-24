//! What a library says it was built by and from: the version names the host checks in its header, the
//! profile's inputs digest the launcher compares (`inputs.tsv`), both as the original tools computed them.

use crate::input::{Error, Result};
use crate::profile::Profile;
use crate::sha256;
use std::io::Read;
use std::path::Path;

// The versions of the translator chain the host and the launcher were built with. They were hashes of the
// original tools' files; the output is byte for byte the same, so they stay. The tests below fail when the
// headers move.
pub const CHAIN: &str = "049826e0c4a1";
pub const VK_CHAIN: &str = "b0bfb3a2e3ba";
pub const ABI: &str = "288a138fa7d1";
pub const GAME: &str = "040091C0232EE000";

pub const LIB_FILE: &str = "dmsh_vk.lib";
pub const STAMP_FILE: &str = "inputs.tsv";

const INPUT_TABLES: [&str; 8] =
    ["shader_facts.tsv", "shader_map.tsv", "shader_map.tsv.conflicts.tsv", "shader_pairs.tsv", "pso_pairs.tsv", "bf_want.tsv", "geo_mesh.tsv", "dual_want.tsv"];

/// The digest of the profile's inputs to the library: its shader tables (a missing one counts as such) and
/// its `nvn_*` / `shader_*` rows. The APK carries the same number (`Profile.shaderInputs`).
pub fn inputs(profile: &Profile) -> Result<String> {
    let mut h = sha256::Sha256::new();
    for name in INPUT_TABLES {
        h.update(format!("game/{name}\0").as_bytes());
        match std::fs::read(profile.folder.join(name)) {
            Ok(bytes) => h.update(&bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => h.update(b"missing"),
            Err(e) => return Err(Error(format!("cannot read the profile's {name}: {e}"))),
        }
        h.update(b"\0");
    }
    for (key, values) in profile.all() {
        if key.starts_with("nvn_") || key.starts_with("shader_") {
            h.update(format!("{key}\t{}\n", values.join("\t")).as_bytes());
        }
    }
    Ok(h.finish()[..6].iter().map(|b| format!("{b:02x}")).collect())
}

pub fn lib_dir_name() -> String {
    format!("v-{VK_CHAIN}")
}

/// Written beside the library, whole or not at all.
pub fn write(dir: &Path, inputs: &str) -> Result<()> {
    let text = format!("# the game and the profile inputs this library was built from (dm/gfx/tools/dmsh_chain.py inputs)\ngame\t{GAME}\ninputs\t{inputs}\n");
    let tmp = dir.join(format!("{STAMP_FILE}.tmp"));
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, dir.join(STAMP_FILE))?;
    Ok(())
}

/// The header's names, for a library file: (chain, vk chain, game, inputs, abi).
pub fn header(lib: &Path) -> Option<[String; 5]> {
    let mut h = [0u8; 128];
    std::fs::File::open(lib).ok()?.read_exact(&mut h).ok()?;
    if h[..4] != *b"MSVK" || h[4..8] != [1, 0, 0, 0] {
        return None;
    }
    let field = |at: usize, n: usize| String::from_utf8_lossy(&h[at..at + n]).trim_end_matches('\0').to_string();
    Some([field(8, 16), field(24, 16), field(40, 16), field(56, 16), field(116, 12)])
}

/// Whether `dir` holds a finished library of these versions and inputs.
pub fn current(dir: &Path, inputs: &str) -> bool {
    header(&dir.join(LIB_FILE)).is_some_and(|[chain, vk, game, built, abi]| chain == CHAIN && vk == VK_CHAIN && game == GAME && built == inputs && abi == ABI)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_versions_are_the_headers() {
        let vk = include_str!("../../../../legacy/dm/gfx/nvn/dmsh_chain_vk.h");
        assert!(vk.contains(&format!("#define DMSH_VK_CHAIN \"{VK_CHAIN}\"")));
        assert!(vk.contains(&format!("#define DMSH_VK_ABI \"{ABI}\"")));
        let chain = include_str!("../../../../legacy/dm/gfx/nvn/dmsh_chain.h");
        assert!(chain.contains(&format!("#define DMSH_CHAIN \"{CHAIN}\"")));
    }

    #[test]
    fn the_profile_of_this_game_has_the_digest_the_original_gave_it() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../legacy/dm/games/040091C0232EE000");
        assert_eq!(inputs(&Profile::load(&dir).unwrap()).unwrap(), "0273b6283b6f");
    }
}
