//! What an import binds to when no module of the game may answer it: a take-over (`swforce`), a host
//! function (`swhle`), or a named stub.

use crate::hle::{Entry, ForceEntry};
use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_void};
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering::Relaxed};

unsafe extern "C" {
    // plat_android.c
    fn plat_table(name: *const c_char, size: *mut libc::c_ulong) -> *const c_void;
}

/// The stubs' hot data: a number is all a stub passes, so the name and the "already told" flag are
/// found without a lock or an allocation.
pub const MAX_STUB: usize = 4096;
static STUB_NAME: [AtomicPtr<c_char>; MAX_STUB] = [const { AtomicPtr::new(std::ptr::null_mut()) }; MAX_STUB];
static STUB_SEEN: [AtomicBool; MAX_STUB] = [const { AtomicBool::new(false) }; MAX_STUB];

/// Every call of an unimplemented import comes here from its stub; it answers 0.
pub extern "C" fn unimpl_c(idx: u32, regs: *const u64) -> u64 {
    let k = idx as usize & (MAX_STUB - 1);
    if !STUB_SEEN[k].load(Relaxed) {
        first_call(k, regs);
    }
    0
}

/// Apart from `unimpl_c`, so that the log line's buffer is not on every call's small guest stack.
#[cold]
#[inline(never)]
fn first_call(k: usize, regs: *const u64) {
    STUB_SEEN[k].store(true, Relaxed);
    let name = STUB_NAME[k].load(Relaxed);
    // SAFETY: the stub was handed out with this name, a string of a module's table; regs holds x0..x8.
    let (name, x0, x1, x2) = unsafe { (CStr::from_ptr(name), *regs, *regs.add(1), *regs.add(2)) };
    log!("UNIMPL {} (x0={x0:#x} x1={x1:#x} x2={x2:#x})", name.to_string_lossy());
}

type Names<V> = HashMap<&'static CStr, V>;

/// One of the two tables the linker gathers from every file's registrations.
fn table<T>(name: &CStr) -> &'static [T] {
    let mut size = 0;
    // SAFETY: the section holds only entries of this layout (hle.rs, hle.h) and lives as long as the library.
    unsafe {
        let p = plat_table(name.as_ptr(), &mut size);
        if p.is_null() { &[] } else { std::slice::from_raw_parts(p.cast(), size as usize / size_of::<T>()) }
    }
}

/// Used by the loader alone, on the one thread that relocates.
pub struct Imports {
    hle: Names<u64>,
    /// The take-over's function and whether any module referred to it.
    force: Names<(u64, bool)>,
    stubs: Names<u64>,
}

impl Imports {
    pub fn new() -> Imports {
        let mut hle = Names::new();
        for e in table::<Entry>(c"swhle") {
            // SAFETY: a registration's name is a NUL-terminated constant.
            hle.entry(unsafe { CStr::from_ptr(e.name) }).or_insert(e.f as u64);
        }
        let mut force = Names::new();
        for e in table::<ForceEntry>(c"swforce") {
            // SAFETY: as above.
            let name = unsafe { CStr::from_ptr(e.name) };
            // a wrong list must fail loudly, at once
            if force.insert(name, (e.f as u64, false)).is_some() {
                die!("duplicate entry in the forced takeover list: {}", name.to_string_lossy());
            }
        }
        Imports { hle, force, stubs: Names::new() }
    }

    /// A take-over overrides even the definition inside a module.
    pub fn force(&mut self, name: &CStr) -> Option<u64> {
        let e = self.force.get_mut(name)?;
        e.1 = true;
        Some(e.0)
    }

    /// The host answers this name, so no stub would be needed for it.
    pub fn implements(&self, name: &CStr) -> bool {
        self.hle.contains_key(name)
    }

    /// For a name no module defines: the host's function, or a stub.
    pub fn import(&mut self, name: &'static CStr) -> u64 {
        if let Some(&f) = self.hle.get(name) {
            return f;
        }
        if let Some(&stub) = self.stubs.get(name) {
            return stub;
        }
        let k = self.stubs.len();
        if k >= MAX_STUB {
            die!("stub overflow");
        }
        STUB_NAME[k].store(name.as_ptr().cast_mut(), Relaxed);
        let stub = crate::entry::stub(k);
        self.stubs.insert(name, stub);
        stub
    }

    pub fn report(&self) {
        let used = self.force.values().filter(|e| e.1).count();
        log!("force: {used} entries hit, {} not referenced by this game", self.force.len() - used);
        log!("stubs={}", self.stubs.len());
    }
}

// The C library functions that follow the standard calling convention and share their structures'
// layout with the guest's: the game's imports of them go straight to Bionic.
macro_rules! passthrough {
    ($($n:ident)*) => {
        mod bionic {
            #![allow(clashing_extern_declarations, invalid_runtime_symbol_definitions, suspicious_runtime_symbol_definitions)]
            // only their addresses are taken
            unsafe extern "C" {
                $( pub fn $n(); )*
            }
        }
        #[used]
        #[unsafe(link_section = "swhle")]
        static BIONIC: [Entry; [$(stringify!($n)),*].len()] = [
            $( Entry { name: concat!(stringify!($n), "\0").as_ptr().cast::<c_char>(), f: bionic::$n as *const c_void } ),*
        ];
    };
}
passthrough!(
    memcpy memset memmove memcmp memchr strlen strnlen strcmp strncmp strcpy strncpy strcat strncat strchr strrchr
    strstr strspn strcspn strpbrk strcasecmp strncasecmp atoi atof strtol strtoul strtoll strtoull strtod strtof
    sqrtf expf acosf cosf sinf atan2f fmodf cos sin powf atanf tanf asinf log10 pow logf ldexpf log10f log ldexp
    frexp atan2 modff exp2f exp2 log2f log2 lroundf mktime gmtime_r localtime_r strftime
);
