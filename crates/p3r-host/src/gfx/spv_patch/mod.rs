//! SPIR-V rewrites made at pipeline time, one file each.
//!
//! Every rewrite takes any words: a module it cannot follow is refused with a reason, never read out of
//! bounds. A result of `Ok(None)` means there is nothing to rewrite.

pub mod spv;

pub mod cs_img_ubo;
pub mod fout;
pub mod gs_fill;
pub mod gs_link;
pub mod img_floatize;
pub mod img_retype;
pub mod pool_fb;
pub mod precise_depth;
pub mod quad_shfl;
pub mod subgroup;
pub mod vin_retype;

#[cfg(test)]
mod tests;

use std::ffi::c_char;
use std::ptr;

use spv::Rewrite;

/// The C's module: `nw` words at `w`.
///
/// # Safety
/// `w` is null or holds `nw` words that nothing writes during the call.
unsafe fn words<'a>(w: *const u32, nw: usize) -> &'a [u32] {
    if w.is_null() || nw == 0 { &[] } else { std::slice::from_raw_parts(w, nw) }
}

/// Fills an error buffer as `snprintf` does.
unsafe fn set_err(err: *mut c_char, errn: usize, msg: &str) {
    if err.is_null() || errn == 0 {
        return;
    }
    let n = msg.len().min(errn - 1);
    ptr::copy_nonoverlapping(msg.as_ptr(), err.cast(), n);
    *err.add(n) = 0;
}

/// A copy the C caller frees with `free`.
unsafe fn give(v: &[u32], out_nw: *mut usize) -> *mut u32 {
    let p = libc::malloc(v.len() * 4).cast::<u32>();
    if !p.is_null() {
        ptr::copy_nonoverlapping(v.as_ptr(), p, v.len());
        *out_nw = v.len();
    }
    p
}

/// A rewrite's result as the C takes it: the module, or null with the reason (if any) in `err`.
unsafe fn answer(r: Rewrite, out_nw: *mut usize, err: *mut c_char, errn: usize) -> *mut u32 {
    match r {
        Ok(Some(v)) => {
            let p = give(&v, out_nw);
            if p.is_null() {
                set_err(err, errn, "out of memory");
            }
            p
        }
        Ok(None) => ptr::null_mut(),
        Err(e) => {
            set_err(err, errn, &e);
            ptr::null_mut()
        }
    }
}
