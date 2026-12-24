//! The draws' counters: uses of guest memory that is not placed, by kind, and the skipped and run draws
//! and dispatches. The replay thread writes them and other threads read them.

use crate::gfx::replay::notes::SKS_N;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

/// The kinds of use of memory that is not placed.
#[derive(Clone, Copy)]
pub enum Kind {
    Index,
    Indirect,
    Vertex,
    Storage,
    Uniform,
    Update,
}

const KINDS: usize = 6;
const NAME: [&str; KINDS] = ["index buffer", "indirect arguments", "vertex stream", "storage buffer", "uniform buffer", "inline buffer update"];

/// A skip whose cause is the device or its driver.
#[derive(Clone, Copy)]
pub enum Cause {
    Shader,
    Pipeline,
    Feature,
}

/// C's `%#llx`: no `0x` before a zero.
pub fn hex(x: u64) -> String {
    if x == 0 {
        "0".into()
    } else {
        format!("{x:#x}")
    }
}

pub struct Counts {
    unp: [AtomicU64; KINDS],
    /// The last use's address and kind.
    addr: AtomicU64,
    kind: AtomicUsize,
    /// `unp` as the last line of [`Counts::text`] said it.
    last: [AtomicU64; KINDS],
    draws: AtomicU64,
    /// Every skip, the device-caused and the warm ones too.
    skipped: AtomicU64,
    dispatches: AtomicU64,
    /// Skips while a pipeline is made in the background.
    warm: AtomicU64,
    device: [AtomicU64; SKS_N],
    render_passes: AtomicU64,
}

pub static COUNTS: Counts = Counts::new();

fn bump(a: &AtomicU64) {
    a.fetch_add(1, Relaxed);
}

impl Counts {
    pub const fn new() -> Counts {
        Counts {
            unp: [const { AtomicU64::new(0) }; KINDS],
            addr: AtomicU64::new(0),
            kind: AtomicUsize::new(0),
            last: [const { AtomicU64::new(0) }; KINDS],
            draws: AtomicU64::new(0),
            skipped: AtomicU64::new(0),
            dispatches: AtomicU64::new(0),
            warm: AtomicU64::new(0),
            device: [const { AtomicU64::new(0) }; SKS_N],
            render_passes: AtomicU64::new(0),
        }
    }

    pub fn unplaced(&self, k: Kind, addr: u64) {
        bump(&self.unp[k as usize]);
        self.addr.store(addr, Relaxed);
        self.kind.store(k as usize, Relaxed);
    }

    pub fn skip(&self) {
        bump(&self.skipped);
    }

    /// Counts the cause only: the caller also calls [`Counts::skip`].
    pub fn skip_device(&self, c: Cause) {
        bump(&self.device[c as usize]);
    }

    /// Counts the warm skip only: the caller also calls [`Counts::skip`].
    pub fn skip_warm(&self) {
        bump(&self.warm);
    }

    pub fn draw(&self) {
        bump(&self.draws);
    }

    pub fn dispatch(&self) {
        bump(&self.dispatches);
    }

    pub fn render_pass(&self) {
        bump(&self.render_passes);
    }

    pub fn render_passes(&self) -> u64 {
        self.render_passes.load(Relaxed)
    }

    /// `vka_draw_stats`: draws, skipped, dispatches.
    pub fn stats(&self) -> (u64, u64, u64) {
        (self.draws.load(Relaxed), self.skipped.load(Relaxed), self.dispatches.load(Relaxed))
    }

    pub fn warm_skips(&self) -> u64 {
        self.warm.load(Relaxed)
    }

    /// `vka_draw_skips`: the device-caused skips by cause, the draws and dispatches that ran and every
    /// other skip.
    pub fn skips(&self) -> ([u64; SKS_N], u64, u64) {
        let dev: [u64; SKS_N] = std::array::from_fn(|i| self.device[i].load(Relaxed));
        let t = dev.iter().fold(0u64, |a, b| a.wrapping_add(*b));
        let work = self.draws.load(Relaxed).wrapping_add(self.dispatches.load(Relaxed));
        let skipped = self.skipped.load(Relaxed);
        (dev, work, skipped.saturating_sub(t))
    }

