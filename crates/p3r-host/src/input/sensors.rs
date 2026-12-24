//! The phone's accelerometer and gyroscope (ASensorManager) on a looper thread of their own: player
//! 1's six-axis sensor while no controller has one, and the phone being shaken.

use super::motion::{SOURCES, ShakeDetector, from_android};
use super::{clock, launcher, lock};
use std::ffi::{c_char, c_int, c_void};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicPtr, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

const ACCELEROMETER: c_int = 1;
const GYROSCOPE: c_int = 4;
/// Lets a queue without a callback be added: without it the queue never wakes the poll, and samples
/// arrive in bursts when its timeout runs out.
const ALLOW_NON_CALLBACKS: c_int = 1;
/// 200 Hz, the console's six-axis rate and the most Android gives without a permission.
const SAMPLE_US: i32 = 5000;

/// `ASensorEvent`.
#[repr(C)]
#[derive(Clone, Copy)]
struct Event {
    version: i32,
    sensor: i32,
    kind: i32,
    reserved: i32,
    timestamp: i64,
    data: [f32; 16],
    flags: u32,
    reserved1: [i32; 3],
}
const _: () = assert!(std::mem::size_of::<Event>() == 104);

unsafe extern "C" {
    // libandroid
    fn ALooper_prepare(opts: c_int) -> *mut c_void;
    fn ALooper_acquire(looper: *mut c_void);
    fn ALooper_release(looper: *mut c_void);
    fn ALooper_wake(looper: *mut c_void);
    fn ALooper_pollOnce(timeout_ms: c_int, fd: *mut c_int, events: *mut c_int, data: *mut *mut c_void) -> c_int;
    fn ASensorManager_getInstanceForPackage(package: *const c_char) -> *mut c_void;
    fn ASensorManager_getDefaultSensor(manager: *mut c_void, kind: c_int) -> *const c_void;
    fn ASensorManager_createEventQueue(manager: *mut c_void, looper: *mut c_void, ident: c_int, callback: *const c_void, data: *mut c_void) -> *mut c_void;
    fn ASensorManager_destroyEventQueue(manager: *mut c_void, queue: *mut c_void) -> c_int;
    fn ASensorEventQueue_registerSensor(queue: *mut c_void, sensor: *const c_void, period_us: i32, batch_us: i64) -> c_int;
    fn ASensorEventQueue_disableSensor(queue: *mut c_void, sensor: *const c_void) -> c_int;
    fn ASensorEventQueue_getEvents(queue: *mut c_void, events: *mut Event, count: usize) -> isize;
}

/// A phone held in landscape, its top to the left, until the app says.
static ROTATION: AtomicI32 = AtomicI32::new(1);

struct Stop {
    run: AtomicBool,
    looper: AtomicPtr<c_void>,
}

static RUNNING: Mutex<Option<(Arc<Stop>, JoinHandle<()>)>> = Mutex::new(None);

fn boottime_ns() -> i64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: writes the timespec.
    unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut t) };
    t.tv_sec * 1_000_000_000 + t.tv_nsec
}

