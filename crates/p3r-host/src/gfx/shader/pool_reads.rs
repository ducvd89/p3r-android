//! The hook over `vkCreateShaderModule` / `vkDestroyShaderModule` (`vka_shader.c`'s `csm_pfb`, `dsm_pfb`,
//! `vka_shader_pfb_hook`, `vka_shader_pfb_pick`): every module made reports the pool IDs it reads.
//!
//! The hook sits over the driver's entry, so every module of the library and every variant made from it at
//! pipeline time carries the code; the replay's own modules read no pool and pass unchanged. A pixel module
//! given `EarlyFragmentTests` gets a twin without them for the pipelines whose tests must stay late. A
//! module the rewrite refuses is used as it is: its pool reads report nothing, counted and logged.
//!
//! The twin list is [`Twins`], pure and tested; the hook itself is thin.

use crate::gfx::vk::*;
use std::ffi::c_int;
#[cfg(all(target_os = "android", not(test)))]
use crate::gfx::spv_patch::pool_fb::{self, Feedback};
#[cfg(all(target_os = "android", not(test)))]
use crate::vlog;
#[cfg(all(target_os = "android", not(test)))]
use crate::vred;
#[cfg(all(target_os = "android", not(test)))]
use std::ffi::c_uint;
#[cfg(all(target_os = "android", not(test)))]
use std::ptr::addr_of_mut;
#[cfg(all(target_os = "android", not(test)))]
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
#[cfg(all(target_os = "android", not(test)))]
use std::sync::{Mutex, MutexGuard, OnceLock};

/// `DMSH_VK_SET_POOL`, `DMSH_VK_POOL_TEX_BINDING`, `VKA_POOL_FB_SET`, `VKA_POOL_FB_BINDING`.
#[cfg(all(target_os = "android", not(test)))]
const SET_POOL: u32 = 1;
#[cfg(all(target_os = "android", not(test)))]
const POOL_TEX_BINDING: u32 = 0;
#[cfg(all(target_os = "android", not(test)))]
const FB_SET: u32 = 2;
#[cfg(all(target_os = "android", not(test)))]
const FB_BINDING: u32 = 0;
/// `DMSH_VK_SPEC_ALPHA_FUNC`.
#[cfg(all(target_os = "android", not(test)))]
const ALPHA_SPEC: u32 = 1;
/// `VKA_PFB_EARLY`: a pixel shader whose tests can give the same result early.
#[cfg(all(target_os = "android", not(test)))]
const PFB_EARLY: u32 = 2;
/// `codeSize < 20`: the rewrite looks at no module of fewer than five words.
#[cfg(any(test, target_os = "android"))]
const MIN_BYTES: usize = 20;

#[cfg(all(target_os = "android", not(test)))]
unsafe extern "C" {
    /// `vka_tex.c`: the texture pool reads decided, and their buffers made. 0 = off.
    fn vka_tex_pfb_flags() -> c_uint;
}

/// `pfb_twin`: a module with its depth tests early, and the same module without them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Twin {
    pub early: VkShaderModule,
    pub late: VkShaderModule,
    /// 0: no mode added; 1: the tests may always run early; 2: only when the alpha test is off.
    pub kind: c_int,
}

/// The twins kept, in no order: one is found by its early module and taken out by swapping with the last,
/// as the C's array does.
#[derive(Default)]
pub struct Twins {
    list: Vec<Twin>,
}

impl Twins {
    pub const fn new() -> Self {
        Self { list: Vec::new() }
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }

    /// Whether another fits without the array being grown.
    pub fn room(&self) -> bool {
        self.list.len() < self.list.capacity()
    }

    /// Grows the array as the C's `realloc` does: doubled, or 256 when it is empty.
    pub fn grow(&mut self) {
        let nc = if self.list.capacity() == 0 { 256 } else { 2 * self.list.capacity() };
        self.list.reserve_exact(nc - self.list.len());
    }

