//! The app's life: suspend and resume.
//!
//! The app is suspended while it is stopped (onStop) or paused (the user's Pause). Suspending tells the
//! game it lost focus and went to the background, then stops audio, the guest clock, the graphics and
//! the guest threads, then the watchdog. Coming back undoes it in the reverse order, so the game runs
//! again only once what it uses is there; it is OutOfFocus until the activity is resumed too.

use super::rumble::{INACTIVE, INTERRUPTED};

/// `nn::oe` focus states.
pub const IN_FOCUS: i32 = 1;
pub const OUT_OF_FOCUS: i32 = 2;
pub const BACKGROUND: i32 = 3;

/// The launcher's events.
pub const PAUSE_ACTIVITY: i32 = 0;
pub const STOP: i32 = 1;
pub const START: i32 = 2;
pub const RESUME_ACTIVITY: i32 = 3;
pub const PAUSE: i32 = 4;
pub const CONTINUE: i32 = 5;

/// What the host does about it.
pub trait System {
    fn focus(&mut self, state: i32);
    fn audio_suspend(&mut self, on: bool);
    fn clock_freeze(&mut self, on: bool);
    fn graphics_suspend(&mut self, on: bool);
    fn guest_suspend(&mut self, on: bool);
    fn watchdog_hold(&mut self, on: bool);
    /// Lets shader preparation go on: resume can precede the first guest frame.
    fn shaders_continue(&mut self);
    /// Lets go of what the controllers and touches hold.
    fn input_release(&mut self);
    fn rumble_suspend(&mut self, reason: u32, on: bool);
    /// The app left the screen, or is back: what it holds can move out of the way meanwhile.
    fn memory_aside(&mut self, on: bool);
}

pub struct Lifecycle {
    background: bool,
    interrupted: bool,
    paused: bool,
    suspended: bool,
    resumed: bool,
}

impl Lifecycle {
    pub const fn new() -> Self {
        Lifecycle { background: false, interrupted: false, paused: false, suspended: false, resumed: false }
    }

    pub fn paused(&self) -> bool {
        self.paused
    }

    fn audio(&self, s: &mut impl System) {
        s.audio_suspend(self.suspended || self.interrupted);
    }

    fn apply(&mut self, s: &mut impl System, why: &str) {
        let want = self.background || self.paused;
        if want == self.suspended {
            return;
        }
        self.suspended = want;
        crate::log!("[lifecycle] {why}");
        if want {
            s.focus(OUT_OF_FOCUS);
            s.focus(BACKGROUND);
            self.audio(s);
            s.clock_freeze(true);
            s.graphics_suspend(true);
            s.guest_suspend(true);
            s.watchdog_hold(true);
        } else {
            s.watchdog_hold(false);
            s.guest_suspend(false);
            s.graphics_suspend(false);
            s.clock_freeze(false);
            self.audio(s);
            s.focus(OUT_OF_FOCUS);
            s.shaders_continue();
            if self.resumed {
                s.focus(IN_FOCUS);
            }
        }
    }

    /// Audio focus lost or back.
    pub fn audio_interrupt(&mut self, s: &mut impl System, on: bool) {
        if self.interrupted != on {
            self.interrupted = on;
            crate::log!("audio: {}", if on { "focus lost (interruption)" } else { "focus back" });
            self.audio(s);
            s.rumble_suspend(INTERRUPTED, on);
        }
    }

