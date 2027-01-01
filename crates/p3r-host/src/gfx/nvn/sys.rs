//! Every call this layer makes outside itself, in one place.
//!
//! On Android each is the real one: the placed memory's pools (`gfx/mem/capi.rs`), the dirty tracker
//! (`gfx/dirty.rs`), the texture registry and the device's mode switches (`vka_exec.c`, `vka_tex.c`,
//! still C) and the loader's SDK answers (`crate::loader`). Off Android, where those are not built, the
//! same functions record what they were given, so a test can check the order and the arguments without a
//! device; [`calls`] and [`clear`] read and empty that record.

use crate::gfx::nvn::obj::{Prog, SampPar, Tex, View};
use crate::gfx::nvn::rec::CopyRegion;
use std::ffi::{c_int, c_uint, c_void, CStr};
#[cfg(not(all(target_os = "android", not(test))))]
use std::sync::Mutex;

/// One call a stand-in took, in the order they were made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Call {
    PoolAdd(u64, u64),
    PoolDel(u64),
    PoolNeed(u64, u64, &'static str),
    AliasDrop(u64),
    DirtyAdd(u64, usize),
    DirtyDel(u64),
    OriginLowerLeft(c_int),
    DepthZero(c_int),
    TexPoolN(c_int),
    RegTex(c_int),
    RegImage(c_int),
    RegSamp(c_int),
    /// `mtl_tex_init` of the texture object at this address.
    TexInit(u64),
    /// `mtl_tex_release` of the texture object at this address.
    TexRel(u64),
    /// `dm_guest_write_prepare` of an address and a length.
    WritePrepare(u64, usize),
    /// `mtl_tex_write_region`: texture, level, first layer, source, row and image strides.
    TexWriteRegion(u64, u32, u32, u64, usize, usize),
    /// `mtl_tex_cpu_written` of the texture object at this address.
    TexCpuWritten(u64),
    /// `mtl_read_texels` of the texture at this address, from a level and a layer.
    ReadTexels(u64, u32, u32),
    /// `mtl_prog_forget` of the program at this address, under the submit lock.
    ProgForget(u64),
    /// `mtl_prog_release` of the program at this address.
    ProgRelease(u64),
    /// `mtl_prog_prefetch` of the program at this address.
    ProgPrefetch(u64),
    /// `mtl_queue_forget` of a queue's serial, under the submit lock.
    QueueForget(u64),
    /// `mtl_queue_wait_fence` of a queue's serial at a fence, under the submit lock.
    QueueWaitFence(u64, u64),
    /// `mtl_event_cpu_signal`.
    EventCpuSignal,
    /// `mtl_finish`.
    Finish,
    /// `mtl_wait`, or `mtl_wait_acq` when `acq`: a fence at a timeout in ns.
    Wait(bool, u64, u64),
    /// `mtl_addr` of an address and a length.
    Addr(u64, u64),
}

// ---- the record, off Android ----

#[cfg(not(all(target_os = "android", not(test))))]
static CALLS: Mutex<Vec<Call>> = Mutex::new(Vec::new());

#[cfg(not(all(target_os = "android", not(test))))]
#[inline]
fn note(c: Call) {
    CALLS.lock().unwrap_or_else(|e| e.into_inner()).push(c);
}

#[cfg(all(target_os = "android", not(test)))]
#[inline]
fn note(_c: Call) {}