    /// Adds one. The caller has already made both modules.
    pub fn add(&mut self, early: VkShaderModule, late: VkShaderModule, kind: c_int) {
        self.list.push(Twin { early, late, kind });
    }

    /// Takes one out by its early module, swapping it with the last.
    pub fn take(&mut self, early: VkShaderModule) -> Option<Twin> {
        let i = self.list.iter().position(|t| t.early == early)?;
        let last = self.list.len() - 1;
        self.list.swap(i, last);
        self.list.pop()
    }

    /// The late module of `early` when this pipeline's tests must stay late: alpha to coverage, or the
    /// alpha test on when its discard is the module's only one.
    pub fn pick(&self, early: VkShaderModule, a2c: bool, alpha_func: c_int) -> Option<VkShaderModule> {
        let t = self.list.iter().find(|t| t.early == early)?;
        if a2c || (t.kind == 2 && alpha_func != 0) {
            Some(t.late)
        } else {
            None
        }
    }
}

/// The twins, under their own lock (`g_twmu`).
#[cfg(all(target_os = "android", not(test)))]
static TW: Mutex<Twins> = Mutex::new(Twins::new());

#[cfg(all(target_os = "android", not(test)))]
fn tw() -> MutexGuard<'static, Twins> {
    TW.lock().unwrap_or_else(|e| e.into_inner())
}

/// `g_pfb_mods`, `g_pfb_sites`, `g_pfb_early`, `g_pfb_blind`.
#[cfg(all(target_os = "android", not(test)))]
static MODS: AtomicU64 = AtomicU64::new(0);
#[cfg(all(target_os = "android", not(test)))]
static SITES: AtomicU64 = AtomicU64::new(0);
#[cfg(all(target_os = "android", not(test)))]
static EARLY: AtomicU64 = AtomicU64::new(0);
#[cfg(all(target_os = "android", not(test)))]
static BLIND: AtomicU64 = AtomicU64::new(0);

/// The driver's own entries, kept when the table's are replaced.
#[cfg(all(target_os = "android", not(test)))]
struct Next {
    csm: PFN_vkCreateShaderModule,
    dsm: PFN_vkDestroyShaderModule,
}

#[cfg(all(target_os = "android", not(test)))]
static NEXT: OnceLock<Next> = OnceLock::new();

/// The rewrite's arguments that never change.
#[cfg(all(target_os = "android", not(test)))]
fn fb(w: &[u32], flags: u32) -> Result<Option<Feedback>, String> {
    pool_fb::pool_fb(w, SET_POOL, POOL_TEX_BINDING, FB_SET, FB_BINDING, flags, ALPHA_SPEC)
}

