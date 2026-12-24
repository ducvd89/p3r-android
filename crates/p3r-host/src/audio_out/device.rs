//! The AudioOut calls, the AAudio streams that play them, and what stands in when the device does not:
//! a silent sink that takes the blocks in real time, so the game's pace holds, while a watchdog retries.
//!
//! `AOS` serialises every change of an output's consumer (start, stop, suspend, resume, retry): each
//! queue has one consumer, and two would corrupt it. The callback takes no lock, so stopping a stream
//! or joining a sink while holding `AOS` cannot deadlock.

use super::queue::{GuestBuffer, Queue};
use crate::audio_mix::LinearResampler;
use crate::hle::{NnResult, RES_FAIL, RES_OK};
use crate::sys::plat_clock_ns;
use crate::{env, hle_force, hle_force_big};
use std::cell::UnsafeCell;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::atomic::{AtomicBool, AtomicI16, AtomicI32, AtomicU32, AtomicU64};
use std::sync::atomic::Ordering::{AcqRel, Acquire, Relaxed, Release, SeqCst};
use std::sync::{Arc, Mutex, MutexGuard, Once, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

unsafe extern "C" {
    // hle_thread.c
    fn hle_bind_system_event(event: *mut c_void, autoclear: c_int);
    fn hle_signal_system_event(event: *mut c_void);
    // hle_os.c
    fn dm_guest_suspended() -> c_int;
    // native/tls.c
    fn dm_host_work_ptr() -> *const AtomicI32;
}

const RATE: u32 = 48000;
const FMT_PCM16: c_int = 2;
const STATE_STOPPED: u32 = 1;
/// Outputs open at once.
const OUTPUTS_MAX: usize = 8;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn now_ns() -> u64 {
    // SAFETY: no pointers.
    unsafe { plat_clock_ns(libc::CLOCK_MONOTONIC) }
}

/// While one is alive the calling guest thread counts as blocked in host work, not as running on its
/// core: a wait for a host thread or a device must not hold up the guest threads that share the core.
pub(crate) struct HostWork;
impl HostWork {
    pub(crate) fn new() -> Self {
        // SAFETY: the address of the calling thread's counter.
        unsafe { (*dm_host_work_ptr()).fetch_add(1, SeqCst) };
        HostWork
    }
}
impl Drop for HostWork {
    fn drop(&mut self) {
        // SAFETY: as in new, on the same thread (the guard does not move between threads).
        unsafe { (*dm_host_work_ptr()).fetch_sub(1, SeqCst) };
    }
}

// ---- semaphores ----

/// A POSIX semaphore: posting from the sound card's callback allocates nothing and takes no lock.
struct Sem(Box<UnsafeCell<libc::sem_t>>);
// SAFETY: sem_t is made to be used by several threads at once.
unsafe impl Send for Sem {}
// SAFETY: as above.
unsafe impl Sync for Sem {}

unsafe extern "C" {
    fn sem_clockwait(sem: *mut libc::sem_t, clock: libc::clockid_t, abs: *const libc::timespec) -> c_int;
}

impl Sem {
    fn new() -> Self {
        // SAFETY: sem_t is plain data that sem_init fills.
        let s = Sem(Box::new(UnsafeCell::new(unsafe { std::mem::zeroed() })));
        // SAFETY: the box does not move for the semaphore's life.
        if unsafe { libc::sem_init(s.0.get(), 0, 0) } != 0 {
            die!("audio: sem_init failed");
        }
        s
    }
    fn post(&self) {
        // SAFETY: initialized in new.
        unsafe { libc::sem_post(self.0.get()) };
    }
    fn wait(&self) {
        // SAFETY: initialized in new. Retried only when a signal interrupted it.
        unsafe { while libc::sem_wait(self.0.get()) != 0 && *libc::__errno() == libc::EINTR {} }
    }
    /// Takes every post there is.
    fn drain(&self) {
        // SAFETY: initialized in new.
        unsafe { while libc::sem_trywait(self.0.get()) == 0 {} }
    }
    fn wait_ms(&self, ms: u64) {
        let at = now_ns() + ms * 1_000_000;
        let ts = libc::timespec { tv_sec: (at / 1_000_000_000) as _, tv_nsec: (at % 1_000_000_000) as _ };
        // SAFETY: initialized in new; `ts` is an absolute time on the clock named.
        unsafe { while sem_clockwait(self.0.get(), libc::CLOCK_MONOTONIC, &ts) != 0 && *libc::__errno() == libc::EINTR {} }
    }
}
impl Drop for Sem {
    fn drop(&mut self) {
        // SAFETY: the last owner, so no thread waits on it.
        unsafe { libc::sem_destroy(self.0.get()) };
    }
}

// ---- an output ----

/// The thread that signals the guest's release event, so the sound card's callback never does.
struct Notify {
    sem: Sem,
    pending: AtomicBool,
    run: AtomicBool,
    thread: Mutex<Option<JoinHandle<()>>>,
}

struct Output {
    id: u32,
    queue: Queue,
    /// Excludes the game's calls against each other and against a stop's flush.
    client: Mutex<()>,
    /// The guest's release event, when it gave one.
    notify: Option<Arc<Notify>>,
    /// Posted at each release: the audio renderer's own output blocks on it.
    released: Option<Sem>,
    /// Callbacks of the device: the watchdog's evidence that it still plays.
    callbacks: AtomicU64,
    notes: AtomicU32,
}

impl Output {
    fn announce(&self) {
        if let Some(n) = &self.notify {
            n.pending.store(true, Release);
            n.sem.post();
        }
        if let Some(s) = &self.released {
            s.post();
        }
    }

    fn pull_device(&self, dst: &mut [i16], pad: bool) -> usize {
        let (n, released) = self.queue.pull_device(dst, pad);
        if released {
            self.announce();
        }
        n
    }

    /// Start / Stop / Close: at most 32 lines an output; more means the game keeps toggling.
    fn note(&self, what: &str) {
        let n = self.notes.fetch_add(1, Relaxed);
        if n < 32 {
            log!("audio #{} {what}{}", self.id, if n == 31 { "; not logged from here on" } else { "" });
        }
    }

    fn release_pending(&self) {
        let _g = lock(&self.client);
        if self.queue.release_pending() {
            self.announce();
        }
    }
}

fn notify_thread(n: Arc<Notify>, event: usize) {
    loop {
        n.sem.wait();
        n.sem.drain();
        if n.pending.swap(false, AcqRel) {
            // SAFETY: the event was bound at open; the game keeps it until the output is closed.
            unsafe { hle_signal_system_event(event as *mut c_void) };
        }
        if !n.run.load(Acquire) {
            break;
        }
    }
}

// ---- AAudio ----

#[repr(C)]
struct AAudioStream {
    _p: [u8; 0],
}
#[repr(C)]
struct AAudioStreamBuilder {
    _p: [u8; 0],
}
type DataCallback = extern "C" fn(*mut AAudioStream, *mut c_void, *mut c_void, i32) -> i32;
type ErrorCallback = extern "C" fn(*mut AAudioStream, *mut c_void, i32);

const AAUDIO_OK: i32 = 0;
const DIRECTION_OUTPUT: i32 = 0;
const SHARING_EXCLUSIVE: i32 = 0;
const SHARING_SHARED: i32 = 1;
const LOW_LATENCY: i32 = 12;
const FORMAT_PCM_I16: i32 = 1;
const USAGE_GAME: i32 = 14;
const CONTENT_MUSIC: i32 = 2;
const SETTLED: [i32; 3] = [10, 12, 13]; // stopped, closed, disconnected
const STATE_AA_STOPPED: i32 = 10;
const STATE_AA_DISCONNECTED: i32 = 13;
const CALLBACK_CONTINUE: i32 = 0;

#[link(name = "aaudio")]
unsafe extern "C" {
    fn AAudio_createStreamBuilder(b: *mut *mut AAudioStreamBuilder) -> i32;
    fn AAudioStreamBuilder_setDirection(b: *mut AAudioStreamBuilder, v: i32);
    fn AAudioStreamBuilder_setPerformanceMode(b: *mut AAudioStreamBuilder, v: i32);
    fn AAudioStreamBuilder_setSharingMode(b: *mut AAudioStreamBuilder, v: i32);
    fn AAudioStreamBuilder_setFormat(b: *mut AAudioStreamBuilder, v: i32);
    fn AAudioStreamBuilder_setChannelCount(b: *mut AAudioStreamBuilder, v: i32);
    fn AAudioStreamBuilder_setSampleRate(b: *mut AAudioStreamBuilder, v: i32);
    fn AAudioStreamBuilder_setUsage(b: *mut AAudioStreamBuilder, v: i32);
    fn AAudioStreamBuilder_setContentType(b: *mut AAudioStreamBuilder, v: i32);
    fn AAudioStreamBuilder_setDataCallback(b: *mut AAudioStreamBuilder, f: DataCallback, ctx: *mut c_void);
    fn AAudioStreamBuilder_setErrorCallback(b: *mut AAudioStreamBuilder, f: ErrorCallback, ctx: *mut c_void);
    fn AAudioStreamBuilder_openStream(b: *mut AAudioStreamBuilder, s: *mut *mut AAudioStream) -> i32;
    fn AAudioStreamBuilder_delete(b: *mut AAudioStreamBuilder) -> i32;
    fn AAudioStream_close(s: *mut AAudioStream) -> i32;
    fn AAudioStream_requestStart(s: *mut AAudioStream) -> i32;
    fn AAudioStream_requestStop(s: *mut AAudioStream) -> i32;
    fn AAudioStream_getState(s: *mut AAudioStream) -> i32;
    fn AAudioStream_waitForStateChange(s: *mut AAudioStream, from: i32, next: *mut i32, timeout_ns: i64) -> i32;
    fn AAudioStream_getSampleRate(s: *mut AAudioStream) -> i32;
    fn AAudioStream_getBufferCapacityInFrames(s: *mut AAudioStream) -> i32;
    fn AAudioStream_getFramesPerBurst(s: *mut AAudioStream) -> i32;
    fn AAudioStream_setBufferSizeInFrames(s: *mut AAudioStream, frames: i32) -> i32;
    fn AAudioStream_getPerformanceMode(s: *mut AAudioStream) -> i32;
    fn AAudioStream_getSharingMode(s: *mut AAudioStream) -> i32;
    fn AAudioStream_getDeviceId(s: *mut AAudioStream) -> i32;
    fn AAudio_convertResultToText(r: i32) -> *const c_char;
    fn AAudio_convertStreamStateToText(s: i32) -> *const c_char;
}

fn aa_text(p: *const c_char) -> &'static str {
    // SAFETY: AAudio's convert functions return static strings.
    unsafe { if p.is_null() { "?" } else { CStr::from_ptr(p).to_str().unwrap_or("?") } }
}

