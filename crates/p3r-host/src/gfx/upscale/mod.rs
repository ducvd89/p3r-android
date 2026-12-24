//! The upscalers that write a compute pass's output in place of the network's (`vka_dlss.c`).
//!
//! Two of them: FSR 1 (AMD's EASU over the whole work image, then RCAS) and Snapdragon's GSR 2 in
//! three passes (convert, activate, upscale) with RCAS after. [`params`] holds the tunes and the push
//! constants of every pass; [`live`] records the passes.

// The passes that read it are Android only, so on this machine every item of it is unused.
#[allow(dead_code)]
mod params;

// FSR 3.1: its numbers and tables are pure and tested here; its images, pipelines and evaluation are
// Android only.
pub mod fsr3;

#[cfg(all(target_os = "android", not(test)))]
pub(crate) mod live;
