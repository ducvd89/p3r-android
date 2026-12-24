//! `movie::Decoder` of the SDK's movie library, as the game's movie player calls it (CRI Mana).
//!
//! The SDK's decoder drives NVIDIA's hardware decoder, which the phone does not have, so the host
//! takes the whole class over and decodes on AMediaCodec. The game's movies that reach it are H.264;
//! its other movies are MPEG-1, which the game decodes itself.
//!
//! The protocol (`movie_queue`): the game registers four events {input, output, format, error}, takes
//! input indices, sends packets, takes output indices, copies each picture out and releases it.
//!
//! Each decoder has a host thread of its own that alone touches the codec. The SDK queues a packet
//! and returns; so must this: a player may stop and destroy its decoder from one thread while another
//! is inside a send, and a send that lasts as long as a decode crashes it. Events that thread raises
//! are signalled by a guest thread of the host's, since `SignalEvent` is guest code.
//!
//! The game may use a `Buffer`, `MediaData` or event only through the SDK's own functions, so the host
//! needs no knowledge of their layouts.

use crate::color::{self, Matrix};
use crate::h264::{self, Colour, ParamSets};
use crate::movie_h264::H264;
use crate::movie_queue::{Deferred, Queue, Sent, Step, FLAG_EOS, INPUTS, INPUT_CAP, OUTPUTS};
use crate::sys::{mem_read, plat_clock_ns};
use std::cell::UnsafeCell;
use std::ffi::{c_char, c_int, c_void, CStr};
use std::mem::transmute;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicPtr, AtomicU32, AtomicU64, Ordering::Relaxed, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, TryLockError};
use std::thread::{self, JoinHandle};
use std::time::Instant;

unsafe extern "C" {
    // loader.c
    fn guest_sym(name: *const c_char) -> *mut c_void;
    // hle_svc.c: not 0 when pages of the range are not mapped by the guest.
    fn dm_guest_unmapped(addr: usize, len: usize) -> u64;
    // hle_thread.c: a guest thread of the host's own, and a lock a guest thread may wait for while
    // the scheduler counts it as blocked (and drops it if the thread is paused).
    fn dm_guest_thread_spawn(f: extern "C" fn(*mut c_void), arg: *mut c_void, prio: c_int, stack: usize) -> *mut c_void;
    fn dm_host_lock(m: *mut libc::pthread_mutex_t);
    // plat_android.c
    fn plat_cond_timedwait_rel(cv: *mut libc::pthread_cond_t, m: *mut libc::pthread_mutex_t, rel: *const libc::timespec) -> c_int;
    // native/tls.c: the calling thread's count of host work, during which it holds no guest core.
    fn dm_host_work_ptr() -> *mut AtomicI32;
    // vka_present.c: 1 when the swapchain is BGRA.
    fn vka_swap_rb() -> c_int;
}

// nn::Result values of the movie library.
const NO_IMPL: u32 = 0x1000;
const BAD_ARG: u32 = 0x100b;
const NO_INPUT: u32 = 0x1011;
const NO_OUTPUT: u32 = 0x100e;
const NO_IMPL_START: u32 = 0x2002;
const NO_IMPL_STOP: u32 = 0x2003;

const TYPE_AVC: u32 = 1;
/// Output formats: RGBA into the game's texture (with `MODE_TEXTURE`), or NV12 into its buffer.
const FMT_ABGR: u32 = 3;
const FMT_NV12: u32 = 4;
const MODE_TEXTURE: u32 = 2;

const EVENT_INPUT: usize = 0;
const EVENT_OUTPUT: usize = 1;
const EVENT_FORMAT: usize = 2;

/// The SDK signals "input available" from its codec thread, after `Start` has returned: a player
/// links the event into its wait list only then, and a signal before that crashes it.
const START_EVENT_NS: u64 = 2_000_000;
/// A movie counts as playing until this long after the last picture handed out.
const PLAYING_NS: u64 = 500_000_000;

fn now() -> u64 {
    // SAFETY: reads a clock.
    unsafe { plat_clock_ns(libc::CLOCK_MONOTONIC) }
}

/// Runs a wait in which the calling thread counts as blocked: a signal's handoff must not wait for
/// a thread that waits for a lock the signaller holds.
fn blocked<R>(wait: impl FnOnce() -> R) -> R {
    // SAFETY: the pointer is to the calling thread's own counter.
    let work = unsafe { &*dm_host_work_ptr() };
    work.fetch_add(1, SeqCst);
    let r = wait();
    work.fetch_sub(1, SeqCst);
    r
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    match m.try_lock() {
        Ok(g) => g,
        Err(TryLockError::Poisoned(p)) => p.into_inner(),
        Err(TryLockError::WouldBlock) => blocked(|| m.lock().unwrap_or_else(PoisonError::into_inner)),
    }
}

// ---- the SDK's own functions ----

struct Sdk {
    vtable: usize,
    signal: unsafe extern "C" fn(*mut c_void),
    set_data: unsafe extern "C" fn(*mut c_void, *mut u8, usize),
    set_range: unsafe extern "C" fn(*mut c_void, c_int, c_int),
    data: unsafe extern "C" fn(*const c_void) -> *mut u8,
    capacity: unsafe extern "C" fn(*const c_void) -> usize,
    size: unsafe extern "C" fn(*const c_void) -> usize,
    set_i32: unsafe extern "C" fn(*mut c_void, *const c_char, c_int),
    set_rect: unsafe extern "C" fn(*mut c_void, *const c_char, c_int, c_int, c_int, c_int),
    find_i32: unsafe extern "C" fn(*const c_void, *const c_char, *mut c_int) -> bool,
    find_buf: unsafe extern "C" fn(*const c_void, *const c_char, *mut *mut c_void) -> bool,
    /// Only the texture mode uses it.
    get_sync: Option<unsafe extern "C" fn(*const c_void) -> *mut c_void>,
}

