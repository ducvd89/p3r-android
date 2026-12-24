//! Real pages, real faults. Trackers of the tests' own, served by one handler: on the phone the crash
//! module's hooks, elsewhere a plain `sigaction`.

use super::*;
use std::sync::Once;

static TESTED: [AtomicPtr<Tracker>; 16] = [const { AtomicPtr::new(ptr::null_mut()) }; 16];

fn claim(addr: usize) -> bool {
    TESTED.iter().any(|t| {
        // SAFETY: NULL or a leaked tracker.
        unsafe { t.load(SeqCst).as_ref() }.is_some_and(|t| t.on_fault(addr, true))
    })
}

#[cfg(target_os = "android")]
fn install() {
    unsafe extern "C" fn hook(addr: *mut c_void, write: c_int, _: *mut c_void) -> c_int {
        c_int::from(write != 0 && claim(addr as usize))
    }
    crate::crash::dm_fault_hook_register(hook);
    // SAFETY: the host's own handlers.
    unsafe { crate::crash::crash_install() };
}

#[cfg(not(target_os = "android"))]
fn install() {
    unsafe extern "C" fn handler(sig: c_int, si: *mut libc::siginfo_t, _: *mut c_void) {
        if !claim((*si).si_addr() as usize) {
            // Not a test's page: fault again without a handler.
            libc::signal(sig, libc::SIG_DFL);
        }
    }
    // SAFETY: a handler that only touches the trackers.
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = handler as *const () as usize;
        sa.sa_flags = libc::SA_SIGINFO;
        for sig in [libc::SIGSEGV, libc::SIGBUS] {
            libc::sigaction(sig, &sa, ptr::null_mut());
        }
    }
}

fn page() -> usize {
    // SAFETY: a plain query.
    unsafe { libc::sysconf(libc::_SC_PAGESIZE) as usize }
}

fn tracker(c: Config) -> &'static Tracker {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(install);
    let t: &'static Tracker = Box::leak(Box::new(Tracker::new()));
    t.init(&c);
    let added = TESTED.iter().any(|s| s.compare_exchange(ptr::null_mut(), ptr::from_ref(t).cast_mut(), SeqCst, SeqCst).is_ok());
    assert!(added, "more tests than slots");
    t
}

fn by_page() -> Config {
    Config { block: 0, block_at: 0, fault_run: 0 }
}

/// `n` fresh pages, never unmapped: a test's tracker stays registered.
fn pages(n: usize) -> usize {
    // SAFETY: a new anonymous mapping.
    let p = unsafe { libc::mmap(ptr::null_mut(), n * page(), libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANON, -1, 0) };
    assert_ne!(p, libc::MAP_FAILED);
    p as usize
}

fn write(a: usize, v: u64) {
    // SAFETY: an address inside a test's mapping.
    unsafe { (a as *mut u64).write_volatile(v) };
}

fn read(a: usize) -> u64 {
    // SAFETY: as above.
    unsafe { (a as *const u64).read_volatile() }
}

fn states(t: &Tracker, a: usize, n: usize) -> Vec<u8> {
    let v = t.find(a, n * page()).unwrap().view().unwrap();
    (0..n).map(|i| v.pages.state[t.page_of(&v, a) + i].load(SeqCst)).collect()
}

#[test]
fn a_write_faults_once_and_stamps_its_page() {
    let (t, pg) = (tracker(by_page()), page());
    let a = pages(4);
    write(a, 1);
    t.add(a, 4 * pg);
    let stamp = t.now();
    t.protect(a, 4 * pg);
    assert_eq!(states(t, a, 4), [PROT; 4]);
    assert_eq!(read(a), 1);
    assert!(!t.since(None, a, 4 * pg, stamp));
    write(a + 2 * pg + 8, 7);
    write(a + 2 * pg + 16, 8);
    assert_eq!(read(a + 2 * pg + 8), 7);
    assert_eq!(t.faults.load(SeqCst), 1);
    assert_eq!(states(t, a, 4), [PROT, PROT, NONE, PROT]);
    assert!(t.since(None, a, 4 * pg, stamp));
    assert!(!t.since(None, a, 2 * pg, stamp));
    let kept = t.span(a, 4 * pg);
    assert_eq!(t.bounds_since(kept, a + 100, 4 * pg - 100, stamp), Some((2 * pg - 100, 3 * pg - 100)));
    assert_eq!(t.bounds_since(kept, a, 2 * pg, stamp), None);
    // A new upload's stamp is past the write.
    let stamp = t.now();
    t.protect(a, 4 * pg);
    assert!(!t.since(kept, a, 4 * pg, stamp));
    let debug = t.describe(kept, a, 4 * pg, stamp);
    assert!(debug.contains("4 pages: 4 protected, 0 writable"), "{debug}");
    t.explain(a);
}