/// The feeder's ring, in frames of 48 kHz at the device's channels. A stream that is not low latency
/// asks for a whole burst at once (20 ms), which can be more than a game keeps queued in its small
/// blocks. A thread takes the blocks at the pace the card plays them into this ring, holding a burst
/// and 5 ms, and the callback plays from the ring.
struct Feed {
    ring: Box<[AtomicI16]>,
    head: AtomicU32,
    tail: AtomicU32,
    target: u32,
    run: AtomicBool,
    /// The callback reads the ring rather than the queue.
    on: AtomicBool,
}
const FEED_FRAMES: u32 = 8192;
const FEED_MIN_BURST: i64 = 480;
const FEED_CHUNK: u32 = 240;
const CH_MAX: usize = 8;

impl Feed {
    fn sample(&self, frame: u32, ch: usize, c: usize) -> &AtomicI16 {
        &self.ring[(frame % FEED_FRAMES) as usize * ch + c]
    }
}

fn feeder(out: Arc<Output>, feed: Arc<Feed>) {
    let mut tmp = [0i16; FEED_CHUNK as usize * CH_MAX];
    let ch = out.queue.device_channels();
    while feed.run.load(Acquire) {
        let tail = feed.tail.load(Relaxed);
        let fill = tail.wrapping_sub(feed.head.load(Acquire));
        if fill < feed.target {
            let n = (feed.target - fill).min(FEED_CHUNK);
            // What the game has queued, no silence.
            let got = (out.pull_device(&mut tmp[..n as usize * ch], false) / ch) as u32;
            if got > 0 {
                for i in 0..got {
                    for c in 0..ch {
                        feed.sample(tail.wrapping_add(i), ch, c).store(tmp[i as usize * ch + c], Relaxed);
                    }
                }
                feed.tail.store(tail.wrapping_add(got), Release);
                if fill + got < feed.target {
                    thread::sleep(Duration::from_micros(500)); // the queue gave less than asked: look again soon
                    continue;
                }
            }
        }
        thread::sleep(Duration::from_micros(1500));
    }
}