static SDK: OnceLock<Sdk> = OnceLock::new();

fn symbol(name: &CStr) -> usize {
    // SAFETY: a NUL-terminated name.
    unsafe { guest_sym(name.as_ptr()) as usize }
}

fn required(name: &CStr) -> usize {
    match symbol(name) {
        0 => die!("movie: missing SDK symbol {}", name.to_string_lossy()),
        p => p,
    }
}

/// Resolved by the first constructor; every other entry point needs a decoder, so comes after it.
fn sdk() -> &'static Sdk {
    SDK.get_or_init(|| {
        // SAFETY: each address is the SDK function of that mangled name, whose signature the field has.
        unsafe {
            Sdk {
                vtable: required(c"_ZTVN5movie7DecoderE") + 0x10,
                signal: transmute::<usize, unsafe extern "C" fn(*mut c_void)>(required(c"_ZN2nn2os11SignalEventEPNS0_9EventTypeE")),
                set_data: transmute::<usize, unsafe extern "C" fn(*mut c_void, *mut u8, usize)>(required(
                    c"_ZN5movie6Buffer18SetDataAndCapacityEPvm",
                )),
                set_range: transmute::<usize, unsafe extern "C" fn(*mut c_void, c_int, c_int)>(required(c"_ZN5movie6Buffer8SetRangeEii")),
                data: transmute::<usize, unsafe extern "C" fn(*const c_void) -> *mut u8>(required(c"_ZNK5movie6Buffer4DataEv")),
                capacity: transmute::<usize, unsafe extern "C" fn(*const c_void) -> usize>(required(c"_ZNK5movie6Buffer8CapacityEv")),
                size: transmute::<usize, unsafe extern "C" fn(*const c_void) -> usize>(required(c"_ZNK5movie6Buffer4SizeEv")),
                set_i32: transmute::<usize, unsafe extern "C" fn(*mut c_void, *const c_char, c_int)>(required(
                    c"_ZN5movie9MediaData8SetInt32EPKci",
                )),
                set_rect: transmute::<usize, unsafe extern "C" fn(*mut c_void, *const c_char, c_int, c_int, c_int, c_int)>(required(
                    c"_ZN5movie9MediaData7SetRectEPKciiii",
                )),
                find_i32: transmute::<usize, unsafe extern "C" fn(*const c_void, *const c_char, *mut c_int) -> bool>(required(
                    c"_ZNK5movie9MediaData9FindInt32EPKcPi",
                )),
                find_buf: transmute::<usize, unsafe extern "C" fn(*const c_void, *const c_char, *mut *mut c_void) -> bool>(required(
                    c"_ZNK5movie9MediaData10FindBufferEPKcPPNS_6BufferE",
                )),
                get_sync: transmute::<usize, Option<unsafe extern "C" fn(*const c_void) -> *mut c_void>>(symbol(
                    c"_ZNK5movie6Buffer10GetNvnSyncEv",
                )),
            }
        }
    })
}

// ---- the decoder ----

struct State {
    q: Queue,
    /// Codec-specific data from `Configure`, for the decoder thread.
    csd: Vec<Vec<u8>>,
    colour: Option<Colour>,
    /// The matrix of the newest picture, for the conversion to RGBA.
    matrix: Matrix,
    colour_said: i32,
    swapped: Vec<u8>,
    packets: u64,
    pictures: u64,
}

#[derive(Default)]
struct Command {
    kick: bool,
    /// A stop or reset (`true`) or flush waiting to be done.
    reset: Option<bool>,
    quit: bool,
}

struct Decoder {
    format: u32,
    mode: u32,
    /// The game's event struct, and the events it held when it was registered.
    client_events: AtomicPtr<*mut c_void>,
    registered: [AtomicPtr<c_void>; 4],
    state: Mutex<State>,
    command: Mutex<Command>,
    wake: Condvar,
    done: Condvar,
    /// A reset or quit is waiting: the thread stops between two packets.
    interrupt: AtomicBool,
    /// The input buffers the game fills, `INPUT_CAP` bytes each.
    inputs: [*mut u8; INPUTS],
    thread: Mutex<Option<JoinHandle<()>>>,
    said: AtomicU32,
}

// SAFETY: the input pointers are to buffers the decoder owns; the queue says who may use each.
unsafe impl Send for Decoder {}
// SAFETY: as above; everything else is behind a lock or atomic.
unsafe impl Sync for Decoder {}

const SAID_PACKET: u32 = 1;
const SAID_FORMAT: u32 = 2;
const SAID_SYNC: u32 = 4;
const SAID_CAPACITY: u32 = 8;

impl Decoder {
    /// Whether this is the first time for `what`.
    fn first(&self, what: u32) -> bool {
        self.said.fetch_or(what, Relaxed) & what == 0
    }

    fn id(&self) -> u64 {
        ptr::from_ref(self) as u64
    }

    fn kick(&self) {
        lock(&self.command).kick = true;
        self.wake.notify_one();
    }

