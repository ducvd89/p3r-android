//! The GPU's gates (`vka_dev.c`, "Gates"): the GPU waits for an event word the CPU sets.
//!
//! The replay records the waiting work at once and its next submission waits for a value of the gate
//! semaphore, so the recording overlaps the GPU's earlier work and the GPU still runs the work only
//! once the word holds. [`line`] is the ring of gates and the ban list, pure; [`live`] is the mutex,
//! the two condvars, the gate thread and the Vulkan calls around them.

pub mod line;

#[cfg(all(target_os = "android", not(test)))]
pub mod live;