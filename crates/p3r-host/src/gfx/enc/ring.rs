//! The ring between the replay thread and the encoder thread (`vka_enc.c`).
//!
//! Single producer, single consumer. Positions are byte counts that only grow; the ring's size is a power
//! of two, so `position & (size - 1)` is the place. A record lies in one piece, so when it does not fit
//! before the end a `WRAP` record fills the rest. The writer publishes its head in batches (each store to
//! the head wakes the encoder from WFE, and
//! a frame makes ~45,000 calls); the encoder stores its tail every so many bytes, and always when it has
//! caught up with the head it read or while the writer waits on it. Both threads spin for a short while
//! before they sleep on a futex, and both waits are event counts: the sequence is read before the flag is
//! set, then a full fence, then the condition again.

use std::cell::Cell;
use std::ptr;
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicU64, Ordering::*, fence};

/// One record's head. `size` is the whole record, a multiple of 8.
#[repr(C)]
pub struct Header {
    pub id: u32,
    pub size: u32,
}

/// Fills the end of the ring a record did not fit in. Never given to the reader's callback.
pub const WRAP: u32 = 0;

/// Room past the ring's end that no record uses: the driver reads past the end of a call's arrays, so a
/// record that ended at the ring's end had it read the page after the allocation. Zeroed, so such a read
/// finds the same bytes in every run.
const ROOM: usize = 4096;

/// A record of `n` bytes takes `align8(n)` of the ring.
pub const fn align8(n: usize) -> usize {
    (n + 7) & !7
}

/// The writer's counters since the last reading.
#[derive(Clone, Copy, Default, Debug)]
pub struct Stats {
    pub calls: u64,
    pub direct: u64,
    pub waits: u64,
    pub wait_ns: u64,
    pub busy_ns: u64,
}

/// The encoder thread's place in the ring. One thread owns it; it is passed back to [`Ring::serve`].
#[derive(Default)]
pub struct Reader {
    t: u64,
    tpub: u64,
}

// ---- what the two threads share ----

/// What the writer writes and the reader reads, on its own cache line: the writer stores `head` on every
/// batch, and the reader must not fight it for a line.
#[repr(align(64))]
struct ToReader {
    /// Bytes made, published by the writer.
    head: AtomicU64,
    /// The encoder sleeps on `cseq`.
    csleep: AtomicI32,
    cseq: AtomicU32,
}

/// What the reader writes and the writer reads, on its own cache line: the writer reads `tail` in every
/// `alloc`, and the reader stores it every few records.
#[repr(align(64))]
struct ToWriter {
    /// Bytes taken.
    tail: AtomicU64,
    /// The writer waits on `pseq`.
    pwait: AtomicI32,
    pseq: AtomicU32,
    /// The tail the writer waits for.
    pwant: AtomicU64,
    /// Cumulative: the replay thread's waits for the encoder.
    wait_all: AtomicU64,
}

/// What the reader writes and nobody reads but the statistics: on a line of its own, because `running` is
/// written twice for every record and `busy_ns` once per pass, and neither belongs on the line of `head`
/// (which the writer writes) or of `tail` (which the writer reads in every `alloc`).
#[repr(align(64))]
struct FromReader {
    /// The record the encoder is in (-1: none), for the stall line.
    running: AtomicI32,
    busy_ns: AtomicU64,
}

/// The writer's own fields: only the replay thread touches them, so no atomics and no lock.
struct Writer {
    /// The head being written.
    ph: Cell<u64>,
    /// The head published last.
    pub_head: Cell<u64>,
    calls: Cell<u64>,
    direct: Cell<u64>,
    waits: Cell<u64>,
    wait_ns: Cell<u64>,
    /// Every call recorded, never reset.
    total: Cell<u64>,
}

pub struct Ring {
    base: *mut u8,
    /// A power of two: the place of a position is `position & (size - 1)`.
    size: usize,
    /// Calls are handed over in batches of this many bytes.
    batch: u64,
    /// The encoder's tail is stored every this many bytes of calls made.
    tail_every: u64,
    /// How long either thread waits with WFE before the futex.
    spin_ns: u64,
    w: Writer,
    to_reader: ToReader,
    to_writer: ToWriter,
    from_reader: FromReader,
}

// SAFETY: the ring memory is reached only through raw pointers, one thread writes it and the other reads
// it after the head is published; the writer's fields belong to the one writer; the rest are atomics.
unsafe impl Sync for Ring {}
// SAFETY: as above.
unsafe impl Send for Ring {}

