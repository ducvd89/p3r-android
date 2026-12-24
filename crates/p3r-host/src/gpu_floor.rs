//! A GPU clock floor that takes effect on Adreno kernels which only know "highest clock".
//!
//! `gfx/floor` sets the power constraint on the kernel contexts the driver made, but the kernel applies a
//! stored constraint only when a command is submitted on a context created with
//! KGSL_CONTEXT_PWR_CONSTRAINT, or a command carries the same bit, and the driver does neither. So the
//! host has a kernel context of its own with that flag, and submits one CP_NOP to it beside the game's
//! work. Each submit holds the clock at its highest level until the kernel's idle interval (80 ms) has
//! passed; with no frames the floor lapses by itself.

use std::ffi::{c_int, c_uint, c_void};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};

// msm_kgsl.h, the parts used.
#[repr(C)]
#[derive(Default)]
struct DrawctxtCreate {
    flags: c_uint,
    drawctxt_id: c_uint,
}
#[repr(C)]
#[derive(Default)]
struct GpumemAllocId {
    id: c_uint,
    flags: c_uint,
    size: usize,
    mmapsize: usize,
    gpuaddr: u64,
    pad: [u64; 2],
}
#[repr(C)]
struct CommandObject {
    offset: u64,
    gpuaddr: u64,
    size: u64,
    flags: c_uint,
    id: c_uint,
}
#[repr(C)]
#[derive(Default)]
struct GpuCommand {
    flags: u64,
    cmdlist: u64,
    cmdsize: c_uint,
    numcmds: c_uint,
    objlist: u64,
    objsize: c_uint,
    numobjs: c_uint,
    synclist: u64,
    syncsize: c_uint,
    numsyncs: c_uint,
    context_id: c_uint,
    timestamp: c_uint,
}
#[repr(C)]
struct DeviceConstraint {
    kind: c_uint,
    context_id: c_uint,
    data: *mut c_void,
    size: usize,
}
#[repr(C)]
struct SetProperty {
    kind: c_uint,
    value: *mut c_void,
    sizebytes: usize,
}

/// `_IOC` of asm-generic: direction, size, type 9, number.
const fn ioc(dir: u32, nr: u32, size: usize) -> u32 {
    (dir << 30) | ((size as u32) << 16) | (0x09 << 8) | nr
}
const WRITE: u32 = 1;
const READ_WRITE: u32 = 3;
const DRAWCTXT_CREATE: u32 = ioc(READ_WRITE, 0x13, size_of::<DrawctxtCreate>());
const GPUMEM_ALLOC_ID: u32 = ioc(READ_WRITE, 0x34, size_of::<GpumemAllocId>());
const GPU_COMMAND: u32 = ioc(READ_WRITE, 0x4a, size_of::<GpuCommand>());
const SETPROPERTY: u32 = ioc(WRITE, 0x32, size_of::<SetProperty>());

const CTX_NO_GMEM_ALLOC: c_uint = 0x2;
const CTX_PREAMBLE: c_uint = 0x10;
const PWR_CONSTRAINT: c_uint = 0x800;
const CMDLIST_IB: c_uint = 0x1;
const PROP_PWR_CONSTRAINT: c_uint = 0x12;
const CONSTRAINT_PWRLEVEL: c_uint = 1;
const PWR_MAX: c_uint = 1;
/// A type-7 packet: CP_NOP, no payload, with its parity bits.
const CP_NOP: u32 = 0x7010_8000;

unsafe fn ioctl<T>(fd: c_int, request: u32, arg: &mut T) -> Result<(), c_int> {
    loop {
        if libc::ioctl(fd, request as _, arg as *mut T) >= 0 {
            return Ok(());
        }
        let e = *libc::__errno();
        if e != libc::EINTR && e != libc::EAGAIN {
            return Err(e);
        }
    }
}

struct Device {
    fd: c_int,
    context: c_uint,
    buffer_id: c_uint,
    buffer_va: u64,
    submitted: u64,
    refused: u32,
}

