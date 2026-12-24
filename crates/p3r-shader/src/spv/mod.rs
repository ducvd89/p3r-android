//! A SPIR-V module builder with the same id and word order as the C# `Spv.Generator` it replaces.
//!
//! The words must match byte for byte, so the rules of the original are kept even where odd; see README.md.

mod builder;
mod spec;

pub use builder::{Id, Literal, Module, VERSION_1_3, VERSION_1_4};
pub use spec::*;