impl Ring {
    /// A ring of `size` bytes, a power of two. `None` when there is no memory.
    pub fn new(size: usize, batch: u64, tail_every: u64, spin_ns: u64) -> Option<Ring> {
        assert!(size.is_power_of_two(), "the ring's size is a power of two");
        // SAFETY: a block of size + ROOM bytes, 16-aligned as malloc aligns every block on arm64.
        let base = unsafe { libc::malloc(size + ROOM) }.cast::<u8>();
        if base.is_null() {
            return None;
        }
        // SAFETY: base .. base + size + ROOM is ours, and the room past the ring is zeroed.
        unsafe { ptr::write_bytes(base.add(size), 0, ROOM) };
        Some(Ring {
            base,
            size,
            batch,
            tail_every,
            spin_ns,
            w: Writer {
                ph: Cell::new(0),
                pub_head: Cell::new(0),
                calls: Cell::new(0),
                direct: Cell::new(0),
                waits: Cell::new(0),
                wait_ns: Cell::new(0),
                total: Cell::new(0),
            },
            to_reader: ToReader {
                head: AtomicU64::new(0),
                csleep: AtomicI32::new(0),
                cseq: AtomicU32::new(0),
            },
            to_writer: ToWriter {
                tail: AtomicU64::new(0),
                pwait: AtomicI32::new(0),
                pseq: AtomicU32::new(0),
                pwant: AtomicU64::new(0),
                wait_all: AtomicU64::new(0),
            },
            from_reader: FromReader {
                running: AtomicI32::new(-1),
                busy_ns: AtomicU64::new(0),
            },
        })
    }

    #[inline]
    fn at(&self, off: u64) -> *mut u8 {
        // SAFETY: off is below size, and the block is ours.
        unsafe { self.base.add((off & (self.size as u64 - 1)) as usize) }
    }

    #[inline]
    fn tail(&self) -> u64 {
        self.to_writer.tail.load(Acquire)
    }

    // ---- the writer's side: one thread ----

    /// Room for a record of `n` bytes (a multiple of 8), contiguous in the ring. The header is filled in.
    ///
    /// # Safety
    /// The caller is the one writer, and `n` is a multiple of 8 of at least 8.
    #[inline]
    pub unsafe fn alloc(&self, id: u32, n: usize) -> *mut Header {
        // ph is never below the tail, so these sums do not wrap.
        let ph = self.w.ph.get();
        let mut pos = ph & (self.size as u64 - 1);
        if pos + n as u64 > self.size as u64 {
            // A wrap record fills the rest of the ring.
            let rest = self.size as u64 - pos;
            if ph + rest - self.tail() > self.size as u64 {
                self.wait_tail(ph + rest - self.size as u64);
            }
            let h = self.at(pos).cast::<Header>();
            (*h).id = WRAP;
            (*h).size = rest as u32;
            self.w.ph.set(ph + rest);
            pos = 0;
        }
        let ph = self.w.ph.get();
        if ph + n as u64 - self.tail() > self.size as u64 {
            self.wait_tail(ph + n as u64 - self.size as u64);
        }
        let h = self.at(pos).cast::<Header>();
        (*h).id = id;
        (*h).size = n as u32;
        h
    }

    /// The record of `n` bytes is complete.
    ///
    /// # Safety
    /// The caller is the one writer, and `n` is what [`Ring::alloc`] handed back.
    #[inline]
    pub unsafe fn done(&self, n: usize) {
        let ph = self.w.ph.get() + n as u64;
        self.w.ph.set(ph);
        self.w.calls.set(self.w.calls.get() + 1);
        self.w.total.set(self.w.total.get() + 1);
        // Calls are handed over in batches: each store to the head wakes the encoder from WFE.
        if ph - self.w.pub_head.get() >= self.batch {
            self.w.pub_head.set(ph);
            self.publish();
        }
    }

    /// Hands over what is written now.
    ///
    /// # Safety
    /// The caller is the one writer.
    pub unsafe fn flush(&self) {
        if self.w.pub_head.get() != self.w.ph.get() {
            self.w.pub_head.set(self.w.ph.get());
            self.publish();
        }
    }

