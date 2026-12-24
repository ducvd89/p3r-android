//! The take-overs of `nn::sf::hipc` where the SDK would reach the kernel.

use super::*;
use crate::hle::{NnResult, RES_FAIL, RES_OK};
use crate::{hle_force, hle_force_big};
use std::ffi::{c_char, CStr};
use std::sync::{Mutex, MutexGuard, PoisonError};

static TABLE: Mutex<Sessions> = Mutex::new(Sessions::new());

fn table() -> MutexGuard<'static, Sessions> {
    TABLE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn opened(handle: Option<u32>) -> u32 {
    handle.unwrap_or_else(|| die!("sf: too many host service sessions"))
}

hle_force!(c"_ZN2nn2sf4hipc31InitializeHipcServiceResolutionEv", c"the host resolves the names it serves", fn init_resolution() -> NnResult { RES_OK });
hle_force!(c"_ZN2nn2sf4hipc29FinalizeHipcServiceResolutionEv", c"service name resolution", fn finalize_resolution() {});

hle_force_big!(c"_ZN2nn2sf4hipc20ConnectToHipcServiceEPNS_3svc6HandleEPKc", c"a host session for the services served", fn connect(out: *mut u32, name: *const c_char) -> NnResult {
    // SAFETY: the SDK's service name.
    let name = unsafe { CStr::from_ptr(name) }.to_bytes();
    let Some(service) = served(name) else {
        log!("[RED] sf: the game connects to service {} itself, which the host does not serve", String::from_utf8_lossy(&name[..name.len().min(8)]));
        return 0xe15; // sm ResultNotRegistered
    };
    let h = opened(table().open(service, false));
    log!("sf: {service} → host session {h:#x}");
    // SAFETY: the SDK's handle.
    unsafe { out.write(h) };
    RES_OK
});

hle_force!(c"_ZN2nn2sf4hipc24CloseClientSessionHandleENS_3svc6HandleE", c"close a host session", fn close(h: u32) {
    if !table().close(h) {
        log!("[RED] sf: CloseClientSessionHandle on {h:#x}, not a host session");
    }
});

fn refuse(what: &str, h: u32) -> NnResult {
    log!("[RED] sf: {what} on {h:#x}, not a host session");
    RES_FAIL
}

// Control requests. No pointer buffer: the host reads descriptors in place.
hle_force!(c"_ZN2nn2sf4hipc6client22QueryPointerBufferSizeEPtNS_3svc6HandleE", c"pointer buffer size 0", fn pointer_buffer_size(out: *mut u16, h: u32) -> NnResult {
    if table().get(h).is_none() {
        return refuse("QueryPointerBufferSize", h);
    }
    // SAFETY: the SDK's out parameter.
    unsafe { out.write(0) };
    RES_OK
});
hle_force!(c"_ZN2nn2sf4hipc6client22ConvertSessionToDomainEPNS0_4cmif18CmifDomainObjectIdENS_3svc6HandleE", c"the session becomes domain object 1", fn to_domain(out: *mut u32, h: u32) -> NnResult {
    match table().get(h) {
        Some(s) => s.domain = true,
        None => return refuse("ConvertSessionToDomain", h),
    }
    // SAFETY: the SDK's object ID.
    unsafe { out.write(1) };
    RES_OK
});

fn duplicate(out: *mut u32, h: u32) -> NnResult {
    let Some(new) = table().duplicate(h) else { return refuse("DuplicateSession", h) };
    let new = opened(new);
    // SAFETY: the SDK's handle.
    unsafe { out.write(new) };
    RES_OK
}
hle_force!(c"_ZN2nn2sf4hipc6client16DuplicateSessionEPNS_3svc6HandleES4_", c"a new session to the same service", fn duplicate_session(out: *mut u32, h: u32) -> NnResult {
    duplicate(out, h)
});
hle_force!(c"_ZN2nn2sf4hipc6client18DuplicateSessionExEPNS_3svc6HandleES4_j", c"a new session to the same service", fn duplicate_session_ex(out: *mut u32, h: u32) -> NnResult {
    duplicate(out, h)
});

hle_force_big!(c"_ZN2nn2sf4hipc15SendSyncRequestENS_3svc6HandleEPvm", c"a request on a host session", fn send(h: u32, m: *mut u8, size: u64) -> NnResult {
    let session = table().get(h).map(|s| (s.name, s.domain));
    let Some((name, domain)) = session.filter(|_| size >= 0x40) else {
        log!("[RED] sf: SendSyncRequest on {h:#x} ({size} bytes), not a host session");
        return RES_BAD_HANDLE;
    };
    // SAFETY: the calling thread's message buffer of `size` bytes; no request reaches past 0x2000.
    let request = unsafe { std::slice::from_raw_parts(m, size.min(0x2000) as usize) }.to_vec();
    match answer(&request, size, domain) {
        Reply::Refused(r, why) => {
            if !why.is_empty() {
                log!("[RED] sf: {name}: {why}");
            }
            r
        }
        Reply::Answered { message, command } => {
            // SAFETY: the answer is no longer than the buffer.
            unsafe { std::ptr::copy_nonoverlapping(message.as_ptr(), m, message.len()) };
            if let Some((object, cmd)) = command {
                if table().get(h).is_some_and(|s| s.first(object, cmd)) {
                    log!("sf: {name} object {object} command {cmd}: success, zeroed output");
                }
            }
            RES_OK
        }
    }
});
