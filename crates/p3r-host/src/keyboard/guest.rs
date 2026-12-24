//! `nn::swkbd::ShowKeyboard`, answered by the launcher's text box.

use super::*;
use crate::hle::{NnResult, RES_OK};
use crate::hle_force_big;
use std::ffi::{c_char, c_int, c_void};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicI32, Ordering::SeqCst};

// ShowKeyboardArg, and the lengths of its texts in units.
const HEADER: usize = 0x24; // u16[65]
const SUB: usize = 0xa6; // u16[129]
const GUIDE: usize = 0x1a8; // u16[257]
const MAX_LEN: usize = 0x3ac; // i32
const MIN_LEN: usize = 0x3b0; // i32
const UTF8: usize = 0x3bd; // bool
const INIT_OFFSET: usize = 0x3c0; // i32, bytes into the work buffer
const INIT_LEN: usize = 0x3c4; // i32, units
const _: () = assert!(HEADER + 2 * 65 == SUB && SUB + 2 * 129 == GUIDE && GUIDE + 2 * 257 <= MAX_LEN);
/// What the SDK returns when the keyboard was cancelled (module 159, description 1).
const CANCELED: NnResult = 0x29f;

/// `nn::swkbd::String`: the game's buffer and its size in bytes.
#[repr(C)]
struct GameString {
    buf: *mut u8,
    cap: usize,
}
const _: () = assert!(size_of::<GameString>() == 16 && std::mem::offset_of!(GameString, cap) == 8);

unsafe extern "C" {
    // loader.c
    fn guest_sym(name: *const c_char) -> *mut c_void;
    // plat/front_android.c: 1 confirmed, 0 cancelled, -1 no box
    fn front_text_input(
        title: *const c_char,
        sub: *const c_char,
        guide: *const c_char,
        initial: *const c_char,
        max_chars: c_int,
        out: *mut c_char,
        out_cap: c_int,
    ) -> c_int;
    // app_state/guest.rs
    fn dm_applet_enter(name: *const c_char);
    fn dm_applet_leave();
}

/// The shortest text the box up now may be confirmed with, -1 for any (read by front_android.c).
#[unsafe(no_mangle)]
pub static g_swkbd_min_chars: AtomicI32 = AtomicI32::new(-1);

/// Read off the SDK's own setter, which runs as it is.
fn work_buffer() -> usize {
    static AT: OnceLock<usize> = OnceLock::new();
    *AT.get_or_init(|| {
        // SAFETY: a C string.
        let code = unsafe { guest_sym(c"_ZN2nn5swkbd18SetInitialTextUtf8EPNS0_15ShowKeyboardArgEPKc".as_ptr()) };
        let found = (!code.is_null())
            .then(|| {
                // SAFETY: the SDK's code; 64 instructions lie within its module.
                work_buffer_offset(unsafe { std::slice::from_raw_parts(code.cast::<u32>(), 64) })
            })
            .flatten()
            .filter(|&w| w > INIT_LEN && w < 0x1000);
        let at = found.unwrap_or(WORK_BUFFER);
        log!("swkbd: ShowKeyboardArg work buffer at +{at:#x}{}", if found.is_some() { "" } else { " (the default: not read from the SDK)" });
        at
    })
}

/// # Safety
/// `p` points at UTF-16 that ends at a 0 or holds `n` units.
unsafe fn units(p: *const u8, n: usize) -> Vec<u16> {
    // SAFETY: nothing past the first 0 or the n-th unit is read.
    (0..n).map(|i| unsafe { p.cast::<u16>().add(i).read_unaligned() }).take_while(|&u| u != 0).collect()
}

fn c_text(mut b: Vec<u8>) -> Vec<u8> {
    b.push(0);
    b
}

unsafe fn show(out: *const GameString, arg: *const u8) -> NnResult {
    // SAFETY: (whole body) `arg` is the game's ShowKeyboardArg and `out` its String.
    unsafe {
        let int = |at: usize| arg.add(at).cast::<i32>().read_unaligned();
        let text_at = |at: usize, n: usize| c_text(to_utf8(&units(arg.add(at), n), n * 3 + 1));
        let title = text_at(HEADER, 65);
        let sub = text_at(SUB, 129);
        let guide = text_at(GUIDE, 257);
        let (max_len, min_len, init_len) = (int(MAX_LEN), int(MIN_LEN), int(INIT_LEN));
        let work = arg.add(work_buffer()).cast::<*const u8>().read_unaligned();
        let initial = if init_len > 0 && !work.is_null() {
            to_utf8(&units(work.offset(int(INIT_OFFSET) as isize), init_len as usize), TEXT_BYTES)
        } else {
            Vec::new()
        };
        let initial = c_text(initial);
        // The guest clock keeps running meanwhile, as on the console: the game's other threads go on.
        let mut entered = vec![0u8; TEXT_BYTES];
        g_swkbd_min_chars.store(if min_len > 0 { min_len } else { -1 }, SeqCst);
        let r = front_text_input(
            title.as_ptr().cast(),
            sub.as_ptr().cast(),
            guide.as_ptr().cast(),
            initial.as_ptr().cast(),
            max_len.max(0),
            entered.as_mut_ptr().cast(),
            TEXT_BYTES as c_int,
        );
        g_swkbd_min_chars.store(-1, SeqCst); // for this box only
        let len = entered.iter().position(|&c| c == 0).unwrap_or(TEXT_BYTES);
        let shown = |b: &[u8]| String::from_utf8_lossy(b.strip_suffix(&[0]).unwrap_or(b)).into_owned();
        let how = match r {
            1.. => format!("OK '{}'", shown(&entered[..len])),
            0 => "cancel".into(),
            _ => "no window, treated as cancel".into(),
        };
        log!("swkbd: title '{}' initial '{}' limit {max_len} min {min_len} → {how}", shown(&title), shown(&initial));
        if r <= 0 {
            return CANCELED;
        }
        let out = out.read();
        // As the SDK: a String without a buffer is not written
        if !out.buf.is_null() && out.cap > 0 {
            fill(std::slice::from_raw_parts_mut(out.buf, out.cap), *arg.add(UTF8) != 0, max_len, &entered[..len]);
        }
        RES_OK
    }
}

hle_force_big!(c"_ZN2nn5swkbd12ShowKeyboardEPNS0_6StringERKNS0_15ShowKeyboardArgE", c"the keyboard applet: the launcher's text box", fn show_keyboard(out: *const c_void, arg: *const u8) -> NnResult {
    // SAFETY: C strings, and the leave pairs with the enter; the pointers are the game's.
    unsafe {
        dm_applet_enter(c"software keyboard".as_ptr());
        let r = show(out.cast(), arg);
        dm_applet_leave();
        r
    }
});