#[test]
fn a_fault_releases_the_run_around_it() {
    let pg = page();
    let t = tracker(Config { block: 0, block_at: 0, fault_run: 2 * pg });
    let a = pages(10);
    t.add(a, 10 * pg);
    t.protect(a + pg, 8 * pg);
    write(a + 4 * pg, 1);
    assert_eq!(states(t, a, 10), [NONE, PROT, NONE, NONE, NONE, NONE, NONE, PROT, PROT, NONE]);
    assert_eq!(t.faults.load(SeqCst), 5);
    t.release_all();
    assert_eq!(states(t, a, 10), [NONE; 10]);
}

#[test]
fn blocks_start_after_enough_regions_and_only_grow() {
    let pg = page();
    let t = tracker(Config { block: 4 * pg, block_at: 2, fault_run: 0 });
    let a = pages(32);
    let base = (a + 16 * pg - 1) & !(16 * pg - 1);
    t.add(base, 16 * pg);
    t.protect(base + pg, pg);
    assert_eq!(t.block_bytes(), 0);
    t.protect(base + 9 * pg, pg);
    assert_eq!(t.block_bytes(), 4 * pg);
    t.protect(base + 5 * pg, pg);
    assert_eq!(states(t, base, 8), [NONE, PROT, NONE, NONE, PROT, PROT, PROT, PROT]);
    let stamp = t.now();
    write(base + 6 * pg, 1);
    assert_eq!(states(t, base, 8), [NONE, PROT, NONE, NONE, NONE, NONE, NONE, NONE]);
    assert!(t.since(None, base + 4 * pg, pg, stamp), "a write stamps its block");
    assert_eq!(t.block_at_least(2 * pg), 4 * pg);
    assert_eq!(t.block_at_least(8 * pg), 8 * pg);
}

#[test]
fn ranges_share_pages_and_slots_are_reused() {
    let (t, pg) = (tracker(by_page()), page());
    let a = pages(4);
    // Two pools 4 KB aligned that share the second page.
    t.add(a, pg + pg / 4);
    t.add(a + pg + pg / 4, 2 * pg);
    let stamp = t.now();
    t.protect(a, pg + pg / 4);
    t.protect(a + pg + pg / 4, pg);
    // A write releases the shared page in both ranges.
    write(a + pg + 8, 1);
    assert!(t.since(None, a + pg, pg / 4, stamp));
    assert!(t.since(None, a + pg + pg / 4, pg / 4, stamp));
    write(a + pg + pg / 2, 2);
    t.protect(a, pg);
    t.remove(a);
    write(a, 3); // released by the removal: no fault needed
    assert!(t.span(a, pg).is_none());
    assert!(t.since(None, a, pg, t.now()), "untracked counts as written");
    // The slot again, and a stamp from before it.
    let old = t.now();
    t.add(a, pg);
    assert_eq!(t.nr.load(SeqCst), 2);
    assert!(t.since(None, a, pg, old));
    assert!(!t.since(None, a, pg, t.now()));
}

