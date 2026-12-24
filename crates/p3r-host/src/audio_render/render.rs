//! Running the SDK's renderer on the CPU.
//!
//! The open is turned into "CPU rendering, manual execution". A guest thread of the host's then renders
//! a frame every 5 ms, held back by its output; each render signals the game's renderer event, as the
//! DSP does.

use super::commands::{self, FRAME_MAX, List};
use super::parameter::Parameter;
use crate::audio_mix::Upsampler3to2;
use crate::audio_out::queue::GuestBuffer;
use crate::audio_out::{HostOutput, HostWork};
use crate::audio_pace;
use crate::hle::{NnResult, RES_FAIL, RES_OK};
use crate::hle_force;
use crate::sys::plat_clock_ns;
use std::cell::UnsafeCell;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering::SeqCst};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

unsafe extern "C" {
    // loader.c
    fn guest_sym(name: *const c_char) -> *mut c_void;
    // hle.c
    fn objmap_put(guest: *const c_void, host: *mut c_void);
    fn objmap_del(guest: *const c_void) -> *mut c_void;
    // hle_thread.c
    fn hle_bind_system_event(event: *mut c_void, autoclear: c_int);
    fn hle_dup_readable_handle(handle: u32) -> u32;
    // hle_guestthread.c
    fn dm_guest_thread_spawn(f: extern "C" fn(*mut c_void), arg: *mut c_void, priority: c_int, stack: usize) -> *mut c_void;
    fn dm_guest_thread_join(thread: *mut c_void);
}

const RENDERERS: usize = 4;
/// Catch-up frames queued at most.
const CATCHUP: usize = 4;
/// Blocks in flight on the output. A stream that releases a 20 ms burst needs more than one burst
/// queued for the clock-paced renders to run ahead of it.
const BLOCKS: usize = 8;
const FRAME_NS: u64 = 5_000_000;
/// The clock is 0.5 % fast so that the sound card stays the master.
const PERIOD_NS: u64 = FRAME_NS - FRAME_NS / 200;
const PAGE: usize = 0x1000;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn now_ns() -> u64 {
    // SAFETY: no pointers.
    unsafe { plat_clock_ns(libc::CLOCK_MONOTONIC) }
}

// ---- the SDK's functions ----

fn find(name: &CStr) -> *mut c_void {
    // SAFETY: a NUL-terminated name.
    unsafe { guest_sym(name.as_ptr()) }
}

fn need(name: &CStr) -> *mut c_void {
    let p = find(name);
    if p.is_null() {
        die!("audren: missing SDK symbol {}", name.to_string_lossy());
    }
    p
}

/// The SDK function `$name` as `$type`, looked up once.
macro_rules! sdk {
    ($name:literal as $type:ty) => {{
        static F: OnceLock<usize> = OnceLock::new();
        let p = *F.get_or_init(|| need($name) as usize);
        // SAFETY: the symbol's C++ signature, which the type states.
        #[allow(unused_unsafe)] // some uses are already inside an unsafe block
        unsafe {
            std::mem::transmute::<usize, $type>(p)
        }
    }};
}

type OpenWithEvent = unsafe extern "C" fn(*mut [usize; 2], *mut c_void, *const Parameter, *mut c_void, usize) -> NnResult;
type OpenNoEvent = unsafe extern "C" fn(*mut [usize; 2], *const Parameter, *mut c_void, usize) -> NnResult;
type WorkSize = unsafe extern "C" fn(*const Parameter) -> usize;
type Handle = unsafe extern "C" fn(usize, usize);
type OnEvent = unsafe extern "C" fn(*mut c_void);

fn work_size_sdk() -> WorkSize {
    sdk!(c"_ZN2nn5audio30GetAudioRendererWorkBufferSizeERKNS0_22AudioRendererParameterE" as WorkSize)
}

// ---- one renderer ----

/// What a render fills, held under the render lock or this mutex. The blocks are on the heap: a game
/// thread that opens a renderer can have a small stack.
struct Frames {
    frame: Vec<[i16; 2]>,
    n: usize,
    /// Catch-up frames waiting for the render thread.
    queued: [(Vec<[i16; 2]>, usize); CATCHUP],
    up: Upsampler3to2,
    mix: Box<[[i32; 2]; FRAME_MAX + 1]>,
    sink_logged: bool,
}

impl Frames {
    fn new() -> Box<Frames> {
        let block = || vec![[0i16; 2]; FRAME_MAX];
        let Ok(mix) = vec![[0i32; 2]; FRAME_MAX + 1].into_boxed_slice().try_into() else {
            die!("audren: mix buffer");
        };
        Box::new(Frames { frame: block(), n: 0, queued: std::array::from_fn(|_| (block(), 0)), up: Upsampler3to2::new(), mix, sink_logged: false })
    }
}

#[derive(Default)]
struct Renderer {
    /// AudioRendererHandle: the renderer object (0: a free slot) and the client's state.
    object: AtomicUsize,
    state: AtomicUsize,
    /// Its AudioRenderSystem, known from its first render or update.
    system: AtomicUsize,
    open: AtomicBool,
    thread: AtomicPtr<c_void>,
    /// The render thread's ID while it runs.
    tid: AtomicI32,
    /// -1 when the parameter's layout is not known.
    effects: AtomicI32,
    frames: AtomicU64,
    nonsilent: AtomicU64,
    updates: AtomicU64,
    renders: AtomicU64,
    catchups: AtomicU64,
    /// The render count at the last update, once there was one.
    last_render: AtomicU64,
    updated: AtomicBool,
    head: AtomicU32,
    tail: AtomicU32,
    /// The render thread signals each render and each catch-up frame it takes.
    progress: Mutex<()>,
    moved: Condvar,
    buffers: Mutex<Option<Box<Frames>>>,
}

