//! One round of the present thread's loop (`vka_present.c`): take the work the queue has, take the
//! window when there is one, otherwise generate the frames before this one, present them and then this
//! one, and hand the ticket back.
//!
//! The loop itself is [`step`], which takes the queue and the present by reference, so a test can run
//! it on a fake driver with real threads. [`super::live`] keeps the Android driver and the thread.

use super::one::{self, Present};
use super::queue::{Queue, Work};
use crate::gfx::vka::Img;
use std::ffi::c_int;

/// The most images frame generation hands over at once.
pub const FG_MAX: usize = 3;

/// What the last frame cost, carried to the next one's frame generation.
#[derive(Default)]
pub struct Prev {
    /// The ns spent in the swapchain acquire.
    pub acq_ns: u64,
    /// The ns the game's submission waited for the GPU.
    pub gpu_ns: u64,
}

/// What one round calls beyond [`one::Drv`].
pub trait ThreadDrv: one::Drv {
    /// `vka_fg_frame`: the images to present before this frame, at most [`FG_MAX`], and the period and
    /// hold they need. How many were made.
    fn fg_frame(
        &mut self,
        serial: u64,
        crop: Option<&[i32; 4]>,
        period: f64,
        fence: u64,
        format: c_int,
        acq_s: f64,
        game_wait_s: f64,
        generated: &mut [*mut Img; FG_MAX],
        hold: &mut f64,
        out_period: &mut f64,
    ) -> c_int;
    /// `vka_fps_note`: a frame was shown, and whether it was generated.
    fn fps_note(&mut self, shown: bool, generated: bool);
    /// A frame of the game was shown: the sound's pace, the frame times and the guide go on by one.
    fn game_frame_shown(&mut self);
}

