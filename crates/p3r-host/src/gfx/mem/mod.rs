//! The bookkeeping under placed memory: the tables and the arithmetic of the segments the GPU is given
//! (`vka_mem.c`). Nothing here touches Vulkan.
//!
//! A half open range, `[lo, hi)`, is the unit of all of them: a placed segment, a range the guest gave
//! back, a part of a pool, a piece of a file.

/// A half open range of addresses or bytes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Range {
    pub lo: u64,
    pub hi: u64,
}

pub mod budget;
#[cfg(all(target_os = "android", not(test)))]
pub mod capi;
pub mod held_log;
#[cfg(all(target_os = "android", not(test)))]
pub mod maps;
pub mod pend;
#[cfg(all(target_os = "android", not(test)))]
pub mod placed;
pub mod prot;
#[cfg(all(target_os = "android", not(test)))]
pub mod pools;
pub mod segs;
#[cfg(all(target_os = "android", not(test)))]
pub mod swap;
#[cfg(all(target_os = "android", not(test)))]
pub mod sys;