impl Renderer {
    fn index(&self) -> usize {
        renderers().iter().position(|r| std::ptr::eq(r, self)).unwrap_or(0)
    }

    /// Whether updates are held for a rendered frame: only a renderer with effects needs one between.
    fn holds(&self) -> bool {
        self.effects.load(SeqCst) != 0
    }

    fn signal_progress(&self) {
        let _g = lock(&self.progress);
        self.moved.notify_all();
    }

    fn queued(&self) -> u32 {
        self.tail.load(SeqCst).wrapping_sub(self.head.load(SeqCst))
    }

    /// Waits at most `ms` while `waiting`; a wait for the render thread is not a thread running on its
    /// core.
    fn wait_progress(&self, ms: u64, waiting: impl Fn() -> bool) {
        let _w = HostWork::new();
        let g = lock(&self.progress);
        let _ = self.moved.wait_timeout_while(g, Duration::from_millis(ms), |()| self.open.load(SeqCst) && waiting());
    }
}

fn renderers() -> &'static [Renderer; RENDERERS] {
    static R: OnceLock<[Renderer; RENDERERS]> = OnceLock::new();
    R.get_or_init(Default::default)
}

/// Guards the slots' object and system fields; `NAMED` is told when a system becomes known.
static SLOTS: Mutex<()> = Mutex::new(());
static NAMED: Condvar = Condvar::new();

// The SDK calls back into the host on the calling thread with nothing to carry state in: the thread is
// known by its ID. (No thread_local!: on Android its first use allocates.)

fn thread_id() -> c_int {
    // SAFETY: no pointers.
    unsafe { libc::gettid() }
}

/// The renderer whose render thread is calling.
fn mine() -> Option<&'static Renderer> {
    let id = thread_id();
    renderers().iter().find(|r| r.tid.load(SeqCst) == id)
}

/// The threads inside the host's call of the SDK's open (0: unused).
static OPENING: [AtomicI32; 8] = [const { AtomicI32::new(0) }; 8];

fn opening() -> bool {
    let id = thread_id();
    OPENING.iter().any(|t| t.load(SeqCst) == id)
}

fn set_opening(on: bool) {
    let id = thread_id();
    let (from, to) = if on { (0, id) } else { (id, 0) };
    if !OPENING.iter().any(|t| t.compare_exchange(from, to, SeqCst, SeqCst).is_ok()) {
        die!("audren: too many renderers opening at once");
    }
}

/// The renderer of an AudioRenderSystem, for the SDK's calls that name only that; and how many open
/// renderers have no system known. A system not seen yet belongs to the one such renderer, if one.
fn of_system_locked(system: usize) -> (Option<&'static Renderer>, usize) {
    let all = renderers();
    if let Some(r) = all.iter().find(|r| r.system.load(SeqCst) == system) {
        return (Some(r), 0);
    }
    let mut unknown = all.iter().filter(|r| r.object.load(SeqCst) != 0 && r.system.load(SeqCst) == 0);
    match (unknown.next(), unknown.count()) {
        (Some(r), 0) => {
            r.system.store(system, SeqCst);
            (Some(r), 1)
        }
        (first, rest) => (None, usize::from(first.is_some()) + rest),
    }
}

/// An update's renderer. While several open renderers have no system known, one of them held, it waits
/// at most 15 ms for their render threads' first renders: a held renderer that took updates unheld
/// before its first render would lose an effect's initialisation.
fn of_system_waiting(system: usize) -> Option<&'static Renderer> {
    let mut g = lock(&SLOTS);
    let (mut found, mut unknown) = of_system_locked(system);
    let held = renderers().iter().any(|r| r.object.load(SeqCst) != 0 && r.system.load(SeqCst) == 0 && r.holds());
    if found.is_none() && unknown > 1 && held {
        let _w = HostWork::new();
        let until = Instant::now() + Duration::from_millis(15);
        while found.is_none() && unknown > 1 {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            g = NAMED.wait_timeout(g, left).unwrap_or_else(PoisonError::into_inner).0;
            (found, unknown) = of_system_locked(system);
        }
        static TOLD: AtomicBool = AtomicBool::new(false);
        if found.is_none() && !TOLD.swap(true, SeqCst) {
            log!("audren: an update of a renderer whose system is not known after 15 ms ({unknown} renderers without one): not held");
        }
    }
    found
}

// ---- the render lock ----

/// One recursive lock over all renderers' renders: the render thread holds it from its choice of a
/// frame through the render, an update from its catch-up render through queuing it, so two frames never
/// swap places. It is a pthread lock because a waiter must count as blocked (`HostWork`): the holder
/// signals the game's renderer event, which wakes a higher-priority thread on the same core that may
/// itself want this lock.
struct RenderLock;

struct Mutex_(UnsafeCell<libc::pthread_mutex_t>);
// SAFETY: a pthread mutex is made to be shared.
unsafe impl Sync for Mutex_ {}
// SAFETY: as above.
unsafe impl Send for Mutex_ {}

fn render_mutex() -> *mut libc::pthread_mutex_t {
    static M: OnceLock<Box<Mutex_>> = OnceLock::new();
    M.get_or_init(|| {
        // SAFETY: initialized here, once, in the place it stays in.
        unsafe {
            let m = Box::new(Mutex_(UnsafeCell::new(std::mem::zeroed())));
            let mut a: libc::pthread_mutexattr_t = std::mem::zeroed();
            libc::pthread_mutexattr_init(&mut a);
            libc::pthread_mutexattr_settype(&mut a, libc::PTHREAD_MUTEX_RECURSIVE);
            libc::pthread_mutex_init(m.0.get(), &a);
            libc::pthread_mutexattr_destroy(&mut a);
            m
        }
    })
    .0
    .get()
}

