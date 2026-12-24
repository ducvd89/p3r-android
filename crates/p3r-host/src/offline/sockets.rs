//! `nn::socket`: no network. Everything that would reach the socket service fails; eventfds, `Poll` and
//! `Select` work, as they do on a console with no network.

use super::eventfd::{Fail, Table, POLLIN, POLLOUT};
use crate::hle::{NnResult, RES_OK};
use crate::{hle_force, hle_force_big};
use std::cell::Cell;
use std::ffi::{c_char, c_int, c_void};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

unsafe extern "C" {
    // loader.c
    fn guest_sym(name: *const c_char) -> *mut c_void;
    // hle_thread.c
    fn dm_thread_native_wait(entering: c_int);
    fn dm_guest_sleep_ns(ns: i64);
}

// The console's numbers: FreeBSD's ENETDOWN, EAGAIN, EBADF, EINVAL, EMFILE; the C library's are Linux's.
const ENETDOWN: i32 = 50;
const SK_EAGAIN: i32 = 35;
const EBADF: i32 = 9;
const EINVAL: i32 = 22;
const EMFILE: i32 = 24;
const LIBC_EAGAIN: i32 = 11;
/// `EAI_FAIL`.
const EAI_FAIL: c_int = 4;

thread_local! {
    static ERROR: Cell<i32> = const { Cell::new(ENETDOWN) };
}

fn fail() -> c_int {
    ERROR.set(ENETDOWN);
    -1
}

/// -1 with the socket error code and the guest's errno.
fn error(socket: i32, libc: i32) -> c_int {
    static ERRNO: AtomicUsize = AtomicUsize::new(0);
    ERROR.set(socket);
    let mut f = ERRNO.load(Relaxed);
    if f == 0 {
        // SAFETY: a C string.
        f = unsafe { guest_sym(c"__errno_location".as_ptr()) } as usize;
        ERRNO.store(f, Relaxed);
    }
    if f != 0 {
        // SAFETY: the guest C library's __errno_location.
        unsafe { *std::mem::transmute::<usize, unsafe extern "C" fn() -> *mut c_int>(f)() = libc };
    }
    -1
}

static FDS: Mutex<Table> = Mutex::new(Table::new());
static CHANGED: Condvar = Condvar::new(); // on every change of a counter

fn fds() -> MutexGuard<'static, Table> {
    FDS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Waits for a change of any counter, at most `ms` in slices of 100 (< 0: one slice); false when the time
/// is up. A native wait of the game's thread, so a stop of all threads need not catch it in game code; it
/// is left without the lock held, as a thread paused there parks.
fn wait(guard: MutexGuard<'static, Table>, ms: i64) -> (MutexGuard<'static, Table>, bool) {
    let slice = Duration::from_millis(if (0..=100).contains(&ms) { ms as u64 } else { 100 });
    // SAFETY: entered and left in pairs.
    unsafe { dm_thread_native_wait(1) };
    let (guard, timeout) = CHANGED.wait_timeout(guard, slice).unwrap_or_else(PoisonError::into_inner);
    drop(guard);
    // SAFETY: as above.
    unsafe { dm_thread_native_wait(0) };
    (fds(), !timeout.timed_out())
}

/// A wait on nothing: the timeout passes and nothing is ready. An endless one returns after 100 ms, since
/// a thread inside a host call pauses for the garbage collector or a shutdown only once it returns.
fn idle(ms: i64) -> c_int {
    let ms = if ms < 0 { 100 } else { ms };
    // SAFETY: a native wait around a sleep.
    unsafe {
        dm_thread_native_wait(1);
        dm_guest_sleep_ns(ms.saturating_mul(1_000_000));
        dm_thread_native_wait(0);
    }
    0
}

// ---------- eventfd ----------

