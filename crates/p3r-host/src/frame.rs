//! What happens once for each frame the game presents.

use crate::{audio_pace, guide, sys};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// The longest step the game takes for one frame, however long the frame took: 1/15 s.
const LONGEST_STEP_NS: u64 = 66_666_667;

/// Called by the present thread for every frame of the game that was shown; not for generated ones.
pub fn shown() {
    static LAST: AtomicU64 = AtomicU64::new(0);
    // Unreal steps by the time between frames, so the game's pace is real time at any frame rate cap.
    // The audio output follows that pace.
    // SAFETY: no pointers.
    let now = unsafe { sys::plat_clock_ns(libc::CLOCK_MONOTONIC) };
    let last = LAST.swap(now, Relaxed);
    let step = if last == 0 { 0 } else { now.saturating_sub(last) };
    audio_pace::frame(now, step.min(LONGEST_STEP_NS));
    guide::frame();
}
