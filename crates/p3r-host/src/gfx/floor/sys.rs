//! The two system calls of the GPU clock floor: the kernel's power constraint on one context, and this
//! process's descriptors on the kernel's device nodes.

use std::ffi::c_int;
use std::mem::size_of;

/// At most this many descriptors are the kernel's.
const KG_FDS: usize = 4;

/// `struct kgsl_dc` (msm_kgsl.h): the power constraint's value.
#[repr(C)]
struct Constraint {
    kind: u32,
    context_id: u32,
    data: *mut u32,
    size: usize,
}

/// `struct kgsl_gp`: IOCTL_KGSL_SETPROPERTY's argument.
#[repr(C)]
struct SetProperty {
    kind: u32,
    value: *mut Constraint,
    sizebytes: usize,
}

const _: () = {
    assert!(size_of::<Constraint>() == 24);
    assert!(size_of::<SetProperty>() == 24);
};

/// `_IOW(0x09, 0x32, struct kgsl_gp)`: the write direction in the top two bits, the 24-byte size below
/// it, then the type and the number.
const SETPROPERTY: u32 = (1 << 30) | ((size_of::<SetProperty>() as u32) << 16) | (0x09 << 8) | 0x32;

/// KGSL_PROP_PWR_CONSTRAINT.
const PROP_PWR_CONSTRAINT: u32 = 0x12;

/// The power constraint of one context: kind 0 clears it, kind 1 (KGSL_CONSTRAINT_PWRLEVEL) sets
/// `level`. 0, or -errno.
pub fn set(fd: c_int, id: u32, kind: u32, level: u32) -> c_int {
    let mut lv = level;
    let mut c = Constraint { kind, context_id: id, data: &raw mut lv, size: size_of::<u32>() };
    let mut g = SetProperty { kind: PROP_PWR_CONSTRAINT, value: &raw mut c, sizebytes: size_of::<Constraint>() };
    loop {
        // SAFETY: the kernel reads g and the constraint it names, both of this call's stack.
        let r = unsafe { libc::ioctl(fd, SETPROPERTY as _, &raw mut g) };
        if r >= 0 {
            return 0;
        }
        // SAFETY: this thread's errno.
        let e = unsafe { *libc::__errno() };
        if e != libc::EINTR && e != libc::EAGAIN {
            return -e;
        }
    }
}

/// This process's descriptors on `/dev/kgsl-3d*`, at most four, in the order the directory gives them;
/// 0, 1 and 2 are never the kernel's. (`read_dir` holds a descriptor of its own while it reads, as
/// `opendir` does: it is not a kgsl one and is not named here.)
pub fn descriptors() -> Vec<c_int> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir("/proc/self/fd") else {
        return out;
    };
    for e in rd.flatten() {
        if out.len() == KG_FDS {
            break;
        }
        // A name that is not a number is not a descriptor; atoi of it is 0, which the test below drops.
        let Ok(fd) = e.file_name().to_string_lossy().parse::<c_int>() else {
            continue;
        };
        if fd <= 2 {
            continue;
        }
        let Ok(to) = std::fs::read_link(format!("/proc/self/fd/{fd}")) else {
            continue;
        };
        if to.to_string_lossy().starts_with("/dev/kgsl-3d") {
            out.push(fd);
        }
    }
    out
}
