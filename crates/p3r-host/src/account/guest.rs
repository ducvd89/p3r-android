//! `nn::account` as the game calls it. Online accounts are not there: every request fails, and the
//! completion event a request would signal fires at once.

use super::{save_dir, Uid, Users, USERS_MAX};
use crate::hle::{NnResult, RES_FAIL, RES_OK};
use crate::{env, hle_force, hle_force_big};
use std::ffi::{c_char, c_int, c_void, CStr};
use std::sync::OnceLock;

/// `nn::account::UserHandle`. The third word is the SDK's session object: a marker here, never read, since
/// a game may hand in a handle it built itself.
#[repr(C)]
struct UserHandle([u64; 3]);
const _: () = assert!(size_of::<UserHandle>() == 24);
const HANDLE_MAGIC: u64 = 0x5553_4552_484e_444c;
/// Account module 124, description 1: the user selector was cancelled.
const RES_CANCELLED: NnResult = 124 | (1 << 9);

unsafe extern "C" {
    // hle_thread.c
    fn hle_signal_system_event(g: *mut c_void);
    // app_state/guest.rs
    fn dm_applet_enter(name: *const c_char);
    fn dm_applet_leave();
    // plat/front_android.c: the index picked, -1 cancelled, -2 no picker
    fn front_user_select(names: *const *const c_char, offered: *const c_int, n: c_int, def: c_int) -> c_int;
}

fn users() -> &'static Users {
    static USERS: OnceLock<Users> = OnceLock::new();
    USERS.get_or_init(|| {
        let list = env::get("DM_USERS");
        let u = Users::parse(list.as_deref(), env::non_empty("DM_USER").as_deref());
        if u.list.len() > 1 || list.is_some() {
            let s = &u.list[u.start];
            log!(
                "account: {} user(s), the game starts with {} ({})",
                u.list.len(),
                String::from_utf8_lossy(s.name_bytes()),
                s.uid.hex()
            );
        }
        u
    })
}

/// The save folder of the user `uid` points at, under `base` (hle_fs.c). 1 when it is `base`.
#[unsafe(no_mangle)]
pub extern "C" fn dm_account_save_dir(uid: *const Uid, base: *const c_char, out: *mut c_char, cap: usize) -> c_int {
    // SAFETY: the caller's `base` is a C string, `uid` is NULL or a Uid, and `out` holds `cap` bytes.
    unsafe {
        let (dir, is_base) = save_dir((!uid.is_null()).then(|| uid.read()), CStr::from_ptr(base).to_bytes());
        if cap > 0 {
            crate::cstr::put(std::slice::from_raw_parts_mut(out.cast(), cap), &dir);
        }
        c_int::from(is_base)
    }
}

/// How many users there are (hle_fs.c frees a save's mount name on Unmount only with more than one).
#[unsafe(no_mangle)]
pub extern "C" fn dm_account_users() -> c_int {
    users().list.len() as c_int
}

// The users.

hle_force_big!(c"_ZN2nn7account10InitializeEv", c"the host keeps the launcher's users", fn init() {
    users();
});

// The open users: the one the game starts with.
hle_force!(c"_ZN2nn7account13ListOpenUsersEPiPNS0_3UidEi", c"open users: the one the game starts with", fn list_open_users(n: *mut c_int, out: *mut Uid, max: c_int) -> NnResult {
    let u = users();
    // SAFETY: the game's count and array of `max` users.
    unsafe {
        *n = 0;
        if max > 0 && !out.is_null() {
            out.write(u.list[u.start].uid);
            *n = 1;
        }
    }
    RES_OK
});

fn list_all(n: *mut c_int, out: *mut Uid, max: c_int) -> NnResult {
    let count = if out.is_null() { 0 } else { users().list.len().min(max.max(0) as usize) };
    for (k, u) in users().list.iter().take(count).enumerate() {
        // SAFETY: the game's array holds `max` users.
        unsafe { out.add(k).write(u.uid) };
    }
    // SAFETY: the game's count.
    unsafe { *n = count as c_int };
    RES_OK
}
hle_force!(c"_ZN2nn7account12ListAllUsersEPiPNS0_3UidEi", c"all the launcher's users", fn list_all_users(n: *mut c_int, out: *mut Uid, max: c_int) -> NnResult {
    list_all(n, out, max)
});
hle_force!(c"_ZN2nn7account18ListQualifiedUsersEPiPNS0_3UidEi", c"every user is qualified", fn list_qualified(n: *mut c_int, out: *mut Uid, max: c_int) -> NnResult {
    list_all(n, out, max)
});

// UserSelectionSettings: 8 Uids not to offer at 0, isSkipEnabled at 0x80 (one user to offer is taken
// without showing the selector).
hle_force_big!(c"_ZN2nn7account16ShowUserSelectorEPNS0_3UidERKNS0_21UserSelectionSettingsE", c"user selector: the launcher's picker", fn show_selector(out: *mut Uid, settings: *const u8) -> NnResult {
    // SAFETY: a C string; left again on every path below.
    unsafe { dm_applet_enter(c"user selector".as_ptr()) };
    let r = select(out, settings);
    // SAFETY: pairs with the enter above.
    unsafe { dm_applet_leave() };
    r
});