/// `csm_pfb`: one module made, with its pool reads reported.
#[cfg(all(target_os = "android", not(test)))]
pub unsafe extern "C" fn csm_pfb(d: VkDevice, ci: *const VkShaderModuleCreateInfo, a: *const VkAllocationCallbacks, m: *mut VkShaderModule) -> VkResult {
    // SAFETY: the device is up and the caller's pointers.
    let fl = unsafe { vka_tex_pfb_flags() };
    if fl == 0 || ci.is_null() {
        return create(d, ci, a, m);
    }
    // SAFETY: the caller's create info.
    let ci = unsafe { &*ci };
    if ci.pCode.is_null() || ci.codeSize < MIN_BYTES {
        return create(d, ci as *const VkShaderModuleCreateInfo, a, m);
    }
    // SAFETY: the words the caller gave.
    let words = unsafe { std::slice::from_raw_parts(ci.pCode, ci.codeSize / 4) };
    let o = match fb(words, fl) {
        // The module reads no pool: it is made as it is, and nothing is said.
        Ok(None) => return create(d, ci as *const VkShaderModuleCreateInfo, a, m),
        // The rewrite refused: the module is used as it is and reports nothing.
        Err(e) => {
            if !e.is_empty() {
                let n = BLIND.fetch_add(1, Relaxed);
                if n < 8 {
                    vred!("texture pool reads: a module's pool reads report nothing ({e}): a texture it alone reads through the pool is not made");
                }
            }
            return create(d, ci as *const VkShaderModuleCreateInfo, a, m);
        }
        Ok(Some(o)) => o,
    };
    let mut c2 = *ci;
    c2.codeSize = o.module.len() * 4;
    c2.pCode = o.module.as_ptr();
    let r = create(d, &raw const c2, a, m);
    if r != 0 {
        return r;
    }
    let nm = MODS.fetch_add(1, Relaxed) + 1;
    SITES.fetch_add(o.sites as u64, Relaxed);
    let mut r = r;
    if o.early != 0 {
        // The twin without EarlyFragmentTests.
        EARLY.fetch_add(1, Relaxed);
        let late = fb(words, fl & !PFB_EARLY);
        let mut lm = VkShaderModule::NULL;
        let made = match late {
            Ok(Some(ref l)) => {
                c2.codeSize = l.module.len() * 4;
                c2.pCode = l.module.as_ptr();
                let rr = create(d, &raw const c2, a, &mut lm);
                if rr != 0 {
                    lm = VkShaderModule::NULL;
                }
                true
            }
            _ => false,
        };
        {
            let mut g = tw();
            if !lm.is_null() && !g.room() {
                g.grow();
            }
            if !lm.is_null() && g.room() {
                g.add(m.read_unaligned(), lm, o.early);
                lm = VkShaderModule::NULL;
            }
        }
        // No twin: the module without the mode serves every pipeline (late tests: correct, slower).
        // This runs when the twin could not be kept OR its words were not made, not when the driver
        // refused the twin.
        if !lm.is_null() || !made {
            if !lm.is_null() {
                destroy(d, lm, a);
            }
            destroy(d, m.read_unaligned(), a);
            m.write(VkShaderModule::NULL);
            let w2 = match fb(words, fl & !PFB_EARLY) {
                Ok(Some(w2)) => w2,
                _ => return create(d, ci as *const VkShaderModuleCreateInfo, a, m),
            };
            c2.codeSize = w2.module.len() * 4;
            c2.pCode = w2.module.as_ptr();
            r = create(d, &raw const c2, a, m);
        }
    }
    if nm == 1 || nm & (nm - 1) == 0 {
        vlog!(
            "texture pool reads: {nm} modules report the pool IDs they read ({} reads given the code, {} pixel modules with early depth tests and a twin without, {} refused; DM_VK_POOL_FB=0 off)",
            SITES.load(Relaxed),
            EARLY.load(Relaxed),
            BLIND.load(Relaxed)
        );
    }
    r
}

/// `dsm_pfb`: one module destroyed, with its twin when it has one.
#[cfg(all(target_os = "android", not(test)))]
pub unsafe extern "C" fn dsm_pfb(d: VkDevice, m: VkShaderModule, a: *const VkAllocationCallbacks) {
    let mut late = VkShaderModule::NULL;
    if !m.is_null() {
        if let Some(t) = tw().take(m) {
            late = t.late;
        }
    }
    if !late.is_null() {
        destroy(d, late, a);
    }
    destroy(d, m, a);
}

/// `vka_shader_pfb_hook`: the driver's entries into the table's, once. The C's "already hooked" test is
/// whether the table's entry is this one; [`NEXT`] holds the driver's own, so it is taken for that.
#[cfg(all(target_os = "android", not(test)))]
pub fn hook() {
    // SAFETY: device creation, one thread, and nothing compiles before this.
    let t = unsafe { &mut *addr_of_mut!(crate::gfx::vka::vk) };
    let Some(csm) = t.vkCreateShaderModule else { return };
    let Some(dsm) = t.vkDestroyShaderModule else { return };
    if NEXT.set(Next { csm, dsm }).is_err() {
        return;
    }
    t.vkCreateShaderModule = Some(csm_pfb);
    t.vkDestroyShaderModule = Some(dsm_pfb);
}