/// What one stream's callback owns.
struct Callback {
    out: Arc<Output>,
    feed: Option<Arc<Feed>>,
    /// Set by the error callback or a failed start / stop: the next start opens a new stream.
    lost: AtomicBool,
    resample: Option<(LinearResampler, Vec<i16>)>,
}

/// `frames` frames from the ring, or straight from the queue; silence past them counts as an underrun.
fn take(out: &Output, feed: Option<&Arc<Feed>>, dst: &mut [i16]) {
    let ch = out.queue.device_channels();
    let Some(feed) = feed.filter(|f| f.on.load(Acquire)) else {
        out.pull_device(dst, true);
        return;
    };
    let frames = (dst.len() / ch) as u32;
    let head = feed.head.load(Relaxed);
    let n = feed.tail.load(Acquire).wrapping_sub(head).min(frames);
    for i in 0..n {
        for c in 0..ch {
            dst[i as usize * ch + c] = feed.sample(head.wrapping_add(i), ch, c).load(Relaxed);
        }
    }
    feed.head.store(head.wrapping_add(n), Release);
    if n < frames {
        dst[n as usize * ch..].fill(0);
        if out.queue.started() {
            out.queue.underruns.fetch_add(1, Relaxed);
            out.queue.underrun_bytes.fetch_add(u64::from(frames - n) * 2 * out.queue.channels() as u64, Relaxed);
        }
    }
}

extern "C" fn render(_s: *mut AAudioStream, ctx: *mut c_void, data: *mut c_void, frames: i32) -> i32 {
    let cb = ctx.cast::<Callback>();
    // SAFETY: the stream's own Callback, freed only after the stream is closed. AAudio runs one data
    // callback of a stream at a time and only it touches `resample`; the fields are borrowed one by one
    // because other threads write `lost`.
    let (out, feed, resample) = unsafe { (&*std::ptr::addr_of!((*cb).out), &*std::ptr::addr_of!((*cb).feed), &mut *std::ptr::addr_of_mut!((*cb).resample)) };
    out.callbacks.fetch_add(1, Relaxed);
    let ch = out.queue.device_channels();
    // SAFETY: AAudio gives room for `frames` frames of the stream's PCM16 channels.
    let dst = unsafe { std::slice::from_raw_parts_mut(data.cast::<i16>(), frames.max(0) as usize * ch) };
    match resample {
        None => take(out, feed.as_ref(), dst),
        Some((rs, scratch)) => {
            let mut rest = dst;
            while !rest.is_empty() {
                let mut n = (rest.len() / ch) as u32;
                let mut need = rs.need(n);
                while need as usize * ch > scratch.len() && n > 1 {
                    n /= 2;
                    need = rs.need(n);
                }
                let src = &mut scratch[..(need as usize * ch)];
                take(out, feed.as_ref(), src);
                let (now, later) = rest.split_at_mut(n as usize * ch);
                rs.run(src, now);
                rest = later;
            }
        }
    }
    CALLBACK_CONTINUE
}

extern "C" fn stream_error(_s: *mut AAudioStream, ctx: *mut c_void, err: i32) {
    if err < 0 {
        // SAFETY: as in render; only the atomic is touched. No stream call here: the next start reopens.
        unsafe { (*std::ptr::addr_of!((*ctx.cast::<Callback>()).lost)).store(true, SeqCst) };
    }
}

/// An output's AAudio stream, on the control side. Changed only under `AOS` or before it is listed.
struct Stream {
    out: Arc<Output>,
    /// The audio renderer's own output has no feeder ring: the renderer is paced by what is consumed.
    host: bool,
    aa: *mut AAudioStream,
    cb: *mut Callback,
    feed: Option<Arc<Feed>>,
    feeder: Option<JoinHandle<()>>,
}
// SAFETY: AAudio's stream calls may come from any thread, one at a time (AOS sees to that).
unsafe impl Send for Stream {}

impl Stream {
    /// Never fails for a missing device: the output then has no stream, and each start tries again.
    fn new(out: Arc<Output>, host: bool) -> Stream {
        let mut s = Stream { out, host, aa: std::ptr::null_mut(), cb: std::ptr::null_mut(), feed: None, feeder: None };
        s.open();
        s
    }

    fn lost(&self) -> bool {
        // SAFETY: `cb` is null or the live callback data.
        self.cb.is_null() || unsafe { (*std::ptr::addr_of!((*self.cb).lost)).load(SeqCst) }
    }

    fn set_lost(&self) {
        if !self.cb.is_null() {
            // SAFETY: as in lost.
            unsafe { (*std::ptr::addr_of!((*self.cb).lost)).store(true, SeqCst) };
        }
    }

    fn close(&mut self) {
        if !self.aa.is_null() {
            // SAFETY: opened and not yet closed; close returns after the last callback.
            unsafe { AAudioStream_close(self.aa) };
            self.aa = std::ptr::null_mut();
        }
        self.feed_stop();
        self.feed = None;
        if !self.cb.is_null() {
            // SAFETY: made by Box::into_raw, and the stream that used it is closed.
            drop(unsafe { Box::from_raw(self.cb) });
            self.cb = std::ptr::null_mut();
        }
    }

