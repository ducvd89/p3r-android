//! The rewrites of a translated SPIR-V module, each one the twin of a function of vk_android_spv.py and word for word
//! the same output: ids are taken in the order the Python takes them, so the order of the calls here is part of the result.

pub mod caps;
pub mod io;
pub mod module;
pub mod offsets;
pub mod promote;
pub mod rawload;
pub mod shuffle;
