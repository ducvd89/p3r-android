//! The host's start and end: loads the modules, then plays rtld's and `nn::init::Start`'s part on the
//! thread the app gave, and calls `nnMain`. A SIGTERM ends the process in order.

use crate::{env, loader, output, profile};
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed, Ordering::SeqCst};

unsafe extern "C" {
    // crash.c
    fn crash_install();
    fn crash_set_dump_hook(f: unsafe extern "C" fn());
    fn crash_set_thread_line(f: unsafe extern "C" fn(*mut c_char, usize) -> c_int);
    // hle_thread.c
    fn svc_thread_dump();
    fn svc_thread_crashed(out: *mut c_char, n: usize) -> c_int;
    fn svc_thread_main_init() -> u32;
    // thread.c: this thread's slots and TLS, and the stack its SVCs run on
    fn guest_thread_init();
    fn guest_gate_stack(own_stack: c_int);
    // plat_android.c, front_android.c
    fn plat_process_age_ns() -> i64;
    fn plat_build_commit(out: *mut c_char, n: usize);
    fn plat_on_signal(sig: c_int, f: unsafe extern "C" fn(*mut c_void), ctx: *mut c_void);
    fn plat_after_ns(ns: u64, f: unsafe extern "C" fn(*mut c_void), ctx: *mut c_void);
    fn front_run(guest: unsafe extern "C" fn());
    // hle_os.c
    fn now_ns() -> u64;
    // hle_hid.c: the live control file (DM_CTL) and scripted input
    fn hid_keys_init();
    // hle_uemalloc.c: Unreal's allocator on the host's heap
    fn dm_ue_malloc_install();
    // hle_sdk16.c, hle_audio.c
    fn diag_flush_repeats(try_only: c_int);
    fn dm_audio_suspend(on: c_int);
}

/// Trace switches the C files read on hot paths, where `getenv` would queue every guest thread on the
/// environment's lock.
#[repr(C)]
pub struct Flags {
    thr: c_int,
    svc: c_int,
    fs: c_int,
    dbg: c_int,
    imports: c_int,
    bootprof: c_int,
}
#[unsafe(no_mangle)]
pub static mut g_flag: Flags = Flags { thr: 0, svc: 0, fs: 0, dbg: 0, imports: 0, bootprof: 0 };

/// When the process was created, on `now_ns`'s clock: log times count from it.
#[unsafe(no_mangle)]
pub static g_t0_ns: AtomicU64 = AtomicU64::new(0);

/// The most arguments the game gets, `argv[0]` included.
const ARGS: usize = 63;
static mut GAME_ARGV: [*mut c_char; ARGS + 1] = [null_mut(); ARGS + 1];
static GAME_ARGC: AtomicU64 = AtomicU64::new(0);

/// The game's arguments: "game", what follows "--" on the command line, then `DM_GAME_ARGS_ADD`'s words
/// (the app's engine settings).
fn game_args(given: &[CString]) -> Vec<CString> {
    let mut args = vec![c"game".to_owned()];
    args.extend_from_slice(given);
    if let Some(size) = output::wanted() {
        let own = output::arguments(size);
        log!("game window: {}", own.join(" "));
        args.extend(own.into_iter().filter_map(|a| CString::new(a).ok()));
    }
    args.truncate(ARGS);
    if let Some(add) = env::non_empty("DM_GAME_ARGS_ADD") {
        let words = add.split([' ', '\t']).filter(|w| !w.is_empty()).filter_map(|w| CString::new(w).ok());
        args.extend(words.take(ARGS - args.len()));
        log!("game arguments added: {add}");
    }
    args
}

/// The main guest thread: what the SDK's `nn::init::Start` does, in its order.
unsafe extern "C" fn guest_main() {
    guest_thread_init();
    guest_gate_stack(0); // the guest runs on this thread's own stack: its SVCs get a stack of their own
    let main_thread = svc_thread_main_init();
    let symbol = |name: &CStr| {
        let p = loader::guest_sym(name.as_ptr());
        if p.is_null() {
            die!("missing symbol {}", name.to_string_lossy());
        }
        p
    };
    let call = |name: &CStr| std::mem::transmute::<*mut c_void, unsafe extern "C" fn()>(symbol(name))();
    let call1 = |name: &CStr, a: u64| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(u64)>(symbol(name))(a);
    // __nnmusl_init_locks makes the stdio locks recursive; without it putc deadlocks on itself
    call(c"_init_libc0");
    log!(">>> nnosInitialize");
    std::mem::transmute::<*mut c_void, unsafe extern "C" fn(u64, u64)>(symbol(c"nnosInitialize"))(u64::from(main_thread), 0);
    call(c"_init_libc1");
    log!(">>> nninitInitializeSdkModule");
    call(c"nninitInitializeSdkModule");
    // The arguments are in place before nninitStartup, as on hardware: Unreal reads its memory
    // options there
    call1(c"_ZN2nn2os11SetHostArgcEi", GAME_ARGC.load(Relaxed));
    call1(c"_ZN2nn2os11SetHostArgvEPPc", (&raw mut GAME_ARGV) as u64);
    log!(">>> nninitStartup");
    call(c"nninitStartup");
    call(c"_init_libc2");
    loader::run_inits(); // rtld's part: the modules' global constructors
    log!(">>> nnMain");
    call(c"nnMain");
    log!("nnMain returned");
}