/// What the stand-ins took, in order. Empty on Android, where the real calls happened.
#[cfg(not(all(target_os = "android", not(test))))]
pub fn calls() -> Vec<Call> {
    CALLS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Forgets what the stand-ins took.
#[cfg(not(all(target_os = "android", not(test))))]
pub fn clear() {
    CALLS.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

/// One test of this layer at a time: the record and the stand-ins' answers are shared by every one of them.
#[cfg(test)]
pub static SERIAL: Mutex<()> = Mutex::new(());

// ---- the placed memory's pools (gfx/mem/capi.rs) ----

/// The game makes a pool of `[mem, mem + size)`.
pub fn pool_add(mem: *const c_void, size: u64) {
    note(Call::PoolAdd(mem as u64, size));
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: mem is a pool's guest address.
    unsafe { crate::gfx::mem::capi::mtl_pool_add(mem, size) };
}

/// The pool at `mem` is finalized.
pub fn pool_del(mem: *const c_void) {
    note(Call::PoolDel(mem as u64));
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: mem is a pool's guest address.
    unsafe { crate::gfx::mem::capi::mtl_pool_del(mem) };
}

/// [`pool_need`] has nothing to do for `[a, a + n)`.
pub fn pool_settled(a: u64, n: u64) -> bool {
    #[cfg(all(target_os = "android", not(test)))]
    {
        crate::gfx::mem::pools::settled(a, n)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (a, n);
        false
    }
}

/// The GPU is given an address in the pool at `addr`: it becomes placed memory.
pub fn pool_need(addr: *const c_void, len: u64, why: &'static CStr) {
    #[cfg(any(not(target_os = "android"), test))]
    note(Call::PoolNeed(addr as u64, len, why.to_str().unwrap_or("")));
    // every bind of every draw comes here: the reason is made text only when a pool is placed
    #[cfg(all(target_os = "android", not(test)))]
    crate::gfx::mem::pools::need(addr as u64, len, || why.to_str().unwrap_or(""));
}

/// The textures a pool's range holds go with it.
pub fn alias_drop_pool(pool: *const c_void) {
    note(Call::AliasDrop(pool as u64));
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: the pool is the one the caller owns.
    unsafe { crate::gfx::mem::capi::mtl_alias_drop_pool(pool) };
}

// ---- the dirty tracker (gfx/dirty.rs) ----

pub fn dirty_add(mem: *const c_void, size: usize) {
    note(Call::DirtyAdd(mem as u64, size));
    #[cfg(all(target_os = "android", not(test)))]
    crate::gfx::dirty::nvn_dirty_add_range(mem, size);
}

pub fn dirty_del(mem: *const c_void) {
    note(Call::DirtyDel(mem as u64));
    #[cfg(all(target_os = "android", not(test)))]
    crate::gfx::dirty::nvn_dirty_remove_range(mem);
}

// ---- the device's mode switches and the texture registry (vka_exec.c, vka_tex.c) ----

#[cfg(all(target_os = "android", not(test)))]
unsafe extern "C" {
    fn mtl_set_tex_pool_n(n: c_int);
    fn mtl_reg_tex(id: c_int, t: *const Tex, v: *const View);
    fn mtl_reg_image(id: c_int, t: *const Tex, v: *const View);
    fn mtl_reg_samp(id: c_int, p: *const SampPar);
    /// nvn_obj.h: the texture registry.
    fn mtl_tex_init(t: *const Tex);
    fn mtl_tex_release(t: *mut Tex);
    fn mtl_tex_cpu_written(t: *const Tex);
    fn mtl_read_texels(t: *const Tex, level: u32, layer0: u32, r: *const CopyRegion, dst: *mut u8, row: usize, img: usize);
    /// vka_worker.c: the replay's per-program and per-queue state.
    fn mtl_queue_forget(serial: u64);
    /// gfx/shader/capi.rs: the program's entry in the replay's table, and its background library load.
    fn mtl_prog_release(p: *mut Prog);
    fn mtl_prog_prefetch(p: *const Prog);
    /// gfx/mem/capi.rs: the placed segment and offset of a pool range.
    fn mtl_addr(addr: u64, len: u64, buf: *mut *mut c_void, off: *mut u64) -> c_int;
}

/// The texture follow rule (vka_tex.c), on for every game.
pub fn tex_follow() -> c_int {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: a plain call.
        unsafe { crate::gfx::tex::capi::nvn_tex_follow() }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        TEX_FOLLOW.load(std::sync::atomic::Ordering::Relaxed)
    }
}

#[cfg(not(all(target_os = "android", not(test))))]
static TEX_FOLLOW: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(1);

/// The stand-in's texture follow rule.
#[cfg(not(all(target_os = "android", not(test))))]
pub fn set_tex_follow(on: c_int) {
    TEX_FOLLOW.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn set_origin_lower_left(on: c_int) {
    note(Call::OriginLowerLeft(on));
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: a plain int.
    unsafe { crate::gfx::replay::capi::mtl_set_origin_lower_left(on) };
}

pub fn set_depth_zero(on: c_int) {
    note(Call::DepthZero(on));
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: a plain int.
    unsafe { crate::gfx::replay::capi::mtl_set_depth_zero(on) };
}

pub fn set_tex_pool_n(n: c_int) {
    note(Call::TexPoolN(n));
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: a plain int.
    unsafe { mtl_set_tex_pool_n(n) };
}

pub fn reg_tex(id: c_int, t: *const Tex, v: *const View) {
    note(Call::RegTex(id));
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: the IDs and the object pointers come from the game's call.
    unsafe { mtl_reg_tex(id, t, v) };
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (t, v);
    }
}

pub fn reg_image(id: c_int, t: *const Tex, v: *const View) {
    note(Call::RegImage(id));
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: the IDs and the object pointers come from the game's call.
    unsafe { mtl_reg_image(id, t, v) };
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (t, v);
    }
}

