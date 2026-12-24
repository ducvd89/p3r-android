//! `nn::ngc::ProfanityFilter`. The word list is system data the host does not have: nothing is profanity,
//! nothing is masked. The class is polymorphic and games call it through its vtable too, so the constructor
//! gives the object a vtable of the host's.

use crate::hle::{NnResult, RES_OK};
use crate::{hle_force, hle_force_big, sys};
use std::ffi::{c_char, c_void};
use std::sync::OnceLock;

unsafe extern "C" {
    // loader.c
    fn guest_sym(name: *const c_char) -> *mut c_void;
    fn module_of(p: *const c_void) -> *const sys::Module;
}

unsafe extern "C" fn zero() -> NnResult {
    RES_OK
}
unsafe extern "C" fn nothing(_this: *mut c_void) {}

/// # Safety
/// `masks` is NULL or holds `n` words.
unsafe fn clear(masks: *mut u32, n: u64) -> NnResult {
    if !masks.is_null() {
        for i in 0..n as usize {
            // SAFETY: the caller's promise.
            unsafe { masks.add(i).write(0) };
        }
    }
    RES_OK
}
unsafe extern "C" fn check(_this: *mut c_void, masks: *mut u32, _pattern: u32, _words: *const c_void, n: u64) -> NnResult {
    // SAFETY: the game's array of `n` masks.
    unsafe { clear(masks, n) }
}
unsafe extern "C" fn mask(_this: *mut c_void, masked: *mut i32, _text: *mut c_void, _region: u32) -> NnResult {
    // SAFETY: NULL or the game's count.
    unsafe { if !masked.is_null() { masked.write(0) } };
    RES_OK
}

const SLOTS: usize = 40;

/// The host's copy of the SDK's vtable, each slot matched by address with the class's methods: the address
/// to put in an object, `None` when the SDK has no such symbol.
fn vtable() -> Option<usize> {
    static TABLE: OnceLock<Option<usize>> = OnceLock::new();
    *TABLE.get_or_init(|| {
        let find = |name: &std::ffi::CStr| {
            // SAFETY: a C string.
            unsafe { guest_sym(name.as_ptr()) as usize }
        };
        let sdk = find(c"_ZTVN2nn3ngc15ProfanityFilterE") as *const usize;
        if sdk.is_null() {
            log!("[RED] ProfanityFilter: the SDK has no vtable symbol; objects keep none");
            return None;
        }
        let methods = [
            (c"_ZN2nn3ngc15ProfanityFilterD1Ev", nothing as *const () as usize),
            (c"_ZN2nn3ngc15ProfanityFilterD0Ev", nothing as *const () as usize),
            (c"_ZN2nn3ngc15ProfanityFilter8FinalizeEv", nothing as *const () as usize),
            (c"_ZN2nn3ngc15ProfanityFilter19CheckProfanityWordsEPjjPPKcm", check as *const () as usize),
            (c"_ZN2nn3ngc15ProfanityFilter19CheckProfanityWordsEPjjPPKDsm", check as *const () as usize),
            (c"_ZN2nn3ngc15ProfanityFilter19CheckProfanityWordsEPjjPPKtm", check as *const () as usize),
            (c"_ZN2nn3ngc15ProfanityFilter24MaskProfanityWordsInTextEPiPcj", mask as *const () as usize),
            (c"_ZN2nn3ngc15ProfanityFilter24MaskProfanityWordsInTextEPiPDsj", mask as *const () as usize),
            (c"_ZN2nn3ngc15ProfanityFilter24MaskProfanityWordsInTextEPiPtj", mask as *const () as usize),
        ]
        .map(|(name, host)| (find(name), host));
        // SAFETY: module_of takes any address.
        let module = |p: usize| unsafe { module_of(p as *const c_void) };
        let own = module(sdk as usize);
        let table: &mut [usize; SLOTS + 2] = Box::leak(Box::new([0; SLOTS + 2]));
        // SAFETY: (both reads) a vtable starts with the offset to top and the type info, and ends at a
        // value that is no address.
        let read = |i: usize| unsafe { sdk.add(i).read() };
        (table[0], table[1]) = (read(0), read(1));
        let (mut n, mut matched) = (0, 0);
        // A slot holds SDK code, or the host's where the loader bound it by name to a take-over (it stays);
        // the table ends at the first value that is neither
        while n < SLOTS && read(2 + n) >= 0x10000 {
            let slot = read(2 + n);
            table[2 + n] = if module(slot) != own {
                if !module(slot).is_null() {
                    break; // another module: not this class's table
                }
                slot
            } else if let Some(&(_, host)) = methods.iter().find(|&&(at, _)| at == slot) {
                matched += 1;
                host
            } else {
                zero as *const () as usize
            };
            n += 1;
        }
        log!("ngc: ProfanityFilter host vtable of {n} slots ({matched} matched to the class's methods)");
        Some(table[2..].as_ptr() as usize)
    })
}

hle_force_big!(c"_ZN2nn3ngc15ProfanityFilterC1Ev", c"no word list: a host vtable", fn construct(this: *mut usize) {
    if let Some(v) = vtable() {
        if !this.is_null() {
            // SAFETY: the object the game is constructing.
            unsafe { this.write(v) };
        }
    }
});
answer! { c"no word list";
    c"_ZN2nn3ngc15ProfanityFilterD1Ev" destroy
    c"_ZN2nn3ngc15ProfanityFilter11SetMaskModeENS1_8MaskModeE" mask_mode
}
answer! { c"no word list to mount"; NnResult = RES_OK;
    c"_ZN2nn3ngc15ProfanityFilter10InitializeEPvmb" initialize
}
// Never 0: a game reads that as "no filter" and refuses every name.
answer! { c"the empty word list is version 1"; u32 = 1;
    c"_ZN2nn3ngc15ProfanityFilter17GetContentVersionEv" content_version
}

macro_rules! by_name {
    ($target:ident $params:tt $($sym:literal $name:ident)+) => {$( by_name!(@one $target $params $sym $name); )+};
    (@one $target:ident [$($a:ident: $t:ty),*] $sym:literal $name:ident) => {
        hle_force!($sym, c"no word list: nothing is profanity", fn $name($($a: $t),*) -> NnResult {
            // SAFETY: the game's arguments, passed on.
            unsafe { $target($($a),*) }
        });
    };
}
by_name! { check [this: *mut c_void, masks: *mut u32, pattern: u32, words: *const c_void, n: u64]
    c"_ZN2nn3ngc15ProfanityFilter19CheckProfanityWordsEPjjPPKcm" check_utf8
    c"_ZN2nn3ngc15ProfanityFilter19CheckProfanityWordsEPjjPPKDsm" check_utf16
}
by_name! { mask [this: *mut c_void, masked: *mut i32, text: *mut c_void, region: u32]
    c"_ZN2nn3ngc15ProfanityFilter24MaskProfanityWordsInTextEPiPcj" mask_utf8
    c"_ZN2nn3ngc15ProfanityFilter24MaskProfanityWordsInTextEPiPtj" mask_u16
    c"_ZN2nn3ngc15ProfanityFilter24MaskProfanityWordsInTextEPiPDsj" mask_char16
}