    /// A stream at `rate` (0: the device's own), with `cb` as its callbacks' data.
    fn try_open(&mut self, rate: i32, cb: *mut Callback) -> i32 {
        let mut b = std::ptr::null_mut();
        // SAFETY: the builder calls in their documented order; `cb` outlives the stream (close).
        unsafe {
            let r = AAudio_createStreamBuilder(&mut b);
            if r != AAUDIO_OK {
                return r;
            }
            AAudioStreamBuilder_setDirection(b, DIRECTION_OUTPUT);
            AAudioStreamBuilder_setPerformanceMode(b, LOW_LATENCY);
            // Several outputs at once: the game's and the audio renderer's.
            AAudioStreamBuilder_setSharingMode(b, SHARING_SHARED);
            AAudioStreamBuilder_setFormat(b, FORMAT_PCM_I16);
            AAudioStreamBuilder_setChannelCount(b, self.out.queue.device_channels() as i32);
            if rate != 0 {
                AAudioStreamBuilder_setSampleRate(b, rate);
            }
            AAudioStreamBuilder_setUsage(b, USAGE_GAME);
            AAudioStreamBuilder_setContentType(b, CONTENT_MUSIC);
            AAudioStreamBuilder_setDataCallback(b, render, cb.cast());
            AAudioStreamBuilder_setErrorCallback(b, stream_error, cb.cast());
            let r = AAudioStreamBuilder_openStream(b, &mut self.aa);
            AAudioStreamBuilder_delete(b);
            if r != AAUDIO_OK {
                self.aa = std::ptr::null_mut();
            }
            r
        }
    }

    /// The renderer's output is opened on a thread of its own: its caller is the render thread, whose
    /// 64 KB guest stack is not one to run AAudio's open on. The other callers have a big stack.
    fn open(&mut self) -> bool {
        if !self.host {
            return self.open_here();
        }
        struct Pointer(*mut Stream);
        // SAFETY: Stream is Send, and its owner waits for the thread before touching it again.
        unsafe impl Send for Pointer {}
        let stream = Pointer(self);
        let thread = thread::Builder::new().name("p3r-audio-open".into()).spawn(move || {
            let stream = stream;
            // SAFETY: as above.
            unsafe { (*stream.0).open_here() }
        });
        let Ok(thread) = thread else {
            log!("[RED] audio #{}: cannot start the thread that opens the stream", self.out.id);
            return false;
        };
        let _w = HostWork::new();
        thread.join().unwrap_or(false)
    }

    fn open_here(&mut self) -> bool {
        self.close();
        let id = self.out.id;
        let ch = self.out.queue.device_channels();
        let cb = Box::into_raw(Box::new(Callback { out: self.out.clone(), feed: None, lost: AtomicBool::new(false), resample: None }));
        let mut r = self.try_open(RATE as i32, cb);
        if r != AAUDIO_OK {
            let first = r;
            r = self.try_open(0, cb);
            if r == AAUDIO_OK {
                // SAFETY: a static string.
                log!("[RED] audio #{id}: no 48 kHz stream ({}): resampling to the device's rate", aa_text(unsafe { AAudio_convertResultToText(first) }));
            }
        }
        self.cb = cb;
        if r != AAUDIO_OK {
            // SAFETY: a static string.
            log!("[RED] audio #{id}: AAudio cannot open an output stream ({})", aa_text(unsafe { AAudio_convertResultToText(r) }));
            self.set_lost();
            return false;
        }
        // SAFETY: `aa` is open and not started, so no callback reads the fields written here.
        unsafe {
            let rate = AAudioStream_getSampleRate(self.aa);
            if rate as u32 != RATE {
                let cap = i64::from(AAudioStream_getBufferCapacityInFrames(self.aa).max(256));
                let frames = (cap * i64::from(RATE) / i64::from(rate.max(1))) as usize + 8;
                (*cb).resample = Some((LinearResampler::new(RATE, rate as u32, ch), vec![0; frames * ch]));
            }
            let burst = AAudioStream_getFramesPerBurst(self.aa);
            if !self.host && i64::from(burst) >= FEED_MIN_BURST * i64::from(rate) / i64::from(RATE) {
                let target = (i64::from(burst) * i64::from(RATE) / i64::from(rate.max(1))) as u32 + RATE / 200;
                let feed = Arc::new(Feed {
                    ring: (0..FEED_FRAMES as usize * ch).map(|_| AtomicI16::new(0)).collect(),
                    head: AtomicU32::new(0),
                    tail: AtomicU32::new(0),
                    target: target.min(FEED_FRAMES),
                    run: AtomicBool::new(false),
                    on: AtomicBool::new(false),
                });
                (*cb).feed = Some(feed.clone());
                self.feed = Some(feed);
            }
            // Two bursts, at least 10 ms.
            let want = (4 * burst).max(rate / 100);
            let got = AAudioStream_setBufferSizeInFrames(self.aa, want);
            log!(
                "audio #{id} AAudio stream: {rate} Hz, {ch} channels, burst {burst} frames, buffer {got} frames (asked {want}), {}, {}, device {}",
                if AAudioStream_getPerformanceMode(self.aa) == LOW_LATENCY { "low latency" } else { "not low latency" },
                if AAudioStream_getSharingMode(self.aa) == SHARING_EXCLUSIVE { "exclusive" } else { "shared" },
                AAudioStream_getDeviceId(self.aa)
            );
        }
        true
    }