    /// Waits until the encoder has made every call.
    ///
    /// # Safety
    /// The caller is the one writer.
    pub unsafe fn sync(&self) {
        // SAFETY: as above.
        unsafe { self.flush() };
        let ph = self.w.ph.get();
        if ph != self.tail() {
            self.wait_tail(ph);
        }
    }

    /// Every call recorded, never reset.
    ///
    /// # Safety
    /// The caller is the one writer, which is the thread that writes this counter.
    pub unsafe fn total(&self) -> u64 {
        self.w.total.get()
    }

    /// A call the encoder cannot take: made directly, after a sync.
    ///
    /// # Safety
    /// The caller is the one writer.
    pub unsafe fn count_direct(&self) {
        self.w.direct.set(self.w.direct.get() + 1);
        self.w.total.set(self.w.total.get() + 1);
    }

    /// Calls recorded since the last [`Ring::stats`].
    ///
    /// # Safety
    /// The caller is the one writer.
    pub unsafe fn calls(&self) -> u64 {
        self.w.calls.get()
    }

    /// The writer's counters since the last reading, and resets them.
    ///
    /// # Safety
    /// The caller is the one writer.
    pub unsafe fn stats(&self) -> Stats {
        let s = Stats {
            calls: self.w.calls.get(),
            direct: self.w.direct.get(),
            waits: self.w.waits.get(),
            wait_ns: self.w.wait_ns.get(),
            busy_ns: self.from_reader.busy_ns.swap(0, SeqCst),
        };
        self.w.calls.set(0);
        self.w.direct.set(0);
        self.w.waits.set(0);
        self.w.wait_ns.set(0);
        s
    }

    fn publish(&self) {
        self.to_reader.head.store(self.w.ph.get(), SeqCst);
        // the head before the encoder's sleep flag is read
        fence(SeqCst);
        // Clearing the encoder's flag is safe for its next sleep: it read the sequence before setting it,
        // and the bump follows.
        if self.to_reader.csleep.load(SeqCst) != 0 && self.to_reader.csleep.swap(0, SeqCst) != 0 {
            self.to_reader.cseq.fetch_add(1, SeqCst);
            wait::fwake(&self.to_reader.cseq);
        }
    }

    /// Waits until the encoder's tail reaches at least `want`: spinning a little, then on the futex.
    fn wait_tail(&self, want: u64) {
        // SAFETY: the writer's own fields, on the writer's thread.
        unsafe { self.flush() }; // what it waits for must be handed over
        let t0 = mono_ns();
        loop {
            let t = self.tail();
            if t >= want {
                return;
            }
            if self.spin_over(t0) {
                break;
            }
            wait_change(&self.to_writer.tail, t);
        }
        self.w.waits.set(self.w.waits.get() + 1);
        let t0 = mono_ns();
        // An event count: the sequence is read before the flag is set, so an encoder that sees the flag
        // (and a tail at or past want) bumps it after that read and the futex wait returns. Only this
        // thread clears its flag: a clear by the encoder could hit the flag of the next wait.
        self.to_writer.pwant.store(want, SeqCst);
        loop {
            let s = self.to_writer.pseq.load(SeqCst);
            self.to_writer.pwait.store(1, SeqCst);
            // the flag before the tail is read again (the encoder stores the tail, then reads the flag)
            fence(SeqCst);
            if self.to_writer.tail.load(SeqCst) >= want {
                break;
            }
            wait::fwait(&self.to_writer.pseq, s);
            let el = mono_ns() - t0;
            if el > 500_000_000 {
                // VRED, written out: `vred!` lives in `vka`, which is not compiled on the Mac.
                static NR: AtomicI32 = AtomicI32::new(0);
                if NR.fetch_add(1, SeqCst) < 8 {
                    log!(
                        "[RED] vk: command encoder: the replay thread has waited {:.1} s for the encoder (tail {}, want {}, head {}, encoder {}, in record {})",
                        el as f64 / 1e9,
                        self.tail(),
                        want,
                        self.to_reader.head.load(SeqCst),
                        if self.to_reader.csleep.load(SeqCst) != 0 { "asleep" } else { "awake" },
                        self.from_reader.running.load(SeqCst)
                    );
                }
            }
        }
        self.to_writer.pwait.store(0, SeqCst);
        let w = mono_ns() - t0;
        self.w.wait_ns.set(self.w.wait_ns.get() + w);
        self.to_writer.wait_all.fetch_add(w, Relaxed);
    }

    // ---- the reader's side: one thread ----

