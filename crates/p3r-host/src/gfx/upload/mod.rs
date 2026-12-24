//! Scratch memory and the upload batches (`vka_dev.c`, "Scratch memory" and "Upload batches").
//!
//! [`blocks`] is the two open lists, the busy list and the idle budget, without a driver call: it
//! decides which block a request is handed from and in which order blocks are freed. [`live`] is the
//! Vulkan side: the blocks themselves, the upload batches recorded into command buffers of their own,
//! and the throttle that waits for the oldest of them.

pub mod blocks;
#[cfg(all(target_os = "android", not(test)))]
mod live;