fn select(out: *mut Uid, settings: *const u8) -> NnResult {
    let u = users();
    let n = u.list.len();
    let mut offered = [true; USERS_MAX];
    let mut skip = false;
    if !settings.is_null() {
        // SAFETY: the game's settings structure.
        let (excluded, s) = unsafe { (settings.cast::<[Uid; 8]>().read_unaligned(), *settings.add(0x80)) };
        for (o, user) in offered.iter_mut().zip(&u.list) {
            *o = !excluded.iter().any(|x| !x.is_zero() && *x == user.uid);
        }
        skip = s != 0;
    }
    let offered = &offered[..n];
    let pick = match u.choose(offered, skip) {
        Err(()) => {
            log!("account: user selector: every user is on the game's list of users not to offer: cancelled");
            return RES_CANCELLED;
        }
        Ok(Some(k)) => Some(k),
        Ok(None) => {
            let mut names = [[0u8; 33]; USERS_MAX];
            for (to, user) in names.iter_mut().zip(&u.list) {
                *to = user.name;
            }
            let ptrs: [*const c_char; USERS_MAX] = std::array::from_fn(|k| names[k].as_ptr().cast());
            let flags: [c_int; USERS_MAX] = std::array::from_fn(|k| c_int::from(k < n && offered[k]));
            // SAFETY: arrays of `n` entries that outlive the call.
            let r = unsafe { front_user_select(ptrs.as_ptr(), flags.as_ptr(), n as c_int, u.start as c_int) };
            // No picker: the starting user, else one the game offers
            let r = if r == -2 { if offered[u.start] { Some(u.start) } else { offered.iter().rposition(|&o| o) } } else { usize::try_from(r).ok() };
            r.filter(|&k| k < n && offered[k])
        }
    };
    let Some(k) = pick else {
        log!("account: user selector cancelled");
        return RES_CANCELLED;
    };
    let count = offered.iter().filter(|&&o| o).count();
    log!("account: user selector: {} ({count} of {n} offered)", String::from_utf8_lossy(u.list[k].name_bytes()));
    // SAFETY: the game's Uid.
    unsafe { out.write(u.list[k].uid) };
    RES_OK
}

// No user was opened by the system: the game opens the preselected one itself.
hle_force!(c"_ZN2nn7account12PopOpenUsersEPiPNS0_10UserHandleEi", c"no user opened by the system", fn pop_open(n: *mut c_int) {
    // SAFETY: the game's count.
    unsafe { *n = 0 };
});
hle_force!(c"_ZN2nn7account13PushOpenUsersEv", c"no next program to hand users to", fn push_open() {});

/// # Safety
/// `h` is the game's handle.
unsafe fn open(h: *mut UserHandle, uid: Uid) {
    // SAFETY: the caller's promise.
    unsafe { h.write(UserHandle([uid.0[0], uid.0[1], HANDLE_MAGIC])) };
}
// Returns bool.
hle_force!(c"_ZN2nn7account22TryOpenPreselectedUserEPNS0_10UserHandleE", c"the preselected user: DM_USER", fn try_open_preselected(h: *mut UserHandle) -> u32 {
    let u = users();
    // SAFETY: the game's handle.
    unsafe { open(h, u.list[u.start].uid) };
    1
});
hle_force!(c"_ZN2nn7account8OpenUserEPNS0_10UserHandleERKNS0_3UidE", c"open user: the handle holds the Uid", fn open_user(h: *mut UserHandle, uid: *const Uid) -> NnResult {
    // SAFETY: the game's handle and Uid.
    unsafe { open(h, uid.read()) };
    RES_OK
});
// The SDK's accessor copies the handle's first 16 bytes and never reads the third word.
hle_force!(c"_ZN2nn7account9GetUserIdEPNS0_3UidERKNS0_10UserHandleE", c"the Uid in the handle", fn get_user_id(out: *mut Uid, h: *const Uid) -> NnResult {
    // SAFETY: the game's Uid and handle, whose start is a Uid.
    unsafe { out.write(h.read()) };
    RES_OK
});
hle_force!(c"_ZN2nn7account9CloseUserERKNS0_10UserHandleE", c"the handle holds no session", fn close_user() {});

// nn::account::Nickname = char name[33]; an unknown user gets the starting user's.
hle_force!(c"_ZN2nn7account11GetNicknameEPNS0_8NicknameERKNS0_3UidE", c"the user's name in DM_USERS", fn get_nickname(nick: *mut [u8; 33], uid: *const Uid) -> NnResult {
    let u = users();
    // SAFETY: the game's Uid (NULL is no user) and Nickname.
    unsafe {
        let k = (!uid.is_null()).then(|| u.index(uid.read())).flatten().unwrap_or(u.start);
        nick.write(u.list[k].name);
    }
    RES_OK
});
hle_force!(c"_ZN2nn7account12GetUserCountEPi", c"user count", fn get_user_count(n: *mut c_int) -> NnResult {
    // SAFETY: the game's count.
    unsafe { *n = users().list.len() as c_int };
    RES_OK
});
hle_force!(c"_ZN2nn7account16GetUserExistenceEPbRKNS0_3UidE", c"one of DM_USERS", fn user_existence(out: *mut u8, uid: *const Uid) -> NnResult {
    // SAFETY: the game's bool and Uid.
    unsafe { *out = u8::from(!uid.is_null() && users().index(uid.read()).is_some()) };
    RES_OK
});