    /// One pass: every record handed over so far, or, when there is none, a wait for the next.
    /// `run` is called for every record but a `WRAP`.
    ///
    /// # Safety
    /// The caller is the one reader, and `at` is its own.
    pub unsafe fn serve(&self, at: &mut Reader, run: &mut impl FnMut(*const Header)) {
        let mut t = at.t;
        let mut h = self.to_reader.head.load(Acquire);
        if t == h {
            // Empty: spin while the replay thread is recording, then sleep until a call comes.
            let t0 = mono_ns();
            loop {
                h = self.to_reader.head.load(Acquire);
                if h != t {
                    break;
                }
                if self.spin_over(t0) {
                    break;
                }
                wait_change(&self.to_reader.head, t);
            }
            if h == t {
                // An event count, as wait_tail's.
                let s = self.to_reader.cseq.load(SeqCst);
                self.to_reader.csleep.store(1, SeqCst);
                // the flag before the head is read again
                fence(SeqCst);
                if self.to_reader.head.load(SeqCst) == t && wait::fwait(&self.to_reader.cseq, s) && self.to_reader.head.load(SeqCst) != t {
                    static NR: AtomicI32 = AtomicI32::new(0);
                    if NR.fetch_add(1, SeqCst) < 8 {
                        log!(
                            "[RED] vk: command encoder: woke by its timeout with calls waiting (head {}, tail {}, sleep flag {})",
                            self.to_reader.head.load(SeqCst),
                            t,
                            self.to_reader.csleep.load(SeqCst)
                        );
                    }
                }
                self.to_reader.csleep.store(0, SeqCst);
                return;
            }
        }
        let b0 = mono_ns();
        let every = self.tail_every;
        let mut tpub = at.tpub;
        while t != h {
            let r = self.at(t).cast::<Header>();
            if (*r).id != WRAP {
                self.from_reader.running.store((*r).id as i32, Relaxed);
                run(r);
                self.from_reader.running.store(-1, Relaxed);
            }
            t += (*r).size as u64;
            // The tail is stored every so many bytes, and always when it has caught up with the head it
            // read (so a sync is never held back by it) or while the replay thread sleeps on it.
            if t == h || t - tpub >= every || self.to_writer.pwait.load(Relaxed) != 0 {
                tpub = t;
                self.to_writer.tail.store(t, SeqCst);
                // the tail before the replay thread's wait flag is read
                fence(SeqCst);
                if self.to_writer.pwait.load(SeqCst) != 0 && t >= self.to_writer.pwant.load(SeqCst) {
                    self.to_writer.pseq.fetch_add(1, SeqCst);
                    wait::fwake(&self.to_writer.pseq);
                }
                if t == h {
                    h = self.to_reader.head.load(Acquire); // more came meanwhile
                }
            }
        }
        at.t = t;
        at.tpub = tpub;
        self.from_reader.busy_ns.fetch_add(mono_ns() - b0, Relaxed);
    }

    /// Cumulative: the replay thread's waits for the encoder.
    pub fn waited_ns(&self) -> u64 {
        self.to_writer.wait_all.load(SeqCst)
    }

    #[inline]
    fn spin_over(&self, t0: u64) -> bool {
        // The clock is read at every wake, not every so many wakes: with nothing stored to the line, WFE
        // returns only at the kernel's event stream tick.
        mono_ns() - t0 >= self.spin_ns
    }
}

impl Drop for Ring {
    fn drop(&mut self) {
        // SAFETY: the block malloc gave us.
        unsafe { libc::free(self.base.cast()) };
    }
}

// ---- the waits ----

fn mono_ns() -> u64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: an out parameter.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
    t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
}

/// Waits until `*a` may have changed from `old`. The exclusive monitor on its cache line wakes WFE when
/// another core writes it, so the wait is bounded by the event stream.
#[cfg(all(target_os = "android", target_arch = "aarch64"))]
#[inline]
fn wait_change(a: *const AtomicU64, old: u64) -> u64 {
    let v: u64;
    // SAFETY: the address of an atomic; ldaxr reads it and keeps the monitor on its line.
    unsafe { core::arch::asm!("ldaxr {v}, [{a}]", v = out(reg) v, a = in(reg) a, options(nostack, preserves_flags)) };
    if v == old {
        // SAFETY: WFE, which wakes on the event stream or when another core writes the line.
        unsafe { core::arch::asm!("wfe", options(nostack, preserves_flags)) };
    }
    v
}