    /// Has the decoder thread reset the queue (and with `close` the codec) once the packet it is
    /// decoding is done.
    fn reset(&self, close: bool) {
        let mut c = lock(&self.command);
        self.interrupt.store(true, SeqCst);
        c.reset = Some(c.reset.unwrap_or(false) | close);
        self.wake.notify_one();
        blocked(|| {
            while c.reset.is_some() {
                c = self.done.wait(c).unwrap_or_else(PoisonError::into_inner);
            }
        });
    }

    fn event(&self, i: usize) {
        // The SDK keeps only the pointer to the game's struct and reads the entry each time. A
        // player may register the struct before it fills it, or overwrite it later.
        let client = self.client_events.load(SeqCst);
        let mut entry = [0u8; 8];
        let live = if !client.is_null() && mem_read(client as u64 + 8 * i as u64, &mut entry) {
            u64::from_le_bytes(entry) as *mut c_void
        } else {
            ptr::null_mut()
        };
        let target = if is_event(live) { live } else { self.registered[i].load(SeqCst) };
        if !target.is_null() {
            // SAFETY: an event the game registered; the caller is a guest thread.
            unsafe { (sdk().signal)(target) };
        } else if !live.is_null() {
            static RED: AtomicU32 = AtomicU32::new(0);
            if RED.fetch_add(1, Relaxed) < 8 {
                log!("[RED] movie: event {i} not delivered: the game's entry {live:p} is not an event");
            }
        }
    }
}

/// Aligned and readable.
fn is_event(p: *mut c_void) -> bool {
    let a = p as u64;
    a >= 0x1_0000_0000 && a & 7 == 0 && mem_read(a, &mut [0; 8])
}

// ---- events signalled later, on a guest thread ----

struct DeferThread {
    lock: UnsafeCell<libc::pthread_mutex_t>,
    cond: UnsafeCell<libc::pthread_cond_t>,
    /// Under `lock`.
    queue: UnsafeCell<Deferred>,
    spawned: AtomicBool,
}

// SAFETY: the pthread objects are made to be shared; the queue is used only under the lock.
unsafe impl Sync for DeferThread {}

static DEFER: DeferThread = DeferThread {
    lock: UnsafeCell::new(libc::PTHREAD_MUTEX_INITIALIZER),
    cond: UnsafeCell::new(libc::PTHREAD_COND_INITIALIZER),
    queue: UnsafeCell::new(Deferred::new()),
    spawned: AtomicBool::new(false),
};

/// Holds the deferred events' lock. Signals are made under it, so whoever takes it knows that none is
/// under way. Lock order: this, then a decoder's state.
struct DeferLock;

impl DeferLock {
    fn take() -> Self {
        // SAFETY: a static mutex.
        unsafe { dm_host_lock(DEFER.lock.get()) };
        Self
    }

    fn queue(&mut self) -> &mut Deferred {
        // SAFETY: this object holds the lock the queue is under.
        unsafe { &mut *DEFER.queue.get() }
    }
}

impl Drop for DeferLock {
    fn drop(&mut self) {
        // SAFETY: locked by `take` on this thread.
        unsafe { libc::pthread_mutex_unlock(DEFER.lock.get()) };
    }
}

fn defer(d: &Decoder, event: usize, due: u64) {
    let mut l = DeferLock::take();
    if !DEFER.spawned.swap(true, SeqCst) {
        // SAFETY: the body takes no argument and never returns.
        unsafe { dm_guest_thread_spawn(defer_body, ptr::null_mut(), 16, 64 << 10) };
    }
    if !l.queue().add(d.id(), event, due) {
        log!("[RED] movie: deferred event queue full, dropping one");
    }
    // SAFETY: a static condition variable.
    unsafe { libc::pthread_cond_signal(DEFER.cond.get()) };
}

fn defer_drop(d: &Decoder) {
    DeferLock::take().queue().drop_decoder(d.id());
}

extern "C" fn defer_body(_: *mut c_void) {
    let mut l = DeferLock::take();
    loop {
        let t = now();
        match l.queue().take(t) {
            Ok((id, event)) => {
                // SAFETY: a decoder's destructor drops its entries under this lock before freeing it.
                let d = unsafe { &*(id as *const Decoder) };
                // Not after Stop: the game takes its events apart right after it.
                let started = lock(&d.state).q.started;
                if started {
                    d.event(event);
                }
            }
            // SAFETY: the static pair, with the mutex held by `l`.
            Err(None) => unsafe {
                libc::pthread_cond_wait(DEFER.cond.get(), DEFER.lock.get());
            },
            Err(Some(due)) => {
                let wait = due.saturating_sub(t);
                let ts = libc::timespec { tv_sec: (wait / 1_000_000_000) as _, tv_nsec: (wait % 1_000_000_000) as _ };
                // SAFETY: as above.
                unsafe { plat_cond_timedwait_rel(DEFER.cond.get(), DEFER.lock.get(), &ts) };
            }
        }
    }
}

// ---- the decoder thread ----

#[derive(Default)]
struct Worker {
    codec: Option<H264>,
    packet: Vec<u8>,
    decoded: u64,
    total_ns: u64,
    longest_ns: u64,
}

