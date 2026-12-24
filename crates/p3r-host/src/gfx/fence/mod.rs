//! The fence ledger and the completion thread (`vka_dev.c`, "Fences" and "GPU hangs").
//!
//! A submission reserves a fence when the game submits and posts its CPU-side effects (the events it
//! sets, the counters it adds) for that fence. The completion thread waits for the timeline to reach the
//! next fence, runs those effects in order and only then publishes the fence as done, so a guest thread
//! that waits for it has seen everything before it. [`book`] is the ledger and the stall state, pure;
//! [`live`] is the mutex, the two condvars and the thread around them.
//!
//! A GPU hang is declared from the same thread, or at once by any thread whose call returned
//! `VK_ERROR_DEVICE_LOST`: then every submitted fence reads as done and the host exits.

pub mod book;

#[cfg(all(target_os = "android", not(test)))]
pub mod live;