/// As [`wait_change`], where WFE cannot be trusted to wake: a spin instead.
#[cfg(not(all(target_os = "android", target_arch = "aarch64")))]
#[inline]
fn wait_change(a: *const AtomicU64, old: u64) -> u64 {
    // SAFETY: the address of an atomic.
    let v = unsafe { (*a).load(Relaxed) };
    if v == old {
        std::hint::spin_loop();
    }
    v
}

#[cfg(target_os = "android")]
mod wait {
    use std::sync::atomic::AtomicU32;

    /// Waits until `*a` may have changed from `v`, at most a second. True: it timed out.
    pub fn fwait(a: *const AtomicU32, v: u32) -> bool {
        let t = libc::timespec { tv_sec: 1, tv_nsec: 0 };
        // SAFETY: an aligned futex word and a valid relative timeout.
        let r = unsafe { libc::syscall(libc::SYS_futex, a, libc::FUTEX_WAIT | libc::FUTEX_PRIVATE_FLAG, v, &t as *const libc::timespec, 0usize, 0) };
        // Bounded: the waits check again.
        r != 0 && unsafe { *libc::__errno() } == libc::ETIMEDOUT
    }

    pub fn fwake(a: *const AtomicU32) {
        // SAFETY: an aligned futex word.
        unsafe { libc::syscall(libc::SYS_futex, a, libc::FUTEX_WAKE | libc::FUTEX_PRIVATE_FLAG, 1, 0usize, 0usize, 0) };
    }
}

/// The same waits where there is no futex: the value is compared under the lock, so a wake that lands
/// before the wait is not lost.
#[cfg(not(target_os = "android"))]
mod wait {
    use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
    use std::sync::{Condvar, Mutex, PoisonError};
    use std::time::Duration;

    static M: Mutex<()> = Mutex::new(());
    static CV: Condvar = Condvar::new();

    pub fn fwait(a: *const AtomicU32, v: u32) -> bool {
        let g = M.lock().unwrap_or_else(PoisonError::into_inner);
        // SAFETY: the futex word the kernel would have compared.
        if unsafe { (*a).load(Relaxed) } != v {
            return false;
        }
        // Bounded: the waits check again.
        CV.wait_timeout(g, Duration::from_secs(1)).unwrap_or_else(PoisonError::into_inner).1.timed_out()
    }

    pub fn fwake(_a: *const AtomicU32) {
        // Under the lock, so a wait that has not reached CV yet still sees the change.
        let _g = M.lock().unwrap_or_else(PoisonError::into_inner);
        CV.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex, PoisonError};
    use std::thread;
    use std::time::{Duration, Instant};

    /// The id a test's reader stops on.
    const STOP: u32 = 0x5E0D;
    const SUM: u64 = 0x9E37_79B9_7F4A_7C15;
    /// A record too small to carry a number reads back as this.
    const NONE: u64 = u64::MAX;

    fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        m.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn rnd(s: &mut u64) -> u64 {
        *s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        *s >> 11
    }

    /// Writes one record: its number and a checksum in its body, then a pattern of that number.
    fn put(r: &Ring, id: u32, n: usize, number: u64) {
        let h = unsafe { r.alloc(id, n) };
        let body = unsafe { (h as *mut u8).add(8) };
        let len = n - 8;
        if len >= 8 {
            unsafe { (body as *mut u64).write_unaligned(number) };
        }
        if len >= 16 {
            unsafe { (body.add(8) as *mut u64).write_unaligned(number.wrapping_mul(SUM)) };
        }
        for i in 16..len {
            unsafe { *body.add(i) = number.wrapping_add(i as u64) as u8 };
        }
        unsafe { r.done(n) };
    }

    /// Checks what [`put`] wrote, and returns its number, or [`NONE`] for a header-only record.
    fn check(h: *const Header) -> u64 {
        let len = unsafe { (*h).size } as usize - 8;
        let body = unsafe { (h as *const u8).add(8) };
        if len < 8 {
            return NONE;
        }
        let number = unsafe { (body as *const u64).read_unaligned() };
        if len >= 16 {
            assert_eq!(unsafe { (body.add(8) as *const u64).read_unaligned() }, number.wrapping_mul(SUM), "record {number}");
        }
        for i in 16..len {
            assert_eq!(unsafe { *body.add(i) }, number.wrapping_add(i as u64) as u8, "record {number}");
        }
        number
    }