pub fn reg_samp(id: c_int, p: *const SampPar) {
    note(Call::RegSamp(id));
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: the ID and the parameter pointer come from the game's call.
    unsafe { mtl_reg_samp(id, p) };
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = p;
    }
}

/// `mtl_tex_init`: the texture's serial belongs to a live texture object until [`tex_release`].
pub fn tex_init(t: *const Tex) {
    note(Call::TexInit(t as u64));
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: t is a texture object the game gave.
    unsafe { mtl_tex_init(t) };
}

/// `mtl_tex_release`: the texture object's host texture goes.
pub fn tex_release(t: *mut Tex) {
    note(Call::TexRel(t as u64));
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: t is a texture object the game gave.
    unsafe { mtl_tex_release(t) };
}

/// `mtl_tex_cpu_written`: the CPU wrote the texture's storage.
pub fn tex_cpu_written(t: *const Tex) {
    note(Call::TexCpuWritten(t as u64));
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: t is a texture object the game gave.
    unsafe { mtl_tex_cpu_written(t) };
}

/// `mtl_read_texels`: read texels from a level and a layer into `dst`.
pub fn read_texels(t: *const Tex, level: u32, layer0: u32, r: *const CopyRegion, dst: *mut u8, row: usize, img: usize) {
    note(Call::ReadTexels(t as u64, level, layer0));
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: t, r and dst come from the game's call.
    unsafe { mtl_read_texels(t, level, layer0, r, dst, row, img) };
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (r, dst, row, img);
    }
}

/// `dm_codec_is_video_mem`: whether `[mem, mem + size)` is video memory, and its row stride. The video
/// codec is not in this host, so no range ever is, as the C's weak answer said.
pub fn video_mem(mem: *const c_void, size: u64, stride: *mut c_uint) -> c_int {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let _ = (mem, size, stride);
        0
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let v = VIDEO_MEM.load(std::sync::atomic::Ordering::Relaxed);
        if v & 1 != 0 && !stride.is_null() {
            // SAFETY: the caller's out pointer.
            unsafe { *stride = (v >> 1) as c_uint };
        }
        c_int::from(v & 1 != 0)
    }
}

/// The stand-in's video memory answer: bit 0 says video memory, the rest is its row stride.
#[cfg(not(all(target_os = "android", not(test))))]
static VIDEO_MEM: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The stand-in's answer for a pool range: `on`, with `stride` as its row stride.
#[cfg(not(all(target_os = "android", not(test))))]
pub fn set_video_mem(on: bool, stride: u32) {
    VIDEO_MEM.store(u64::from(on) | u64::from(stride) << 1, std::sync::atomic::Ordering::Relaxed);
}

/// `nvn_new_serial`: the next initialization serial.
pub fn new_serial() -> u64 {
    super::slots::nvn_new_serial()
}

// ---- the replay's program and queue state, the fences and the waits ----

/// `mtl_prog_forget`: the program leaves every queue's bindings.
pub fn prog_forget(p: *const Prog) {
    note(Call::ProgForget(p as u64));
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: p is a program object the game gave.
    crate::gfx::worker::live::mtl_prog_forget(p);
}

/// `mtl_prog_release`: the program's entry in the replay's table goes.
pub fn prog_release(p: *mut Prog) {
    note(Call::ProgRelease(p as u64));
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: p is a program object the game gave.
    unsafe { mtl_prog_release(p) };
}

/// `mtl_prog_prefetch`: the program's shader libraries load in the background from now on.
pub fn prog_prefetch(p: *const Prog) {
    note(Call::ProgPrefetch(p as u64));
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: p is a program object the game gave.
    unsafe { mtl_prog_prefetch(p) };
    // The real one asks for the program's keys: the stand-in does too, so a caller that holds their lock hangs here.
    #[cfg(not(all(target_os = "android", not(test))))]
    // SAFETY: p is a program object the test gave.
    unsafe { super::program::prog_key_ready(p, 0) };
}

/// `mtl_queue_forget`: the queue's state, including guest object pointers, goes.
pub fn queue_forget(serial: u64) {
    note(Call::QueueForget(serial));
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: a plain call.
    unsafe { mtl_queue_forget(serial) };
}