impl Worker {
    fn run(d: &'static Decoder) {
        let mut w = Worker::default();
        loop {
            let mut c = lock(&d.command);
            while !(c.kick || c.quit || c.reset.is_some()) {
                c = d.wake.wait(c).unwrap_or_else(PoisonError::into_inner);
            }
            if c.quit {
                c.reset = None;
                d.done.notify_all();
                break;
            }
            if let Some(close) = c.reset {
                w.reset(d, close);
                c.reset = None;
                d.interrupt.store(false, SeqCst);
                d.done.notify_all();
                continue;
            }
            c.kick = false;
            drop(c);
            while !d.interrupt.load(SeqCst) && w.step(d) {}
        }
        log!(
            "[movie] decoder done: {} packets decoded, average {:.2} ms, longest {:.2} ms",
            w.decoded,
            w.total_ns as f64 / 1e6 / w.decoded.max(1) as f64,
            w.longest_ns as f64 / 1e6
        );
    }

    fn reset(&mut self, d: &Decoder, close: bool) {
        if close {
            self.codec = None;
        } else if let Some(c) = &mut self.codec {
            c.drop_pictures();
        }
        let mut s = lock(&d.state);
        if close {
            s.csd.clear();
        }
        s.q.reset(close, now());
    }

    /// The next picture, decoding `self.packet` first when there is one, put into `frame`.
    fn picture(&mut self, d: &Decoder, frame: &mut Arc<Vec<u8>>, size: (usize, usize), pts: i64, flush: bool) -> Option<i64> {
        let start = Instant::now();
        let codec = self.codec.get_or_insert_with(H264::new);
        if !self.packet.is_empty() {
            codec.decode(&self.packet, pts);
        }
        let picture = codec.take(flush);
        let pts = picture.map(|p| {
            if Arc::get_mut(frame).is_none() {
                *frame = Arc::default();
            }
            let out = Arc::make_mut(frame);
            let (w, h) = size;
            if d.format == FMT_ABGR {
                // SAFETY: reads a setting of the presenter.
                let swap = unsafe { vka_swap_rb() } != 0;
                color::fit_rgba(&p.nv12, p.width, p.height, out, w, h, codec.matrix(), swap);
            } else {
                color::fit_nv12(&p.nv12, p.width, p.height, out, w, h);
            }
            let colour = codec.colour();
            let mut s = lock(&d.state);
            (s.colour, s.matrix) = (colour, codec.matrix());
            s.pictures += 1;
            p.pts
        });
        let ns = start.elapsed().as_nanos() as u64;
        self.decoded += 1;
        self.total_ns += ns;
        self.longest_ns = self.longest_ns.max(ns);
        pts
    }

    /// One piece of work; false when there is none.
    fn step(&mut self, d: &Decoder) -> bool {
        let mut s = lock(&d.state);
        for blob in s.csd.drain(..).collect::<Vec<_>>() {
            self.codec.get_or_insert_with(H264::new).add_params(&blob);
        }
        let step = s.q.step(self.codec.is_some());
        let (Step::Drain { slot } | Step::Ahead { slot } | Step::Decode { slot, .. }) = step else {
            return false;
        };
        // Filled outside the lock.
        let mut frame = s.q.take_frame(slot);
        let size = (s.q.width, s.q.height);
        drop(s);
        self.packet.clear();
        match step {
            Step::Drain { .. } => {
                let pts = self.picture(d, &mut frame, size, 0, true);
                let mut s = lock(&d.state);
                s.q.put_frame(slot, frame, pts.is_some());
                s.q.drained(slot, pts);
                drop(s);
                defer(d, EVENT_OUTPUT, now());
                true
            }
            Step::Ahead { .. } => {
                let pts = self.picture(d, &mut frame, size, 0, false);
                let mut s = lock(&d.state);
                s.q.put_frame(slot, frame, pts.is_some());
                let got = s.q.ahead(slot, pts);
                drop(s);
                if got {
                    defer(d, EVENT_OUTPUT, now());
                }
                got
            }
            Step::Decode { packet, .. } => {
                let eos = packet.flags & FLAG_EOS != 0;
                // An end-of-stream packet may come with a meaningless length: no data then.
                let empty = eos && (packet.pts < 0 || packet.size >= INPUT_CAP);
                if !empty && packet.size > 0 {
                    self.packet.reserve(packet.size);
                    // SAFETY: `send` checked that the range is inside the input buffer; the game
                    // gave the buffer up until the index is free again. Copied, not borrowed.
                    unsafe {
                        ptr::copy_nonoverlapping(d.inputs[packet.input].add(packet.off), self.packet.as_mut_ptr(), packet.size);
                        self.packet.set_len(packet.size);
                    }
                }
                let pts = if !self.packet.is_empty() || eos {
                    self.picture(d, &mut frame, size, packet.pts, eos)
                } else {
                    None
                };
                let mut s = lock(&d.state);
                s.q.put_frame(slot, frame, pts.is_some());
                let (input, output) = s.q.decoded(slot, packet, pts);
                drop(s);
                if input {
                    defer(d, EVENT_INPUT, now());
                }
                if output {
                    defer(d, EVENT_OUTPUT, now());
                }
                true
            }
            Step::Idle => false,
        }
    }
}

// ---- the game's calls ----

/// When a decoder last handed out a picture; 0 once stopped.
static PICTURE_NS: AtomicU64 = AtomicU64::new(0);

/// A movie is playing: the frame step then holds 30 fps, the rate a player that takes one picture per
/// game frame was made for.
#[unsafe(no_mangle)]
pub extern "C" fn dm_movie_playing() -> c_int {
    let t = PICTURE_NS.load(Relaxed);
    c_int::from(t != 0 && now().saturating_sub(t) < PLAYING_NS)
}