impl RenderLock {
    fn take() -> Self {
        let m = render_mutex();
        // SAFETY: an initialized recursive mutex.
        unsafe {
            if libc::pthread_mutex_trylock(m) == libc::EBUSY {
                let _w = HostWork::new();
                libc::pthread_mutex_lock(m);
            }
        }
        RenderLock
    }
}

impl Drop for RenderLock {
    fn drop(&mut self) {
        // SAFETY: held by this thread.
        unsafe { libc::pthread_mutex_unlock(render_mutex()) };
    }
}

// ---- rendering ----

/// Where a render's sound goes.
#[derive(Clone, Copy)]
enum Into {
    Frame,
    Queue(usize),
    Nowhere,
}

/// The device sink's sound out of a generated command list. Called under the render lock.
///
/// # Safety
/// `list` is the list just generated and processed, with its mix buffers.
unsafe fn capture(r: &Renderer, list: &[u8], frames: &mut Frames, into: Into, expected_sink: u8) {
    static SINK_ID: AtomicU32 = AtomicU32::new(u32::MAX);
    let Frames { frame, n, queued, up, mix, sink_logged } = frames;
    let (out, count) = match into {
        Into::Frame => (frame, n),
        Into::Queue(i) => (&mut queued[i].0, &mut queued[i].1),
        Into::Nowhere => return,
    };
    *count = 0;
    let Some(list) = List::parse(list) else {
        static SKIPPED: AtomicBool = AtomicBool::new(false);
        if !SKIPPED.swap(true, SeqCst) {
            log!("[RED] audren: a command list does not walk (generated before the first update?): silent frame");
        }
        return;
    };
    let mut id = SINK_ID.load(SeqCst);
    // The first full list decides which ID the device sink has.
    if id == u32::MAX && list.count() > 4 {
        let mut hist = [0u32; 64];
        list.commands().for_each(|c| hist[usize::from(c.id & 63)] += 1);
        let mut line = String::new();
        for (k, v) in hist.iter().enumerate().filter(|e| *e.1 > 0) {
            let _ = write!(line, " {k}×{v}");
        }
        log!("audren: first-frame commands {}, by command ID:{line}", list.count());
        let found = list.sink_id(expected_sink);
        match found {
            None => log!("[RED] audren: no DeviceSink (ID {expected_sink:#x}) in the command list: the game will have no renderer sound"),
            Some(f) if f != expected_sink => log!("audren: DeviceSink is command ID {f:#x}"),
            Some(_) => {}
        }
        id = u32::from(found.unwrap_or(expected_sink));
        SINK_ID.store(id, SeqCst);
    }
    let Some(sink) = list.sink(if id == u32::MAX { expected_sink } else { id as u8 }) else { return };
    let samples = list.samples() as usize;
    let rate = list.sample_rate();
    if !*sink_logged {
        *sink_logged = true;
        log!("audren: DeviceSink inputs {} at {rate} Hz, {samples} samples a frame", sink.inputs);
    }
    if rate != 48000 && rate != 32000 {
        static ONCE: AtomicBool = AtomicBool::new(false);
        if !ONCE.swap(true, SeqCst) {
            log!("[RED] audren: renderer sample rate {rate}: no sound");
        }
        return;
    }
    if samples > FRAME_MAX {
        return;
    }
    let k = (sink.inputs as usize).min(6);
    let base = list.mix_buffers() as *const i32;
    let mut inputs: [&[i32]; 6] = [&[]; 6];
    for (input, index) in inputs.iter_mut().zip(sink.buffers).take(k) {
        // SAFETY: the sink's inputs name mix buffers of `samples` samples; the processor has finished
        // writing them and no other render runs while the render lock is held.
        *input = unsafe { std::slice::from_raw_parts(base.offset(index as isize * samples as isize), samples) };
    }
    let made = commands::sink_output(&inputs[..k], samples, rate, up, mix, out);
    if made == 0 {
        return;
    }
    *count = made;
    let loud = out[..made].iter().any(|f| *f != [0, 0]);
    let total = r.frames.fetch_add(1, SeqCst) + 1;
    let nonsilent = r.nonsilent.fetch_add(u64::from(loud), SeqCst) + u64::from(loud);
    if total == 200 || total.is_multiple_of(12000) {
        log!("audren: renderer {} rendered {total} frames, {nonsilent} of them not silent", r.index());
    }
}

/// The offset the function at `code` takes an SdkMutexType lock at: its prologue adds it to `this`,
/// moves it to x0 and calls `SdkMutexType::Lock` through the PLT.
///
/// # Safety
/// `code` points to at least 24 instructions of a loaded function.
unsafe fn locked_offset(code: *const u32, sdk_lock: usize) -> Option<usize> {
    let mut this = 1u32;
    let mut add = [None::<usize>; 32];
    let mut x0 = None;
    for i in 0..24 {
        // SAFETY: inside the function, per the contract.
        let w = unsafe { *code.add(i) };
        let (rd, rn, rm) = ((w & 31) as usize, ((w >> 5) & 31) as usize, ((w >> 16) & 31) as usize);
        if w & 0xffe0_ffe0 == 0xaa00_03e0 {
            // mov xd, xm
            if this >> rm & 1 != 0 {
                this |= 1 << rd;
            }
            if rd == 0 {
                x0 = add[rm];
            } else {
                add[rd] = add[rm];
            }
        } else if w & 0xffc0_0000 == 0x9100_0000 && rn != 31 && this >> rn & 1 != 0 {
            // add xd, x<this>, #imm12
            add[rd] = Some(((w >> 10) & 0xfff) as usize);
            if rd == 0 {
                x0 = add[rd];
            }
        } else if w & 0xfc00_0000 == 0x9400_0000 {
            // the first bl
            // SAFETY: the branch target is code; a PLT stub is at least two instructions.
            let target = unsafe { plt_target(code.offset(i as isize + ((w << 6) as i32 / 64) as isize)) };
            return (target == sdk_lock).then_some(x0).flatten();
        }
    }
    None
}

