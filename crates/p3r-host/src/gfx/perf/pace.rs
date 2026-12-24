//! The pace window (`vka_pace.h`): what decides a dynamic present interval's frame rate, counted over a
//! few seconds so one log line can say which limit holds it.
//!
//! Free of Android and Vulkan: the window is plain numbers, so the Mac's unit test checks the counts,
//! the percentile and the interval list against the C.

/// Frames are counted at each present interval from 1 to `MAX_ITV` 60 Hz vsyncs; index 0 is "other".
pub const MAX_ITV: usize = 6;
/// How many GPU times and spans a window keeps.
pub const N: usize = 1024;

/// `lround`: halves away from zero.
fn lround(x: f64) -> i64 {
    if x >= 0.0 {
        (x + 0.5) as i64
    } else {
        -((-x + 0.5) as i64)
    }
}

/// The present interval of a period in 60 Hz vsyncs (1 = 16.7 ms), 0 when it is none of 1..=MAX_ITV.
/// NaN, negative and huge periods stay out of the cast.
pub fn interval(period_s: f64) -> i32 {
    if !(period_s > 0.004) || !(period_s < (MAX_ITV as f64 + 0.5) / 60.0) {
        return 0;
    }
    let k = lround(period_s * 60.0);
    if (1..=MAX_ITV as i64).contains(&k) {
        k as i32
    } else {
        0
    }
}

impl Default for Pace {
    fn default() -> Pace {
        Pace::new()
    }
}

/// A time in ms as whole us, clamped to 0..1000 s so a bogus time cannot overflow the cast.
pub fn us(ms: f64) -> u32 {
    if ms >= 1e6 {
        1_000_000_000
    } else {
        lround(ms * 1000.0) as u32
    }
}

/// One window of the pace line.
pub struct Pace {
    /// Window start in ns; 0: not started.
    pub t0: u64,
    /// Frames at each present interval; [0] is the ones that are none of 1..=MAX_ITV.
    pub itv: [u32; MAX_ITV + 1],
    pub gpu_us: [u32; N],
    pub span_us: [u32; N],
    pub ng: usize,
    pub ns: usize,
    /// Frame, draws, replay recording and its CPU time (ns) at the window's start.
    pub f0: u64,
    pub draws0: u64,
    pub rec0: u64,
    pub cpu0: u64,
}

impl Pace {
    /// An empty window.
    pub const fn new() -> Pace {
        Pace { t0: 0, itv: [0; MAX_ITV + 1], gpu_us: [0; N], span_us: [0; N], ng: 0, ns: 0, f0: 0, draws0: 0, rec0: 0, cpu0: 0 }
    }

    /// One frame at the period the game asked for.
    pub fn frame(&mut self, period_s: f64) {
        let k = interval(period_s);
        self.itv[k as usize] += 1;
    }

    /// A frame's GPU time and its span (recording start to GPU end) in ms. A time <= 0 or NaN is not in
    /// yet, so it is not counted.
    pub fn gpu(&mut self, gpu_ms: f64, span_ms: f64) {
        if gpu_ms > 0.0 && self.ng < N {
            self.gpu_us[self.ng] = us(gpu_ms);
            self.ng += 1;
        }
        if span_ms > 0.0 && self.ns < N {
            self.span_us[self.ns] = us(span_ms);
            self.ns += 1;
        }
    }

    /// Start the next window: the counters at its start, and nothing counted yet.
    pub fn reset(&mut self, now: u64, f: u64, draws: u64, rec: u64, cpu: u64) {
        self.itv = [0; MAX_ITV + 1];
        self.ng = 0;
        self.ns = 0;
        self.t0 = now;
        self.f0 = f;
        self.draws0 = draws;
        self.rec0 = rec;
        self.cpu0 = cpu;
    }
}