/// The `movie::Decoder` object is {vtable, implementation}; the implementation is ours, null when the
/// host does not decode what was asked for. Every call then fails as the SDK's would.
///
/// # Safety
/// `this` is null or a decoder the constructor below made.
unsafe fn decoder<'a>(this: *const *mut c_void) -> Option<&'a Decoder> {
    if this.is_null() {
        return None;
    }
    this.add(1).read().cast::<Decoder>().as_ref()
}

hle_force_big!(c"_ZN5movie7DecoderC1ENS_11DecoderTypeENS_19DecoderOutputFormatENS_11DecoderModeEi", c"movie decoder: AMediaCodec on the host",
fn create(this: *mut *mut c_void, kind: u32, format: u32, mode: u32, priority: i32) {
    this.write(sdk().vtable as *mut c_void);
    this.add(1).write(ptr::null_mut());
    if kind != TYPE_AVC || !(format == FMT_NV12 || (format == FMT_ABGR && mode == MODE_TEXTURE)) {
        log!("[RED] movie: decoder type {kind} output {format} mode {mode} is not supported, every method returns failure");
        return;
    }
    let inputs = std::array::from_fn(|_| Box::into_raw(vec![0u8; INPUT_CAP].into_boxed_slice()).cast::<u8>());
    let d: &'static Decoder = Box::leak(Box::new(Decoder {
        format,
        mode,
        client_events: AtomicPtr::default(),
        registered: Default::default(),
        state: Mutex::new(State {
            q: Queue::new(),
            csd: Vec::new(),
            colour: None,
            matrix: Matrix { bt709: true, full: false },
            colour_said: 0,
            swapped: Vec::new(),
            packets: 0,
            pictures: 0,
        }),
        command: Mutex::default(),
        wake: Condvar::new(),
        done: Condvar::new(),
        interrupt: AtomicBool::new(false),
        inputs,
        thread: Mutex::new(None),
        said: AtomicU32::new(0),
    }));
    let worker = thread::Builder::new().name("dm movie decoder".into()).stack_size(1 << 20).spawn(move || Worker::run(d));
    match worker {
        Ok(h) => *lock(&d.thread) = Some(h),
        Err(e) => die!("movie: failed to create the decoder thread: {e}"),
    }
    this.add(1).write(ptr::from_ref(d).cast_mut().cast());
    log!("[movie] decoder {this:p}: H.264, output {format} mode {mode} priority {priority}");
});

/// # Safety
/// `this` is null or a decoder `create` made, not used by another thread during and after this.
unsafe fn destroy(this: *mut *mut c_void) {
    let Some(d) = decoder(this) else { return };
    // Calls made while the thread is being joined fail instead of reaching a decoder about to be freed.
    this.add(1).write(ptr::null_mut());
    // The thread first: while it runs it queues events for this decoder.
    lock(&d.command).quit = true;
    d.interrupt.store(true, SeqCst);
    d.wake.notify_one();
    if let Some(h) = lock(&d.thread).take() {
        let _ = blocked(|| h.join());
    }
    defer_drop(d);
    PICTURE_NS.store(0, Relaxed);
    {
        let s = lock(&d.state);
        log!("[movie] decoder {this:p} destroyed: {} packets in, {} pictures out", s.packets, s.pictures);
    }
    let d = Box::from_raw(ptr::from_ref(d).cast_mut());
    for p in d.inputs {
        drop(Box::from_raw(ptr::slice_from_raw_parts_mut(p, INPUT_CAP)));
    }
}

hle_force!(c"_ZN5movie7DecoderD1Ev", c"movie decoder destructor: frees the host object",
fn destruct(this: *mut *mut c_void) {
    destroy(this);
});

hle_force!(c"_ZN5movie7DecoderD0Ev", c"movie decoder deleting destructor: frees the host object, then the object",
fn delete(this: *mut *mut c_void) {
    destroy(this);
    static DELETE: OnceLock<usize> = OnceLock::new();
    match *DELETE.get_or_init(|| symbol(c"_ZdlPv")) {
        0 => log!("[RED] movie: no operator delete in the game; the decoder object is not freed"),
        // SAFETY: the game's operator delete, on the guest thread that called.
        f => transmute::<usize, unsafe extern "C" fn(*mut c_void)>(f)(this.cast()),
    }
});

/// The bytes of a `MediaData` buffer entry.
unsafe fn buffer_entry(md: *const c_void, name: &CStr) -> Option<Vec<u8>> {
    let sdk = sdk();
    let mut b = ptr::null_mut();
    if !(sdk.find_buf)(md, name.as_ptr(), &mut b) || b.is_null() {
        return None;
    }
    let (p, n) = ((sdk.data)(b), (sdk.size)(b));
    if p.is_null() || n == 0 || n > INPUT_CAP {
        return None;
    }
    let mut v = Vec::with_capacity(n);
    ptr::copy_nonoverlapping(p, v.as_mut_ptr(), n);
    v.set_len(n);
    Some(v)
}

