//! The hooks `init_once` puts into the device before anything runs on it: the host's floating-point
//! environment around the calls that compile, and the descriptor lock of Qualcomm's old driver.
//!
//! The game's code runs natively with the FPCR its SDK sets (flush-to-zero), and a thread created by the
//! host inherits it. Qualcomm's shader compiler makes different pipelines from the same SPIR-V with
//! flush-to-zero on, so every thread the host makes sets the host's FPCR (0) when it starts, and the
//! entries that compile go through wrappers that do it around the driver's call and put the caller's
//! back afterwards.

use std::ffi::{CStr, c_char, c_int};
use std::ptr::{addr_of_mut, null};
use std::sync::{Mutex, MutexGuard, OnceLock, TryLockError};
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering::*};

use super::auto;
use crate::gfx::vk::*;
use crate::gfx::vka::{self, v};
use crate::vlog;

/// A Linux process starts with FPCR 0, and so do the threads ART makes.
const HOST_FPCR: u64 = 0;

/// How many "started with the game's FPCR" lines one run has.
const FP_LOG_MAX: i32 = 8;

fn fpcr_get() -> u64 {
    let v: u64;
    // SAFETY: mrs reads the FPCR into a register and writes nothing else.
    unsafe { core::arch::asm!("mrs {}, fpcr", out(reg) v, options(nostack, preserves_flags)) };
    v
}

fn fpcr_set(v: u64) {
    // SAFETY: msr writes the FPCR from a register and reads nothing else.
    unsafe { core::arch::asm!("msr fpcr, {}", in(reg) v, options(nostack, preserves_flags)) };
}

/// The host's FPCR on this thread; returns the FPCR the thread had. Written only when it differs.
fn fp_enter() -> u64 {
    let v = fpcr_get();
    if v != HOST_FPCR {
        fpcr_set(HOST_FPCR);
    }
    v
}

fn fp_leave(was: u64) {
    if fpcr_get() != was {
        fpcr_set(was);
    }
}

/// The host's FPCR on this thread. `who` names a thread the host made; without one nothing is logged.
/// Returns the FPCR the thread had, for [`vka_fp_back`].
#[unsafe(no_mangle)]
pub extern "C" fn vka_fp_host(who: *const c_char) -> u64 {
    let was = fp_enter();
    static SAID: AtomicI32 = AtomicI32::new(0);
    if !who.is_null() && was != HOST_FPCR && SAID.fetch_add(1, Relaxed) < FP_LOG_MAX {
        // SAFETY: a NUL-terminated C string the caller keeps.
        let who = unsafe { CStr::from_ptr(who) }.to_string_lossy();
        vlog!("{who}: started with the game's FPCR {was:#x}, the host's (0) set");
    }
    was
}

/// Puts back the FPCR [`vka_fp_host`] returned.
#[unsafe(no_mangle)]
pub extern "C" fn vka_fp_back(was: u64) {
    fp_leave(was);
}

/// The driver's own compile entries, kept when the table's are replaced.
struct Compiles {
    csm: Option<PFN_vkCreateShaderModule>,
    cgp: Option<PFN_vkCreateGraphicsPipelines>,
    ccp: Option<PFN_vkCreateComputePipelines>,
}

static ORIG: OnceLock<Compiles> = OnceLock::new();

// SAFETY of the unwraps below: a wrapper is in the table only where the entry it replaced was there, and
// the install fills ORIG before it puts any of them in.
unsafe extern "C" fn fp_csm(d: VkDevice, ci: *const VkShaderModuleCreateInfo, a: *const VkAllocationCallbacks, m: *mut VkShaderModule) -> VkResult {
    let f = vka_fp_host(null());
    let r = unsafe { ORIG.get().unwrap_unchecked().csm.unwrap_unchecked()(d, ci, a, m) };
    vka_fp_back(f);
    r
}

unsafe extern "C" fn fp_cgp(d: VkDevice, c: VkPipelineCache, n: u32, ci: *const VkGraphicsPipelineCreateInfo, a: *const VkAllocationCallbacks, p: *mut VkPipeline) -> VkResult {
    let f = vka_fp_host(null());
    let r = unsafe { ORIG.get().unwrap_unchecked().cgp.unwrap_unchecked()(d, c, n, ci, a, p) };
    vka_fp_back(f);
    r
}

unsafe extern "C" fn fp_ccp(d: VkDevice, c: VkPipelineCache, n: u32, ci: *const VkComputePipelineCreateInfo, a: *const VkAllocationCallbacks, p: *mut VkPipeline) -> VkResult {
    let f = vka_fp_host(null());
    let r = unsafe { ORIG.get().unwrap_unchecked().ccp.unwrap_unchecked()(d, c, n, ci, a, p) };
    vka_fp_back(f);
    r
}

/// Puts the FPCR wrappers into the `vk` table's three compile entries, so they compile with the host's
/// FPCR on whatever thread calls them. An entry the driver lacks stays null. `init_once`, before the
/// shader module hook, so the module it makes is the rewritten one.
#[unsafe(no_mangle)]
pub extern "C" fn vka_fp_wrap() {
    // SAFETY: device creation, one thread, and nothing compiles before this.
    let t = unsafe { &mut *addr_of_mut!(vka::vk) };
    let o = ORIG.get_or_init(|| Compiles { csm: t.vkCreateShaderModule, cgp: t.vkCreateGraphicsPipelines, ccp: t.vkCreateComputePipelines });
    if o.csm.is_some() {
        t.vkCreateShaderModule = Some(fp_csm);
    }
    if o.cgp.is_some() {
        t.vkCreateGraphicsPipelines = Some(fp_cgp);
    }
    if o.ccp.is_some() {
        t.vkCreateComputePipelines = Some(fp_ccp);
    }
}

