//! How many workers a phone's memory allows, and the threads that do the work.

use crate::input::{Error, Result};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::sync_channel;
use std::sync::{Condvar, Mutex};

const STACK: usize = 8 << 20;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plan {
    pub workers: usize,
    /// Translator calls at once.
    pub xlate: usize,
}

/// The app's `BuildMemory.plan`: by the phone's total memory, then what is free now, then halved for every
/// time Android already ended this job's process. A figure of 0 is not known.
pub fn plan(total_mb: u64, avail_mb: u64, kills: u32, cpu_workers: usize) -> Plan {
    let (mut w, mut x) = (cpu_workers.max(1), 4);
    match total_mb {
        0 | 14000.. => {}
        10000.. => x = 3,
        6500.. => (w, x) = (w.min(2), 2),
        _ => (w, x) = (1, 1),
    }
    match avail_mb {
        1..1500 => (w, x) = (1, 1),
        1500..2500 => (w, x) = (w.min(2), x.min(2)),
        _ => {}
    }
    for _ in 0..kills.min(3) {
        (w, x) = ((w / 2).max(1), (x / 2).max(1));
    }
    Plan { workers: w, xlate: x }
}

/// A figure of `/proc/meminfo` ("MemTotal:  7654321 kB") in MB, 0 when it is not there.
pub fn meminfo_mb(meminfo: &str, key: &str) -> u64 {
    meminfo.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix(':')?.split_whitespace().next()?.parse::<u64>().ok()).map_or(0, |kb| kb / 1024)
}

/// One for each core that is not a little one, at most 4 (`CpuCores`).
pub fn workers_for(max_khz: &[u64], available: usize) -> usize {
    let high = max_khz.iter().copied().max().unwrap_or(0);
    let n = if high == 0 { available.saturating_sub(2) } else { max_khz.iter().filter(|&&f| f as f64 >= 0.75 * high as f64).count() };
    n.clamp(1, 4)
}

/// The plan for this machine.
pub fn here(kills: u32) -> Plan {
    let n = std::thread::available_parallelism().map_or(4, |n| n.get());
    let clocks: Vec<u64> =
        (0..n).map(|i| std::fs::read_to_string(format!("/sys/devices/system/cpu/cpu{i}/cpufreq/cpuinfo_max_freq")).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0)).collect();
    let mem = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    plan(meminfo_mb(&mem, "MemTotal"), meminfo_mb(&mem, "MemAvailable"), kills, workers_for(&clocks, n))
}

/// A counting semaphore.
pub struct Permits(Mutex<usize>, Condvar);

pub struct Permit<'a>(&'a Permits);

impl Permits {
    pub fn new(n: usize) -> Permits {
        Permits(Mutex::new(n.max(1)), Condvar::new())
    }

    pub fn take(&self) -> Permit<'_> {
        let mut free = self.0.lock().unwrap_or_else(|e| e.into_inner());
        while *free == 0 {
            free = self.1.wait(free).unwrap_or_else(|e| e.into_inner());
        }
        *free -= 1;
        Permit(self)
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        *self.0.0.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        self.0.1.notify_one();
    }
}

/// `produce` runs on this thread and hands items to `threads` workers, never more than two a worker ahead.
/// The first error of either ends the run.
pub fn run<T: Send>(threads: usize, produce: impl FnOnce(&mut dyn FnMut(T) -> Result<()>) -> Result<()>, work: impl Fn(T) -> Result<()> + Sync) -> Result<()> {
    let threads = threads.max(1);
    let (tx, rx) = sync_channel::<T>(2 * threads);
    let rx = Mutex::new(rx);
    let failed: Mutex<Option<Error>> = Mutex::new(None);
    let stop = AtomicBool::new(false);
    let fail = |e: Error| {
        failed.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert(e);
        stop.store(true, Relaxed);
    };
    std::thread::scope(|s| {
        let mut started = 0;
        for _ in 0..threads {
            let spawned = std::thread::Builder::new().stack_size(STACK).spawn_scoped(s, || {
                loop {
                    let next = rx.lock().unwrap_or_else(|p| p.into_inner()).recv();
                    let Ok(item) = next else { break };
                    if !stop.load(Relaxed)
                        && let Err(e) = work(item)
                    {
                        fail(e);
                    }
                }
            });
            match spawned {
                Ok(_) => started += 1,
                Err(e) => fail(Error(format!("cannot start a worker: {e}"))),
            }
        }
        if started > 0 {
            let sent = produce(&mut |item| {
                if stop.load(Relaxed) {
                    return Err("stopped".into());
                }
                tx.send(item).map_err(|_| "the workers ended".into())
            });
            if let Err(e) = sent {
                fail(e);
            }
        }
        drop(tx);
    });
    match failed.into_inner().unwrap_or_else(|p| p.into_inner()) {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn the_apps_memory_plan() {
        let p = |t, a, k| {
            let p = plan(t, a, k, 4);
            (p.workers, p.xlate)
        };
        assert_eq!(p(15000, 8000, 0), (4, 4));
        assert_eq!(p(11000, 8000, 0), (4, 3));
        assert_eq!(p(7400, 4000, 0), (2, 2));
        assert_eq!(p(5000, 4000, 0), (1, 1));
        assert_eq!(p(15000, 2000, 0), (2, 2));
        assert_eq!(p(15000, 1000, 0), (1, 1));
        assert_eq!(p(15000, 8000, 1), (2, 2));
        assert_eq!(p(0, 0, 9), (1, 1));
        assert_eq!(meminfo_mb("MemTotal:  2048 kB\nMemFree: 1 kB\n", "MemTotal"), 2);
        assert_eq!(meminfo_mb("", "MemTotal"), 0);
        assert_eq!(workers_for(&[2000, 2000, 3200, 3200, 3300], 5), 3);
        assert_eq!(workers_for(&[0, 0], 8), 4);
    }

    #[test]
    fn every_item_is_done_and_the_first_error_ends_the_run() {
        let n = AtomicUsize::new(0);
        run(
            3,
            |send| (0..100).try_for_each(send),
            |_: u32| {
                n.fetch_add(1, Relaxed);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(n.load(Relaxed), 100);
        let e = run(3, |send| (0..10000).try_for_each(send), |i: u32| if i == 5 { Err("five".into()) } else { Ok(()) });
        assert_eq!(e, Err("five".into()));
        let gate = Permits::new(1);
        drop(gate.take());
        drop(gate.take());
    }
}