/// The function a PLT stub (`adrp x16; ldr x17, [x16, #off]`) jumps to, else the address itself.
///
/// # Safety
/// `pc` points to code.
unsafe fn plt_target(pc: *const u32) -> usize {
    // SAFETY: two instructions of code.
    let (a, l) = unsafe { (*pc, *pc.add(1)) };
    if a & 0x9f00_001f != 0x9000_0010 || l & 0xffc0_03ff != 0xf940_0211 {
        return pc as usize;
    }
    let imm = ((u64::from((((a >> 5) & 0x7ffff) << 2) | ((a >> 29) & 3))) << 43) as i64 >> 31;
    let page = (pc as u64 & !0xfff).wrapping_add(imm as u64);
    // SAFETY: the stub's GOT slot, filled by the loader.
    unsafe { *((page + u64::from((l >> 10) & 0xfff) * 8) as *const usize) }
}

/// `nn::Span<std::byte>`, returned in x0 and x1.
#[repr(C)]
struct Span {
    ptr: *mut u8,
    len: usize,
}

/// How the SDK's AudioRenderSystem is driven. Two shapes, told apart by which symbols exist.
struct System {
    /// `GenerateCommand(Span)`: mode, device and command buffer are fields. Else they are methods.
    span: Option<unsafe extern "C" fn(usize, *mut u8, usize) -> Span>,
    /// The update lock: command generation must exclude the game's RequestUpdate.
    lock_at: usize,
    lock: OnEvent,
    unlock: OnEvent,
    set_time_max: unsafe extern "C" fn(*mut c_void, u32),
    setup: unsafe extern "C" fn(*mut c_void, *const u8, usize),
    process: unsafe extern "C" fn(*mut c_void),
}

fn system() -> &'static System {
    static S: OnceLock<System> = OnceLock::new();
    S.get_or_init(|| {
        let span = find(c"_ZN2nn5audio6server17AudioRenderSystem15GenerateCommandENS_4SpanISt4byteEE");
        // SAFETY: the symbol's signature.
        let span = (!span.is_null()).then(|| unsafe { std::mem::transmute::<*mut c_void, unsafe extern "C" fn(usize, *mut u8, usize) -> Span>(span) });
        let (holder, mut lock_at) = if span.is_some() {
            (c"_ZN2nn5audio6server17AudioRenderSystem10UpdateImplEPvmS3_mPKvm", 0x2d0)
        } else {
            (c"_ZN2nn5audio6server17AudioRenderSystem6UpdateEPvmS3_mPKvm", 0x1f0)
        };
        // Where the lock is is read off the function that takes it: a lock word written into another
        // field excludes nothing.
        let holder = find(holder).cast::<u32>();
        if !holder.is_null() {
            // SAFETY: a loaded function of the SDK.
            if let Some(at) = unsafe { locked_offset(holder, need(c"_ZN2nn2os12SdkMutexType4LockEv") as usize) } {
                lock_at = at;
            }
        }
        log!("audren: AudioRenderSystem {} form, update lock at +{lock_at:#x}", if span.is_some() { "Span" } else { "method" });
        System {
            span,
            lock_at,
            lock: sdk!(c"_ZN2nn2os12SdkMutexType4LockEv" as OnEvent),
            unlock: sdk!(c"_ZN2nn2os12SdkMutexType6UnlockEv" as OnEvent),
            set_time_max: sdk!(c"_ZN2nn5audio3dsp20CommandListProcessor17SetProcessTimeMaxEj" as unsafe extern "C" fn(*mut c_void, u32)),
            setup: sdk!(c"_ZN2nn5audio3dsp20CommandListProcessor5SetupEPKvm" as unsafe extern "C" fn(*mut c_void, *const u8, usize)),
            process: sdk!(c"_ZN2nn5audio3dsp20CommandListProcessor7ProcessEv" as OnEvent),
        }
    })
}