/// `vka_shader_pfb_pick`: the twin of a module when this pipeline's depth tests must stay late.
#[cfg(all(target_os = "android", not(test)))]
pub fn pick(m: VkShaderModule, a2c: bool, alpha_func: c_int) -> VkShaderModule {
    if m.is_null() {
        return m;
    }
    tw().pick(m, a2c, alpha_func).unwrap_or(m)
}

/// The driver's own `vkCreateShaderModule`.
#[cfg(all(target_os = "android", not(test)))]
fn create(d: VkDevice, ci: *const VkShaderModuleCreateInfo, a: *const VkAllocationCallbacks, m: *mut VkShaderModule) -> VkResult {
    // SAFETY: the caller's pointers and the device.
    unsafe { (NEXT.get().unwrap_unchecked().csm)(d, ci, a, m) }
}

/// The driver's own `vkDestroyShaderModule`.
#[cfg(all(target_os = "android", not(test)))]
fn destroy(d: VkDevice, m: VkShaderModule, a: *const VkAllocationCallbacks) {
    // SAFETY: the caller's device and the module.
    unsafe { (NEXT.get().unwrap_unchecked().dsm)(d, m, a) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A module handle by number.
    fn m(n: u64) -> VkShaderModule {
        VkShaderModule(n)
    }

    #[test]
    fn a_twin_is_found_by_its_early_module_and_taken_out_by_a_swap() {
        let mut g = Twins::new();
        g.add(m(11), m(101), 1);
        g.add(m(22), m(102), 2);
        g.add(m(33), m(103), 2);
        assert_eq!(g.len(), 3);
        // take out the first: the last takes its place
        assert_eq!(g.take(m(11)), Some(Twin { early: m(11), late: m(101), kind: 1 }));
        assert_eq!(g.len(), 2);
        assert_eq!(g.list[0].early, m(33));
        assert_eq!(g.list[1].early, m(22));
        // a module with no twin is not there
        assert_eq!(g.take(m(99)), None);
        // and taking the last out leaves the rest as they were
        assert_eq!(g.take(m(22)), Some(Twin { early: m(22), late: m(102), kind: 2 }));
        assert_eq!(g.len(), 1);
        assert_eq!(g.list[0].early, m(33));
    }

    #[test]
    fn a_twin_is_picked_only_when_the_tests_must_stay_late() {
        let mut g = Twins::new();
        g.add(m(11), m(101), 1);
        g.add(m(22), m(102), 2);
        // alpha to coverage takes the late one whatever the kind
        assert_eq!(g.pick(m(11), true, 0), Some(m(101)));
        assert_eq!(g.pick(m(22), true, 0), Some(m(102)));
        // otherwise only kind 2 with the alpha test on
        assert_eq!(g.pick(m(11), false, 1), None);
        assert_eq!(g.pick(m(22), false, 1), Some(m(102)));
        assert_eq!(g.pick(m(22), false, 0), None);
        // a module with no twin is never picked
        assert_eq!(g.pick(m(99), true, 1), None);
    }

    #[test]
    fn the_array_grows_to_double_and_then_to_two_hundred_fifty_six() {
        let mut g = Twins::new();
        assert!(!g.room());
        g.grow();
        assert!(g.room());
        assert_eq!(g.list.capacity(), 256);
        for i in 0..256 {
            g.add(m(i), m(i + 1000), 1);
        }
        assert!(!g.room());
        g.grow();
        assert_eq!(g.list.capacity(), 512);
    }

    #[test]
    fn the_rewrite_looks_at_no_module_of_fewer_than_twenty_bytes() {
        assert_eq!(MIN_BYTES, 20);
    }
}
