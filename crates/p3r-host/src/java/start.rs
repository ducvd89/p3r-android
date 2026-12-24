//! The host's start, in this order: the log, the environment, the window, the exit record, then the
//! thread the game runs on. Each step needs the ones before it.

use super::{env_list, exit_record, log_file, screens};
use p3r_jni::Env;
use std::ffi::{CString, c_char, c_int, c_void};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::time::Duration;

/// Guest code runs on the host's thread: a deep stack, as a console's main thread has.
const HOST_STACK: usize = 8 << 20;

/// 0 started; -1 already started in this process; -2 no log; -3 no thread.
pub fn start(env: Env, args: &[String], entries: &[String], log: &str, cwd: &str) -> i32 {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, SeqCst) {
        return -1;
    }
    if !log_file::open(log) {
        return -2;
    }
    set_environment(entries);
    super::native::window_ready();
    install_exit_record();
    test_crash();
    crate::input::launcher::env_changed(); // the button map may come from the environment
    crate::gfx::ctl::env_changed(); // some switches were read before, with the window
    if let Err(e) = std::env::set_current_dir(cwd) {
        say!("chdir {cwd}: {e}");
    }
    for (i, a) in args.iter().enumerate() {
        say!("arg {i}: {a}");
    }
    screens::setup(env);
    match spawn_host(args) {
        Ok(()) => 0,
        Err(rc) => {
            say!("cannot start the host thread: {}", std::io::Error::from_raw_os_error(rc));
            -3
        }
    }
}

fn set_environment(entries: &[String]) {
    // the build first: every log says which build it came from
    for tag in entries.iter().filter_map(|e| e.strip_prefix("NX_BUILD_TAG=")) {
        say!("build {tag}");
    }
    env_list::apply(entries, |k, v| say!("env {k}={}", env_list::masked(v)));
}

fn install_exit_record() {
    let Some(path) = crate::env::non_empty("NX_EXIT_RECORD") else { return };
    // before the host thread: the host's crash handler takes this one as the handler before its own
    if exit_record::install(&path) {
        say!("exit record: {path}");
    }
}

/// `DM_TEST_CRASH=native` (the test app only): a fault 10 s after the start, to try the crash path.
fn test_crash() {
    if crate::env::get("DM_TEST_CRASH").as_deref() != Some("native") {
        return;
    }
    let _ = std::thread::Builder::new().name("nxtestcrash".into()).spawn(|| {
        std::thread::sleep(Duration::from_secs(10));
        say!("[RED] DM_TEST_CRASH=native: faulting on purpose");
        // SAFETY: none: the fault is the point.
        unsafe { std::ptr::without_provenance_mut::<c_int>(8).write_volatile(1) };
    });
}

/// The C `argv` of the host's `main`; it lives as long as the process.
struct Arguments {
    argc: c_int,
    argv: *mut *mut c_char,
}

impl Arguments {
    fn leak(args: &[String]) -> Arguments {
        let mut argv: Vec<*mut c_char> = args
            .iter()
            .map(|a| CString::new(a.split('\0').next().unwrap_or_default()).unwrap_or_default().into_raw())
            .collect();
        let argc = argv.len() as c_int;
        argv.push(std::ptr::null_mut());
        Arguments { argc, argv: Box::leak(argv.into_boxed_slice()).as_mut_ptr() }
    }
}

extern "C" fn host_thread(arguments: *mut c_void) -> *mut c_void {
    // SAFETY: a NUL-terminated name; the pointer is the box spawn_host made for this thread.
    let arguments = unsafe {
        libc::prctl(libc::PR_SET_NAME, c"nxhost".as_ptr());
        Box::from_raw(arguments.cast::<Arguments>())
    };
    say!("nxhost_main starts on its own thread ({} MiB stack)", HOST_STACK >> 20);
    // SAFETY: argc strings and a null after them.
    let rc = unsafe { crate::front::run_host(arguments.argc, arguments.argv) };
    say!("nxhost_main returned {rc}: the game ended");
    exit_record::host_exit(rc);
    std::thread::sleep(Duration::from_millis(300)); // the log thread's last lines
    // SAFETY: the host cannot be started twice in one process: the game process ends with it.
    unsafe { libc::_exit(rc) }
}

/// A plain pthread: the thread ends with the process, never by returning.
fn spawn_host(args: &[String]) -> Result<(), c_int> {
    let arguments = Box::into_raw(Box::new(Arguments::leak(args)));
    // SAFETY: an attribute object initialized before use and destroyed after; the thread takes the box.
    unsafe {
        let mut attr: libc::pthread_attr_t = std::mem::zeroed();
        libc::pthread_attr_init(&mut attr);
        libc::pthread_attr_setstacksize(&mut attr, HOST_STACK);
        libc::pthread_attr_setdetachstate(&mut attr, libc::PTHREAD_CREATE_DETACHED);
        let mut thread = 0;
        let rc = libc::pthread_create(&mut thread, &attr, host_thread, arguments.cast());
        libc::pthread_attr_destroy(&mut attr);
        if rc != 0 {
            drop(Box::from_raw(arguments));
            return Err(rc);
        }
    }
    Ok(())
}