/// `mtl_queue_wait_fence`: that queue's later work runs after the fence's submission.
pub fn queue_wait_fence(serial: u64, fence: u64) {
    note(Call::QueueWaitFence(serial, fence));
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: a plain call.
    crate::gfx::worker::live::mtl_queue_wait_fence(serial, fence);
}

/// `mtl_event_cpu_signal`: an event word was written on the CPU.
pub fn event_cpu_signal() {
    note(Call::EventCpuSignal);
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: a plain call.
    crate::gfx::worker::live::mtl_event_cpu_signal();
}

/// `mtl_finish`: wait for all submitted commands to complete.
pub fn finish() {
    note(Call::Finish);
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: the fence side is up.
    unsafe { crate::gfx::fence::live::vka_wait_done(crate::gfx::fence::live::vka_fence_last(), u64::MAX) };
}

/// `mtl_last_fence`: the fence value of the most recent submit, 0 when there was none.
pub fn last_fence() -> u64 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        crate::gfx::fence::live::vka_fence_last()
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        LAST_FENCE.load(std::sync::atomic::Ordering::Relaxed)
    }
}

#[cfg(not(all(target_os = "android", not(test))))]
static LAST_FENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The stand-in's fence of the most recent submit.
#[cfg(not(all(target_os = "android", not(test))))]
pub fn set_last_fence(v: u64) {
    LAST_FENCE.store(v, std::sync::atomic::Ordering::Relaxed);
}

/// `mtl_wait`, or `mtl_wait_acq` when `acq`: 1 when the GPU has completed up to `fence`, 0 on timeout.
pub fn wait(acq: bool, fence: u64, timeout_ns: u64) -> c_int {
    note(Call::Wait(acq, fence, timeout_ns));
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the fence is one this run reserved.
        unsafe { crate::gfx::fence::live::vka_wait_done(fence, timeout_ns) }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (fence, timeout_ns);
        let next = WAIT_ANS.lock().unwrap_or_else(|e| e.into_inner()).next_answer();
        c_int::from(next)
    }
}

/// The stand-in's answers for the next waits, in order; a wait past the last one passes.
#[cfg(not(all(target_os = "android", not(test))))]
struct WaitAns(std::collections::VecDeque<bool>);

#[cfg(not(all(target_os = "android", not(test))))]
impl WaitAns {
    fn next_answer(&mut self) -> bool {
        match self.0.len() {
            0 => false,
            // The last answer repeats: a wait past the list keeps answering it.
            1 => self.0[0],
            _ => self.0.pop_front().unwrap_or(false),
        }
    }
}

#[cfg(not(all(target_os = "android", not(test))))]
static WAIT_ANS: Mutex<WaitAns> = Mutex::new(WaitAns(std::collections::VecDeque::new()));

/// The stand-in's answers for the next [`wait`] calls, in order; the last one repeats, and an empty list
/// answers no.
#[cfg(not(all(target_os = "android", not(test))))]
pub fn set_wait_answers(a: &[bool]) {
    *WAIT_ANS.lock().unwrap_or_else(|e| e.into_inner()) = WaitAns(a.iter().copied().collect());
}

// ---- the loader's SDK answers and the guest's memory map ----

/// 1 when the SDK was built for the Switch 2. The stand-in's value is set by [`set_ounce`].
pub fn sdk_ounce() -> c_int {
    #[cfg(all(target_os = "android", not(test)))]
    {
        crate::loader::dm_sdk_ounce()
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        OUNCE.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// The SDK's major version, 0 when it is not found.
pub fn sdk_major() -> c_int {
    #[cfg(all(target_os = "android", not(test)))]
    {
        crate::loader::dm_sdk_major()
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        MAJOR.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// The constant the game's own NVN2 driver answers `nvnDeviceGetInteger(item)` with.
pub fn sdk_nvn2_item(item: u32, out: *mut c_int) -> c_int {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the caller's out pointer.
        unsafe { crate::loader::dm_sdk_nvn2_item(item, out) }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        // As the real one: it writes `out` only when the item has a constant.
        match NVN2.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|&&(k, _)| k == item) {
            Some(&(_, v)) => {
                // SAFETY: the caller's out pointer.
                unsafe { *out = v };
                1
            }
            None => 0,
        }
    }
}

/// The 4 KiB pages of `[a, a + n)` the guest has not mapped.
pub fn guest_unmapped(a: u64, n: u64) -> u64 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        crate::kernel::dm_guest_unmapped(a as usize, n as usize)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (a, n);
        UNMAPPED.load(std::sync::atomic::Ordering::Relaxed)
    }
}

// ---- the stand-ins' state, off Android ----