    /// `vka_draw_unplaced`: the uses since the last line and in all; empty while none is new.
    pub fn text(&self) -> String {
        let all: [u64; KINDS] = std::array::from_fn(|i| self.unp[i].load(Relaxed));
        let d: [u64; KINDS] = std::array::from_fn(|i| all[i].wrapping_sub(self.last[i].load(Relaxed)));
        if d.iter().fold(0u64, |a, b| a.wrapping_add(*b)) == 0 {
            return String::new();
        }
        let s = format!(
            "guest memory that is not placed, since the last line (in all): {} ({}) draws skipped for their index buffer, {} ({}) draws or dispatches skipped for their indirect arguments, \
             {} ({}) vertex streams read zeros, {} ({}) storage buffers not bound, {} ({}) uniform buffers bound as copies, {} ({}) inline buffer updates cut; the last: {} at {}",
            d[0], all[0], d[1], all[1], d[2], all[2], d[3], all[3], d[4], all[4], d[5], all[5],
            NAME[self.kind.load(Relaxed)],
            hex(self.addr.load(Relaxed))
        );
        for i in 0..KINDS {
            self.last[i].store(all[i], Relaxed);
        }
        s
    }
}

impl Default for Counts {
    fn default() -> Counts {
        Counts::new()
    }
}

/// A skipped draw or dispatch: counted, and said the first four times at this place. The caller returns.
#[macro_export]
macro_rules! draw_skip {
    ($($a:tt)*) => {{
        $crate::gfx::draw::unplaced::COUNTS.skip();
        static SAID: ::std::sync::atomic::AtomicI32 = ::std::sync::atomic::AtomicI32::new(0);
        if SAID.fetch_add(1, ::std::sync::atomic::Ordering::Relaxed) < 4 {
            $crate::vred!($($a)*);
        }
    }};
}

/// [`draw_skip!`] counted as a device cause.
#[macro_export]
macro_rules! draw_skip_device {
    ($c:expr, $($a:tt)*) => {{
        $crate::gfx::draw::unplaced::COUNTS.skip_device($c);
        $crate::draw_skip!($($a)*);
    }};
}

/// [`draw_skip!`] counted as memory that is not placed.
#[macro_export]
macro_rules! draw_skip_unplaced {
    ($k:expr, $addr:expr, $($a:tt)*) => {{
        $crate::gfx::draw::unplaced::COUNTS.unplaced($k, $addr);
        $crate::draw_skip!($($a)*);
    }};
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_says_the_new_and_the_total_and_nothing_while_none_is_new() {
        let c = Counts::new();
        assert_eq!(c.text(), "");
        c.unplaced(Kind::Index, 0x10);
        c.unplaced(Kind::Vertex, 0x20);
        c.unplaced(Kind::Update, 0);
        assert_eq!(
            c.text(),
            "guest memory that is not placed, since the last line (in all): 1 (1) draws skipped for their index buffer, 0 (0) draws or dispatches skipped for their indirect arguments, \
             1 (1) vertex streams read zeros, 0 (0) storage buffers not bound, 0 (0) uniform buffers bound as copies, 1 (1) inline buffer updates cut; the last: inline buffer update at 0"
        );
        assert_eq!(c.text(), "");
        c.unplaced(Kind::Indirect, 0x1234);
        c.unplaced(Kind::Storage, 1);
        c.unplaced(Kind::Uniform, 0xabc);
        assert_eq!(
            c.text(),
            "guest memory that is not placed, since the last line (in all): 0 (1) draws skipped for their index buffer, 1 (1) draws or dispatches skipped for their indirect arguments, \
             0 (1) vertex streams read zeros, 1 (1) storage buffers not bound, 1 (1) uniform buffers bound as copies, 0 (1) inline buffer updates cut; the last: uniform buffer at 0xabc"
        );
    }

    #[test]
    fn device_skips_are_taken_out_of_the_other_skips() {
        let c = Counts::new();
        c.draw();
        c.dispatch();
        c.dispatch();
        for _ in 0..5 {
            c.skip();
        }
        c.skip_device(Cause::Pipeline);
        c.skip_device(Cause::Feature);
        c.skip_device(Cause::Feature);
        c.skip_warm();
        assert_eq!(c.skips(), ([0, 1, 2], 3, 2));
        assert_eq!(c.stats(), (1, 5, 2));
        assert_eq!(c.warm_skips(), 1);
        // causes past the skips: nothing is left over
        c.skip_device(Cause::Shader);
        c.skip_device(Cause::Shader);
        c.skip_device(Cause::Shader);
        assert_eq!(c.skips(), ([3, 1, 2], 3, 0));
    }

    #[test]
    fn the_skip_macros_count_what_the_c_s_do() {
        // the process's counters: other tests may add to them, never take
        let (dev0, _, _) = COUNTS.skips();
        let (_, s0, _) = COUNTS.stats();
        crate::draw_skip!("plain {}", 1);
        crate::draw_skip_device!(Cause::Shader, "device");
        crate::draw_skip_unplaced!(Kind::Index, 0x40, "unplaced");
        assert!(COUNTS.stats().1 >= s0 + 3);
        assert!(COUNTS.skips().0[0] >= dev0[0] + 1);
        assert!(COUNTS.text().contains("draws skipped for their index buffer"));
    }
}
