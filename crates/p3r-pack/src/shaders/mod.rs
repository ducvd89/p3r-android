//! The game's shaders: read from the game file at the places the profile's `shader_map.tsv` records, or
//! from the folder the running game saves the ones it lacks into.

pub mod capture;
pub mod facts;
pub mod pairs;
pub mod record;
pub mod source;

pub use capture::load_captures;
pub use source::{load, load_each};

/// The stage of a shader, as the package names of the split have it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Vertex,
    Hull,
    Domain,
    Geometry,
    Pixel,
    Compute,
}

impl Stage {
    const ALL: [(Stage, &'static str, &'static str); 6] = [
        (Stage::Vertex, "vs", "vertex"),
        (Stage::Hull, "hs", "hull"),
        (Stage::Domain, "ds", "domain"),
        (Stage::Geometry, "gs", "geometry"),
        (Stage::Pixel, "ps", "pixel"),
        (Stage::Compute, "cs", "compute"),
    ];

    /// "vs", "ps", ...: the translator job's word and the start of the package's name.
    pub fn short(self) -> &'static str {
        Stage::ALL[self as usize].1
    }

    /// The word of `shader_map.tsv`'s third column.
    pub fn from_name(name: &str) -> Option<Stage> {
        Stage::ALL.iter().find(|s| s.2 == name).map(|s| s.0)
    }
}

/// One shader as the game has it.
#[derive(Clone, Debug, PartialEq)]
pub struct Shader {
    /// 16 hex digits: `record::key`.
    pub key: String,
    pub stage: Stage,
    /// The control section.
    pub ctl: Vec<u8>,
    /// The code area.
    pub code: Vec<u8>,
}