    fn feed_start(&mut self) {
        let Some(feed) = self.feed.clone() else { return };
        if self.feeder.is_some() {
            return;
        }
        feed.head.store(0, SeqCst);
        feed.tail.store(0, SeqCst);
        feed.run.store(true, SeqCst);
        let (out, f) = (self.out.clone(), feed.clone());
        let Ok(t) = thread::Builder::new().name("p3r-audio-feed".into()).spawn(move || feeder(out, f)) else {
            feed.run.store(false, SeqCst);
            return;
        };
        self.feeder = Some(t);
        feed.on.store(true, SeqCst);
        // The ring is full, or the game has nothing queued, when the stream starts.
        for _ in 0..30 {
            if feed.tail.load(SeqCst) >= feed.target {
                break;
            }
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn feed_stop(&mut self) {
        let Some(t) = self.feeder.take() else { return };
        if let Some(f) = &self.feed {
            f.run.store(false, SeqCst);
        }
        let _ = t.join();
        if let Some(f) = &self.feed {
            f.on.store(false, SeqCst);
        }
    }

    fn start(&mut self) -> Result<(), i32> {
        // SAFETY: `aa` is checked before use; it stays open while `self` is borrowed.
        let dead = self.lost() || self.aa.is_null() || unsafe { AAudioStream_getState(self.aa) } == STATE_AA_DISCONNECTED;
        if dead && !self.open() {
            return Err(-1);
        }
        self.feed_start();
        // SAFETY: open.
        let r = unsafe { AAudioStream_requestStart(self.aa) };
        if r != AAUDIO_OK {
            self.set_lost();
            self.feed_stop();
            return Err(r);
        }
        Ok(())
    }

    /// Synchronous: on return no callback or feeder runs, so another consumer can take the queue over.
    fn stop(&mut self) {
        if self.aa.is_null() {
            return;
        }
        // SAFETY: open.
        if unsafe { AAudioStream_requestStop(self.aa) } != AAUDIO_OK {
            self.set_lost();
            // The stream may still call back; closing it is what ends that.
            self.close();
            return;
        }
        // SAFETY: open; the out pointer is a local.
        let state = unsafe {
            let mut state = AAudioStream_getState(self.aa);
            for _ in 0..20 {
                if SETTLED.contains(&state)
                    || AAudioStream_waitForStateChange(self.aa, state, &mut state, 50_000_000) != AAUDIO_OK
                {
                    break;
                }
            }
            state
        };
        if state != STATE_AA_STOPPED {
            // SAFETY: a static string.
            log!("[RED] audio #{}: the AAudio stream did not stop (state {}): closing it", self.out.id, aa_text(unsafe { AAudio_convertStreamStateToText(state) }));
            self.close();
        }
        self.feed_stop();
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.close();
    }
}

// ---- the silent sink ----

struct Sink {
    run: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

/// Takes 5 ms of blocks every 5 ms. More than 100 ms behind (the process was stopped), the count starts
/// afresh: catching up would release every block the game has at once.
fn sink(out: Arc<Output>, run: Arc<AtomicBool>) {
    let mut scratch = [0u8; (RATE / 200) as usize * 2 * CH_MAX];
    let bytes = (RATE / 200) as usize * 2 * out.queue.channels();
    let mut t = now_ns();
    while run.load(Acquire) {
        // The app is suspended: its audio threads stand still and nothing needs pacing.
        // SAFETY: no pointers.
        if unsafe { dm_guest_suspended() } != 0 {
            thread::sleep(Duration::from_millis(100));
            t = now_ns();
            continue;
        }
        t += 5_000_000;
        let now = now_ns();
        if t > now {
            thread::sleep(Duration::from_nanos(t - now));
        } else if now - t > 100_000_000 {
            t = now;
        }
        if out.queue.pull(&mut scratch[..bytes], true).1 {
            out.announce();
        }
    }
}

// ---- the registry and the changes of consumer ----

enum Consumer {
    None,
    Device,
    Silent(Sink),
}

struct Slot {
    out: Arc<Output>,
    /// None when the app asked for no sound (`DM_AUDIO=0`).
    stream: Option<Stream>,
    consumer: Consumer,
    /// Watchdog: the callback count last seen and when it last moved.
    seen: u64,
    seen_at: u64,
    /// The device stopped calling back, or would not start: the sink stands in and the watchdog retries.
    stalled: bool,
    retry_ms: u64,
    retry_at: u64,
    /// Statistics last logged: the callbacks, underruns and silent bytes counted then.
    logged: (u64, u64, u64),
}

impl Slot {
    fn silent_start(&mut self) {
        let run = Arc::new(AtomicBool::new(true));
        let (out, r) = (self.out.clone(), run.clone());
        let Ok(thread) = thread::Builder::new().name("p3r-audio-sink".into()).spawn(move || sink(out, r)) else {
            die!("audio: cannot start the silent sink");
        };
        self.consumer = Consumer::Silent(Sink { run, thread });
    }

    fn stop_consumer(&mut self) {
        match std::mem::replace(&mut self.consumer, Consumer::None) {
            Consumer::Device => {
                if let Some(s) = &mut self.stream {
                    s.stop();
                }
            }
            Consumer::Silent(s) => {
                s.run.store(false, Release);
                let _ = s.thread.join();
            }
            Consumer::None => {}
        }
    }

    /// Starts the device for an output with no consumer; the silent sink when it refuses.
    fn go(&mut self, now: u64) {
        let r = self.stream.as_mut().map_or(Err(-1), Stream::start);
        self.seen = self.out.callbacks.load(Relaxed);
        self.seen_at = now;
        match r {
            Ok(()) => {
                self.consumer = Consumer::Device;
                self.stalled = false;
            }
            Err(e) => {
                self.silent_start();
                if !self.stalled {
                    self.stalled = true;
                    self.retry_ms = 1000;
                    log!("[RED] audio #{}: the AAudio stream did not start ({e}): the silent sink stands in, retrying", self.out.id);
                } else if self.retry_ms < 8000 {
                    self.retry_ms *= 2;
                }
                self.retry_at = now + self.retry_ms * 1_000_000;
            }
        }
    }

    fn start(&mut self, suspended: bool) {
        if self.stream.is_some() && !suspended {
            self.stalled = false;
            self.go(now_ns());
        } else {
            self.silent_start();
        }
    }
}

struct Registry {
    slots: Vec<Slot>,
    suspended: bool,
}

static AOS: Mutex<Registry> = Mutex::new(Registry { slots: Vec::new(), suspended: false });
/// The guest's AudioOut objects. Apart from `AOS`, so an append never waits for a stream to stop.
static MAP: Mutex<Vec<(usize, Arc<Output>)>> = Mutex::new(Vec::new());

fn find(guest: usize) -> Arc<Output> {
    match lock(&MAP).iter().find(|e| e.0 == guest) {
        Some(e) => e.1.clone(),
        None => die!("AudioOut {guest:#x} was not created by the host"),
    }
}

fn with_slot<R>(out: &Arc<Output>, f: impl FnOnce(&mut Slot, bool) -> R) -> Option<R> {
    let mut g = lock(&AOS);
    let suspended = g.suspended;
    g.slots.iter_mut().find(|s| Arc::ptr_eq(&s.out, out)).map(|s| f(s, suspended))
}

/// A started stream that has not called back for this long is taken to be gone.
const STALL_NS: u64 = 3_000_000_000;

fn watchdog() {
    loop {
        // SAFETY: no pointers.
        let suspended_app = unsafe { dm_guest_suspended() } != 0;
        thread::sleep(Duration::from_millis(if suspended_app { 500 } else { 50 }));
        let mut lines = Vec::new();
        {
            let mut g = lock(&AOS);
            let suspended = g.suspended;
            let t = now_ns();
            for a in g.slots.iter_mut() {
                let Some(lost) = a.stream.as_ref().map(Stream::lost) else { continue };
                let n = a.out.callbacks.load(Relaxed);
                if suspended {
                    a.seen = n;
                    a.seen_at = t;
                } else if matches!(a.consumer, Consumer::Device) {
                    if lost || (n == a.seen && t - a.seen_at > STALL_NS) {
                        log!(
                            "[RED] audio #{}: the device has not called back for {} ms while playing{}: the silent sink stands in, retrying",
                            a.out.id,
                            (t - a.seen_at) / 1_000_000,
                            if lost { " (stream lost/error)" } else { "" }
                        );
                        a.stop_consumer();
                        a.silent_start();
                        a.stalled = true;
                        a.retry_ms = if a.retry_ms == 0 { 1000 } else { (a.retry_ms * 2).min(8000) };
                        a.retry_at = t + a.retry_ms * 1_000_000;
                    } else if n != a.seen {
                        a.retry_ms = 0;
                        a.seen = n;
                        a.seen_at = t;
                    }
                }
                if a.stalled && matches!(a.consumer, Consumer::Silent(_)) && !suspended && t >= a.retry_at {
                    a.stop_consumer();
                    a.go(t);
                    if matches!(a.consumer, Consumer::Device) {
                        log!("audio #{}: stream restarted", a.out.id);
                    }
                }
                if n - a.logged.0 >= 2000 {
                    let (u, b) = (a.out.queue.underruns.load(Relaxed), a.out.queue.underrun_bytes.load(Relaxed));
                    lines.push((a.out.id, n, n - a.logged.0, u - a.logged.1, (b - a.logged.2) * 1000 / (2 * a.out.queue.channels() as u64 * u64::from(RATE))));
                    a.logged = (n, u, b);
                }
            }
        }
        // Logged without the lock: a slow log must not hold up a start or stop.
        for (id, total, n, underruns, ms) in lines {
            log!("audio #{id} device callbacks {total}: in these {n}, {underruns} underruns, {ms} ms zero-padded");
        }
    }
}

// ---- open, start, stop, close ----

/// Writes the front of the guest's `AudioOut` as the SDK's open does: sample rate, channel count,
/// sample format, state (stopped, as at open and close). Code outside the SDK reads these fields.
fn write_info(guest: *mut u32, channels: usize) {
    // SAFETY: the guest's AudioOut object is at least 16 bytes.
    unsafe { guest.cast::<[u32; 4]>().write_unaligned([RATE, channels as u32, FMT_PCM16 as u32, STATE_STOPPED]) };
}

/// `AudioOutParameter`: { s32 sample rate; u16 channel count; u16 reserved }; 0 means the default.
#[repr(C)]
struct Parameter {
    sample_rate: i32,
    channel_count: u16,
    reserved: u16,
}
const _: () = assert!(std::mem::size_of::<Parameter>() == 8 && std::mem::offset_of!(Parameter, channel_count) == 4);

fn open(guest: usize, event: *mut c_void, name: &str, channels: usize, host: bool) -> Arc<Output> {
    static OPENED: AtomicU32 = AtomicU32::new(0);
    // As on iOS: the product has sound; DM_AUDIO=0 (the preparation boot) takes blocks in silence.
    let real = env::on("DM_AUDIO", true);
    let notify = (!event.is_null()).then(|| Arc::new(Notify { sem: Sem::new(), pending: AtomicBool::new(false), run: AtomicBool::new(true), thread: Mutex::new(None) }));
    let out = Arc::new(Output {
        id: OPENED.fetch_add(1, Relaxed),
        queue: Queue::new(channels),
        client: Mutex::new(()),
        notify,
        released: host.then(Sem::new),
        callbacks: AtomicU64::new(0),
        notes: AtomicU32::new(0),
    });
    if let Some(n) = &out.notify {
        // The release event: bound to a kernel event on the guest thread, auto-clear.
        // SAFETY: the guest's SystemEvent object, on a guest thread.
        unsafe { hle_bind_system_event(event, 1) };
        let (arg, ev) = (n.clone(), event as usize);
        let Ok(t) = thread::Builder::new().name("p3r-audio-event".into()).spawn(move || notify_thread(arg, ev)) else {
            die!("audio: cannot start the release thread");
        };
        *lock(&n.thread) = Some(t);
    }
    log!(
        "audio #{} OpenAudioOut {name} channels {channels} {}{}",
        out.id,
        if real { "real output" } else { "silent sink" },
        if event.is_null() { ", no release event (the game polls)" } else { "" }
    );
    // Opened outside AOS: the device may take a while, and the caller counts as blocked meanwhile.
    let stream = real.then(|| {
        let _w = HostWork::new();
        Stream::new(out.clone(), host)
    });
    lock(&MAP).push((guest, out.clone()));
    {
        let mut g = lock(&AOS);
        if g.slots.len() >= OUTPUTS_MAX {
            die!("more than {OUTPUTS_MAX} AudioOuts open at once");
        }
        g.slots.push(Slot {
            out: out.clone(),
            stream,
            consumer: Consumer::None,
            seen: 0,
            seen_at: 0,
            stalled: false,
            retry_ms: 0,
            retry_at: 0,
            logged: (0, 0, 0),
        });
    }
    if real {
        static WATCHDOG: Once = Once::new();
        WATCHDOG.call_once(|| {
            if thread::Builder::new().name("p3r-audio-watch".into()).spawn(watchdog).is_err() {
                log!("[RED] audio: cannot start the watchdog");
            }
        });
    }
    out
}

/// The game's three ways to open: named or default device, with or without the release event.
fn open_guest(guest: *mut u32, event: *mut c_void, name: &str, param: *const Parameter) -> NnResult {
    // SAFETY: the guest's parameter struct.
    let p = unsafe { param.read_unaligned() };
    let channels = match usize::from(p.channel_count) {
        0 => 2,
        n if n <= CH_MAX => n,
        n => die!("AudioOut with {n} channels not supported"),
    };
    if p.sample_rate != 0 && p.sample_rate != RATE as i32 {
        die!("AudioOut sample rate {} not supported (48 kHz only)", p.sample_rate);
    }
    open(guest as usize, event, name, channels, false);
    write_info(guest, channels);
    RES_OK
}

fn start(out: &Arc<Output>) {
    with_slot(out, |s, suspended| {
        let was = out.queue.set_started(true);
        out.note(if was {
            "Start (already playing)"
        } else if suspended {
            "Start (app in the background: the silent sink takes over for now)"
        } else {
            "Start"
        });
        if !was {
            s.start(suspended);
        }
    });
}

/// `note` is false for the stop inside Close.
fn stop(out: &Arc<Output>, note: bool) {
    with_slot(out, |s, _| {
        let was = out.queue.set_started(false);
        if note {
            out.note(if was { "Stop" } else { "Stop (already stopped)" });
        }
        s.stop_consumer();
        // Blocks appended while already stopped belong to the next start.
        if was {
            out.release_pending();
        }
    });
}

fn close(guest: usize) -> usize {
    let out = find(guest);
    out.note("Close");
    stop(&out, false);
    lock(&MAP).retain(|e| e.0 != guest);
    if let Some(n) = &out.notify {
        n.run.store(false, Release);
        n.sem.post();
        // Joined: the game may destroy its event as soon as Close returns.
        if let Some(t) = lock(&n.thread).take() {
            let _w = HostWork::new();
            let _ = t.join();
        }
    }
    let slot = {
        let mut g = lock(&AOS);
        g.slots.iter().position(|s| Arc::ptr_eq(&s.out, &out)).map(|i| g.slots.remove(i))
    };
    drop(slot);
    out.queue.channels()
}

fn append(out: &Output, buffer: usize) -> bool {
    let _g = lock(&out.client);
    // SAFETY: the game keeps an appended buffer and its samples until it gets it back.
    unsafe { out.queue.append(buffer) }
}

fn take_released(out: &Output) -> usize {
    let _g = lock(&out.client);
    out.queue.take_released()
}

// ---- the audio renderer's output ----

/// The renderer's own output: the same machinery, keyed by a host object instead of a guest one.
pub(crate) struct HostOutput {
    out: Arc<Output>,
    key: Box<u8>,
}

impl HostOutput {
    pub(crate) fn open(channels: usize) -> HostOutput {
        let key = Box::new(0u8);
        let out = open(&raw const *key as usize, std::ptr::null_mut(), "AudioRenderer", channels, true);
        HostOutput { out, key }
    }
    pub(crate) fn start(&self) {
        start(&self.out);
    }
    /// # Safety
    /// `buffer` and its samples stay in place until it is released or the output is dropped.
    pub(crate) unsafe fn append(&self, buffer: *const GuestBuffer) -> bool {
        append(&self.out, buffer as usize)
    }
    pub(crate) fn released(&self) -> *mut GuestBuffer {
        take_released(&self.out) as *mut GuestBuffer
    }
    /// Until a block is released, at most `ms` milliseconds; spurious returns are fine.
    pub(crate) fn wait(&self, ms: u64) {
        if let Some(s) = &self.out.released {
            s.wait_ms(ms);
        }
    }
}

impl Drop for HostOutput {
    fn drop(&mut self) {
        close(&raw const *self.key as usize);
    }
}

// ---- lifecycle ----

/// Going to the background or an interruption (1) and back (0): the silent sink takes the queue in the
/// meantime, so the game's output thread does not wait for releases for ever.
#[unsafe(no_mangle)]
pub extern "C" fn dm_audio_suspend(on: c_int) {
    let on = on != 0;
    let mut g = lock(&AOS);
    if g.suspended == on {
        return;
    }
    g.suspended = on;
    let mut failed = false;
    for a in g.slots.iter_mut().filter(|a| a.stream.is_some()) {
        if on {
            if matches!(a.consumer, Consumer::Device) {
                a.stop_consumer();
                a.silent_start();
            }
        } else if matches!(a.consumer, Consumer::Silent(_)) {
            // The device may still be held by someone else: the sink keeps covering, the watchdog retries.
            a.stop_consumer();
            a.stalled = false;
            a.go(now_ns());
            failed |= !matches!(a.consumer, Consumer::Device);
        }
    }
    log!(
        "audio {}",
        if on {
            "suspended (background / interruption)"
        } else if failed {
            "resumed, a stream still refuses to start (retrying)"
        } else {
            "resumed (foreground / interruption ended)"
        }
    );
}

/// The output device changed: every stream is opened again on the new route.
#[unsafe(no_mangle)]
pub extern "C" fn dm_audio_reset() {
    let mut g = lock(&AOS);
    let suspended = g.suspended;
    for a in g.slots.iter_mut().filter(|a| a.stream.is_some()) {
        let playing = matches!(a.consumer, Consumer::Device);
        if playing {
            a.stop_consumer();
        }
        let host = a.out.released.is_some();
        a.stream = None;
        a.stream = Some(Stream::new(a.out.clone(), host));
        if playing {
            a.start(suspended);
        }
    }
    log!("audio outputs set up again after a route change");
}

// ---- the game's calls ----

hle_force!(c"_ZN2nn5audio27InitializeAudioOutParameterEPNS0_17AudioOutParameterE", c"audio output parameter defaults",
    fn init_parameter(p: *mut u64) {
        p.write_unaligned(0);
    });

// The opens and Start / Stop / Close run on the big host stack: opening a stream and its threads needs
// more than a small guest stack has.
hle_force_big!(c"_ZN2nn5audio12OpenAudioOutEPNS0_8AudioOutEPKcRKNS0_17AudioOutParameterE", c"connect to the audout service, no release event",
    fn open_named(guest: *mut u32, name: *const c_char, param: *const Parameter) -> NnResult {
        let name = if name.is_null() { "(default)" } else { CStr::from_ptr(name).to_str().unwrap_or("?") };
        open_guest(guest, std::ptr::null_mut(), name, param)
    });
hle_force_big!(c"_ZN2nn5audio19OpenDefaultAudioOutEPNS0_8AudioOutEPNS_2os11SystemEventERKNS0_17AudioOutParameterE", c"connect to the audout service (default device)",
    fn open_default(guest: *mut u32, event: *mut c_void, param: *const Parameter) -> NnResult {
        open_guest(guest, event, "(default)", param)
    });
hle_force_big!(c"_ZN2nn5audio19OpenDefaultAudioOutEPNS0_8AudioOutERKNS0_17AudioOutParameterE", c"connect to the audout service (default device, no event)",
    fn open_default_no_event(guest: *mut u32, param: *const Parameter) -> NnResult {
        open_guest(guest, std::ptr::null_mut(), "(default)", param)
    });
hle_force_big!(c"_ZN2nn5audio13StartAudioOutEPNS0_8AudioOutE", c"start playback",
    fn start_out(guest: *const c_void) -> NnResult {
        start(&find(guest as usize));
        RES_OK
    });
hle_force_big!(c"_ZN2nn5audio12StopAudioOutEPNS0_8AudioOutE", c"stop playback",
    fn stop_out(guest: *const c_void) {
        stop(&find(guest as usize), true);
    });
hle_force_big!(c"_ZN2nn5audio13CloseAudioOutEPNS0_8AudioOutE", c"close the audio output",
    fn close_out(guest: *mut u32) {
        let channels = close(guest as usize);
        write_info(guest, channels);
    });
hle_force!(c"_ZN2nn5audio21GetAudioOutSampleRateEPKNS0_8AudioOutE", c"sample rate",
    fn sample_rate(guest: *const c_void) -> c_int {
        find(guest as usize);
        RATE as c_int
    });
hle_force!(c"_ZN2nn5audio23GetAudioOutChannelCountEPKNS0_8AudioOutE", c"channel count",
    fn channel_count(guest: *const c_void) -> c_int {
        find(guest as usize).queue.channels() as c_int
    });
hle_force!(c"_ZN2nn5audio15GetAudioOutNameEPKNS0_8AudioOutE", c"device name; the host has only the default device",
    fn out_name(_guest: *const c_void) -> *const c_char {
        c"DeviceOut".as_ptr()
    });
hle_force!(c"_ZN2nn5audio23GetAudioOutSampleFormatEPKNS0_8AudioOutE", c"sample format; PCM16 only",
    fn sample_format(guest: *const c_void) -> c_int {
        find(guest as usize);
        FMT_PCM16
    });
hle_force!(c"_ZN2nn5audio21SetAudioOutBufferInfoEPNS0_14AudioOutBufferEPvmm", c"buffer description, in the guest struct's first 24 bytes",
    fn set_buffer_info(b: *mut GuestBuffer, ptr: *const u8, capacity: u64, size: u64) {
        b.write_unaligned(GuestBuffer { ptr, capacity, size });
    });
hle_force!(c"_ZN2nn5audio28GetAudioOutBufferDataPointerEPKNS0_14AudioOutBufferE", c"buffer data pointer",
    fn buffer_pointer(b: *const GuestBuffer) -> *const u8 {
        b.read_unaligned().ptr
    });
hle_force!(c"_ZN2nn5audio25GetAudioOutBufferDataSizeEPKNS0_14AudioOutBufferE", c"buffer data size",
    fn buffer_size(b: *const GuestBuffer) -> u64 {
        b.read_unaligned().size
    });
hle_force!(c"_ZN2nn5audio20AppendAudioOutBufferEPNS0_8AudioOutEPNS0_14AudioOutBufferE", c"append a buffer to play",
    fn append_buffer(guest: *const c_void, b: *const GuestBuffer) -> u32 {
        u32::from(append(&find(guest as usize), b as usize))
    });
hle_force!(c"_ZN2nn5audio25GetReleasedAudioOutBufferEPNS0_8AudioOutE", c"get a played buffer; null if none",
    fn released_buffer(guest: *const c_void) -> usize {
        take_released(&find(guest as usize))
    });

// No microphone. The SDK refers to this open itself; a failed open means no other input call follows.
hle_force!(c"_ZN2nn5audio11OpenAudioInEPNS0_7AudioInEPKcRKNS0_16AudioInParameterE", c"connect to the audin service: no microphone, the open fails",
    fn open_in(_guest: *mut c_void, _name: *const c_char, _param: *const c_void) -> NnResult {
        RES_FAIL
    });

