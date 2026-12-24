//! The GPU-wait trace and the worker's statistics lines (`vka_worker.c`).
//!
//! The trace (DM_VK_QS_TRACE, 512 events by default, 0 = off) keeps the last events of the queue
//! scheduler and the submissions in a ring of its own: each submission as the worker takes it, each
//! park, each wait that held at once and whose value it saw, each release and valve, each replayed event
//! signal, each commit with its timeline signal, the GPU's progress, each part handed over, each event
//! value the completion thread wrote, presents, CPU threads' fence waits and failed submits. Nothing is
//! logged while all goes well; when a GPU hang is declared the ring is printed oldest first, and the
//! mutex is let go before any line is written.
//!
//! The statistics are the deltas since the last present: how many waits parked and how they ended, and
//! the texture pool table's writes. Both are pure, so the lines are checked here.

use crate::gfx::worker::sched::{NWHY, Sched, Why};
use std::ffi::c_void;
use std::sync::{Mutex, MutexGuard, OnceLock};

/// The trace's kinds (vka.h's `QT_*`).
pub mod qt {
    pub const SUB: u8 = 1;
    pub const PARK: u8 = 2;
    pub const PASS: u8 = 3;
    pub const RELEASE: u8 = 4;
    pub const GATE: u8 = 5;
    pub const FORCE: u8 = 6;
    pub const SIGNAL: u8 = 7;
    pub const COMMIT: u8 = 8;
    pub const PART: u8 = 9;
    pub const LAND: u8 = 10;
    pub const PRESENT: u8 = 11;
    pub const CPU_WAIT: u8 = 12;
    pub const SUBMIT_ERR: u8 = 13;
    pub const SLOT: u8 = 14;
}

/// One traced event.
#[derive(Clone, Copy)]
pub struct Qt {
    // SAFETY: the ring is behind its own mutex, and the word's address is only read for its text.
    pub t: u64,
    pub q: u64,
    pub f: u64,
    pub x: u64,
    pub a: u32,
    pub b: u32,
    pub c: u32,
    pub d: u32,
    pub w: *const c_void,
    pub kind: u8,
}

// SAFETY: the ring is behind its own mutex, and a word's address is only read for its text.
unsafe impl Send for Qt {}
unsafe impl Sync for Qt {}

/// The trace's ring, behind its own mutex.
struct Ring {
    q: Vec<Qt>,
    i: u64,
}

/// The trace's ring: 512 events, its own mutex.
pub struct Trace {
    n: usize,
    mu: Mutex<Ring>,
}

static TRACE: OnceLock<Trace> = OnceLock::new();

fn trace() -> &'static Trace {
    TRACE.get_or_init(|| {
        let n = 512usize;
        Trace { n, mu: Mutex::new(Ring { q: vec![Qt { t: 0, q: 0, f: 0, x: 0, a: 0, b: 0, c: 0, d: 0, w: std::ptr::null(), kind: 0 }; n], i: 0 }) }
    })
}

fn lock(t: &Trace) -> MutexGuard<'_, Ring> {
    t.mu.lock().unwrap_or_else(|e| e.into_inner())
}

/// The trace is on: its ring was made.
pub fn on() -> bool {
    trace().n > 0
}

/// One event of the trace.
pub fn add(kind: u8, q: u64, fence: u64, x: u64, a: u32, b: u32, c: u32, d: u32, w: *const c_void, now: u64) {
    let t = trace();
    if t.n == 0 {
        return;
    }
    let mut g = lock(t);
    let at = (g.i % t.n as u64) as usize;
    g.q[at] = Qt { t: now, q, f: fence, x, a, b, c, d, w, kind };
    g.i += 1;
}

/// `qt_op`: the predicate's words.
fn op(mode: u32) -> &'static str {
    if mode != 0 { ">=" } else { "==" }
}

/// `qs_why_name`, by number; "?" past the last one.
fn why(i: u32) -> &'static str {
    match i {
        0 => Why::Present.name(),
        1 => Why::Forget.name(),
        2 => Why::CpuWait.name(),
        3 => Why::Slots.name(),
        4 => Why::Backlog.name(),
        5 => Why::ParkTime.name(),
        6 => Why::Program.name(),
        _ => "?",
    }
}