/// Generates one frame's commands, processes them on this thread and takes the device sink's sound.
///
/// # Safety
/// `sys` is the AudioRenderSystem of an open renderer.
unsafe fn render_once(r: &Renderer, sys: usize, into: Into) -> NnResult {
    static TIMES: Mutex<(u64, u64, u64)> = Mutex::new((0, 0, 0));
    let s = system();
    // SAFETY: the object's fields (Span form) or methods, and its update lock, at the offsets the
    // SDK's own code uses.
    unsafe {
        let (mode, device) = if s.span.is_some() {
            (*((sys + 0x4c) as *const i32), *((sys + 0x48) as *const i32))
        } else {
            (
                sdk!(c"_ZNK2nn5audio6server17AudioRenderSystem16GetExecutionModeEv" as unsafe extern "C" fn(usize) -> i32)(sys),
                sdk!(c"_ZNK2nn5audio6server17AudioRenderSystem18GetRenderingDeviceEv" as unsafe extern "C" fn(usize) -> i32)(sys),
            )
        };
        if mode != 1 || device != 1 {
            return 0x40299; // as the SDK's own: manual rendering needs CPU and manual
        }
        let _render = RenderLock::take();
        let t0 = now_ns();
        let mutex = (sys + s.lock_at) as *mut c_void;
        (s.lock)(mutex);
        let (list, len) = match s.span {
            Some(generate) => {
                let c = generate(sys, *((sys + 0xf8) as *const *mut u8), *((sys + 0x100) as *const usize));
                (c.ptr, c.len)
            }
            None => {
                let buffer = sdk!(c"_ZNK2nn5audio6server17AudioRenderSystem26GetCommandBufferWorkBufferEv" as unsafe extern "C" fn(usize) -> *mut u8)(sys);
                let size = sdk!(c"_ZNK2nn5audio6server17AudioRenderSystem30GetCommandBufferWorkBufferSizeEv" as unsafe extern "C" fn(usize) -> usize)(sys);
                let generate = sdk!(c"_ZN2nn5audio6server17AudioRenderSystem15GenerateCommandEPvm" as unsafe extern "C" fn(usize, *mut u8, usize) -> usize);
                (buffer, generate(sys, buffer, size))
            }
        };
        (s.unlock)(mutex);
        r.renders.fetch_add(1, SeqCst);
        // CommandListProcessor, 0x58 bytes.
        #[repr(align(16))]
        struct Processor([u64; 16]);
        let mut p = Processor([0; 16]);
        let p = p.0.as_mut_ptr().cast::<c_void>();
        (s.set_time_max)(p, u32::MAX);
        (s.setup)(p, list, len);
        (s.process)(p);
        if let Some(frames) = lock(&r.buffers).as_mut() {
            let list = if list.is_null() { &[][..] } else { std::slice::from_raw_parts(list, len) };
            capture(r, list, frames, into, if s.span.is_some() { 0x14 } else { 0x13 });
        }
        let d = now_ns() - t0;
        let mut t = lock(&TIMES);
        *t = (t.0 + d, t.1.max(d), t.2 + 1);
        if t.2 == 2000 {
            log!(
                "audren: render time mean {:.2} ms / max {:.2} ms (5 ms budget per frame, last 2000 frames); catch-up renders so far {}",
                t.0 as f64 / 2000.0 / 1e6,
                t.1 as f64 / 1e6,
                r.catchups.load(SeqCst)
            );
            *t = (0, 0, 0);
        }
    }
    RES_OK
}

extern "C" fn render_thread(arg: *mut c_void) {
    // SAFETY: an element of the static slots.
    let r: &'static Renderer = unsafe { &*arg.cast::<Renderer>() };
    r.tid.store(thread_id(), SeqCst);
    let index = r.index();
    let execute = sdk!(c"_ZN2nn5audio29ExecuteAudioRendererRenderingENS0_19AudioRendererHandleE" as Handle);
    // The output keeps only the pointers: the blocks live until it is closed, below. On the heap: this
    // thread's stack is small.
    let mut pcm: Vec<[[i16; 2]; FRAME_MAX]> = vec![[[0; 2]; FRAME_MAX]; BLOCKS];
    let mut blocks = [GuestBuffer { ptr: std::ptr::null(), capacity: 0, size: 0 }; BLOCKS];
    let base = blocks.as_mut_ptr();
    let mut free = [std::ptr::null_mut::<GuestBuffer>(); BLOCKS];
    for (i, f) in free.iter_mut().enumerate() {
        // SAFETY: inside the two arrays, which outlive the output.
        unsafe {
            *f = base.add(i);
            (**f).ptr = pcm[i].as_mut_ptr().cast();
            (**f).capacity = (FRAME_MAX * 4) as u64;
        }
    }
    let mut nfree = BLOCKS;
    let mut pace = audio_pace::Resampler::new();
    let out = HostOutput::open(2);
    out.start();
    // A 5 ms deadline: the priority of Android's own audio threads.
    // SAFETY: no pointers.
    unsafe { libc::setpriority(libc::PRIO_PROCESS, thread_id() as _, -16) };
    log!("audren: render thread {index} started ({BLOCKS} buffers in flight, paced by the clock, held back by the output)");
    // One block every 5 ms by the clock, as the DSP's timer. The output's releases only say how far
    // ahead the thread may run: some release four blocks at once, and rendering on each release would
    // fire the renderer event in bursts.
    let mut next = now_ns();
    while r.open.load(SeqCst) {
        let mut held = false;
        while nfree == 0 {
            let b = out.released();
            if !b.is_null() {
                free[nfree] = b;
                nfree += 1;
                break;
            }
            held = true;
            out.wait(10);
            if !r.open.load(SeqCst) {
                break;
            }
        }
        if nfree == 0 {
            break;
        }
        let t = now_ns();
        // Far behind, or held back by a full output: render now and start the cadence afresh.
        if t > next + FRAME_NS * BLOCKS as u64 || (held && t > next) {
            next = t;
        } else if next > t {
            std::thread::sleep(Duration::from_nanos(next - t));
        }
        next += PERIOD_NS;
        nfree -= 1;
        let b = free[nfree];
        // SAFETY: a free block is the thread's own until it is appended.
        let dst: &mut [[i16; 2]] = unsafe { std::slice::from_raw_parts_mut((*b).ptr.cast_mut().cast(), FRAME_MAX) };
        let got = {
            let _render = RenderLock::take();
            let head = r.head.load(SeqCst);
            let queued = head != r.tail.load(SeqCst);
            if !queued {
                if let Some(f) = lock(&r.buffers).as_mut() {
                    f.n = 0;
                }
                // Generates, processes (the host takes the sound) and signals the game's renderer event.
                // SAFETY: the open renderer's handle.
                unsafe { execute(r.object.load(SeqCst), r.state.load(SeqCst)) };
            }
            // Copied out before the lock goes: taking a frame off a full queue wakes an update whose
            // catch-up render goes into the slot just freed.
            let got = lock(&r.buffers).as_ref().map_or(0, |f| {
                let (src, n) = if queued {
                    let q = &f.queued[head as usize % CATCHUP];
                    (&q.0, q.1)
                } else {
                    (&f.frame, f.n)
                };
                dst[..n].copy_from_slice(&src[..n]);
                n
            });
            if queued {
                r.head.store(head.wrapping_add(1), SeqCst);
            }
            r.signal_progress();
            got
        };
        // Nothing rendered: 5 ms of silence.
        let n = if got == 0 { 240 } else { got };
        if got == 0 {
            dst[..n].fill([0, 0]);
        }
        let played = audio_pace::follow(&mut pace, index == 0, now_ns(), dst, n);
        // The clock paces the frames played.
        next = next.wrapping_add_signed((played as i64 - n as i64) * PERIOD_NS as i64 / 240);
        // SAFETY: the block is the thread's own until the append; it and its samples outlive `out`.
        unsafe {
            (*b).size = (played * 4) as u64;
            if played == 0 || !out.append(b) {
                free[nfree] = b;
                nfree += 1;
            }
        }
    }
    drop(out);
    r.tid.store(0, SeqCst);
    r.signal_progress(); // an update waiting for queue space sees it closed
    drop(pcm);
}