/// Everything before the guest runs. `args` are the command line's: the pack's folder, module names
/// (none: the game's three), and after "--" the game's arguments.
unsafe fn preload(args: &[CString]) {
    let age = plat_process_age_ns();
    let mono = now_ns();
    g_t0_ns.store(if age > 0 { mono - age as u64 } else { mono }, Relaxed);
    let on = |name| env::is_set(name) as c_int;
    g_flag = Flags { thr: on("DM_THR"), svc: on("DM_SVC"), fs: on("DM_FS"), dbg: on("DM_DBG"), imports: 0, bootprof: 0 };
    let Some(dir) = args.get(1) else { die!("usage: dmhost <dir> [mod...] [-- game arguments...]") };
    // the game's files, the RomFS archives and save transactions share the open file limit
    let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    if libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) == 0 && limit.rlim_cur < 4096 {
        let was = limit.rlim_cur;
        limit.rlim_cur = limit.rlim_max.min(4096);
        if libc::setrlimit(libc::RLIMIT_NOFILE, &limit) != 0 {
            log!("open file limit {was} could not be raised");
        }
    }
    crash_install();
    log_build();
    plat_on_signal(libc::SIGTERM, on_sigterm, null_mut()); // the exit is wrapped up on an ordinary thread
    crash_set_dump_hook(svc_thread_dump); // guest threads' state on a crash
    crash_set_thread_line(svc_thread_crashed); // and which thread crashed

    let split = args.iter().position(|a| a.as_c_str() == c"--").unwrap_or(args.len());
    let mut names: Vec<String> = args[2.min(split)..split].iter().map(|a| a.to_string_lossy().into_owned()).collect();
    if names.is_empty() {
        names = profile::MODULES.map(String::from).to_vec();
    }
    let game = game_args(&args[(split + 1).min(args.len())..]);
    GAME_ARGC.store(game.len() as u64, Relaxed);
    let argv = (&raw mut GAME_ARGV).cast::<*mut c_char>();
    for (i, a) in game.into_iter().enumerate() {
        *argv.add(i) = a.into_raw(); // the game keeps them
    }

    loader::load(&dir.to_string_lossy(), &names);
    // asked here first, on the one thread, so that their lines are in the start-up log
    loader::dm_sdk_major();
    loader::dm_sdk_ounce();
    hid_keys_init();
    dm_ue_malloc_install();
}

/// Which build this is: the commit the app stamped, the NVN shader chain, the game.
unsafe fn log_build() {
    let mut commit: [c_char; 64] = [0; 64];
    plat_build_commit(commit.as_mut_ptr(), commit.len());
    let commit = if commit[0] == 0 { "not recorded".into() } else { CStr::from_ptr(commit.as_ptr()).to_string_lossy() };
    let header = include_str!("../../../legacy/dm/gfx/nvn/dmsh_chain.h");
    let chain = header.split_once("#define DMSH_CHAIN \"").and_then(|(_, r)| r.split_once('"')).map_or("?", |c| c.0);
    log!("build: commit {commit}, shader chain {chain}, profile {}", profile::TITLE_ID);
}

/// The C `main`: `front::run_host` calls it on the app's host thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn main(argc: c_int, argv: *const *const c_char) -> c_int {
    let args: Vec<CString> = (0..argc.max(0) as usize).map(|i| CStr::from_ptr(*argv.add(i)).to_owned()).collect();
    preload(&args);
    front_run(guest_main);
    0
}

// ---- the end ----

unsafe extern "C" fn exit_now(_: *mut c_void) {
    log!("[RED] graceful exit not done in 1.5 seconds, exiting at once");
    libc::_exit(0);
}

/// Stops the sound and the graphics (which waits for the GPU) and ends the process with status 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dm_host_shutdown(why: *const c_char) {
    static ONCE: AtomicBool = AtomicBool::new(false);
    if ONCE.swap(true, SeqCst) {
        return;
    }
    let start = now_ns();
    diag_flush_repeats(1); // the game log's pending repeat count first, if its lock is free
    log!("received {}: graceful exit", CStr::from_ptr(why).to_string_lossy());
    plat_after_ns(1_500_000_000, exit_now, null_mut());
    dm_audio_suspend(1);
    crate::gfx::nvn::lifecycle::dm_gfx_suspend(1);
    log!("graceful exit done ({:.3} s)", (now_ns() - start) as f64 / 1e9);
    libc::_exit(0);
}

unsafe extern "C" fn on_sigterm(_: *mut c_void) {
    dm_host_shutdown(c"SIGTERM".as_ptr());
}
