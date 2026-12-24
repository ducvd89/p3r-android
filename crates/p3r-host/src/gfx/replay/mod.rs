//! The replay's completion side (`legacy/dm/gfx/vk_android/vka_exec.c`): what a submission leaves behind
//! for the completion thread to do once its fence is reached.
//!
//! A submission records its commands into one command buffer and hands them to the queue in parts. Along
//! the way it posts what the GPU must do for it afterwards: write a counter report into guest memory, add
//! or set an event, add the samples its occlusion queries counted, give those queries back, and mark the
//! frame's span. [`post`] holds those and [`post::run`] is the completion thread's walk over them.
//!
//! Nothing here is called by the replay yet: the C still does this work. The Vulkan calls go through
//! [`Driver`], so the whole of it runs on the Mac under a pretend driver.
//!
//! Three threads use these structures: the replay thread, the completion thread ([`post::run`],
//! [`occlusion::Ring::done`], [`segments::Segments::get`]), and others (`gpu_ms`, `span_ms` and
//! `stall_parts` from the device's watcher, `Ring::stats` from the game's frame). Every method of
//! [`Ring`], [`Segments`] and [`Times`] therefore takes `&self`; what crosses threads is a `SeqCst`
//! atomic, as the C's plain `atomic_load` / `atomic_store` are, and the replay thread's own fields are
//! `Relaxed`.
//!
//! [`submission`] is the other half: a submission's begin, its parts and its commit. Everything it calls
//! outside itself goes through [`sys::Sys`], so the whole of it runs here under a recording stand-in.

pub mod buffers;
pub mod carry;
#[cfg(all(target_os = "android", not(test)))]
pub mod capi;
pub mod clears;
pub mod clear_draws;
pub mod conditions;
pub mod copy_buffer;
pub mod copy_depth;
pub mod copy_texture;
pub mod frame;
pub mod gate;
#[cfg(all(target_os = "android", not(test)))]
pub mod live;
pub mod mode;
pub mod notes;
pub mod occlusion;
pub mod post;
pub mod queues;
pub mod resume;
pub mod run;
pub mod scratch_images;
pub mod segments;
pub mod snap;
pub mod spv;
pub mod submission;
pub mod sys;
pub mod times;

use crate::gfx::vk::{VkQueryPool, VkResult};

/// What the completion side asks of the driver: the query pool's reads and resets, and the two clocks.
pub trait Driver {
    /// `now_ns`: the host's monotonic time.
    fn now_ns(&self) -> u64;
    /// `guest_ns`: the guest's clock, 0 when it is not running.
    fn guest_ns(&self) -> u64;
    /// `vkGetQueryPoolResults`. Every result but `VK_SUCCESS` is "not there".
    fn get_query_pool_results(
        &mut self,
        pool: VkQueryPool,
        first: u32,
        count: u32,
        stride: u64,
        out: &mut [u64],
        flags: u32,
    ) -> VkResult;
    /// `vkResetQueryPool`.
    fn reset_query_pool(&mut self, pool: VkQueryPool, first: u32, count: u32);
    /// `vkCmdBeginQuery` / `vkCmdEndQuery`, through the encoder so they stay in order with the draws.
    fn record_query(&mut self, pool: VkQueryPool, q: u32, end: bool, precise: bool);
    /// `vka_done`: the last fence whose CPU-side effects ran.
    fn done(&self) -> u64;
    /// What the device and the switches say about occlusion queries, read at the first samples-passed
    /// reset or report, when the query pool is made.
    fn oq_facts(&mut self) -> occlusion::Facts;
}

/// `nvn_timestamp_from_ns`: the guest's 31.25 MHz counter from nanoseconds.
pub fn timestamp_from_ns(ns: u64) -> u64 {
    ((ns as u128 * 384) / 625) as u64
}

/// An array of `N` atomics, all zero, made in a `const fn` so the structures can live in statics.
const fn atomics<const N: usize>() -> [std::sync::atomic::AtomicU64; N] {
    [const { std::sync::atomic::AtomicU64::new(0) }; N]
}

#[cfg(test)]
pub mod mock {
    use super::occlusion::Facts;
    use super::Driver;
    use crate::gfx::vk::{VkQueryPool, VkResult, VK_NOT_READY, VK_SUCCESS};
    use std::collections::HashMap;

    /// A pretend driver: the query pool's results are a map, the clocks are numbers.
    pub struct Mock {
        pub now: u64,
        pub guest: u64,
        pub done_at: u64,
        /// What each query holds: its value and whether it is available.
        pub q: HashMap<u32, (u64, bool)>,
        /// VK_NOT_READY for every read.
        pub not_ready: bool,
        pub resets: Vec<(u32, u32)>,
        /// (query, end) of every query begun or ended.
        pub queries: Vec<(u32, bool)>,
        /// What [`Driver::oq_facts`] answers.
        pub facts: Facts,
    }

    impl Mock {
        pub fn new() -> Mock {
            Mock {
                now: 1_000,
                guest: 2_000,
                done_at: 0,
                q: HashMap::new(),
                not_ready: false,
                resets: Vec::new(),
                queries: Vec::new(),
                facts: Facts {
                    occlusion: true,
                    has_device: true,
                    host_query_reset: true,
                    precise: false,
                    pool: VkQueryPool(7),
                    pool_result: 0,
                },
            }
        }

        pub fn set(&mut self, q: u32, v: u64, available: bool) {
            self.q.insert(q, (v, available));
        }
    }

    impl Driver for Mock {
        fn now_ns(&self) -> u64 {
            self.now
        }
        fn guest_ns(&self) -> u64 {
            self.guest
        }
        fn get_query_pool_results(&mut self, _pool: VkQueryPool, first: u32, count: u32, stride: u64, out: &mut [u64], _flags: u32) -> VkResult {
            if self.not_ready {
                return VK_NOT_READY;
            }
            let per = if stride == 16 { 2 } else { 1 };
            for i in 0..count as usize {
                let (v, av) = self.q.get(&(first + i as u32)).copied().unwrap_or((0, false));
                for j in 0..per {
                    if i * per + j < out.len() {
                        out[i * per + j] = if j == 0 { v } else { av as u64 };
                    }
                }
            }
            VK_SUCCESS
        }
        fn reset_query_pool(&mut self, _pool: VkQueryPool, first: u32, count: u32) {
            self.resets.push((first, count));
        }
        fn record_query(&mut self, _pool: VkQueryPool, q: u32, end: bool, _precise: bool) {
            self.queries.push((q, end));
        }
        fn done(&self) -> u64 {
            self.done_at
        }
        fn oq_facts(&mut self) -> Facts {
            self.facts
        }
    }
}