hle_force!(c"_ZN2nn6socket7EventFdEmNS0_12EventFdFlagsE", c"eventfd: a local counter", fn event_fd(count: u64, flags: c_int) -> c_int {
    let Some(fd) = fds().open(count, flags) else {
        log!("[RED] eventfd: more than {} open", super::eventfd::MAX);
        return error(EMFILE, EMFILE);
    };
    static ONCE: AtomicBool = AtomicBool::new(false);
    if !ONCE.swap(true, Relaxed) {
        log!("eventfd: served by the host (first: descriptor {fd}, flags {flags:#x})");
    }
    fd
});

/// Repeats `op` while it would block on a blocking descriptor.
fn blocking<T>(mut op: impl FnMut(&mut Table) -> Result<T, Fail>) -> Result<T, c_int> {
    let mut t = fds();
    loop {
        match op(&mut t) {
            Ok(v) => {
                CHANGED.notify_all();
                return Ok(v);
            }
            Err(Fail::Block { nonblock: false }) => t = wait(t, -1).0,
            Err(Fail::Block { nonblock: true }) => return Err(error(SK_EAGAIN, LIBC_EAGAIN)),
            Err(Fail::Bad) => return Err(error(EBADF, EBADF)),
            Err(Fail::Invalid) => return Err(error(EINVAL, EINVAL)),
        }
    }
}

hle_force!(c"_ZN2nn6socket11EventFdReadEiPm", c"eventfd: takes the counter", fn event_fd_read(fd: c_int, out: *mut u64) -> c_int {
    match blocking(|t| t.read(fd)) {
        Ok(v) => {
            // SAFETY: NULL or the game's value.
            unsafe { if !out.is_null() { out.write(v) } };
            0
        }
        Err(e) => e,
    }
});
hle_force!(c"_ZN2nn6socket12EventFdWriteEim", c"eventfd: adds to the counter", fn event_fd_write(fd: c_int, v: u64) -> c_int {
    blocking(|t| t.write(fd, v)).map_or_else(|e| e, |()| 0)
});

// ---------- Poll and Select ----------

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}
const _: () = assert!(size_of::<PollFd>() == 8 && std::mem::offset_of!(PollFd, revents) == 6);

/// Eventfds are waited on. A descriptor the host never made reports no event at the timeout, as a quiet
/// socket does: a game takes a failure here as fatal.
///
/// # Safety
/// `p` points at `n` of the caller's `pollfd`s.
unsafe fn poll(p: *mut PollFd, n: usize, ms: c_int) -> c_int {
    let mut t = fds();
    let mut any = false;
    for i in 0..n {
        // SAFETY: the caller's array.
        let e = unsafe { p.add(i).read() };
        if e.fd >= 0 && t.is_open(e.fd) {
            any = true;
        } else if e.fd >= 0 {
            static ONCE: AtomicBool = AtomicBool::new(false);
            if !ONCE.swap(true, Relaxed) {
                log!("socket: Poll of {n} descriptors with one the host never made (fd {}, events {:#x}; {ms} ms): nothing ready at the timeout", e.fd, e.events);
            }
        }
    }
    if !any {
        drop(t);
        for i in 0..n {
            // SAFETY: as above.
            unsafe { (*p.add(i)).revents = 0 };
        }
        return idle(ms.into());
    }
    let mut left = i64::from(ms);
    loop {
        let mut ready = 0;
        for i in 0..n {
            // SAFETY: as above.
            let e = unsafe { &mut *p.add(i) };
            e.revents = t.ready(e.fd, e.events);
            ready += c_int::from(e.revents != 0);
        }
        if ready != 0 || left == 0 {
            return ready;
        }
        let changed;
        (t, changed) = wait(t, left);
        if !changed {
            return ready;
        }
        if left > 0 {
            left = (left - 100).max(0);
        }
    }
}