    /// Serves until a record with [`STOP`] comes.
    fn serve_until(r: &Ring, at: &mut Reader, f: &mut impl FnMut(*const Header)) {
        loop {
            let mut hit = false;
            // SAFETY: `at` is this thread's, and `r` outlives the call.
            unsafe {
                r.serve(at, &mut |h| {
                    f(h);
                    if (*h).id == STOP {
                        hit = true;
                    }
                })
            };
            if hit {
                return;
            }
        }
    }

    /// The value of `a` once it reaches `want`, or what it was after `ms`.
    fn wait_for(a: &AtomicU64, want: u64, ms: u64) -> u64 {
        let t0 = Instant::now();
        loop {
            let v = a.load(SeqCst);
            if v >= want || t0.elapsed().as_millis() as u64 > ms {
                return v;
            }
            thread::sleep(Duration::from_micros(200));
        }
    }

    /// Records of random sizes through a ring of `size`, until `budget` bytes are written.
    fn round_trip(size: usize, budget: u64) -> (u64, usize) {
        let ring = Arc::new(Ring::new(size, 0, 0, 0).unwrap());
        let got: Arc<Mutex<Vec<u64>>> = Arc::new(Mutex::new(Vec::new()));
        let (w1, g2) = (ring.clone(), got.clone());
        let writer = thread::spawn(move || {
            let mut s = 0x0F0F_0F0F;
            let mut written = 0u64;
            let mut n = 0u64;
            let mut exp = Vec::new();
            let step = (size / 4 - 8) as u64 / 8 + 1;
            while written + 8 < budget {
                let len = (8 + rnd(&mut s) % step * 8) as usize;
                put(&w1, 1, len, n);
                // A record of 8 bytes is a header only: it carries no number.
                exp.push(if len >= 16 { n } else { NONE });
                written += len as u64;
                n += 1;
            }
            put(&w1, STOP, 8, 0);
            (written, exp)
        });
        let reader = thread::spawn(move || {
            let r2 = ring;
            let mut at = Reader::default();
            let mut v = Vec::new();
            serve_until(&r2, &mut at, &mut |h| {
                if unsafe { (*h).id } != STOP {
                    v.push(check(h));
                }
            });
            *lock(&g2) = v;
        });
        let (written, exp) = writer.join().unwrap();
        reader.join().unwrap();
        let v = lock(&got).clone();
        assert_eq!(v, exp, "ring of {size}");
        (written, v.len())
    }

    #[test]
    fn every_record_arrives_once_in_order() {
        let mut bytes = 0u64;
        for (size, budget) in [(4096usize, 64 << 20), (64 << 10, 64 << 20), (1 << 20, 96 << 20)] {
            let (w, n) = round_trip(size, budget);
            assert!(n > 0);
            bytes += w;
        }
        assert!(bytes >= 200 << 20, "only {bytes} bytes went through");
    }

    #[test]
    fn a_slow_reader_and_a_slow_writer() {
        for spin in [0u64, 200_000] {
            // The writer has to wait for room: a 4 KiB ring and 4,000 records of 64 bytes.
            let ring = Arc::new(Ring::new(4096, 0, 0, spin).unwrap());
            let made = Arc::new(AtomicU64::new(0));
            let (r2, m2) = (ring.clone(), made.clone());
            let reader = thread::spawn(move || {
                let mut at = Reader::default();
                serve_until(&r2, &mut at, &mut |h| {
                    if unsafe { (*h).id } != STOP {
                        check(h);
                        m2.fetch_add(1, SeqCst);
                    }
                });
            });
            for i in 0..4000u64 {
                put(&ring, 1, 64, i);
                thread::sleep(Duration::from_micros(200));
            }
            put(&ring, STOP, 8, 0);
            reader.join().unwrap();
            assert_eq!(made.load(SeqCst), 4000);

            // The reader goes to sleep: a record every millisecond.
            let ring = Arc::new(Ring::new(64 << 10, 0, 0, spin).unwrap());
            let made = Arc::new(AtomicU64::new(0));
            let (r2, m2) = (ring.clone(), made.clone());
            let reader = thread::spawn(move || {
                let mut at = Reader::default();
                serve_until(&r2, &mut at, &mut |h| {
                    if unsafe { (*h).id } != STOP {
                        check(h);
                        m2.fetch_add(1, SeqCst);
                    }
                });
            });
            for i in 0..200u64 {
                put(&ring, 1, 64, i);
                thread::sleep(Duration::from_millis(1));
            }
            put(&ring, STOP, 8, 0);
            reader.join().unwrap();
            assert_eq!(made.load(SeqCst), 200);
        }
    }