/// Where a wait that held at once was signalled from.
const SRC: [&str; 4] = ["?", "a signal queued this frame", "a signal queued in an earlier frame", "memory"];

/// One line of the dump, or none for a kind nothing prints.
pub fn line(e: &Qt, now: u64) -> Option<String> {
    let Qt { t, q, f, x, a, b, c, d, w, kind } = *e;
    let ms = if now > t { (now - t) as f64 / 1e6 } else { 0.0 };
    let s = match kind {
        qt::SUB => {
            if a == 1 {
                format!("qtrace -{ms:.2} ms: queue {q} submission {f} (frame {x}) taken; its first wait: event {w:p} {op} {c}", op = op(b))
            } else {
                let tail = if a == 2 { "; its first wait: a sync" } else if a == 3 { " (a queue-level wait for a fence)" } else { "" };
                format!("qtrace -{ms:.2} ms: queue {q} submission {f} (frame {x}) taken{tail}")
            }
        }
        qt::PARK => {
            if w.is_null() {
                format!("qtrace -{ms:.2} ms: queue {q} submission {f} parked at a wait for fence {x}")
            } else {
                format!(
                    "qtrace -{ms:.2} ms: queue {q} submission {f} parked {} at event {w:p} {} {}: the replay sees {c} ({}{x}), memory {d}",
                    if a & 1 != 0 { "whole" } else { "after a cut" },
                    op(a >> 1),
                    b,
                    if x != 0 { "a signal queued by submission " } else { "memory" }
                )
            }
        }
        qt::PASS => format!(
            "qtrace -{ms:.2} ms: queue {q} submission {f}: its wait on event {w:p} {} {} held at once: {c} from {} (submission {x}), memory {d}",
            op(a >> 4),
            b,
            SRC[(a & 3) as usize]
        ),
        qt::RELEASE => format!(
            "qtrace -{ms:.2} ms: queue {q} submission {f} goes on after {:.2} ms (event {w:p} {} {}: sees {c}, memory {d})",
            x as f64 / 1e3,
            op(a),
            b
        ),
        qt::GATE => format!("qtrace -{ms:.2} ms: queue {q} submission {f} gated at event {w:p} {} {} (memory {d})", op(a), b),
        qt::FORCE => format!("qtrace -{ms:.2} ms: every park released with its waits passed ({})", why(a)),
        qt::SIGNAL => format!(
            "qtrace -{ms:.2} ms: queue {q} submission {f} replays a signal of event {w:p} ({} {}): the replay sees {c}",
            if a != 0 { "ADD" } else { "WRITE" },
            b
        ),
        qt::COMMIT => format!(
            "qtrace -{ms:.2} ms: queue {q} submission {f} {}: {}{x}; GPU done to {b}, {c} handed to the queue",
            if a != 0 { "committed whole" } else { "cut: its part so far committed" },
            if x != 0 { "timeline signal " } else { "no timeline signal (its own fence) " }
        ),
        qt::PART => format!("qtrace -{ms:.2} ms: submission {f}: part {a} handed to the queue (a part split)"),
        qt::LAND => format!(
            "qtrace -{ms:.2} ms: completion: event {w:p} {} {} written, now {c} (GPU done past {f})",
            if a != 0 { "ADD" } else { "WRITE" },
            b
        ),
        qt::PRESENT => format!("qtrace -{ms:.2} ms: present {x}"),
        qt::CPU_WAIT => {
            if a != 0 {
                format!("qtrace -{ms:.2} ms: a CPU thread blocks on fence {f}")
            } else {
                format!("qtrace -{ms:.2} ms: a CPU thread's fence wait ended")
            }
        }
        qt::SLOT => {
            let xp = x as *const c_void;
            format!(
                "qtrace -{ms:.2} ms: pool table slot {b} of binding {a} now holds view {w:p} instead of {xp:p} (written at {})",
                if q == 1 { "a binding" } else { "a submission's start" }
            )
        }
        qt::SUBMIT_ERR => format!("qtrace -{ms:.2} ms: submission {f}: a submit returned {}", a as i32),
        _ => return None,
    };
    Some(s)
}

