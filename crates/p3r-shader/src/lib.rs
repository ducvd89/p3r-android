//! The shader translator: the game's NVN2 shader programs to SPIR-V and the library the host reads.

pub mod accessor;
pub mod ast;
pub mod decode;
pub mod defs;
pub mod dump;
pub mod emit;
pub mod error;
pub mod helpers;
pub mod ir;
pub mod job;
pub mod library;
pub mod net_map;
pub mod opt;
pub mod passes;
pub mod resources;
pub mod spirv;
pub mod spv;
pub mod ssa;
pub mod transform;
pub mod translate;
pub mod types;

pub use error::{Error, Result};