/// `fd_set` is 1024 bits, `timeval` {i64 seconds, i64 microseconds}.
///
/// # Safety
/// Each set is NULL or holds `nfds` bits, and `tv` is NULL or a `timeval`.
unsafe fn select(nfds: c_int, sets: [*mut u64; 3], tv: *const [i64; 2]) -> c_int {
    let nfds = nfds.clamp(0, 1024);
    let bit = |set: *mut u64, fd: i32| {
        // SAFETY: fd < nfds, within the set.
        unsafe { (set.add(fd as usize >> 6), 1u64 << (fd & 63)) }
    };
    let mut wanted: Vec<(usize, PollFd)> = Vec::new();
    {
        let mut t = fds();
        for (k, &set) in sets.iter().enumerate().filter(|(_, s)| !s.is_null()) {
            for fd in 0..nfds {
                let (word, mask) = bit(set, fd);
                // SAFETY: as above.
                if unsafe { word.read() } & mask != 0 {
                    if !t.is_open(fd) {
                        return fail();
                    }
                    wanted.push((k, PollFd { fd, events: [POLLIN, POLLOUT, 0][k], revents: 0 }));
                }
            }
        }
    }
    // SAFETY: NULL or the caller's timeval.
    let ms = unsafe { tv.as_ref() }.map_or(-1, |t| t[0].wrapping_mul(1000).wrapping_add(t[1] / 1000));
    if wanted.is_empty() {
        return idle(ms);
    }
    let mut p: Vec<PollFd> = wanted.iter().map(|w| w.1).collect();
    // SAFETY: the vector's own length.
    let got = unsafe { poll(p.as_mut_ptr(), p.len(), ms as c_int) };
    for &(k, e) in &wanted {
        let (word, mask) = bit(sets[k], e.fd);
        // SAFETY: as above.
        unsafe { word.write(word.read() & !mask) };
    }
    for (&(k, _), e) in wanted.iter().zip(&p) {
        if e.revents != 0 {
            let (word, mask) = bit(sets[k], e.fd);
            // SAFETY: as above.
            unsafe { word.write(word.read() | mask) };
        }
    }
    got
}

macro_rules! polls {
    ($($sym:literal $name:ident)+) => {$(
        hle_force!($sym, c"Poll: eventfds are waited on", fn $name(p: *mut PollFd, n: usize, ms: c_int) -> c_int {
            // SAFETY: the game's array.
            unsafe { poll(p, n, ms) }
        });
    )+};
}
polls! {
    c"_ZN2nn6socket4PollEP6pollfdmi" poll_plain
    c"_ZN2nn6socket4PollEPNS0_6PollFdEmi" poll_nn
    c"nnsocketPoll" poll_c
}
macro_rules! selects {
    ($($sym:literal $name:ident)+) => {$(
        hle_force_big!($sym, c"Select: eventfds are waited on", fn $name(n: c_int, r: *mut u64, w: *mut u64, e: *mut u64, tv: *const [i64; 2]) -> c_int {
            // SAFETY: the game's sets and timeval.
            unsafe { select(n, [r, w, e], tv) }
        });
    )+};
}
selects! {
    c"_ZN2nn6socket6SelectEiP6fd_setS2_S2_P7timeval" select_plain
    c"_ZN2nn6socket6SelectEiPNS0_5FdSetES2_S2_PNS0_7TimeValE" select_nn
}

// ---------- the rest of the socket service ----------

answer! { c"no session: the library only starts and stops"; NnResult = RES_OK;
    c"_ZN2nn6socket10InitializeEPvmmi" initialize
    c"_ZN2nn6socket8internal10InitializeEi" initialize_internal
    c"_ZN2nn6socket8FinalizeEv" finalize
}