/// The `pct`-th percentile (0-100) of `v[..n]` in ms. Sorts `v`. -1 when n is 0.
pub fn pct(v: &mut [u32], n: usize, pct: i32) -> f64 {
    if n == 0 {
        return -1.0;
    }
    let v = &mut v[..n];
    for i in 1..n {
        let x = v[i];
        let mut j = i;
        while j > 0 && v[j - 1] > x {
            v[j] = v[j - 1];
            j -= 1;
        }
        v[j] = x;
    }
    let mut k = (n as i64 * i64::from(pct) / 100) as usize;
    if k >= n {
        k = n - 1;
    }
    f64::from(v[k]) / 1000.0
}

/// A thread's scheduling counters: where its wall time goes.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Thr {
    /// ns on a core.
    pub run_ns: u64,
    /// ns runnable, waiting for a core.
    pub wait_ns: u64,
    /// Blocked on a lock, a futex, a fence.
    pub vol: u64,
    /// Preempted.
    pub invol: u64,
}

impl Thr {
    /// No counters read yet.
    pub const ZERO: Thr = Thr { run_ns: 0, wait_ns: 0, vol: 0, invol: 0 };
}

/// `/proc/<pid>/task/<tid>/schedstat`: "<ns on a core> <ns runnable, waiting for a core> <timeslices>".
/// False when the two numbers are not there.
pub fn schedstat(t: &str, o: &mut Thr) -> bool {
    let mut it = t.split_ascii_whitespace();
    let (Some(r), Some(w)) = (scan_u64(&mut it), scan_u64(&mut it)) else {
        return false;
    };
    o.run_ns = r;
    o.wait_ns = w;
    true
}

/// `sscanf`'s `%llu`: digits from the first one, and nothing when the token does not start with one.
fn scan_u64<'a>(it: &mut impl Iterator<Item = &'a str>) -> Option<u64> {
    let s = it.next()?;
    let d: Vec<u8> = s.bytes().take_while(u8::is_ascii_digit).collect();
    (!d.is_empty()).then(|| d.iter().fold(0u64, |a, &b| a * 10 + u64::from(b - b'0')))
}

/// `/proc/<pid>/task/<tid>/status`: "voluntary_ctxt_switches:" (the thread blocked) and
/// "nonvoluntary_ctxt_switches:" (it was preempted). False when either is missing or unreadable.
pub fn status(t: &str, o: &mut Thr) -> bool {
    // 25 and 27 are the lengths of "\nvoluntary_ctxt_switches:" and "nonvoluntary_ctxt_switches:".
    let Some(v) = t.find("\nvoluntary_ctxt_switches:") else { return false };
    let Some(n) = t.find("nonvoluntary_ctxt_switches:") else { return false };
    let Some(a) = scan_u64(&mut t[v + 25..].split_ascii_whitespace()) else { return false };
    let Some(b) = scan_u64(&mut t[n + 27..].split_ascii_whitespace()) else { return false };
    o.vol = a;
    o.invol = b;
    true
}