// ---- the game's calls ----

hle_force!(c"_ZN2nn5audio30GetAudioRendererWorkBufferSizeERKNS0_22AudioRendererParameterE",
    c"renderer work buffer: the DSP service's budget, any more the CPU renderer needs is supplied by the host",
    fn work_buffer_size(param: *const Parameter) -> usize {
        let p = param.read_unaligned();
        let local = p.cpu_manual();
        let n = work_size_sdk()(&local);
        let service = if p.rendering_device == 0 { local.service_work_size() } else { None };
        let guest = service.unwrap_or(n);
        static ONCE: AtomicBool = AtomicBool::new(false);
        if !ONCE.swap(true, SeqCst) {
            log!("audren: work buffer guest {guest:#x}, local CPU/manual renderer {n:#x}");
        }
        guest
    });

/// The renderer's own events, in place of the game's object, one a renderer. The SDK's CPU renderer
/// keeps a pointer to the event it is opened with and signals it at every render; the console's keeps
/// none, so the game may destroy or reuse its object at any time.
#[repr(align(16))]
struct EventStorage(UnsafeCell<[[u8; 0x80]; RENDERERS]>);
// SAFETY: each element is used by one renderer at a time (OWNERS).
unsafe impl Sync for EventStorage {}
static EVENTS: EventStorage = EventStorage(UnsafeCell::new([[0; 0x80]; RENDERERS]));
/// The renderer object each belongs to; 0 free, 1 taken by an open in progress.
static OWNERS: Mutex<[usize; RENDERERS]> = Mutex::new([0; RENDERERS]);

fn event_at(i: usize) -> *mut c_void {
    EVENTS.0.get().cast::<[u8; 0x80]>().wrapping_add(i).cast()
}

fn take_event() -> Option<usize> {
    let mut o = lock(&OWNERS);
    let i = o.iter().position(|&v| v == 0)?;
    o[i] = 1;
    // SAFETY: free, so no one else has it.
    unsafe { std::ptr::write_bytes(event_at(i).cast::<u8>(), 0, 0x80) };
    Some(i)
}

fn destroy_event(event: *mut c_void) {
    // SAFETY: an initialized SystemEvent.
    unsafe { sdk!(c"_ZN2nn2os18DestroySystemEventEPNS0_15SystemEventTypeE" as OnEvent)(event) };
}

/// The renderer event as the service gives it: a kernel event, auto-clear, whose readable end is
/// attached to the game's object, so every waiter wakes. The CPU renderer's local event would wake
/// only one.
unsafe fn give_event(game: *mut c_void, mine: Option<usize>, object: usize) {
    let Some(i) = mine else {
        // No event of the host's: the game's object has to live as long as the renderer.
        destroy_event(game);
        // SAFETY: the game's SystemEvent, on its thread.
        unsafe { hle_bind_system_event(game, 1) };
        return;
    };
    let own = event_at(i);
    let readable = sdk!(c"_ZN2nn2os30GetReadableHandleOfSystemEventEPKNS0_15SystemEventTypeE" as unsafe extern "C" fn(*const c_void) -> u32);
    let attach = sdk!(c"_ZN2nn2os33AttachReadableHandleToSystemEventEPNS0_15SystemEventTypeEjbNS0_14EventClearModeE" as unsafe extern "C" fn(*mut c_void, u32, u32, c_int));
    destroy_event(own);
    // SAFETY: the event storage as a SystemEvent; the game's object, which the SDK is to fill.
    unsafe {
        hle_bind_system_event(own, 1);
        // Managed (the game's destroy closes its copy), auto-clear.
        attach(game, hle_dup_readable_handle(readable(own)), 1, 1);
    }
    lock(&OWNERS)[i] = object;
}

