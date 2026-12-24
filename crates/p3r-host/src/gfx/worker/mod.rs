//! The replay worker's queue scheduler (`vka_qsched.h`) and the thread that runs it (`vka_worker.c`).
//!
//! The worker replays the game's submissions on a thread of their own, so the game's thread goes on to
//! its next frame while the Vulkan commands of this one are recorded. [`sched`] is the part that keeps
//! NVN's cross-queue waits honest on the one in-order Vulkan queue; [`queue`] is the ring the game's
//! threads hand their work to; [`walk`] takes the syncs and the first wait of a submission before it is
//! queued; [`trace`] holds the GPU-wait trace and the statistics lines; [`live`] is the thread and the
//! calls of the host's submit.

pub mod queue;
pub mod sched;
pub mod trace;
pub mod walk;

#[cfg(all(target_os = "android", not(test)))]
pub mod live;