/// Makes the context and its one-page command buffer. Closing the descriptor frees both.
unsafe fn set_up(fd: c_int, ms: c_int) -> Result<Device, (&'static str, c_int)> {
    let mut c = DrawctxtCreate { flags: CTX_NO_GMEM_ALLOC | CTX_PREAMBLE | PWR_CONSTRAINT, drawctxt_id: 0 };
    ioctl(fd, DRAWCTXT_CREATE, &mut c).map_err(|e| ("no kernel context", e))?;
    let mut a = GpumemAllocId { size: 4096, ..Default::default() };
    ioctl(fd, GPUMEM_ALLOC_ID, &mut a).map_err(|e| ("no command buffer", e))?;
    if a.gpuaddr == 0 {
        return Err(("no command buffer", 0));
    }
    let prot = libc::PROT_READ | libc::PROT_WRITE;
    let m = libc::mmap(std::ptr::null_mut(), 4096, prot, libc::MAP_SHARED, fd, libc::off_t::from(a.id) << 12);
    if m == libc::MAP_FAILED {
        return Err(("command buffer not mapped", *libc::__errno()));
    }
    for i in 0..4 {
        m.cast::<u32>().add(i).write_volatile(CP_NOP);
    }
    libc::munmap(m, 4096);
    let mut level = PWR_MAX;
    let mut dc = DeviceConstraint {
        kind: CONSTRAINT_PWRLEVEL,
        context_id: c.drawctxt_id,
        data: (&raw mut level).cast(),
        size: size_of::<c_uint>(),
    };
    let mut sp = SetProperty { kind: PROP_PWR_CONSTRAINT, value: (&raw mut dc).cast(), sizebytes: size_of::<DeviceConstraint>() };
    ioctl(fd, SETPROPERTY, &mut sp).map_err(|e| ("the constraint was refused", e))?;
    log!(
        "GPU clock floor beat: kernel context {} with KGSL_CONTEXT_PWR_CONSTRAINT, highest clock; one CP_NOP per replayed submission, at most every {ms} ms",
        c.drawctxt_id
    );
    Ok(Device { fd, context: c.drawctxt_id, buffer_id: a.id, buffer_va: a.gpuaddr, submitted: 0, refused: 0 })
}

unsafe fn open(ms: c_int) -> Option<Device> {
    let fd = libc::open(c"/dev/kgsl-3d0".as_ptr(), libc::O_RDWR | libc::O_CLOEXEC);
    if fd < 0 {
        log!("GPU clock floor beat: /dev/kgsl-3d0 not opened ({}): off", *libc::__errno());
        return None;
    }
    match set_up(fd, ms) {
        Ok(d) => Some(d),
        Err((what, e)) => {
            log!("GPU clock floor beat: {what} ({e}): off");
            libc::close(fd);
            None
        }
    }
}

unsafe fn submit(d: &mut Device) -> Result<c_uint, c_int> {
    let mut o = CommandObject { offset: 0, gpuaddr: d.buffer_va, size: 4, flags: CMDLIST_IB, id: d.buffer_id };
    let mut gc = GpuCommand {
        flags: u64::from(PWR_CONSTRAINT),
        cmdlist: (&raw mut o) as u64,
        cmdsize: size_of::<CommandObject>() as c_uint,
        numcmds: 1,
        context_id: d.context,
        ..Default::default()
    };
    ioctl(d.fd, GPU_COMMAND, &mut gc)?;
    Ok(gc.timestamp)
}

#[derive(Default)]
struct Beat {
    tried: bool,
    device: Option<Device>,
}

/// Called by `gfx/floor` at the start of each replayed submission, while the beat is on: `pct` is the
/// floor's level (0: none), `ms` the shortest time between two submits.
#[unsafe(no_mangle)]
pub extern "C" fn peanuts_gpu_floor_beat(pct: c_int, ms: c_int) {
    static BEAT: Mutex<Beat> = Mutex::new(Beat { tried: false, device: None });
    static OFF: AtomicBool = AtomicBool::new(false);
    static LAST: AtomicU64 = AtomicU64::new(0);
    if pct <= 0 || OFF.load(Relaxed) {
        return;
    }
    let now = crate::plat::process::plat_abs_time();
    let last = LAST.load(Relaxed);
    if last != 0 && now.saturating_sub(last) < ms.max(0) as u64 * 1_000_000 {
        return;
    }
    let mut beat = BEAT.lock().unwrap_or_else(PoisonError::into_inner);
    let beat = &mut *beat;
    // SAFETY: the structures are the kernel's, and the command names the buffer set up with it.
    unsafe {
        if !std::mem::replace(&mut beat.tried, true) {
            beat.device = open(ms);
        }
        let Some(d) = &mut beat.device else {
            OFF.store(true, Relaxed);
            return;
        };
        let r = submit(d);
        LAST.store(now, Relaxed);
        match r {
            Ok(timestamp) => {
                d.submitted += 1;
                if d.submitted == 1 {
                    log!("GPU clock floor beat: first command submitted (timestamp {timestamp})");
                }
            }
            Err(e) => {
                d.refused += 1;
                let end = d.refused >= 4;
                log!("GPU clock floor beat: submit refused ({e}){}", if end { ": off" } else { "" });
                if end {
                    OFF.store(true, Relaxed);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The values msm_kgsl.h's macros give, checked by compiling the C structures with the NDK.
    #[test]
    fn requests_and_layouts_are_the_kernels() {
        assert_eq!(
            [DRAWCTXT_CREATE, GPUMEM_ALLOC_ID, GPU_COMMAND, SETPROPERTY],
            [0xc008_0913, 0xc030_0934, 0xc040_094a, 0x4018_0932]
        );
        assert_eq!([size_of::<CommandObject>(), size_of::<DeviceConstraint>()], [32, 24]);
    }
}
