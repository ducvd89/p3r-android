//! The Horizon kernel's threads and synchronization for the game. The SDK's `nn::os` runs as it is;
//! the SVCs under it are answered here. Each guest thread is a pthread running on the guest stack the
//! SDK gave it.
//!
//! - `sched`: the one lock and what it guards.
//! - `sync`: waits and wakes, and the same-core handoff.
//! - `svc`: the SVCs.
//! - `pause`: stopping a thread and reading its registers.
//! - `yields`: sleeps, yields and spin waits.
//! - `service`: what blocking service calls do to scheduling.
//! - `events`: events the host's services signal.
//! - `host`, `dump`, `spawn`: the C interface, thread creation and the state dump. They need the rest
//!   of the host, so the tests, which drive the modules above with real threads, leave them out.

// The test build leaves the C interface out, and with it the only callers of some of this.
#![cfg_attr(test, allow(dead_code))]

mod events;
mod pause;
mod sched;
mod service;
mod svc;
mod sync;
mod yields;

#[cfg(not(test))]
mod dump;
#[cfg(not(test))]
mod host;
#[cfg(not(test))]
mod spawn;
#[cfg(test)]
mod tests;