// nn::socket's own types: -1 and ENETDOWN.
answer! { c"socket service: offline"; c_int = fail();
    c"_ZN2nn6socket6SocketENS0_6FamilyENS0_4TypeENS0_8ProtocolE" socket
    c"_ZN2nn6socket4BindEiPKNS0_8SockAddrEj" bind
    c"_ZN2nn6socket7ConnectEiPKNS0_8SockAddrEj" connect
    c"_ZN2nn6socket6ListenEii" listen
    c"_ZN2nn6socket6AcceptEiPNS0_8SockAddrEPj" accept
    c"_ZN2nn6socket11GetPeerNameEiPNS0_8SockAddrEPj" peer_name
    c"_ZN2nn6socket11GetPeerNameEiP8sockaddrPj" peer_name_plain
    c"_ZN2nn6socket11GetSockNameEiPNS0_8SockAddrEPj" sock_name
    c"_ZN2nn6socket10GetSockOptEiNS0_5LevelENS0_6OptionEPvPj" get_sock_opt
    c"_ZN2nn6socket10SetSockOptEiNS0_5LevelENS0_6OptionEPKvj" set_sock_opt
    c"_ZN2nn6socket8ShutdownEiNS0_14ShutdownMethodE" shutdown
    c"_ZN2nn6socket17ResolverGetOptionEPNS0_14ResolverOptionENS0_17ResolverOptionKeyE" resolver_get
    c"_ZN2nn6socket17ResolverSetOptionERKNS0_14ResolverOptionE" resolver_set
    c"nnsocketSocket" c_socket
    c"nnsocketBind" c_bind
    c"nnsocketConnect" c_connect
    c"nnsocketGetPeerName" c_peer_name
    c"nnsocketGetSockName" c_sock_name
    c"nnsocketGetSockOpt" c_get_sock_opt
    c"nnsocketSetSockOpt" c_set_sock_opt
    c"nnsocketResolverGetOption" c_resolver_get
    c"nnsocketResolverSetOption" c_resolver_set
}
answer! { c"socket service: offline"; i64 = fail().into();
    c"_ZN2nn6socket4ReadEiPvm" read
    c"_ZN2nn6socket5WriteEiPKvm" write
    c"_ZN2nn6socket4RecvEiPvmNS0_7MsgFlagE" recv
    c"_ZN2nn6socket8RecvFromEiPvmNS0_7MsgFlagEPNS0_8SockAddrEPj" recv_from
    c"_ZN2nn6socket4SendEiPKvmNS0_7MsgFlagE" send
    c"nnsocketRecv" c_recv
    c"nnsocketSend" c_send
}
// The plain sockaddr and int overloads: -1, the error code left as it is.
answer! { c"socket service: offline"; c_int = -1;
    c"_ZN2nn6socket6SocketEiii" socket_plain
    c"_ZN2nn6socket8ShutdownEii" shutdown_plain
    c"_ZN2nn6socket4BindEiPK8sockaddrj" bind_plain
    c"_ZN2nn6socket7ConnectEiPK8sockaddrj" connect_plain
    c"_ZN2nn6socket6AcceptEiP8sockaddrPj" accept_plain
    c"_ZN2nn6socket11GetSockNameEiP8sockaddrPj" sock_name_plain
    c"_ZN2nn6socket10GetSockOptEiiiPvPj" get_sock_opt_plain
    c"_ZN2nn6socket10SetSockOptEiiiPKvj" set_sock_opt_plain
    c"_ZN2nn6socket5FcntlEiiz" fcntl_plain
    c"_ZN2nn6socket5IoctlEijPvm" ioctl
    c"_ZN2nn6socket5IoctlEiNS0_12IoctlCommandEPvm" ioctl_command
    c"nnsocketAccept" c_accept
    c"nnsocketListen" c_listen
    c"nnsocketShutdown" c_shutdown
    c"nnsocketRecvMsg" c_recv_msg
    c"nnsocketSendMsg" c_send_msg
}
answer! { c"socket service: offline"; i64 = -1;
    c"_ZN2nn6socket6SendToEiPKvmiPK8sockaddrj" send_to_plain
    c"_ZN2nn6socket6SendToEiPKvmNS0_7MsgFlagEPKNS0_8SockAddrEj" send_to
    c"_ZN2nn6socket8RecvFromEiPvmiP8sockaddrPj" recv_from_plain
    c"_ZN2nn6socket4RecvEiPvmi" recv_plain
    c"_ZN2nn6socket4SendEiPKvmi" send_plain
}