unsafe fn open(handle: *mut [usize; 2], event: *mut c_void, param: *const Parameter, mut work: *mut c_void, mut size: usize) -> NnResult {
    let open_event = sdk!(c"_ZN2nn5audio17OpenAudioRendererEPNS0_19AudioRendererHandleEPNS_2os11SystemEventERKNS0_22AudioRendererParameterEPvm" as OpenWithEvent);
    let open_plain = sdk!(c"_ZN2nn5audio17OpenAudioRendererEPNS0_19AudioRendererHandleERKNS0_22AudioRendererParameterEPvm" as OpenNoEvent);
    // The SDK's open with an event calls the one without through the PLT, which comes back here: it
    // goes straight on, with the host's parameter, and starts nothing.
    if opening() {
        // SAFETY: the SDK's own arguments.
        return unsafe { open_plain(handle, param, work, size) };
    }
    // SAFETY: the game's parameter.
    let p = unsafe { param.read_unaligned() };
    let local = p.cpu_manual();
    log!(
        "audren: OpenAudioRenderer{} rate {} samples per frame {} mix buffers {} submixes {} voices {} sinks {} effects {} splitters {} (device {} mode {}, run on the CPU) work buffer {work:p}+{size:#x}",
        if event.is_null() { " (no event)" } else { "" },
        p.sample_rate, p.sample_count, p.mix_buffers, p.sub_mixes, p.voices, p.sinks, p.effects, p.splitters, p.rendering_device, p.execution_mode
    );
    // The game's buffer follows the service's contract; when the CPU renderer needs more, the host
    // supplies it.
    let dsp = p.rendering_device == 0;
    let mut owned: *mut c_void = std::ptr::null_mut();
    if dsp && !work.is_null() && (work as usize).is_multiple_of(PAGE) && size >= PAGE && size.is_multiple_of(PAGE) {
        // SAFETY: the host's parameter.
        let needed = unsafe { work_size_sdk()(&local) };
        let guest = local.service_work_size().unwrap_or(needed);
        if size < guest {
            log!("[RED] audren: work buffer {size:#x} is smaller than the service requirement {guest:#x}");
            return RES_FAIL;
        }
        if needed > size {
            // SAFETY: a page-aligned allocation, zeroed before the SDK sees it.
            unsafe {
                if libc::posix_memalign(&mut owned, PAGE, needed) != 0 {
                    log!("[RED] audren: cannot allocate local renderer work buffer {needed:#x}");
                    return RES_FAIL;
                }
                std::ptr::write_bytes(owned.cast::<u8>(), 0, needed);
            }
            (work, size) = (owned, needed);
            log!("audren: host backs local renderer work buffer {work:p}+{size:#x}");
        }
    }
    let mine = if !event.is_null() && dsp { take_event() } else { None };
    if !event.is_null() && dsp && mine.is_none() {
        log!("[RED] audren: all renderer events in use: the SDK keeps the game's event, which must then outlive the renderer");
    }
    set_opening(true);
    // SAFETY: the game's arguments, with the host's parameter, work buffer and event.
    let result = unsafe {
        if event.is_null() { open_plain(handle, &local, work, size) } else { open_event(handle, mine.map_or(event, event_at), &local, work, size) }
    };
    set_opening(false);
    if result != RES_OK {
        // SAFETY: from posix_memalign, or null.
        unsafe { libc::free(owned) };
        if let Some(i) = mine {
            lock(&OWNERS)[i] = 0;
        }
        log!("[RED] audren: SDK OpenAudioRenderer failed {result:#x}");
        return result;
    }
    // SAFETY: the open filled the handle.
    let [object, state] = unsafe { *handle };
    if !owned.is_null() {
        // Freed at Close, after the render thread and the SDK have finished with it.
        // SAFETY: the renderer object as the key.
        unsafe { objmap_put(object as *const c_void, owned) };
    }
    if !event.is_null() && dsp {
        // SAFETY: the game's event and the host's.
        unsafe { give_event(event, mine, object) };
    }
    let slot = {
        let _g = lock(&SLOTS);
        renderers().iter().find(|r| r.object.load(SeqCst) == 0).inspect(|r| {
            r.object.store(object, SeqCst);
            r.state.store(state, SeqCst);
            r.system.store(0, SeqCst);
            r.effects.store(local.effect_count().unwrap_or(-1), SeqCst);
            for c in [&r.frames, &r.nonsilent, &r.updates, &r.renders, &r.catchups, &r.last_render] {
                c.store(0, SeqCst);
            }
            r.updated.store(false, SeqCst);
            r.head.store(0, SeqCst);
            r.tail.store(0, SeqCst);
            *lock(&r.buffers) = Some(Frames::new());
            r.open.store(true, SeqCst);
        })
    };
    log!("audren: renderer {} opened", slot.map_or(-1, |r| r.index() as i32));
    let Some(r) = slot else {
        log!("[RED] audren: more than {RENDERERS} renderers: this one is not rendered");
        return result;
    };
    log!("audren: renderer {}: {} effects, its updates are {}", r.index(), r.effects.load(SeqCst), if r.holds() { "held for a rendered frame" } else { "not held" });
    // SAFETY: the slot is static; Close joins the thread before the slot is used again.
    let t = unsafe { dm_guest_thread_spawn(render_thread, std::ptr::from_ref(r).cast_mut().cast(), 9, 0x10000) };
    r.thread.store(t, SeqCst);
    result
}

hle_force!(c"_ZN2nn5audio17OpenAudioRendererEPNS0_19AudioRendererHandleEPNS_2os11SystemEventERKNS0_22AudioRendererParameterEPvm",
    c"open the renderer (with event): CPU rendering and manual execution, the host runs a render thread",
    fn open_with_event(handle: *mut [usize; 2], event: *mut c_void, param: *const Parameter, work: *mut c_void, size: usize) -> NnResult {
        open(handle, event, param, work, size)
    });

hle_force!(c"_ZN2nn5audio17OpenAudioRendererEPNS0_19AudioRendererHandleERKNS0_22AudioRendererParameterEPvm",
    c"open the renderer (no event): CPU rendering and manual execution, the host runs a render thread",
    fn open_without_event(handle: *mut [usize; 2], param: *const Parameter, work: *mut c_void, size: usize) -> NnResult {
        open(handle, std::ptr::null_mut(), param, work, size)
    });

