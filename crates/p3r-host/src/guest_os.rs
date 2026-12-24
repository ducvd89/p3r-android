//! Small answers that go with memory and the process: the guest object side table, entropy, and the SDK's
//! `StandardAllocator`.

use crate::sys;
use std::collections::BTreeMap;
use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

unsafe extern "C" {
    // loader.c
    fn module_sym(m: *const sys::Module, name: *const c_char) -> *mut c_void;
    // bionic
    fn arc4random_buf(p: *mut c_void, n: usize);
}

// ---- guest address → host object ----

static OBJECTS: Mutex<BTreeMap<usize, usize>> = Mutex::new(BTreeMap::new());

fn objects() -> MutexGuard<'static, BTreeMap<usize, usize>> {
    OBJECTS.lock().unwrap_or_else(PoisonError::into_inner)
}

#[unsafe(no_mangle)]
pub extern "C" fn objmap_get(k: *const c_void) -> *mut c_void {
    objects().get(&(k as usize)).map_or(std::ptr::null_mut(), |&v| v as *mut c_void)
}

#[unsafe(no_mangle)]
pub extern "C" fn objmap_put(k: *const c_void, v: *mut c_void) {
    objects().insert(k as usize, v as usize);
}

#[unsafe(no_mangle)]
pub extern "C" fn objmap_del(k: *const c_void) -> *mut c_void {
    objects().remove(&(k as usize)).map_or(std::ptr::null_mut(), |v| v as *mut c_void)
}

// ---- entropy ----

pub fn entropy64() -> u64 {
    let mut v = 0u64;
    // SAFETY: fills the 8 bytes of v.
    unsafe { arc4random_buf((&raw mut v).cast(), 8) };
    v
}

fn fill_random(p: *mut c_void, n: usize) {
    // SAFETY: the guest's buffer of n bytes.
    unsafe { arc4random_buf(p, n) };
}

crate::hle!(
    c"getentropy",
    fn getentropy(p: *mut c_void, n: usize) -> i32 {
        fill_random(p, n);
        0
    }
);

crate::hle_force!(
    c"_ZN2nn6crypto36GenerateCryptographicallyRandomBytesEPvm",
    c"csrng service; host entropy",
    fn generate_random_bytes(p: *mut c_void, n: usize) {
        fill_random(p, n)
    }
);

// ---- nn::mem::StandardAllocator::Allocate(size) ----
// A memory pool's GPU address is aligned to a 64 KiB big page on the console; here it is the CPU address.
// Engines that cut a pool at 64 KiB alignment from its GPU address lose the front of it when the storage is
// only 4 KiB aligned, so blocks of 64 KiB and more start on a 64 KiB boundary.

const BIG: usize = 0x1_0000;

struct Allocator {
    allocate: unsafe extern "C" fn(*mut c_void, usize) -> *mut c_void,
    allocate_aligned: unsafe extern "C" fn(*mut c_void, usize, usize) -> *mut c_void,
}

fn sdk_allocator() -> &'static Allocator {
    static A: OnceLock<Allocator> = OnceLock::new();
    A.get_or_init(|| {
        let find = |name: &std::ffi::CStr| {
            // SAFETY: a look-up in the sdk module's symbols.
            let p = sys::module("sdk").map_or(std::ptr::null_mut(), |m| unsafe { module_sym(m, name.as_ptr()) });
            if p.is_null() {
                crate::die!("StandardAllocator::Allocate not found in the SDK");
            }
            p
        };
        // SAFETY: the SDK's own member functions, of these signatures.
        unsafe {
            Allocator {
                allocate: std::mem::transmute(find(c"_ZN2nn3mem17StandardAllocator8AllocateEm")),
                allocate_aligned: std::mem::transmute(find(c"_ZN2nn3mem17StandardAllocator8AllocateEmm")),
            }
        }
    })
}

crate::hle_force!(
    c"_ZN2nn3mem17StandardAllocator8AllocateEm",
    c"blocks of 64 KB and more 64 KB aligned (a memory pool's GPU address on hardware)",
    fn standard_allocate(this: *mut c_void, size: usize) -> *mut c_void {
        let a = sdk_allocator();
        // SAFETY: the game's allocator object, passed on.
        unsafe {
            if size < BIG {
                return (a.allocate)(this, size);
            }
            let p = (a.allocate_aligned)(this, size, BIG);
            if !p.is_null() {
                return p;
            }
            // a heap with room for the block but not for its alignment: ask as the console would have
            let p = (a.allocate)(this, size);
            static N: AtomicU32 = AtomicU32::new(0);
            if N.fetch_add(1, Relaxed) < 8 {
                crate::log!("[RED] StandardAllocator::Allocate: refused 64 KB aligned, {size:#x} given unaligned: {p:p}");
            }
            p
        }
    }
);
