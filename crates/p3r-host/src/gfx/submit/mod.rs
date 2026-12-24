//! Submissions to the one queue, and the timelines the host signals (`vka_dev.c`, "Host-signalled
//! timelines").
//!
//! Some drivers turn a zero-timeout status query into a wait for the GPU, and their timelines are
//! emulated: each operation on one first collects the finished points while it holds the timeline's
//! lock, so a submission that signals a value waits there for the whole GPU. On such a driver the GPU
//! signals no timeline: a submission that would signal a value gets a fence, and the signal thread
//! waits for those fences in queue order and signals the value on the host. [`ring`] is the queue
//! between the submitting threads and that thread; [`live`] is the Vulkan side of it, with the
//! submissions themselves.

pub mod ring;

#[cfg(all(target_os = "android", not(test)))]
pub mod live;