hle_force!(c"_ZN5movie7Decoder9ConfigureEPNS_9MediaDataE", c"movie decoder configure",
fn configure(this: *const *mut c_void, md: *const c_void) -> u32 {
    let Some(d) = decoder(this) else { return NO_IMPL };
    let (mut csd, mut params) = (Vec::new(), ParamSets::default());
    let (mut w, mut h) = (0, 0);
    if !md.is_null() {
        // The SPS and PPS, Annex B, as Android's MediaCodec takes them.
        for name in [c"csd-0", c"csd-1"] {
            if let Some(blob) = buffer_entry(md, name) {
                params.keep_all(&blob);
                csd.push(blob);
            }
        }
        (sdk().find_i32)(md, c"width".as_ptr(), &mut w);
        (sdk().find_i32)(md, c"height".as_ptr(), &mut h);
    }
    let mut s = lock(&d.state);
    // A new stream declares its own colour space; known already when the SPS came with it.
    s.colour = h264::sps_info(&params.sps).colour;
    s.csd.append(&mut csd);
    s.q.configure(w, h);
    0
});

hle_force!(c"_ZN5movie7Decoder20RegisterClientEventsEPNS_13DecoderEventsE", c"movie decoder: register client events",
fn register_events(this: *const *mut c_void, events: *mut *mut c_void) -> u32 {
    let Some(d) = decoder(this) else { return NO_IMPL };
    for (i, slot) in d.registered.iter().enumerate() {
        let e = if events.is_null() { ptr::null_mut() } else { events.add(i).read_volatile() };
        slot.store(if is_event(e) { e } else { ptr::null_mut() }, SeqCst);
    }
    d.client_events.store(events, SeqCst);
    0
});

hle_force!(c"_ZN5movie7Decoder5StartEv", c"movie decoder start",
fn start(this: *const *mut c_void) -> u32 {
    let Some(d) = decoder(this) else { return NO_IMPL_START };
    lock(&d.state).q.started = true;
    defer(d, EVENT_INPUT, now() + START_EVENT_NS);
    0
});

hle_force!(c"_ZN5movie7Decoder4StopEv", c"movie decoder stop",
fn stop(this: *const *mut c_void) -> u32 {
    let Some(d) = decoder(this) else { return NO_IMPL_STOP };
    {
        // Under the deferred events' lock: no signal is made afterwards.
        let _no_signals = DeferLock::take();
        lock(&d.state).q.started = false;
    }
    defer_drop(d);
    PICTURE_NS.store(0, Relaxed); // the movie ended: the 30 fps cap need not wait
    d.reset(true);
    0
});

hle_force!(c"_ZN5movie7Decoder5ResetEv", c"movie decoder reset",
fn reset(this: *const *mut c_void) -> u32 {
    let Some(d) = decoder(this) else { return NO_IMPL };
    d.reset(true);
    lock(&d.state).q.forget_format();
    0
});

// Nothing is announced after a flush until the next Start: a player that ends a movie with Flush,
// Stop, destroy would get an event for a decoder that is gone by the time it handles it.
hle_force!(c"_ZN5movie7Decoder5FlushEv", c"movie decoder flush: all inputs and outputs returned",
fn flush(this: *const *mut c_void) -> u32 {
    let Some(d) = decoder(this) else { return NO_IMPL };
    defer_drop(d);
    d.reset(false);
    0
});

hle_force!(c"_ZN5movie7Decoder23AcquireInputBufferIndexEPiS1_", c"movie decoder: acquire a free input index",
fn acquire_input(this: *const *mut c_void, index: *mut i32, left: *mut i32) -> u32 {
    let Some(d) = decoder(this) else { return NO_IMPL };
    if index.is_null() || left.is_null() {
        return BAD_ARG;
    }
    let got = lock(&d.state).q.acquire_input(now());
    let (i, n, result) = match got {
        Ok((i, n)) => (i as i32, n as i32, 0),
        Err(_) => (-1, 0, NO_INPUT),
    };
    index.write(i);
    left.write(n);
    // Outside the state's lock: the deferred events' lock comes first.
    if let Err(Some(wake)) = got {
        defer(d, EVENT_INPUT, wake);
    }
    result
});

hle_force!(c"_ZN5movie7Decoder14GetInputBufferEiPNS_6BufferE", c"movie decoder: hand out an input buffer",
fn get_input(this: *const *mut c_void, index: i32, buffer: *mut c_void) -> u32 {
    let Some(d) = decoder(this) else { return NO_IMPL };
    let Some(&p) = usize::try_from(index).ok().and_then(|i| d.inputs.get(i)) else { return BAD_ARG };
    if buffer.is_null() {
        return BAD_ARG;
    }
    (sdk().set_data)(buffer, p, INPUT_CAP);
    (sdk().set_range)(buffer, 0, INPUT_CAP as c_int);
    0
});

hle_force!(c"_ZN5movie7Decoder24SendInputBufferForDecodeEiiilj", c"movie decoder: send a packet for decoding",
fn send_input(this: *const *mut c_void, index: i32, off: i32, size: i32, pts: i64, flags: u32) -> u32 {
    let Some(d) = decoder(this) else { return NO_IMPL };
    let (Ok(index), Ok(off), Ok(size)) = (usize::try_from(index), usize::try_from(off), usize::try_from(size)) else { return BAD_ARG };
    if index >= INPUTS || off + size > INPUT_CAP {
        return BAD_ARG;
    }
    let sent = {
        let mut s = lock(&d.state);
        let sent = s.q.send(index, off, size, pts, flags);
        s.packets += u64::from(matches!(sent, Sent::Queued { .. }));
        sent
    };
    match sent {
        Sent::Queued { first, .. } => {
            if first {
                d.event(EVENT_FORMAT);
            }
            d.kick();
            0
        }
        Sent::AfterEnd => 0,
        Sent::Refused(why) => {
            if let Some(why) = why {
                if d.first(SAID_PACKET) {
                    log!("[RED] movie: {why} (input index {index})");
                }
            }
            BAD_ARG
        }
    }
});