    pub fn event(&mut self, s: &mut impl System, what: i32) {
        match what {
            PAUSE_ACTIVITY => {
                self.resumed = false;
                s.input_release();
                if !self.suspended {
                    s.focus(OUT_OF_FOCUS);
                }
                s.rumble_suspend(INACTIVE, true);
            }
            STOP => {
                self.background = true;
                self.apply(s, if self.paused { "background (paused)" } else { "background" });
                s.memory_aside(true);
            }
            START => {
                self.background = false;
                s.memory_aside(false);
                self.apply(s, "foreground");
                if self.paused {
                    crate::log!("[lifecycle] foreground, paused: the game waits for a tap");
                }
            }
            RESUME_ACTIVITY => {
                self.resumed = true;
                s.rumble_suspend(INACTIVE, false);
                if !self.suspended {
                    s.focus(IN_FOCUS);
                }
            }
            PAUSE if !self.paused => {
                self.paused = true;
                s.input_release();
                self.apply(s, "paused");
            }
            CONTINUE if self.paused => {
                self.paused = false;
                self.apply(s, "continued");
            }
            PAUSE | CONTINUE => {}
            _ => crate::log!("[RED] lifecycle: unknown event {what}"),
        }
    }
}

impl Default for Lifecycle {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Log(Vec<String>);

    impl System for Log {
        fn focus(&mut self, s: i32) {
            self.0.push(format!("focus {s}"));
        }
        fn audio_suspend(&mut self, on: bool) {
            self.0.push(format!("audio {}", u8::from(on)));
        }
        fn clock_freeze(&mut self, on: bool) {
            self.0.push(format!("clock {}", u8::from(on)));
        }
        fn graphics_suspend(&mut self, on: bool) {
            self.0.push(format!("gfx {}", u8::from(on)));
        }
        fn guest_suspend(&mut self, on: bool) {
            self.0.push(format!("guest {}", u8::from(on)));
        }
        fn watchdog_hold(&mut self, on: bool) {
            self.0.push(format!("watch {}", u8::from(on)));
        }
        fn shaders_continue(&mut self) {
            self.0.push("shaders".into());
        }
        fn input_release(&mut self) {
            self.0.push("release".into());
        }
        fn rumble_suspend(&mut self, r: u32, on: bool) {
            self.0.push(format!("rumble {r} {}", u8::from(on)));
        }
        fn memory_aside(&mut self, on: bool) {
            self.0.push(format!("memory {}", u8::from(on)));
        }
    }

    fn run(l: &mut Lifecycle, e: i32) -> Vec<String> {
        let mut log = Log::default();
        l.event(&mut log, e);
        log.0
    }

    #[test]
    fn home_and_back() {
        let mut l = Lifecycle::new();
        assert_eq!(run(&mut l, RESUME_ACTIVITY), ["rumble 1 0", "focus 1"]);
        assert_eq!(run(&mut l, PAUSE_ACTIVITY), ["release", "focus 2", "rumble 1 1"]);
        assert_eq!(run(&mut l, STOP), ["focus 2", "focus 3", "audio 1", "clock 1", "gfx 1", "guest 1", "watch 1", "memory 1"]);
        assert_eq!(run(&mut l, START), ["memory 0", "watch 0", "guest 0", "gfx 0", "clock 0", "audio 0", "focus 2", "shaders"]);
        assert_eq!(run(&mut l, RESUME_ACTIVITY), ["rumble 1 0", "focus 1"]);
    }

    #[test]
    fn a_pause_outlasts_the_background() {
        let mut l = Lifecycle::new();
        run(&mut l, RESUME_ACTIVITY);
        assert_eq!(run(&mut l, PAUSE)[..3], ["release", "focus 2", "focus 3"]);
        assert!(run(&mut l, PAUSE).is_empty() && l.paused());
        assert_eq!(run(&mut l, STOP), ["memory 1"]);
        assert_eq!(run(&mut l, START), ["memory 0"]);
        assert_eq!(run(&mut l, CONTINUE).last().unwrap(), "focus 1");
        assert!(run(&mut l, CONTINUE).is_empty() && run(&mut l, 9).is_empty());
    }

    #[test]
    fn an_interruption_keeps_the_audio_off_through_a_resume() {
        let mut l = Lifecycle::new();
        let mut log = Log::default();
        l.audio_interrupt(&mut log, true);
        l.audio_interrupt(&mut log, true);
        assert_eq!(log.0, ["audio 1", "rumble 2 1"]);
        run(&mut l, STOP);
        assert!(run(&mut l, START).contains(&"audio 1".to_string()));
    }
}