/// The counters' change from `a` to `b`. A counter that went back — a new thread under the same slot —
/// reads as 0.
pub fn delta(a: &Thr, b: &Thr) -> Thr {
    Thr {
        run_ns: b.run_ns.saturating_sub(a.run_ns),
        wait_ns: b.wait_ns.saturating_sub(a.wait_ns),
        vol: b.vol.saturating_sub(a.vol),
        invol: b.invol.saturating_sub(a.invol),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_interval_of_a_period() {
        assert_eq!(interval(1.0 / 60.0), 1);
        assert_eq!(interval(1.0 / 30.0), 2);
        assert_eq!(interval(1.0 / 15.0), 4);
        assert_eq!(interval(1.0 / 90.0), 1); // 0.67 vsyncs rounds to 1
        // the guard keeps period * 60 below 6.5, so 7 can never come out
        assert_eq!(interval(7.0 / 60.0), 0);
        assert_eq!(interval(0.004), 0); // not > 0.004
        assert_eq!(interval(0.2), 0); // (6 + 0.5) / 60 = 0.10833, so 0.2 is out
        assert_eq!(interval(-1.0), 0);
        assert_eq!(interval(f64::NAN), 0);
        assert_eq!(interval(f64::INFINITY), 0);
        // 1.5 vsyncs rounds away from zero to 2
        assert_eq!(interval(1.5 / 60.0), 2);
    }

    #[test]
    fn a_time_in_us_is_clamped() {
        assert_eq!(us(0.0), 0);
        assert_eq!(us(1.0), 1000);
        assert_eq!(us(1.5), 1500);
        assert_eq!(us(1e6), 1_000_000_000);
        assert_eq!(us(1e9), 1_000_000_000);
    }

    #[test]
    fn the_window_counts_and_resets() {
        let mut p = Pace::default();
        p.reset(1000, 10, 20, 30, 40);
        assert_eq!(p.t0, 1000);
        assert_eq!((p.f0, p.draws0, p.rec0, p.cpu0), (10, 20, 30, 40));
        p.frame(1.0 / 30.0);
        p.frame(1.0 / 30.0);
        p.frame(0.0);
        assert_eq!(p.itv, [1, 0, 2, 0, 0, 0, 0]);
        p.gpu(2.0, 3.0);
        p.gpu(-1.0, f64::NAN); // not in yet
        assert_eq!((p.ng, p.ns), (1, 1));
        assert_eq!((p.gpu_us[0], p.span_us[0]), (2000, 3000));
        p.reset(2000, 50, 60, 70, 80);
        assert_eq!(p.itv, [0; MAX_ITV + 1]);
        assert_eq!((p.ng, p.ns, p.t0), (0, 0, 2000));
    }

    #[test]
    fn the_ring_keeps_only_the_first_thousand() {
        let mut p = Pace::default();
        for i in 0..(N + 5) {
            p.gpu(i as f64, 0.0);
        }
        assert_eq!(p.ng, N);
        // 0 ms is not in yet, so the first counted one is 1 ms
        assert_eq!(p.gpu_us[0], 1000);
        assert_eq!(p.gpu_us[N - 1], us(N as f64));
    }

    #[test]
    fn the_percentile_sorts_and_picks() {
        let mut v = [3000, 1000, 2000, 4000, 5000, 0, 0, 0];
        assert_eq!(pct(&mut v, 5, 50), 3.0); // k = 2 of 5, of the sorted 1000..5000
        assert_eq!(v, [1000, 2000, 3000, 4000, 5000, 0, 0, 0]);
        assert_eq!(pct(&mut v, 5, 90), 5.0); // k = 4, the last
        assert_eq!(pct(&mut v, 5, 100), 5.0); // k = 5 is past the end, so the last
        assert_eq!(pct(&mut v, 5, 0), 1.0);
        let mut none = [0; 1];
        assert_eq!(pct(&mut none, 0, 50), -1.0);
    }

    #[test]
    fn the_scheduling_counters() {
        let mut t = Thr::default();
        assert!(schedstat("  1234567 8901234 42\n", &mut t));
        assert_eq!((t.run_ns, t.wait_ns), (1234567, 8901234));
        assert!(!schedstat("1234567", &mut t));
        assert!(!schedstat("", &mut t));

        let mut t = Thr::default();
        let s = "Name:\tx\nState:\tS\nvoluntary_ctxt_switches:\t7\nnonvoluntary_ctxt_switches:\t9\n";
        assert!(status(s, &mut t));
        assert_eq!((t.vol, t.invol), (7, 9));
        assert!(!status("voluntary_ctxt_switches:\t7\n", &mut t)); // no newline before it, no other
        assert!(!status("\nvoluntary_ctxt_switches:\t7\n", &mut t));
        assert!(!status("\nvoluntary_ctxt_switches:\tx\nnonvoluntary_ctxt_switches:\t9\n", &mut t));
    }

    #[test]
    fn a_counter_that_went_back_reads_as_zero() {
        let a = Thr { run_ns: 100, wait_ns: 50, vol: 5, invol: 3 };
        let b = Thr { run_ns: 40, wait_ns: 60, vol: 5, invol: 1 };
        assert_eq!(delta(&a, &b), Thr { run_ns: 0, wait_ns: 10, vol: 0, invol: 0 });
        assert_eq!(delta(&b, &a), Thr { run_ns: 60, wait_ns: 0, vol: 0, invol: 2 });
    }
}