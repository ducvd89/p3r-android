//! The submit lock, `g_sub_mu`.
//!
//! One submission at a time: the replay keeps one command buffer and one upload batch for the submission
//! in progress, and NVN orders work on different queues only through syncs, so replaying two queues'
//! submissions in lock order is one valid order. A pthread lock: `nvnQueueSubmitCommands` (a later target)
//! takes it through `dm_host_mutex_lock`, which counts a contended lock as host work.
//!
//! Held only around the calls that touch the replay's per-program or per-queue state
//! ([`super::program::nvnProgramFinalize`], [`super::sync::nvnQueueWaitSync`],
//! [`super::queue::nvnQueueFinalize`]). A wait on a fence does not take it: the fence is a number the
//! worker thread owns, and waiting under the lock would block the submission that moves it.


struct Lock(libc::pthread_mutex_t);
// SAFETY: the lock is taken and released by the guard below, one at a time.
unsafe impl Sync for Lock {}

static mut MU: Lock = Lock(libc::PTHREAD_MUTEX_INITIALIZER);

/// The lock, held until the guard is dropped.
pub struct Guard;

/// Takes the submit lock.
pub fn lock() -> Guard {
    // SAFETY: MU is a mutex initialised above and never copied; the guard holds it until it is dropped.
    unsafe { libc::pthread_mutex_lock(&raw mut MU.0) };
    Guard
}

/// Takes the submit lock as `dm_host_mutex_lock` (dm.h) does: a contended lock counts as host work, so a
/// signal's same-core handoff does not wait for a peer that needs this lock. An uncontended one keeps the
/// guest's ordering and costs nothing.
pub fn lock_counted() -> Guard {
    // SAFETY: MU is a mutex initialised above and never copied.
    let r = unsafe { libc::pthread_mutex_trylock(&raw mut MU.0) };
    if r != libc::EBUSY {
        return Guard;
    }
    super::mtl::host_work(1);
    // SAFETY: the trylock said it was busy, so this waits and then holds it.
    unsafe { libc::pthread_mutex_lock(&raw mut MU.0) };
    super::mtl::host_work(-1);
    Guard
}

impl Drop for Guard {
    fn drop(&mut self) {
        // SAFETY: this guard holds the lock.
        unsafe { libc::pthread_mutex_unlock(&raw mut MU.0) };
    }
}