#[cfg(not(all(target_os = "android", not(test))))]
mod stand {
    use std::sync::atomic::{AtomicI32, AtomicU64};
    use std::sync::Mutex;

    pub static OUNCE: AtomicI32 = AtomicI32::new(1);
    pub static MAJOR: AtomicI32 = AtomicI32::new(19);
    pub static UNMAPPED: AtomicU64 = AtomicU64::new(0);
    pub static NVN2: Mutex<Vec<(u32, i32)>> = Mutex::new(Vec::new());
}

#[cfg(not(all(target_os = "android", not(test))))]
pub use stand::{MAJOR, NVN2, OUNCE, UNMAPPED};

/// The stand-in's Switch 2 flag.
#[cfg(not(all(target_os = "android", not(test))))]
pub fn set_ounce(on: bool) {
    OUNCE.store(i32::from(on), std::sync::atomic::Ordering::Relaxed);
}

/// The stand-in's SDK major version.
#[cfg(not(all(target_os = "android", not(test))))]
pub fn set_major(m: i32) {
    MAJOR.store(m, std::sync::atomic::Ordering::Relaxed);
}

/// The stand-in's answer for one NVN2 item; 0 (none) when not set.
#[cfg(not(all(target_os = "android", not(test))))]
pub fn set_nvn2_item(item: u32, v: i32) {
    let mut g = NVN2.lock().unwrap_or_else(|e| e.into_inner());
    match g.iter_mut().find(|slot| slot.0 == item) {
        Some(slot) => slot.1 = v,
        None => g.push((item, v)),
    }
}

/// The stand-in's count of unmapped pages of a guest range.
#[cfg(not(all(target_os = "android", not(test))))]
pub fn set_guest_unmapped(n: u64) {
    UNMAPPED.store(n, std::sync::atomic::Ordering::Relaxed);
}

// ---- the placed memory ----

/// `mtl_addr`: 1 when `[addr, addr + len)` is placed memory. Off Android nothing is placed.
pub fn addr(addr: u64, len: u64) -> c_int {
    note(Call::Addr(addr, len));
    #[cfg(all(target_os = "android", not(test)))]
    {
        let mut buf: *mut c_void = std::ptr::null_mut();
        let mut off = 0u64;
        // SAFETY: the out pointers are the caller's.
        unsafe { mtl_addr(addr, len, &mut buf, &mut off) }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = len;
        c_int::from(PLACED.load(std::sync::atomic::Ordering::Relaxed) != 0)
    }
}

#[cfg(not(all(target_os = "android", not(test))))]
static PLACED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The stand-in's answer for a placed range.
#[cfg(not(all(target_os = "android", not(test))))]
pub fn set_placed(on: bool) {
    PLACED.store(u64::from(on), std::sync::atomic::Ordering::Relaxed);
}
// ---- CPU texture writes ----

/// `dm_guest_write_prepare`: lifts write protection from the pages of `[addr, addr + len)` and marks them
/// written, before the host writes them.
pub fn guest_write_prepare(addr: *mut u8, len: usize) {
    note(Call::WritePrepare(addr as u64, len));
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: the call only changes the protection of the pages of the range.
    unsafe { crate::crash::dm_guest_write_prepare(addr.cast(), len) };
}

/// `mtl_tex_write_region`: the written region goes into the host image.
pub fn tex_write_region(t: *const Tex, level: u32, layer0: u32, r: *const CopyRegion, src: *const u8, row: usize, img: usize) {
    note(Call::TexWriteRegion(t as u64, level, layer0, src as u64, row, img));
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: t, r and src come from the game's call.
    unsafe { crate::gfx::tex::capi::mtl_tex_write_region(t.cast(), level, layer0, r, src, row, img) };
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = r;
    }
}

/// Whether the four bytes at `addr` can be read (`plat_mem_read`). The stand-in refuses the address set by
/// [`set_unreadable`].
pub fn mem_readable(addr: u64) -> bool {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let mut mg = 0u32;
        // SAFETY: the copy goes through the kernel, which checks the source.
        unsafe { crate::plat::memory::plat_mem_read(addr, (&raw mut mg).cast(), 4) == 0 }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        addr != UNREADABLE.load(std::sync::atomic::Ordering::Relaxed)
    }
}

#[cfg(not(all(target_os = "android", not(test))))]
static UNREADABLE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The stand-in's unreadable address.
#[cfg(not(all(target_os = "android", not(test))))]
pub fn set_unreadable(addr: u64) {
    UNREADABLE.store(addr, std::sync::atomic::Ordering::Relaxed);
}