#[test]
fn a_host_write_is_prepared_and_a_hold_keeps_protection_out() {
    let (t, pg) = (tracker(by_page()), page());
    let a = pages(8);
    t.add(a, 8 * pg);
    let stamp = t.now();
    t.protect(a, 8 * pg);
    t.prepare_write(a + pg + 1, pg);
    assert_eq!(states(t, a, 4), [PROT, NONE, NONE, PROT]);
    assert_eq!(t.preps.load(SeqCst), 2);
    assert!(t.since(None, a + pg, pg, stamp));
    t.unprotect_unused(a + 4 * pg + 1, 3 * pg);
    assert_eq!(states(t, a, 8), [PROT, NONE, NONE, PROT, PROT, NONE, NONE, PROT]);
    t.hold(a, 8 * pg);
    assert_eq!(states(t, a, 8), [NONE; 8]);
    let other = std::thread::spawn(move || t.protect(a, pg));
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert_eq!(states(t, a, 1), [NONE]);
    t.unhold();
    other.join().unwrap();
    assert_eq!(states(t, a, 1), [PROT]);
}

#[test]
fn a_protection_that_fails_counts_as_written_until_one_succeeds() {
    let (t, pg) = (tracker(by_page()), page());
    let a = pages(4);
    t.add(a, 4 * pg);
    // A hole makes mprotect fail with ENOMEM.
    // SAFETY: a page of this test's mapping, mapped again below before anything else can take it.
    unsafe { libc::munmap((a + 2 * pg) as *mut c_void, pg) };
    t.protect(a, 4 * pg);
    assert!(t.failed.n.load(SeqCst) >= 1);
    assert_eq!(t.failed.errno.load(SeqCst), libc::ENOMEM);
    let s = states(t, a, 4);
    assert_eq!((s[0], s[1], s[3]), (NONE, NONE, NONE));
    assert!(t.since(None, a, pg, t.now()));
    write(a, 1);
    // SAFETY: the hole.
    unsafe {
        libc::mmap((a + 2 * pg) as *mut c_void, pg, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_FIXED, -1, 0)
    };
    t.prepare_write(a, 4 * pg);
    t.protect(a, 4 * pg);
    let stamp = t.now();
    assert!(!t.since(None, a, 4 * pg, stamp));
}

/// Writers, a host writer and re-protection at once: nobody hangs, and no write after a stamp is missed.
#[test]
fn writes_racing_protection_are_never_lost() {
    use std::sync::atomic::AtomicBool;
    static STOP: AtomicBool = AtomicBool::new(false);
    const N: usize = 6;
    let pg = page();
    let t = tracker(Config { block: 0, block_at: 0, fault_run: pg });
    let a = pages(N);
    t.add(a, N * pg);
    let writers: Vec<_> = (0..3usize)
        .map(|w| {
            std::thread::spawn(move || {
                let mut v = 0u64;
                while !STOP.load(SeqCst) {
                    v += 1;
                    let at = a + (v as usize * (w + 1)) % N * pg + w * 8;
                    if w == 2 {
                        t.prepare_write(at, 8);
                    }
                    write(at, v);
                }
            })
        })
        .collect();
    let start = now_ns();
    let mut rounds = 0u32;
    while now_ns() - start < 1_500_000_000 {
        let i = rounds as usize % N;
        let stamp = t.now();
        t.protect(a + i * pg, pg);
        let seen: Vec<u64> = (0..3).map(|w| read(a + i * pg + w * 8)).collect();
        if rounds % 4 == 0 {
            std::thread::yield_now();
        }
        let after: Vec<u64> = (0..3).map(|w| read(a + i * pg + w * 8)).collect();
        if seen != after {
            // Another writer can get in between the unprotect and its stamp; the page is BUSY until
            // the stamp is in.
            let v = t.find(a, N * pg).unwrap().view().unwrap();
            assert!(t.wait_busy(&v, t.page_of(&v, a + i * pg)));
            assert!(t.since(None, a + i * pg, pg, stamp), "a write went unseen in round {rounds}");
        }
        rounds += 1;
    }
    STOP.store(true, SeqCst);
    for w in writers {
        w.join().unwrap();
    }
    assert!(rounds > 100 && t.faults.load(SeqCst) > 0, "{rounds}");
}