hle_force!(c"_ZN2nn5audio18CloseAudioRendererENS0_19AudioRendererHandleE", c"close the renderer: stop the host's render thread first",
    fn close(object: usize, state: usize) {
        let close_sdk = sdk!(c"_ZN2nn5audio18CloseAudioRendererENS0_19AudioRendererHandleE" as Handle);
        let slot = renderers().iter().find(|r| r.object.load(SeqCst) == object);
        // The thread may be inside a render of the renderer the SDK is about to free.
        if let Some(r) = slot {
            let t = r.thread.swap(std::ptr::null_mut(), SeqCst);
            if !t.is_null() {
                r.open.store(false, SeqCst);
                dm_guest_thread_join(t);
            }
        }
        let owned = objmap_del(object as *const c_void);
        let event = lock(&OWNERS).iter().position(|&o| o == object);
        close_sdk(object, state);
        libc::free(owned);
        if let Some(r) = slot {
            let _g = lock(&SLOTS);
            r.object.store(0, SeqCst);
            r.system.store(0, SeqCst);
            NAMED.notify_all();
        }
        // The SDK's close leaves the event; destroying it closes the renderer's ends and leaves the
        // game's copy of the readable end alone.
        if let Some(i) = event {
            destroy_event(event_at(i));
            lock(&OWNERS)[i] = 0;
        }
    });

// With CPU rendering there is no upsampler manager, and a sink below 48 kHz would ask it for one.
// None is the answer: the generator leaves the upsample command out and the host resamples.
hle_force!(c"_ZN2nn5audio6server16UpsamplerManager8AllocateEv", c"upsampler for a DeviceSink below 48 kHz: none with CPU rendering, the host resamples",
    fn allocate_upsampler(manager: *mut c_void) -> *mut c_void {
        if manager.is_null() {
            return manager;
        }
        sdk!(c"_ZN2nn5audio6server16UpsamplerManager8AllocateEv" as unsafe extern "C" fn(*mut c_void) -> *mut c_void)(manager)
    });

hle_force!(c"_ZN2nn5audio6server17AudioRenderSystem29ExecuteAudioRendererRenderingEv", c"render one frame manually: the host's locked rendering",
    fn execute(sys: usize) -> NnResult {
        let r = match mine() {
            // The render thread names its system at its first render; an update may wait for it.
            Some(r) => {
                if r.system.load(SeqCst) == 0 {
                    let _g = lock(&SLOTS);
                    r.system.store(sys, SeqCst);
                    NAMED.notify_all();
                }
                Some(r)
            }
            None => {
                let _g = lock(&SLOTS);
                of_system_locked(sys).0
            }
        };
        let Some(r) = r else {
            log!("[RED] audren: a render of a renderer the host did not open");
            return RES_FAIL;
        };
        render_once(r, sys, Into::Frame)
    });

// An effect's "needs initialisation" is set only in the update that flags it new; the next update
// overwrites it, and without a frame rendered between, processing later reads a null pointer. So a
// renderer with effects gets a rendered frame between two updates: the render thread's next one, waited
// for, else one rendered here and queued for the thread to play. A full queue makes the update wait, so
// catch-up frames keep real time for a caller that only loops on released buffers.
hle_force!(c"_ZN2nn5audio6server17AudioRenderSystem6UpdateEPvmS3_mPKvm",
    c"renderer update: a renderer with effects gets a rendered frame since the last one first",
    fn update(sys: usize, out: *mut c_void, out_size: usize, perf: *mut c_void, perf_size: usize, input: *const c_void, input_size: usize) -> NnResult {
        let original = sdk!(c"_ZN2nn5audio6server17AudioRenderSystem6UpdateEPvmS3_mPKvm"
            as unsafe extern "C" fn(usize, *mut c_void, usize, *mut c_void, usize, *const c_void, usize) -> NnResult);
        let Some(r) = of_system_waiting(sys) else {
            return original(sys, out, out_size, perf, perf_size, input, input_size);
        };
        let number = r.updates.fetch_add(1, SeqCst) + 1;
        if r.holds() && r.updated.load(SeqCst) {
            let last = r.last_render.load(SeqCst);
            // The console renders by its own timer whatever the game does: a late sound thread that
            // updates twice in a row is waited for, not rendered ahead of the clock.
            if r.renders.load(SeqCst) == last && r.queued() == 0 {
                r.wait_progress(15, || r.renders.load(SeqCst) == last);
            }
            if r.renders.load(SeqCst) == last {
                let c = r.catchups.fetch_add(1, SeqCst) + 1;
                if c <= 3 {
                    log!("audren: renderer {}: no frame rendered before update {number}, rendering a catch-up frame first ({c} so far)", r.index());
                }
                let tail = r.tail.load(SeqCst);
                if r.queued() >= CATCHUP as u32 {
                    r.wait_progress(50, || r.queued() >= CATCHUP as u32);
                }
                if r.queued() < CATCHUP as u32 {
                    let _render = RenderLock::take();
                    render_once(r, sys, Into::Queue(tail as usize % CATCHUP));
                    r.tail.store(tail.wrapping_add(1), SeqCst);
                } else {
                    render_once(r, sys, Into::Nowhere); // the output stopped: rendered, not played
                }
            }
        }
        let result = original(sys, out, out_size, perf, perf_size, input, input_size);
        r.last_render.store(r.renders.load(SeqCst), SeqCst);
        r.updated.store(true, SeqCst);
        result
    });

/// The renderers' state for the thread dump: a stalled audio clock shows as a render count that stops
/// while the updates go on.
#[unsafe(no_mangle)]
pub extern "C" fn dm_audren_dump() {
    let mut any = false;
    for (i, r) in renderers().iter().enumerate() {
        let (renders, updates) = (r.renders.load(SeqCst), r.updates.load(SeqCst));
        if r.object.load(SeqCst) == 0 && renders == 0 && updates == 0 {
            continue;
        }
        any = true;
        log!(
            "audren: renderer {i} {}, {} effects, {renders} renders, {updates} updates ({} catch-up), catch-up queue {} of {CATCHUP}",
            if r.open.load(SeqCst) { "open" } else { "closed" },
            r.effects.load(SeqCst),
            r.catchups.load(SeqCst),
            r.queued()
        );
    }
    if !any {
        log!("audren: closed, no renderer opened yet");
    }
}