    #[test]
    fn sync_makes_every_earlier_record() {
        let ring = Arc::new(Ring::new(64 << 10, 0, 0, 0).unwrap());
        let made = Arc::new(AtomicU64::new(0));
        let (r2, m2) = (ring.clone(), made.clone());
        let reader = thread::spawn(move || {
            let mut at = Reader::default();
            serve_until(&r2, &mut at, &mut |h| {
                if unsafe { (*h).id } != STOP {
                    check(h);
                    m2.fetch_add(1, SeqCst);
                }
            });
        });
        for i in 0..500u64 {
            put(&ring, 1, 64, i);
            if i % 7 == 0 {
                // SAFETY: the writer's own fields.
                unsafe { ring.sync() };
                assert!(made.load(SeqCst) >= i + 1, "record {i} was not made by its sync");
            }
        }
        put(&ring, STOP, 8, 0);
        reader.join().unwrap();
        assert_eq!(made.load(SeqCst), 500);
    }

    #[test]
    fn records_at_the_edges_of_the_ring() {
        let ring = Arc::new(Ring::new(4096, 0, 0, 0).unwrap());
        let seen = Arc::new(AtomicU64::new(0));
        let (r2, s2) = (ring.clone(), seen.clone());
        let reader = thread::spawn(move || {
            let mut at = Reader::default();
            let mut ids = Vec::new();
            serve_until(&r2, &mut at, &mut |h| {
                let id = unsafe { (*h).id };
                if id != STOP {
                    check(h);
                }
                ids.push(id);
                s2.fetch_add(1, SeqCst);
            });
            ids
        });
        put(&ring, 1, 4096, 1); // as big as the ring
        put(&ring, 2, 1000, 2);
        put(&ring, 3, 3096, 3); // ends exactly at the end: no WRAP
        put(&ring, 4, 4080, 4);
        put(&ring, 5, 24, 5); // 16 bytes left, so a WRAP of 16
        put(&ring, STOP, 8, 0);
        let ids = reader.join().unwrap();
        assert_eq!(ids, vec![1, 2, 3, 4, 5, STOP]);
        assert_eq!(seen.load(SeqCst), 6);
    }

    #[test]
    fn a_batch_holds_a_record_back() {
        let ring = Arc::new(Ring::new(64 << 10, 4096, 0, 0).unwrap());
        let seen = Arc::new(AtomicU64::new(0));
        let (r2, s2) = (ring.clone(), seen.clone());
        let reader = thread::spawn(move || {
            let mut at = Reader::default();
            serve_until(&r2, &mut at, &mut |_h| {
                s2.fetch_add(1, SeqCst);
            });
        });
        put(&ring, 1, 8, 1);
        assert_eq!(wait_for(&seen, 1, 50), 0, "seen before the batch was full");
        // SAFETY: the writer's own fields.
        unsafe { ring.flush() };
        assert_eq!(wait_for(&seen, 1, 2000), 1, "flush did not hand it over");
        for i in 0..512u64 {
            put(&ring, 2, 8, i); // 4096 bytes: the batch is full
        }
        assert_eq!(wait_for(&seen, 513, 2000), 513, "a full batch was not handed over");
        put(&ring, 3, 8, 3); // the start of a new batch: held back
        assert_eq!(wait_for(&seen, 514, 50), 513, "seen before the batch was full again");
        // SAFETY: the writer's own fields.
        unsafe { ring.sync() };
        assert_eq!(wait_for(&seen, 514, 2000), 514, "sync did not hand it over");
        put(&ring, STOP, 8, 0);
        // SAFETY: the writer's own fields; STOP is 8 bytes of a batch, so it would never be handed over.
        unsafe { ring.flush() };
        reader.join().unwrap();
    }

    #[test]
    fn a_ring_is_freed_and_a_record_is_padded() {
        assert_eq!(align8(0), 0);
        assert_eq!(align8(1), 8);
        assert_eq!(align8(8), 8);
        assert_eq!(align8(9), 16);
        let r = Ring::new(4096, 0, 0, 0).unwrap();
        drop(r);
    }
}