/// One round of the loop. The queue's lock is taken and let go inside [`Queue::take`]; everything
/// after it runs without it.
pub fn step(q: &Queue, p: &mut Present, prev: &mut Prev, d: &mut dyn ThreadDrv) {
    match q.take() {
        Work::Window(w, generation) => {
            p.window_take(d, w);
            // The launcher's thread waits for this: the swapchain is gone before it returns.
            q.ack_window(generation);
            prev.acq_ns = 0;
            prev.gpu_ns = 0;
            return;
        }
        Work::Frame(mut it, pq_wait_ns) => {
            let mut generated = [std::ptr::null_mut::<Img>(); FG_MAX];
            let mut hold = 0.0f64;
            let mut out_period = 0.0f64;
            let ng = if !super::swapchain::HAS_SURFACE.load(std::sync::atomic::Ordering::Relaxed) {
                0
            } else {
                d.fg_frame(
                    it.t.serial,
                    if it.has_crop { Some(&it.crop) } else { None },
                    it.period,
                    it.fence,
                    it.t.d.format,
                    prev.acq_ns as f64 / 1e9,
                    pq_wait_ns.wrapping_add(prev.gpu_ns) as f64 / 1e9,
                    &mut generated,
                    &mut hold,
                    &mut out_period,
                )
            };
            let game_period = it.period;
            let fg_on = out_period > 0.0;
            if fg_on {
                it.period = out_period;
            }
            p.fg_acq_ns = 0;
            p.fg_gpu_ns = 0;
            p.swap.fg_on = fg_on;
            // A generated frame's copy carries the game frame's fence, so its submission waits for that
            // timeline value as the game frame's does.
            for g in 0..ng.max(0) as usize {
                let mut gi = it;
                gi.src = generated[g];
                gi.has_crop = false;
                gi.ticket = 0;
                gi.fence = it.fence;
                gi.hold = hold;
                let shown = p.one(d, &gi, q);
                d.fps_note(shown, true);
            }
            it.hold = if ng != 0 { hold } else { game_period };
            let shown = p.one(d, &it, q);
            d.tex_drop(it.pin);
            prev.acq_ns = p.fg_acq_ns;
            prev.gpu_ns = p.fg_gpu_ns;
            if shown {
                d.game_frame_shown();
            }
            if !shown || !d.display_timing() {
                q.note(it.ticket, if shown { super::queue::now_ns() as f64 / 1e9 } else { -1.0 });
            }
            d.fps_note(shown, false);
            q.shown(it.ticket);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::present::one::tests::Fake;
    use crate::gfx::present::{queue, swapchain};
    use crate::gfx::vk::*;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::*};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    /// A thread that does not come back is a failed test, not a hung one: every wait here is bounded.
    const LIMIT: Duration = Duration::from_secs(5);

    /// The fences [`Queue::fill`] reads.
    struct F;
    impl queue::Fences for F {
        fn queued(&self) -> u64 {
            0
        }
        fn last(&self) -> u64 {
            0
        }
        fn worker_on(&self) -> bool {
            true
        }
        fn drop_pin(&self, _im: *mut Img) {}
    }

    /// A [`Present`] with a made swapchain of 1920x1080 and three images.
    fn made() -> Present {
        let mut p = Present::default();
        p.swap.surf = VkSurfaceKHR(3);
        p.swap.swap = VkSwapchainKHR(7);
        p.swap.fmt = VK_FORMAT_B8G8R8A8_UNORM;
        p.swap.ext = VkExtent2D { width: 1920, height: 1080 };
        p.swap.nimg = 3;
        for i in 0..3 {
            p.swap.imgs[i] = VkImage(100 + i as u64);
            p.swap.done[i] = VkSemaphore(300 + i as u64);
            p.swap.views[i] = VkImageView(100 + i as u64);
        }
        p
    }

    fn item(ticket: u64) -> queue::Item {
        queue::Item {
            t: unsafe { std::mem::zeroed() },
            period: 1.0 / 60.0,
            crop: [0; 4],
            has_crop: false,
            ticket,
            fence: 0,
            src: std::ptr::null_mut(),
            hold: 0.0,
            pin: std::ptr::null_mut(),
        }
    }

    // SAFETY: the fake answers every call itself.
    impl ThreadDrv for Fake {
        fn fg_frame(
            &mut self,
            _serial: u64,
            _crop: Option<&[i32; 4]>,
            _period: f64,
            _fence: u64,
            _format: c_int,
            _acq_s: f64,
            _game_wait_s: f64,
            generated: &mut [*mut Img; FG_MAX],
            hold: &mut f64,
            out_period: &mut f64,
        ) -> c_int {
            generated[0] = std::ptr::null_mut();
            *hold = 0.0;
            *out_period = 0.0;
            0
        }
        fn fps_note(&mut self, _shown: bool, _generated: bool) {}
        fn game_frame_shown(&mut self) {
            self.game_frames += 1;
        }
    }

    /// Waits for `f` to hold, and fails when it does not within [`LIMIT`].
    fn until(f: impl Fn() -> bool) {
        let start = Instant::now();
        while !f() && start.elapsed() < LIMIT {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(f(), "not within {} s", LIMIT.as_secs());
    }

    /// Ends the loop thread however the test goes, so that a failed assertion does not leave it waiting in a take.
    struct End<'a>(&'a AtomicBool, &'a queue::Queue);
    impl Drop for End<'_> {
        fn drop(&mut self) {
            self.0.store(false, Relaxed);
            // a window wakes it and it sees the flag
            self.1.set_window(std::ptr::null_mut(), |_| (), |_| ());
        }
    }

    /// One thread runs the loop, one reserves, fills and waits for a thousand tickets and one hands the
    /// window over and back fifty times, then leaves one up. All three end, the tickets are shown in order, and
    /// those that come after the last window are all shown.
    #[test]
    fn a_thousand_tickets_and_fifty_windows_all_end() {
        let _g = swapchain::tests::lock();
        swapchain::HAS_SURFACE.store(true, Relaxed);
        let q = queue::Queue::default();
        q.thread_up();
        let running = AtomicBool::new(true);
        let ended = Arc::new(AtomicU32::new(0));
        let shown = Arc::new(Mutex::new(Vec::new()));
        let last_window = AtomicBool::new(false);
        std::thread::scope(|s| {
            s.spawn(|| {
                let mut d = Fake::new();
                d.give(1920, 1080);
                let mut p = made();
                let mut prev = Prev::default();
                while running.load(Relaxed) {
                    step(&q, &mut p, &mut prev, &mut d);
                    let t = std::mem::take(&mut d.tickets);
                    shown.lock().unwrap_or_else(|e| e.into_inner()).extend_from_slice(&t);
                }
                ended.fetch_add(1, Relaxed);
            });
            s.spawn(|| {
                for i in 1..=1000u64 {
                    if i == 991 {
                        until(|| last_window.load(Relaxed));
                    }
                    let tk = q.reserve();
                    assert_eq!(tk, i);
                    let it = item(tk);
                    q.fill(tk, &it.t, it.period, None, std::ptr::null_mut(), &F);
                    q.wait(tk);
                }
                ended.fetch_add(1, Relaxed);
            });
            s.spawn(|| {
                for _ in 0..50 {
                    q.set_window(std::ptr::NonNull::dangling().as_ptr(), |_| (), |_| ());
                    q.set_window(std::ptr::null_mut(), |_| (), |_| ());
                }
                q.set_window(std::ptr::NonNull::dangling().as_ptr(), |_| (), |_| ());
                last_window.store(true, Relaxed);
                ended.fetch_add(1, Relaxed);
            });
            // the two that have work to do end of their own; the loop thread waits in a take
            let end = End(&running, &q);
            until(|| ended.load(Relaxed) == 2);
            drop(end);
            until(|| ended.load(Relaxed) == 3);
        });
        let shown = shown.lock().unwrap_or_else(|e| e.into_inner());
        // Without a window there is no surface, so the presents that come while it is gone are dropped:
        // what was presented is still in order, and never twice.
        assert!(shown.windows(2).all(|w| w[0] < w[1]), "tickets out of order: {:?}", &shown[..shown.len().min(20)]);
        let tail: Vec<u64> = shown.iter().copied().filter(|&t| t > 990).collect();
        assert_eq!(tail, (991..=1000).collect::<Vec<u64>>(), "the last window's presents");
        swapchain::HAS_SURFACE.store(false, Relaxed);
    }

    /// A full ring: a ninth reserve waits until the loop takes one.
    #[test]
    fn a_full_ring_frees_when_the_loop_takes_one() {
        let _g = swapchain::tests::lock();
        swapchain::HAS_SURFACE.store(true, Relaxed);
        let q = queue::Queue::default();
        q.thread_up();
        for i in 1..=8u64 {
            assert_eq!(q.reserve(), i);
        }
        let it = item(1);
        q.fill(1, &it.t, it.period, None, std::ptr::null_mut(), &F);
        let got = AtomicU32::new(0);
        let full = AtomicBool::new(false);
        std::thread::scope(|s| {
            s.spawn(|| got.store(q.reserve() as u32, Relaxed));
            // the ring is full, so the ninth reserve does not come back
            std::thread::sleep(Duration::from_millis(50));
            full.store(got.load(Relaxed) == 0, Relaxed);
            let mut d = Fake::new();
            d.give(1920, 1080);
            let mut p = made();
            let mut prev = Prev::default();
            step(&q, &mut p, &mut prev, &mut d);
            until(|| got.load(Relaxed) != 0);
        });
        assert!(full.load(Relaxed), "the ring was not full");
        assert_eq!(got.load(Relaxed), 9, "the ninth reserve went through");
        swapchain::HAS_SURFACE.store(false, Relaxed);
    }

    /// Every frame of the game that was shown counts once for the sound's pace and the guide; a dropped one does not.
    #[test]
    fn a_shown_frame_counts_once_and_a_dropped_one_does_not() {
        let _g = swapchain::tests::lock();
        swapchain::HAS_SURFACE.store(true, Relaxed);
        let q = queue::Queue::default();
        q.thread_up();
        let mut d = Fake::new();
        d.give(1920, 1080);
        let mut p = made();
        let mut prev = Prev::default();
        let mut one = |p: &mut Present, d: &mut Fake| {
            let tk = q.reserve();
            let it = item(tk);
            q.fill(tk, &it.t, it.period, None, std::ptr::null_mut(), &F);
            step(&q, p, &mut prev, d);
        };
        one(&mut p, &mut d);
        one(&mut p, &mut d);
        assert_eq!((d.game_frames, d.tickets.len()), (2, 2));
        // without a surface nothing is shown
        p.swap.surf = VkSurfaceKHR(0);
        p.swap.swap = VkSwapchainKHR(0);
        swapchain::HAS_SURFACE.store(false, Relaxed);
        one(&mut p, &mut d);
        assert_eq!((d.game_frames, d.tickets.len()), (2, 2));
    }

    /// The picture's place set before the thread exists is the one the first present uses.
    #[test]
    fn the_place_set_before_the_thread_is_used_by_the_first_present() {
        let _g = swapchain::tests::lock();
        swapchain::HAS_SURFACE.store(true, Relaxed);
        swapchain::PLACE_X.store(0, Relaxed);
        swapchain::PLACE_Y.store(0, Relaxed);
        let q = queue::Queue::default();
        q.thread_up();
        let mut d = Fake::new();
        // a 960x1080 picture in a 1920x1080 window: fitted to its own height, with free space beside it
        d.give(960, 1080);
        let mut p = made();
        let mut prev = Prev::default();
        let tk = q.reserve();
        let it = item(tk);
        q.fill(tk, &it.t, it.period, None, std::ptr::null_mut(), &F);
        step(&q, &mut p, &mut prev, &mut d);
        // at the left edge
        assert_eq!(d.blits, vec![(0, 0, 960, 1080)], "{:?}", d.blits);
        // and the middle, as it is by default
        swapchain::PLACE_X.store(swapchain::PLACE_DEFAULT, Relaxed);
        swapchain::PLACE_Y.store(swapchain::PLACE_DEFAULT, Relaxed);
        let tk = q.reserve();
        let it = item(tk);
        q.fill(tk, &it.t, it.period, None, std::ptr::null_mut(), &F);
        step(&q, &mut p, &mut prev, &mut d);
        assert_eq!(d.blits.last(), Some(&(480, 0, 960, 1080)), "{:?}", d.blits);
        swapchain::PLACE_X.store(swapchain::PLACE_DEFAULT, Relaxed);
        swapchain::PLACE_Y.store(swapchain::PLACE_DEFAULT, Relaxed);
        swapchain::HAS_SURFACE.store(false, Relaxed);
    }

    /// While the loop stands inside the acquire, the other threads read without waiting.
    #[test]
    fn the_other_threads_read_while_the_loop_is_in_the_acquire() {
        let _g = swapchain::tests::lock();
        swapchain::HAS_SURFACE.store(true, Relaxed);
        swapchain::REFRESH_NS.store(16_666_666, Relaxed);
        swapchain::FPS_SET.store(60, Relaxed);
        let q = queue::Queue::default();
        q.thread_up();
        let tk = q.reserve();
        let it = item(tk);
        q.fill(tk, &it.t, it.period, None, std::ptr::null_mut(), &F);
        let (in_acq, rel) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let qref = &q;
        std::thread::scope(|s| {
            let (qi, ri) = (Arc::clone(&in_acq), Arc::clone(&rel));
            s.spawn(move || {
                let mut d = Fake::new();
                d.give(1920, 1080);
                d.hold = true;
                d.in_acquire = qi;
                d.release = ri;
                let mut p = made();
                let mut prev = Prev::default();
                step(qref, &mut p, &mut prev, &mut d);
            });
            // the loop is in the acquire from its first call on, and stands there
            until(|| in_acq.load(Relaxed));
            // none of these takes the queue's lock, so none can wait for the present thread
            assert_eq!(swapchain::HAS_SURFACE.load(Relaxed) as c_int, 1);
            assert_eq!(swapchain::rates(), (60, 1e9 / 16_666_666.0f64));
            assert_eq!(q.progress(), (1, 0));
            rel.store(true, Relaxed);
        });
        swapchain::REFRESH_NS.store(0, Relaxed);
        swapchain::FPS_SET.store(0, Relaxed);
        swapchain::HAS_SURFACE.store(false, Relaxed);
    }

    /// A window going away returns only after the swapchain was destroyed.
    #[test]
    fn a_window_going_away_waits_for_the_swapchain_to_go() {
        let _g = swapchain::tests::lock();
        swapchain::HAS_SURFACE.store(true, Relaxed);
        let q = queue::Queue::default();
        q.thread_up();
        let running = AtomicBool::new(true);
        let gone = Arc::new(AtomicU32::new(0));
        std::thread::scope(|s| {
            s.spawn(|| {
                let mut d = Fake::new();
                d.give(1920, 1080);
                d.surf_gone = Arc::clone(&gone);
                let mut p = made();
                let mut prev = Prev::default();
                while running.load(Relaxed) {
                    step(&q, &mut p, &mut prev, &mut d);
                }
            });
            let _end = End(&running, &q);
            // a window the loop takes: the surface it was made with goes and one is made for the window
            q.set_window(std::ptr::NonNull::dangling().as_ptr(), |_| (), |_| ());
            until(|| gone.load(Relaxed) == 1);
            // and now that one goes away: the call returns only once its surface is gone too
            q.set_window(std::ptr::null_mut(), |_| (), |_| ());
            assert_eq!(gone.load(Relaxed), 2, "the window went before the swapchain");
        });
        swapchain::HAS_SURFACE.store(false, Relaxed);
    }
}