/// Calls through the descriptor lock, and those that found it held: vka_draw.c's descriptors line.
#[unsafe(no_mangle)]
pub static vka_desc_lock_calls: AtomicU64 = AtomicU64::new(0);
#[unsafe(no_mangle)]
pub static vka_desc_lock_waits: AtomicU64 = AtomicU64::new(0);
/// Descriptor writes go through one lock (the draw path reads it).
#[unsafe(no_mangle)]
pub static mut vka_desc_lock_on: c_int = 0;

/// The encoder thread makes the replay's push descriptor calls while the replay thread goes on with its
/// own updates. Vulkan allows that, but Qualcomm's driver before 512.800 crashed in a place both calls
/// share, so on it every descriptor write takes this one lock.
static DESC_MU: Mutex<()> = Mutex::new(());

/// The driver's own descriptor entries, kept when the table's are replaced.
struct Desc {
    upd: Option<PFN_vkUpdateDescriptorSets>,
    push: Option<PFN_vkCmdPushDescriptorSetKHR>,
}

static DESC: OnceLock<Desc> = OnceLock::new();

/// One descriptor write at a time: counted, and waited for when the other thread holds the lock.
fn desc_lock() -> MutexGuard<'static, ()> {
    vka_desc_lock_calls.fetch_add(1, Relaxed);
    match DESC_MU.try_lock() {
        Ok(g) => g,
        Err(TryLockError::Poisoned(e)) => e.into_inner(),
        Err(TryLockError::WouldBlock) => {
            vka_desc_lock_waits.fetch_add(1, Relaxed);
            DESC_MU.lock().unwrap_or_else(|e| e.into_inner())
        }
    }
}

unsafe extern "C" fn desc_upd(d: VkDevice, nw: u32, w: *const VkWriteDescriptorSet, nc: u32, c: *const VkCopyDescriptorSet) {
    let g = desc_lock();
    // SAFETY: the wrapper is in the table only where the entry it replaced was there.
    unsafe { DESC.get().unwrap_unchecked().upd.unwrap_unchecked()(d, nw, w, nc, c) };
    drop(g);
}

unsafe extern "C" fn desc_push(cb: VkCommandBuffer, bp: VkPipelineBindPoint, l: VkPipelineLayout, set: u32, n: u32, w: *const VkWriteDescriptorSet) {
    let g = desc_lock();
    // SAFETY: the wrapper is in the table only where the entry it replaced was there.
    unsafe { DESC.get().unwrap_unchecked().push.unwrap_unchecked()(cb, bp, l, set, n, w) };
    drop(g);
}

/// The descriptor lock for Qualcomm's own driver before 512.800, with its two wrappers. `init_once`,
/// before the encoder takes the push entry, so the encoder's own entry for the push is the locked one.
/// Installing twice does not wrap the wrapper.
#[unsafe(no_mangle)]
pub extern "C" fn vka_desc_lock_install(driver_name: *const c_char) {
    // SAFETY: the device is being made; nothing writes descriptors yet.
    let v = unsafe { v() };
    let ver = auto::qcom_version(v.props.driverVersion);
    // SAFETY: device creation, one thread, and nothing reads the switch before the log below.
    unsafe { vka_desc_lock_on = (v.qcom_old != 0) as c_int };
    // SAFETY: device creation, one thread.
    let t = unsafe { &mut *addr_of_mut!(vka::vk) };
    if unsafe { vka_desc_lock_on } != 0 && t.vkUpdateDescriptorSets.is_some() && DESC.set(Desc { upd: t.vkUpdateDescriptorSets, push: t.vkCmdPushDescriptorSetKHR }).is_ok() {
        t.vkUpdateDescriptorSets = Some(desc_upd);
        // SAFETY: set above.
        if unsafe { DESC.get().unwrap_unchecked().push }.is_some() {
            t.vkCmdPushDescriptorSetKHR = Some(desc_push);
        }
    }
    if v.qcom_old != 0 {
        // SAFETY: a NUL-terminated C string the caller keeps, or null.
        let name = unsafe {
            if driver_name.is_null() || *driver_name == 0 { "?".to_owned() } else { CStr::from_ptr(driver_name).to_string_lossy().into_owned() }
        };
        vlog!("descriptor writes: one thread at a time (Qualcomm's driver before 512.800; driver {name}, driver ID {}, version {ver}, before 512.800)", v.driver_id);
    }
}

/// Qualcomm's own driver before 512.800 ([`auto::qcom_old`]), as `init_once` asks it.
#[unsafe(no_mangle)]
pub extern "C" fn vka_qcom_is_old(driver_id: c_int, version: u32) -> c_int {
    auto::qcom_old(driver_id, version) as c_int
}

/// The first memory type of the device that fits `bits`, `want` and `avoid` ([`auto::mem_type`]).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_mem_type(bits: u32, want: VkMemoryPropertyFlags, avoid: VkMemoryPropertyFlags) -> u32 {
    // SAFETY: the device's memory properties are filled before any call, and nothing writes them after.
    let v = unsafe { v() };
    auto::mem_type(bits, &v.memp.memoryTypes[..v.memp.memoryTypeCount.min(32) as usize], want, avoid)
}