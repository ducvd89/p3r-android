//! The frame rate the app's overlay shows (`vka_fps.c`): the present thread counts each
//! image it hands to the swapchain, the game's own apart from generated ones, and publishes the counts
//! once a second. The app reads the numbers and draws them itself.

pub mod window;

#[cfg(all(target_os = "android", not(test)))]
pub use live::*;

#[cfg(all(target_os = "android", not(test)))]
mod live {
    use super::window::Window;
    use crate::clock::now_ns;
    use crate::vlog;
    use std::ffi::c_int;
    use std::sync::atomic::{AtomicI32, AtomicU32, AtomicU64, Ordering::SeqCst};
    use std::sync::{Mutex, PoisonError};

    unsafe extern "C" {
    }

    /// The present thread is the only caller today; the lock keeps the window safe if a second queue ever presents.
    static WINDOW: Mutex<Option<Window>> = Mutex::new(None);
    static BASE: AtomicU32 = AtomicU32::new(0); // fps x 100
    static OUT: AtomicU32 = AtomicU32::new(0);
    static FRAME_US: AtomicU32 = AtomicU32::new(0);
    static AT: AtomicU64 = AtomicU64::new(0); // when they were published
    static FG_STATE: AtomicI32 = AtomicI32::new(0); // as framegen::status
    static FG_MULT: AtomicI32 = AtomicI32::new(0); // images per game frame

    pub fn fg(state: c_int, mult: c_int) {
        FG_STATE.store(state, SeqCst);
        FG_MULT.store(mult, SeqCst);
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn vka_fps_note(shown: c_int, generated: c_int) {
        if shown == 0 {
            return;
        }
        let (now, rates) = {
            let mut w = WINDOW.lock().unwrap_or_else(PoisonError::into_inner);
            let now = now_ns(); // under the lock: the window's times never go back
            (now, w.get_or_insert_with(Default::default).note(now, generated != 0))
        };
        let Some(r) = rates else { return };
        BASE.store(r.base_x100, SeqCst);
        OUT.store(r.out_x100, SeqCst);
        FRAME_US.store(r.frame_us, SeqCst);
        AT.store(now, SeqCst);
        if let Some((base, ms, out)) = r.log {
            let state = match FG_STATE.load(SeqCst) {
                1 => " (frame generation on)",
                2 => " (frame generation on, not generating)",
                s if s < 0 => " (frame generation unavailable)",
                _ => "",
            };
            vlog!("fps: {base:.1} game frames a second ({ms:.1} ms), {out:.1} presented{state}");
        }
    }

    /// The GPU's busy time a frame, over up to 32 recent frames whose time is in (a frame's is 8 frames
    /// later). -1 without GPU timestamps.
    fn gpu_ms() -> f32 {
        let f = crate::gfx::replay::submission::shared().frame();
        let (mut sum, mut n) = (0.0f64, 0);
        let mut i = f.saturating_sub(41);
        while i + 9 <= f {
            let g = crate::gfx::replay::submission::shared().times.gpu_ms(i);
            if g >= 0.0 {
                sum += g;
                n += 1;
            }
            i += 1;
        }
        if n != 0 { (sum / f64::from(n)) as f32 } else { -1.0 }
    }

    /// Fills up to 6 of `out`: game fps, presented fps, frame time ms, frame generation state, images
    /// per game frame, GPU ms a frame or -1. False when nothing was presented for 2.5 s.
    pub fn read(out: &mut [f32]) -> bool {
        let at = AT.load(SeqCst);
        let fresh = at != 0 && now_ns().wrapping_sub(at) < 2_500_000_000;
        let shown = |v: &AtomicU32, scale: f32| if fresh { v.load(SeqCst) as f32 / scale } else { 0.0 };
        let v = [
            shown(&BASE, 100.0),
            shown(&OUT, 100.0),
            shown(&FRAME_US, 1000.0),
            FG_STATE.load(SeqCst) as f32,
            FG_MULT.load(SeqCst) as f32,
            if fresh && out.len() > 5 { gpu_ms() } else { -1.0 },
        ];
        let n = out.len().min(v.len());
        out[..n].copy_from_slice(&v[..n]);
        fresh
    }
}
