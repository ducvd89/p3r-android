//! The one-second window the frame rate is counted in.

#[derive(Default)]
pub struct Window {
    t0: u64,
    base_n: u64,
    out_n: u64,
    base_ns_sum: u64,
    last_base: u64,
    log_t: u64,
}

/// What a finished window publishes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rates {
    /// Game frames and presented images a second, times 100.
    pub base_x100: u32,
    pub out_x100: u32,
    /// The game's frame time in µs.
    pub frame_us: u32,
    /// The log line's numbers, every 15 s.
    pub log: Option<(f64, f64, f64)>, // game fps, frame ms, presented fps
}

impl Window {
    /// An image handed to the swapchain at `now` (ns): the game's own, or a generated one.
    pub fn note(&mut self, now: u64, generated: bool) -> Option<Rates> {
        if self.t0 == 0 {
            self.t0 = now;
        }
        self.out_n += 1;
        if !generated {
            // a gap of a second or more (a load, the background) is no frame time
            if self.last_base != 0 && now - self.last_base < 1_000_000_000 {
                self.base_ns_sum += now - self.last_base;
            }
            self.last_base = now;
            self.base_n += 1;
        }
        let dt = now - self.t0;
        if dt < 1_000_000_000 {
            return None;
        }
        let s = dt as f64 / 1e9;
        let mean_ns = self.base_ns_sum.checked_div(self.base_n).unwrap_or(0);
        let x100 = |n: u64| (n as f64 / s).mul_add(100.0, 0.5) as u32;
        let log = (now - self.log_t >= 15_000_000_000).then(|| {
            self.log_t = now;
            (self.base_n as f64 / s, mean_ns as f64 / 1e6, self.out_n as f64 / s)
        });
        let r = Rates { base_x100: x100(self.base_n), out_x100: x100(self.out_n), frame_us: (mean_ns / 1000) as u32, log };
        self.t0 = now;
        self.base_n = 0;
        self.out_n = 0;
        self.base_ns_sum = 0;
        Some(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_of_30_fps_with_a_generated_frame_each() {
        let mut w = Window::default();
        let start = 100_000_000_000u64;
        let mut got = None;
        for i in 0..=60u64 {
            let t = start + i * 16_666_667;
            if let Some(r) = w.note(t, i % 2 == 1) {
                got = Some(r);
            }
        }
        // the window closes at the first note a second or more after its first; the frame time is the sum of the
        // 30 gaps over the 31 frames counted, as the C has it
        let r = got.expect("a window");
        assert_eq!((r.base_x100, r.out_x100, r.frame_us), (3100, 6100, 32_258));
        assert!(r.log.is_some());
    }

    #[test]
    fn a_long_gap_is_not_a_frame_time() {
        let mut w = Window::default();
        assert_eq!(w.note(5, false), None);
        let r = w.note(2_000_000_005, false).unwrap();
        assert_eq!((r.base_x100, r.frame_us), (100, 0));
    }
}