fn run(stop: &Stop) {
    // SAFETY: the looper, manager, sensors and queue are this thread's, used as the NDK says.
    unsafe {
        let looper = ALooper_prepare(ALLOW_NON_CALLBACKS);
        ALooper_acquire(looper); // kept for the wake until stop has joined
        stop.looper.store(looper, SeqCst);
        let manager = ASensorManager_getInstanceForPackage(c"dev.nxnative.host".as_ptr());
        let sensor = |kind| if manager.is_null() { std::ptr::null() } else { ASensorManager_getDefaultSensor(manager, kind) };
        let (acc, gyro) = (sensor(ACCELEROMETER), sensor(GYROSCOPE));
        let queue = if manager.is_null() {
            std::ptr::null_mut()
        } else {
            ASensorManager_createEventQueue(manager, looper, 1, std::ptr::null(), std::ptr::null_mut())
        };
        if queue.is_null() || acc.is_null() {
            crate::log!("[RED] input: no accelerometer (sensor manager {manager:p}): no phone motion");
        } else {
            ASensorEventQueue_registerSensor(queue, acc, SAMPLE_US, 0);
            if !gyro.is_null() {
                ASensorEventQueue_registerSensor(queue, gyro, SAMPLE_US, 0);
            }
            let note = if gyro.is_null() { " (no gyroscope)" } else { ", gyroscope as player 1's six-axis sensor" };
            crate::log!("input: phone sensors on: accelerometer for shakes{note}");
            read(stop, queue);
            ASensorEventQueue_disableSensor(queue, acc);
            if !gyro.is_null() {
                ASensorEventQueue_disableSensor(queue, gyro);
            }
        }
        if !queue.is_null() {
            ASensorManager_destroyEventQueue(manager, queue);
        }
    }
}

/// # Safety
/// `queue` is this thread's event queue.
unsafe fn read(stop: &Stop, queue: *mut c_void) {
    let mut shake = ShakeDetector::default();
    let mut shaking = false;
    let mut acc = [0.0, 0.0, 9.80665];
    let mut have_acc = false;
    while stop.run.load(SeqCst) {
        // SAFETY: this thread's looper.
        unsafe { ALooper_pollOnce(200, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) };
        let mut events = [Event { version: 0, sensor: 0, kind: 0, reserved: 0, timestamp: 0, data: [0.0; 16], flags: 0, reserved1: [0; 3] }; 32];
        loop {
            // SAFETY: room for 32 events.
            let n = unsafe { ASensorEventQueue_getEvents(queue, events.as_mut_ptr(), events.len()) };
            if n <= 0 {
                break;
            }
            // An event carries when it was measured (CLOCK_BOOTTIME). Moved onto the host's clock,
            // events that waited for this thread keep their spacing.
            let now = clock::now_ns();
            let offset = now as i64 - boottime_ns();
            for e in &events[..n as usize] {
                let v = [e.data[0], e.data[1], e.data[2]];
                if e.kind == ACCELEROMETER {
                    (acc, have_acc) = (v, true);
                    let on = shake.feed(v.map(|a| -a / 9.80665), e.timestamp as u64);
                    if on != shaking {
                        shaking = on;
                        launcher::phone_shake(on);
                    }
                } else if e.kind == GYROSCOPE && have_acc {
                    let (a, w) = from_android(ROTATION.load(SeqCst), acc, v);
                    let t = e.timestamp + offset;
                    let t = if t > 0 && (t as u64) < now { t as u64 } else { now };
                    SOURCES.phone(a, w, t, clock::now_ns());
                }
            }
        }
    }
}

pub fn set_rotation(rotation: c_int) {
    ROTATION.store(rotation & 3, SeqCst);
}

pub fn start() -> bool {
    launcher::motion_env();
    let mut running = lock(&RUNNING);
    if running.is_none() {
        let stop = Arc::new(Stop { run: AtomicBool::new(true), looper: AtomicPtr::new(std::ptr::null_mut()) });
        let theirs = stop.clone();
        let thread = std::thread::Builder::new().name("dm sensors".into()).spawn(move || run(&theirs));
        *running = thread.ok().map(|t| (stop, t));
    }
    running.is_some()
}

pub fn stop() {
    let mut running = lock(&RUNNING);
    let Some((stop, thread)) = running.take() else { return };
    stop.run.store(false, SeqCst);
    let looper = stop.looper.load(SeqCst);
    if !looper.is_null() {
        // SAFETY: acquired by the thread, released below.
        unsafe { ALooper_wake(looper) };
    }
    let _ = thread.join();
    let looper = stop.looper.load(SeqCst);
    if !looper.is_null() {
        // SAFETY: the reference the thread took.
        unsafe { ALooper_release(looper) };
    }
    launcher::phone_shake(false);
}