/// The last events, oldest first, and how many there are. The ring is copied out: its mutex is not
/// held over a log.
pub fn snapshot() -> Vec<Qt> {
    let t = trace();
    if t.n == 0 {
        return Vec::new();
    }
    let g = lock(t);
    let n = g.i.min(t.n as u64);
    let i0 = g.i - n;
    (0..n).map(|i| g.q[((i0 + i) % t.n as u64) as usize]).collect()
}

/// The worker's statistics since the last present.
#[derive(Default)]
pub struct Stats {
    p0: u64,
    w0: u64,
    r0: u64,
    f0: [u64; NWHY],
    g0: u64,
    gw0: u64,
    gc0: u64,
    gt0: u64,
    gn0: u64,
    pq0: u64,
    po0: u64,
    pm0: u64,
    sw0: u64,
    sc0: u64,
}

/// The gate counters `vka_gate_stats` answers: words, CPU waits, times, and the nanoseconds held.
pub type Gate = (u64, u64, u64, u64);

/// The lines of the present's statistics, and the counters put back for the next one.
pub fn lines(s: &mut Stats, ticket: u64, sc: &Sched, gate: Gate, tex: (u64, u64)) -> Vec<String> {
    let (gw, gc, gt, gn) = gate;
    let df: [u64; NWHY] = std::array::from_fn(|i| sc.n_force[i] - s.f0[i]);
    let any = sc.n_park - s.p0 + sc.n_gate - s.g0 + df.iter().sum::<u64>();
    let mut out = Vec::new();
    if any != 0 {
        let b: String = (0..NWHY).filter(|&i| df[i] != 0).fold(String::new(), |mut b, i| {
            use std::fmt::Write;
            let _ = write!(b, ", {} {}", why(i as u32), df[i]);
            b
        });
        out.push(format!(
            "GPU waits up to present {ticket}: {} parked ({} whole, before any of the submission), {} went on after their producer; released early by{}; {} held when first asked ({} by a signal queued this frame, {} by one queued in an earlier frame, {} by memory); event words in flight at most {}",
            sc.n_park - s.p0,
            sc.n_whole - s.w0,
            sc.n_release - s.r0,
            if b.is_empty() { " nothing" } else { &b },
            sc.n_pass_queued - s.pq0 + sc.n_pass_old - s.po0 + sc.n_pass_mem - s.pm0,
            sc.n_pass_queued - s.pq0,
            sc.n_pass_old - s.po0,
            sc.n_pass_mem - s.pm0,
            sc.evpeak
        ));
        out.push(format!(
            "texture pool table up to present {ticket}: {} slots written, {} of them changed the view a slot held (each a write under parts that may read it)",
            tex.0 - s.sw0,
            tex.1 - s.sc0
        ));
        s.sw0 = tex.0;
        s.sc0 = tex.1;
        if sc.n_gate - s.g0 != 0 {
            let n = gw - s.gw0 + gc - s.gc0 + gt - s.gt0;
            out.push(format!(
                "GPU waits for the CPU up to present {ticket}: {} gated (the replay went on, the GPU waited {:.2} ms each); opened by their event {}, by a CPU wait {}, by their time {}",
                sc.n_gate - s.g0,
                if n != 0 { (gn - s.gn0) as f64 / 1e6 / n as f64 } else { 0.0 },
                gw - s.gw0,
                gc - s.gc0,
                gt - s.gt0
            ));
        }
    }
    s.g0 = sc.n_gate;
    s.gw0 = gw;
    s.gc0 = gc;
    s.gt0 = gt;
    s.gn0 = gn;
    s.p0 = sc.n_park;
    s.w0 = sc.n_whole;
    s.r0 = sc.n_release;
    s.f0 = sc.n_force;
    s.pq0 = sc.n_pass_queued;
    s.po0 = sc.n_pass_old;
    s.pm0 = sc.n_pass_mem;
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(kind: u8, a: u32, b: u32, c: u32, d: u32, q: u64, f: u64, x: u64, w: *const c_void) -> Qt {
        Qt { t: 1_000_000, q, f, x, a, b, c, d, w, kind }
    }

    #[test]
    fn the_trace_lines_say_what_each_kind_saw() {
        let w = 0x1000usize as *const c_void;
        assert_eq!(
            line(&e(qt::SUB, 1, 1, 6, 0, 3, 7, 9, w), 2_000_000).unwrap(),
            "qtrace -1.00 ms: queue 3 submission 7 (frame 9) taken; its first wait: event 0x1000 >= 6"
        );
        assert_eq!(
            line(&e(qt::SUB, 2, 0, 0, 0, 3, 7, 9, std::ptr::null()), 2_000_000).unwrap(),
            "qtrace -1.00 ms: queue 3 submission 7 (frame 9) taken; its first wait: a sync"
        );
        assert_eq!(
            line(&e(qt::SUB, 3, 0, 0, 0, 3, 7, 9, std::ptr::null()), 2_000_000).unwrap(),
            "qtrace -1.00 ms: queue 3 submission 7 (frame 9) taken (a queue-level wait for a fence)"
        );
        assert_eq!(
            line(&e(qt::PARK, 0, 0, 0, 0, 3, 7, 11, std::ptr::null()), 2_000_000).unwrap(),
            "qtrace -1.00 ms: queue 3 submission 7 parked at a wait for fence 11"
        );
        assert_eq!(
            line(&e(qt::PARK, 1 | 1 << 1, 5, 6, 7, 3, 7, 0x20, w), 2_000_000).unwrap(),
            "qtrace -1.00 ms: queue 3 submission 7 parked whole at event 0x1000 >= 5: the replay sees 6 (a signal queued by submission 32), memory 7"
        );
        assert_eq!(
            line(&e(qt::PASS, 3 | 2 << 4, 5, 6, 7, 3, 7, 0x20, w), 2_000_000).unwrap(),
            "qtrace -1.00 ms: queue 3 submission 7: its wait on event 0x1000 >= 5 held at once: 6 from memory (submission 32), memory 7"
        );
        assert_eq!(
            line(&e(qt::RELEASE, 0, 5, 6, 7, 3, 7, 2_000, w), 2_000_000).unwrap(),
            "qtrace -1.00 ms: queue 3 submission 7 goes on after 2.00 ms (event 0x1000 == 5: sees 6, memory 7)"
        );
        assert_eq!(
            line(&e(qt::GATE, 1, 5, 6, 7, 3, 7, 0, w), 2_000_000).unwrap(),
            "qtrace -1.00 ms: queue 3 submission 7 gated at event 0x1000 >= 5 (memory 7)"
        );
        assert_eq!(
            line(&e(qt::FORCE, Why::Backlog as u32, 0, 0, 0, 0, 0, 0, std::ptr::null()), 2_000_000).unwrap(),
            "qtrace -1.00 ms: every park released with its waits passed (backlog)"
        );
        assert_eq!(
            line(&e(qt::FORCE, 99, 0, 0, 0, 0, 0, 0, std::ptr::null()), 2_000_000).unwrap(),
            "qtrace -1.00 ms: every park released with its waits passed (?)"
        );
        assert_eq!(
            line(&e(qt::SIGNAL, 1, 5, 6, 0, 3, 7, 0, w), 2_000_000).unwrap(),
            "qtrace -1.00 ms: queue 3 submission 7 replays a signal of event 0x1000 (ADD 5): the replay sees 6"
        );
        assert_eq!(
            line(&e(qt::COMMIT, 1, 0, 4, 5, 3, 7, 8, std::ptr::null()), 2_000_000).unwrap(),
            "qtrace -1.00 ms: queue 3 submission 7 committed whole: timeline signal 8; GPU done to 0, 4 handed to the queue"
        );
        assert_eq!(
            line(&e(qt::COMMIT, 0, 0, 4, 5, 3, 7, 0, std::ptr::null()), 2_000_000).unwrap(),
            "qtrace -1.00 ms: queue 3 submission 7 cut: its part so far committed: no timeline signal (its own fence) 0; GPU done to 0, 4 handed to the queue"
        );
        assert_eq!(
            line(&e(qt::PART, 3, 0, 0, 0, 0, 7, 0, std::ptr::null()), 2_000_000).unwrap(),
            "qtrace -1.00 ms: submission 7: part 3 handed to the queue (a part split)"
        );
        assert_eq!(
            line(&e(qt::LAND, 0, 5, 6, 0, 0, 0, 0, w), 2_000_000).unwrap(),
            "qtrace -1.00 ms: completion: event 0x1000 WRITE 5 written, now 6 (GPU done past 0)"
        );
        assert_eq!(line(&e(qt::PRESENT, 0, 0, 0, 0, 0, 0, 12, std::ptr::null()), 2_000_000).unwrap(), "qtrace -1.00 ms: present 12");
        assert_eq!(line(&e(qt::CPU_WAIT, 1, 0, 0, 0, 0, 5, 0, std::ptr::null()), 2_000_000).unwrap(), "qtrace -1.00 ms: a CPU thread blocks on fence 5");
        assert_eq!(line(&e(qt::CPU_WAIT, 0, 0, 0, 0, 0, 0, 0, std::ptr::null()), 2_000_000).unwrap(), "qtrace -1.00 ms: a CPU thread's fence wait ended");
        assert_eq!(
            line(&e(qt::SLOT, 2, 4, 0, 0, 1, 0, 0x40, w), 2_000_000).unwrap(),
            "qtrace -1.00 ms: pool table slot 4 of binding 2 now holds view 0x1000 instead of 0x40 (written at a binding)"
        );
        assert_eq!(
            line(&e(qt::SUBMIT_ERR, 7, 0, 0, 0, 0, 7, 0, std::ptr::null()), 2_000_000).unwrap(),
            "qtrace -1.00 ms: submission 7: a submit returned 7"
        );
        // a kind nothing prints, and a time before the event's own
        assert!(line(&e(0, 0, 0, 0, 0, 0, 0, 0, std::ptr::null()), 2_000_000).is_none());
        assert!(line(&e(qt::PRESENT, 0, 0, 0, 0, 0, 0, 1, std::ptr::null()), 500).unwrap().contains("-0.00 ms"));
    }

    #[test]
    fn the_dump_gives_the_last_events_oldest_first() {
        let t = trace();
        assert!(on());
        assert_eq!(t.n, 512);
        for i in 0..600u64 {
            add(qt::PRESENT, 0, 0, i, 0, 0, 0, 0, std::ptr::null(), 1_000 + i);
        }
        let d = snapshot().iter().filter_map(|e| line(e, 1_000 + 600)).collect::<Vec<String>>();
        // the ring holds the last 512, oldest first
        assert_eq!(d.len(), 512);
        assert!(d[0].ends_with("present 88"));
        assert!(d[511].ends_with("present 599"));
    }

    #[test]
    fn the_statistics_line_counts_what_happened_since_the_last_present() {
        let mut s = Stats::default();
        let mut sc = Sched::new(0);
        // nothing happened: no line, and the counters are put back
        assert!(lines(&mut s, 1, &sc, (0, 0, 0, 0), (0, 0)).is_empty());
        sc.n_park = 3;
        sc.n_whole = 1;
        sc.n_release = 2;
        sc.n_force[Why::Present as usize] = 1;
        sc.n_pass_queued = 4;
        sc.n_pass_old = 1;
        sc.n_pass_mem = 2;
        sc.evpeak = 5;
        let out = lines(&mut s, 300, &sc, (1, 2, 0, 3_000_000), (10, 4));
        assert_eq!(out.len(), 2);
        assert_eq!(
            out[0],
            "GPU waits up to present 300: 3 parked (1 whole, before any of the submission), 2 went on after their producer; released early by, present 1; 7 held when first asked (4 by a signal queued this frame, 1 by one queued in an earlier frame, 2 by memory); event words in flight at most 5"
        );
        assert_eq!(
            out[1],
            "texture pool table up to present 300: 10 slots written, 4 of them changed the view a slot held (each a write under parts that may read it)"
        );
        // the same counters again: nothing new, so no line
        assert!(lines(&mut s, 600, &sc, (1, 2, 0, 3_000_000), (10, 4)).is_empty());
        // a gate since then adds its own line
        sc.n_gate = 2;
        let out = lines(&mut s, 900, &sc, (1, 2, 0, 6_000_000), (10, 4));
        assert_eq!(out.len(), 3);
        assert!(out[0].starts_with("GPU waits up to present 900: 0 parked"));
        assert_eq!(
            out[1],
            "texture pool table up to present 900: 0 slots written, 0 of them changed the view a slot held (each a write under parts that may read it)"
        );
        assert_eq!(
            out[2],
            "GPU waits for the CPU up to present 900: 2 gated (the replay went on, the GPU waited 0.00 ms each); opened by their event 0, by a CPU wait 0, by their time 0"
        );
    }
}