hle_force!(c"_ZN5movie7Decoder24AcquireOutputBufferIndexEPiPlPjS1_", c"movie decoder: acquire a ready output index",
fn acquire_output(this: *const *mut c_void, index: *mut i32, pts: *mut i64, flags: *mut u32, left: *mut i32) -> u32 {
    let Some(d) = decoder(this) else { return NO_IMPL };
    if index.is_null() || pts.is_null() || flags.is_null() || left.is_null() {
        return BAD_ARG;
    }
    index.write(-1);
    left.write(0);
    let Some((i, t, f, n)) = lock(&d.state).q.acquire_output() else { return NO_OUTPUT };
    index.write(i as i32);
    pts.write(t);
    flags.write(f);
    left.write(n as i32);
    PICTURE_NS.store(now(), Relaxed);
    0
});

/// The `nv12-colorspace` key: the YUV matrix of an NV12 output as the SDK states it. 1 BT.601 limited
/// range, 2 BT.601 full, 3 BT.709 limited, 4 BT.709 full, 5 BT.2020. A player indexes its matrices by
/// it and draws black without it. A stream that declares none is BT.601 limited, whatever its size.
fn colorspace(colour: Option<Colour>) -> i32 {
    match colour {
        None => 1,
        Some(Colour { space: 2, .. }) => 5,
        Some(c) => 1 + 2 * i32::from(c.space) + i32::from(c.full),
    }
}

/// Fills a `MediaData` with the output's format.
unsafe fn describe(d: &Decoder, md: *mut c_void) {
    let sdk = sdk();
    let (w, h, cs) = {
        let mut s = lock(&d.state);
        let (w, h) = s.q.size();
        let cs = colorspace(s.colour);
        if cs != s.colour_said {
            s.colour_said = cs;
            log!("[movie] nv12-colorspace {cs} ({})", if s.colour.is_some() { "as the stream declares" } else { "the stream declares none" });
        }
        (w as c_int, h as c_int, cs)
    };
    let set = |k: &CStr, v: c_int| (sdk.set_i32)(md, k.as_ptr(), v);
    set(c"width", w);
    set(c"height", h);
    (sdk.set_rect)(md, c"crop".as_ptr(), 0, 0, w - 1, h - 1);
    set(c"stride", w);
    set(c"slice-height", h);
    set(c"nv12-y-stride", w);
    set(c"nv12-y-offset", 0);
    set(c"nv12-uv-offset", w * h);
    // A player reads the chroma stride and size without checking that they are there.
    set(c"nv12-uv-stride", w);
    set(c"nv12-width", w);
    set(c"nv12-height", h);
    set(c"nv12-colorspace", cs);
}

hle_force!(c"_ZN5movie7Decoder15GetOutputFormatEPNS_9MediaDataE", c"movie decoder: output format",
fn output_format(this: *const *mut c_void, md: *mut c_void) -> u32 {
    let Some(d) = decoder(this) else { return NO_IMPL };
    if md.is_null() {
        return BAD_ARG;
    }
    describe(d, md);
    0
});

hle_force!(c"_ZN5movie7Decoder21GetOutputBufferFormatEiPNS_9MediaDataE", c"movie decoder: output frame format",
fn output_buffer_format(this: *const *mut c_void, _index: i32, md: *mut c_void) -> u32 {
    let Some(d) = decoder(this) else { return NO_IMPL };
    if md.is_null() {
        return BAD_ARG;
    }
    describe(d, md);
    0
});

hle_force!(c"_ZN5movie7Decoder19GetOutputBufferSizeEPiS1_", c"movie decoder: output buffer size (one NV12 frame)",
fn output_size(this: *const *mut c_void, size: *mut i32, mode: *mut i32) -> u32 {
    let Some(d) = decoder(this) else { return NO_IMPL };
    if size.is_null() || mode.is_null() {
        return BAD_ARG;
    }
    let (w, h) = lock(&d.state).q.size();
    size.write((w * h * 3 / 2) as i32);
    mode.write(d.mode as i32); // the SDK fills the second output with the decoder mode
    0
});