// Online: no network service account, no Nintendo Account. Requests fail; their event is already
// signalled, so a game that waits for it goes on to the failure.

macro_rules! fails {
    ($($sym:literal $name:ident)*) => {$(
        hle_force!($sym, c"online account: not there", fn $name() -> NnResult { RES_FAIL });
    )*};
}
fails! {
    c"_ZN2nn7account36EnsureNetworkServiceAccountAvailableERKNS0_10UserHandleE" ensure_nsa
    c"_ZN2nn7account26GetNetworkServiceAccountIdEPNS0_23NetworkServiceAccountIdERKNS0_10UserHandleE" get_nsa_id
    c"_ZN2nn7account44EnsureNetworkServiceAccountIdTokenCacheAsyncEPNS0_12AsyncContextERKNS0_10UserHandleE" ensure_token_async
    c"_ZN2nn7account41CreateNintendoAccountAuthorizationRequestEPNS0_42NintendoAccountAuthorizationRequestContextERKNS0_10UserHandleERKNS0_45NintendoAccountAuthorizationRequestParametersEPvm" na_create
    c"_ZN2nn7account12AsyncContext9GetResultEv" context_result
    c"_ZN2nn7account42NintendoAccountAuthorizationRequestContext34GetResultWithInteractionIfRequiredEv" na_result
}
// (length*, buffer, size): length 0.
macro_rules! no_text {
    ($($sym:literal $name:ident)*) => {$(
        hle_force!($sym, c"online account: nothing to give", fn $name(_this: *mut c_void, n: *mut u64) -> NnResult {
            // SAFETY: NULL or the game's length.
            unsafe { if !n.is_null() { *n = 0 } };
            RES_FAIL
        });
    )*};
}
no_text! {
    c"_ZN2nn7account42NintendoAccountAuthorizationRequestContext10GetIdTokenEPmPcm" na_id_token
    c"_ZN2nn7account42NintendoAccountAuthorizationRequestContext20GetAuthorizationCodeEPmPcm" na_code
    c"_ZN2nn7account42NintendoAccountAuthorizationRequestContext8GetStateEPmPcm" na_state
}
hle_force!(c"_ZN2nn7account37LoadNetworkServiceAccountIdTokenCacheEPmPcmRKNS0_10UserHandleE", c"online account: no token", fn load_token(n: *mut u64) -> NnResult {
    // SAFETY: NULL or the game's length.
    unsafe { if !n.is_null() { *n = 0 } };
    RES_FAIL
});
hle_force!(c"_ZN2nn7account32IsNetworkServiceAccountAvailableEPbRKNS0_10UserHandleE", c"online account: never available", fn nsa_available(out: *mut u8) -> NnResult {
    // SAFETY: the game's bool.
    unsafe { *out = 0 };
    RES_OK
});

// The request objects hold no host state: constructing and destroying them writes nothing.
macro_rules! nothing {
    ($($sym:literal $name:ident)*) => {$(
        hle_force!($sym, c"async context: no IPC object", fn $name() {});
    )*};
}
nothing! {
    c"_ZN2nn7account12AsyncContextC1Ev" context_new
    c"_ZN2nn7account12AsyncContextD1Ev" context_drop
    c"_ZN2nn7account42NintendoAccountAuthorizationRequestContextC1Ev" na_new
    c"_ZN2nn7account42NintendoAccountAuthorizationRequestContextD1Ev" na_drop
}
macro_rules! done_event {
    ($($sym:literal $name:ident)*) => {$(
        hle_force!($sym, c"completion event: fires at once", fn $name(_this: *mut c_void, ev: *mut c_void) -> NnResult {
            // SAFETY: the game's SystemEvent.
            unsafe { hle_signal_system_event(ev) };
            RES_OK
        });
    )*};
}
done_event! {
    c"_ZN2nn7account12AsyncContext14GetSystemEventEPNS_2os11SystemEventE" context_event
    c"_ZN2nn7account42NintendoAccountAuthorizationRequestContext14GetSystemEventEPNS_2os11SystemEventE" na_event
}
hle_force!(c"_ZN2nn7account12AsyncContext6CancelEv", c"no request to cancel", fn context_cancel() -> NnResult { RES_OK });
hle_force!(c"_ZN2nn7account12AsyncContext7HasDoneEPb", c"always done", fn context_done(_this: *mut c_void, done: *mut u8) -> NnResult {
    // SAFETY: the game's bool.
    unsafe { *done = 1 };
    RES_OK
});
hle_force!(c"_ZN2nn7account12AsyncContextaSEOS1_", c"move assignment: no host state", fn context_move(this: *mut c_void) -> *mut c_void { this });
