//! The game screen's window, held back until the run's environment is set: a surface can arrive before
//! the start, and the replay reads its switches when it gets the window.

/// Holds the app's reference to the current window; the host takes its own when it keeps one.
pub struct Held<W: Copy> {
    window: Option<W>,
    ready: bool,
}

impl<W: Copy> Held<W> {
    pub const fn new() -> Self {
        Held { window: None, ready: false }
    }

    /// Takes over a new window (None: the surface is gone) with the caller's reference.
    pub fn set(&mut self, window: Option<W>, host: impl FnOnce(Option<W>), release: impl FnOnce(W)) {
        if self.ready {
            host(window);
        }
        // after the host has let go of it
        if let Some(old) = std::mem::replace(&mut self.window, window) {
            release(old);
        }
    }

    /// The environment is set: the host gets the window there is, and every later one at once.
    pub fn ready(&mut self, host: impl FnOnce(Option<W>)) {
        self.ready = true;
        if self.window.is_some() {
            host(self.window);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn a_window_waits_for_the_start_and_is_released_once() {
        let log = RefCell::new(Vec::new());
        let host = |w: Option<u32>| log.borrow_mut().push(format!("host {w:?}"));
        let release = |w: u32| log.borrow_mut().push(format!("release {w}"));
        let mut held = Held::new();
        held.set(Some(1), host, release);
        held.set(Some(2), host, release);
        held.ready(host);
        held.set(None, host, release);
        held.set(None, host, release);
        assert_eq!(log.into_inner(), ["release 1", "host Some(2)", "host None", "release 2", "host None"]);
    }
}