/// The texture mode. The buffer's data is the game's `NVNtexture` object itself (its capacity says 8);
/// the SDK draws the picture into the texture on the GPU and signals the buffer's sync object. The
/// host writes the texels on the CPU, after which the sync counts as signalled.
unsafe fn output_texture(d: &Decoder, i: usize, buffer: *mut c_void) -> u32 {
    let sdk = sdk();
    let (tex, cap) = ((sdk.data)(buffer), (sdk.capacity)(buffer));
    let (mut tw, mut th) = (0, 0);
    let format = if tex.is_null() || cap < 8 {
        -1
    } else {
        crate::gfx::nvn::texels::nvn_host_write_texture(tex.cast(), ptr::null(), 0, 0, 0, &mut tw, &mut th)
    };
    if format < 0 {
        log!("[RED] movie: the buffer's data {tex:p} ({cap} bytes) is not a texture object");
        return BAD_ARG;
    }
    let bgr = (0x99..=0x9c).contains(&format); // BGRX8, BGRA8 and their sRGB forms
    if !matches!(format, 0x25 | 0x38 | 0x6d | 0x37) && !bgr && d.first(SAID_FORMAT) {
        log!("[RED] movie: texture format {format:#x} is not an 8-bit RGBA or BGRA one, writing RGBA");
    }
    let (frame, width, height, mut swapped) = {
        let mut s = lock(&d.state);
        let slot = &s.q.slots[i];
        let frame = slot.pic.then(|| Arc::clone(&slot.frame));
        (frame, s.q.width, s.q.height, std::mem::take(&mut s.swapped))
    };
    // Without a picture (the end-of-stream output) the texture keeps the last one, as with the SDK,
    // which then has nothing to draw; black here would flash at each loop of a movie.
    if let Some(frame) = &frame {
        let w = width.min(tw.max(0) as usize);
        let h = height.min(th.max(0) as usize);
        if w > 0 && h > 0 && frame.len() >= width * height * 4 {
            let src = if bgr {
                // Into a copy: the slot stays RGBA for another read.
                color::swapped(&frame[..width * h * 4], &mut swapped);
                swapped.as_ptr()
            } else {
                frame.as_ptr()
            };
            crate::gfx::nvn::texels::nvn_host_write_texture(tex.cast(), src.cast(), w as c_int, h as c_int, width * 4, ptr::null_mut(), ptr::null_mut());
        }
    }
    let sync = sdk.get_sync.map_or(ptr::null_mut(), |f| f(buffer));
    if !sync.is_null() && crate::gfx::nvn::texels::nvn_host_signal_sync(sync) != 0 && d.first(SAID_SYNC) {
        log!("[RED] movie: the buffer's sync object {sync:p} is not an NVNsync");
    }
    // The SDK returns the output to the decoder here, so a player need not release the index.
    let kick = {
        let mut s = lock(&d.state);
        s.swapped = swapped;
        s.q.rendered(i) > 0 && (s.q.pending() > 0 || s.q.draining())
    };
    if kick {
        d.kick();
    }
    0
}

unsafe fn output(d: &Decoder, i: i32, buffer: *mut c_void) -> u32 {
    let Some(i) = usize::try_from(i).ok().filter(|&i| i < OUTPUTS && !buffer.is_null()) else { return BAD_ARG };
    if d.mode == MODE_TEXTURE {
        return output_texture(d, i, buffer);
    }
    let sdk = sdk();
    // The decoder writes from the start of the buffer: a range the player advanced is reset first,
    // or the frame would end past the buffer, over the game's heap.
    (sdk.set_range)(buffer, 0, 0);
    let (w, h, frame) = {
        let s = lock(&d.state);
        let (w, h) = s.q.size();
        let slot = &s.q.slots[i];
        (w, h, slot.pic.then(|| Arc::clone(&slot.frame)))
    };
    let need = w * h * 3 / 2;
    let p = (sdk.data)(buffer);
    let mut cap = (sdk.capacity)(buffer);
    // The SDK's CPU mode does not check the capacity, and a player may rely on that: a buffer whose
    // memory the game has mapped for a whole frame takes it whatever it states.
    if !p.is_null() && cap < need && dm_guest_unmapped(p as usize, need) == 0 {
        if d.first(SAID_CAPACITY) {
            log!("[movie] the output buffer says {cap} bytes, a frame is {need}: written whole, as the SDK does");
        }
        cap = need;
    }
    if p.is_null() || cap < need {
        log!("[RED] movie: output buffer is {cap} bytes, a frame needs {need}");
        return BAD_ARG;
    }
    match frame {
        Some(f) if f.len() >= need => ptr::copy_nonoverlapping(f.as_ptr(), p, need),
        _ => {
            // SAFETY: `p` holds `need` bytes, checked above; the game handed them over to be written.
            color::black_nv12(std::slice::from_raw_parts_mut(p, need), w * h);
        }
    }
    (sdk.set_range)(buffer, 0, need as c_int);
    0
}

hle_force!(c"_ZN5movie7Decoder15GetOutputBufferEiPNS_6BufferE", c"movie decoder: get a frame",
fn get_output(this: *const *mut c_void, index: i32, buffer: *mut c_void) -> u32 {
    let Some(d) = decoder(this) else { return NO_IMPL };
    output(d, index, buffer)
});

hle_force!(c"_ZN5movie7Decoder15GetOutputBufferEiPNS_6BufferEPNS_9MediaDataE", c"movie decoder: get a frame with its format",
fn get_output_with_format(this: *const *mut c_void, index: i32, buffer: *mut c_void, md: *mut c_void) -> u32 {
    let Some(d) = decoder(this) else { return NO_IMPL };
    if !md.is_null() {
        describe(d, md);
    }
    output(d, index, buffer)
});

hle_force!(c"_ZN5movie7Decoder24ReleaseOutputBufferIndexEi", c"movie decoder: release an output index",
fn release_output(this: *const *mut c_void, index: i32) -> u32 {
    let Some(d) = decoder(this) else { return NO_IMPL };
    let Some(i) = usize::try_from(index).ok().filter(|&i| i < OUTPUTS) else { return BAD_ARG };
    let kick = {
        let mut s = lock(&d.state);
        s.q.release(i) && (s.q.pending() > 0 || s.q.draining())
    };
    if kick {
        d.kick();
    }
    0
});

hle_force!(c"_ZN5movie7Decoder12GetLastErrorEv", c"movie decoder: last error (none)",
fn last_error(_this: *const *mut c_void) -> u32 {
    0
});