hle_force!(c"_ZN2nn6socket5CloseEi", c"closes an eventfd", fn close(fd: c_int) -> c_int {
    if fds().close(fd) { 0 } else { fail() }
});
hle_force!(c"nnsocketClose", c"closes an eventfd", fn c_close(fd: c_int) -> c_int {
    if fds().close(fd) { 0 } else { fail() }
});
fn do_fcntl(fd: c_int, cmd: c_int, arg: i64) -> c_int {
    match fds().fcntl(fd, cmd, arg) {
        Ok(v) => v,
        Err(Fail::Invalid) => error(EINVAL, EINVAL),
        Err(_) => fail(),
    }
}
hle_force!(c"_ZN2nn6socket5FcntlEiNS0_12FcntlCommandEz", c"an eventfd's flags", fn fcntl(fd: c_int, cmd: c_int, arg: i64) -> c_int {
    do_fcntl(fd, cmd, arg)
});
hle_force!(c"nnsocketFcntl", c"an eventfd's flags", fn c_fcntl(fd: c_int, cmd: c_int, arg: i64) -> c_int {
    do_fcntl(fd, cmd, arg)
});

// Error codes: the host's own per thread; the plain GetLastErrno is always ENETDOWN.
answer! { c"the socket error code"; c_int = ERROR.get();
    c"_ZN2nn6socket12GetLastErrorEv" last_error
    c"nnsocketGetLastErrno" c_last_errno
}
answer! { c"offline: ENETDOWN"; c_int = ENETDOWN; c"_ZN2nn6socket12GetLastErrnoEv" last_errno }
hle_force!(c"nnsocketSetLastErrno", c"the socket error code", fn c_set_last_errno(e: c_int) {
    ERROR.set(e);
});

// Name resolution fails.
fn no_address(out: *mut *mut c_void) -> c_int {
    // SAFETY: NULL or the game's list pointer.
    unsafe { if !out.is_null() { out.write(std::ptr::null_mut()) } };
    EAI_FAIL
}
macro_rules! lookups {
    ($($sym:literal $name:ident)+) => {$(
        hle_force!($sym, c"name resolution: EAI_FAIL", fn $name(_host: *const c_char, _service: *const c_char, _hint: *const c_void, out: *mut *mut c_void) -> c_int {
            no_address(out)
        });
    )+};
}
lookups! {
    c"_ZN2nn6socket11GetAddrInfoEPKcS2_PKNS0_8AddrInfoEPPS3_" addr_info
    c"_ZN2nn6socket11GetAddrInfoEPKcS2_PK8addrinfoPPS3_" addr_info_plain
    c"nnsocketGetAddrInfo" c_addr_info
    c"nnsocketGetAddrInfoWithOptions" c_addr_info_options
}
answer! { c"pairs with GetAddrInfo";
    c"_ZN2nn6socket12FreeAddrInfoEPNS0_8AddrInfoE" free_addr_info
    c"_ZN2nn6socket12FreeAddrInfoEP8addrinfo" free_addr_info_plain
    c"nnsocketFreeAddrInfo" c_free_addr_info
}
answer! { c"resolver error text"; *const c_char = c"network unavailable".as_ptr();
    c"_ZN2nn6socket11GAIStrErrorENS0_7AiErrnoE" gai_error
    c"nnsocketGAIStrError" c_gai_error
}
answer! { c"name resolution: NULL"; *const c_void = { fail(); std::ptr::null() };
    c"_ZN2nn6socket16GetHostEntByNameEPKc" host_by_name
    c"nnsocketGetHostByNameWithOptions" c_host_by_name
}
