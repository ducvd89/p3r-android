//! The GPU clock floor of the replay's queue (`vka_dev.c`).
//!
//! The GPU's governor follows its busy time, and the replay keeps the GPU idle while it records the
//! start of a frame, so it clocks down between frames. The floor holds the clock at a % of the highest
//! one, by two ways: the queue's `VK_QCOM_queue_perf_hint`, or — on a driver without it — the power
//! constraint of the kernel contexts the driver made for the queue. [`auto`] is the rule that moves the
//! floor from what the frames cost; [`sys`] the two system calls; [`live`] the queue and the log.

pub mod auto;

#[cfg(all(target_os = "android", not(test)))]
pub mod live;
#[cfg(all(target_os = "android", not(test)))]
pub mod sys;