/// Every entry point at once. At the end no page is BUSY, and each page that one pool alone lies on is
/// read-only exactly when it is held as protected. The shared page is left out of the second check: a
/// release that reaches it as the neighbour of a page of one pool (a fault's run, a block) leaves the
/// other pool's state PROT on a writable page, as the tracker always has.
#[test]
fn everything_at_once_keeps_state_and_protection_in_step() {
    use std::sync::atomic::AtomicBool;
    static STOP: AtomicBool = AtomicBool::new(false);
    const N: usize = 16;
    let pg = page();
    let t = tracker(Config { block: 4 * pg, block_at: 40, fault_run: 2 * pg });
    let a = pages(N);
    let other = pages(8);
    // Two pools that share a page, written all the time; a third comes and goes beside them.
    t.add(a, N / 2 * pg + pg / 4);
    t.add(a + N / 2 * pg + pg / 4, N / 2 * pg - pg / 4);
    let spawn = |f: Box<dyn FnMut(usize) + Send>| {
        std::thread::spawn(move || {
            let mut f = f;
            let mut i = 0;
            while !STOP.load(SeqCst) {
                i += 1;
                f(i);
            }
        })
    };
    let half = move |i: usize| (a + (i % 2) * (N / 2 * pg + pg / 4), N / 2 * pg - pg / 4);
    let threads = [
        spawn(Box::new(move |i| write(a + i * 7 % N * pg + 64, i as u64))),
        spawn(Box::new(move |i| {
            let at = a + i * 5 % N * pg + 128;
            t.prepare_write(at, 8);
            write(at, i as u64);
        })),
        spawn(Box::new(move |i| {
            let (b, len) = half(i);
            t.protect(b + i % 5 * pg, len - i % 5 * pg);
        })),
        spawn(Box::new(move |i| {
            t.protect(a + i % N * pg, pg);
            if i % 64 == 0 {
                t.release_all();
            }
            if i % 17 == 0 {
                // A destroyed texture's bytes: inside its own pool, never past it into the next.
                let off = i % (N / 2) * pg;
                t.unprotect_unused(a + off, (5 * pg).min(N / 2 * pg + pg / 4 - off));
            }
        })),
        spawn(Box::new(move |i| {
            let (b, len) = half(i);
            t.hold(b, len);
            std::thread::yield_now();
            t.unhold();
            std::thread::yield_now();
        })),
        spawn(Box::new(move |i| {
            t.add(other, (1 + i % 8) * pg);
            t.protect(other, pg);
            write(other, i as u64);
            t.remove(other);
        })),
    ];
    std::thread::sleep(std::time::Duration::from_millis(1500));
    STOP.store(true, SeqCst);
    for h in threads {
        h.join().unwrap();
    }
    for i in 0..N {
        let at = a + i * pg + pg / 2;
        let ranges: Vec<_> = t.live_ranges().filter_map(Range::view).filter(|v| at >= v.base && at < v.end).collect();
        let seen: Vec<u8> = ranges.iter().map(|v| v.pages.state[t.page_of(v, at)].load(SeqCst)).collect();
        assert!(!seen.contains(&BUSY), "page {i} left busy");
        let faults = t.faults.load(SeqCst);
        write(at, 1);
        let faulted = t.faults.load(SeqCst) != faults;
        if ranges.len() > 1 {
            continue;
        }
        // Read-only exactly when a range holds it as protected.
        assert_eq!(faulted, seen.contains(&PROT), "page {i}: states {seen:?}");
    }
}

/// The C interface, through the host's own hooks.
#[cfg(target_os = "android")]
#[test]
fn the_exported_functions_track_a_pool() {
    tracker(by_page()); // the handler
    let pg = page();
    let a = pages(2);
    let p = a as *const c_void;
    nvn_dirty_add_range(p, 2 * pg);
    let stamp = nvn_dirty_now();
    nvn_dirty_protect(p, 2 * pg);
    assert_eq!(nvn_dirty_since(p, 2 * pg, stamp), 0);
    write(a + pg, 5);
    assert_eq!(nvn_dirty_since_span(nvn_dirty_span(p, pg), p, 2 * pg, stamp), 1);
    nvn_dirty_protect(p, 2 * pg);
    crate::crash::dm_fault_explain_register(noop);
    // SAFETY: the pages just mapped.
    unsafe { crate::crash::dm_guest_write_prepare(a as *mut c_void, pg) };
    write(a, 6);
    nvn_dirty_remove_range(p);
    unsafe extern "C" fn noop(_: *mut c_void) {}
}
