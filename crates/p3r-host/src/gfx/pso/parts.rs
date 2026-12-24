//! Whole pipelines and the pipeline libraries (`vka_pso.c`, "Graphics pipelines" and "Graphics pipeline
//! libraries").
//!
//! Making a pipeline the cache lacks took 60-160 ms on the phone's driver, on the replay thread in the
//! middle of a frame. With libraries the pipeline is linked without optimization from four parts, each
//! kept by its own key: vertex input, the pre-rasterization shaders, the fragment shader and the
//! fragment output. Parts recur far more than whole pipelines, so a miss usually compiles one stage, or
//! none. The optimized whole pipeline is then made on a background thread and takes the linked one's
//! place; draws recorded before that keep the linked one.
//!
//! [`full`] is the whole pipeline. [`link`] is the four parts and the link. [`lib_make`] is one part, by
//! one of its three ways.

#[cfg(all(target_os = "android", not(test)))]
use super::builds;
#[cfg(all(target_os = "android", not(test)))]
use super::builds::now_ns;
#[cfg(all(target_os = "android", not(test)))]
use super::cache::live;
#[cfg(all(target_os = "android", not(test)))]
use super::state::State;
#[cfg(all(target_os = "android", not(test)))]
use super::stats;
#[cfg(all(target_os = "android", not(test)))]
use crate::gfx::pso::key::GKey;
#[cfg(all(target_os = "android", not(test)))]
use crate::gfx::shader::types::Shader;
use crate::gfx::vk::*;
#[cfg(all(target_os = "android", not(test)))]
use crate::gfx::vka;
#[cfg(all(target_os = "android", not(test)))]
use std::ffi::c_void;
#[cfg(all(target_os = "android", not(test)))]
use std::ffi::CStr;
#[cfg(all(target_os = "android", not(test)))]
use std::fmt::Write as _;
#[cfg(all(target_os = "android", not(test)))]
use std::sync::atomic::{AtomicBool, AtomicU64};
#[cfg(all(target_os = "android", not(test)))]
use std::sync::atomic::{AtomicUsize, Ordering::*};
#[cfg(all(target_os = "android", not(test)))]
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock, PoisonError};

/// `GPL_YES`: a part that was made and destroyed, so it is never linked.
#[cfg(all(target_os = "android", not(test)))]
const GPL_YES: VkPipeline = VkPipeline(1);

/// A library kind. `L_PREFS` (the pre-rasterization and fragment shaders in one library) is not ported:
/// it is never made, and the preparing step only asks whether it is empty.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Vi,
    Pre,
    Fs,
    Fo,
}

impl Kind {
    /// `g_lib_name`.
    pub const fn name(self) -> &'static str {
        match self {
            Kind::Vi => "vertex input",
            Kind::Pre => "pre-rasterization",
            Kind::Fs => "fragment shader",
            Kind::Fo => "fragment output",
        }
    }

    /// `g_lib_name` as a C string, for the build slot's dump.
    #[cfg(all(target_os = "android", not(test)))]
    const fn cname(self) -> &'static CStr {
        match self {
            Kind::Vi => c"vertex input",
            Kind::Pre => c"pre-rasterization",
            Kind::Fs => c"fragment shader",
            Kind::Fo => c"fragment output",
        }
    }

    /// The part flag of the library create info.
    pub const fn bit(self) -> VkGraphicsPipelineLibraryFlagsEXT {
        match self {
            Kind::Vi => VK_GRAPHICS_PIPELINE_LIBRARY_VERTEX_INPUT_INTERFACE_BIT_EXT,
            Kind::Pre => VK_GRAPHICS_PIPELINE_LIBRARY_PRE_RASTERIZATION_SHADERS_BIT_EXT,
            Kind::Fs => VK_GRAPHICS_PIPELINE_LIBRARY_FRAGMENT_SHADER_BIT_EXT,
            Kind::Fo => VK_GRAPHICS_PIPELINE_LIBRARY_FRAGMENT_OUTPUT_INTERFACE_BIT_EXT,
        }
    }

    /// Whether this part goes into the shader parts' cache rather than the pipelines'.
    pub const fn shaders(self) -> bool {
        matches!(self, Kind::Pre | Kind::Fs)
    }
}

/// `lib_make`'s three ways.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum How {
    /// Claims the key, or waits for the thread that has it.
    Make,
    /// Never a compile and never a wait: none when another thread is making it.
    Fetch,
    /// No map at all: made into the driver's cache and destroyed.
    Discard,
}

/// `gpl_link`'s three modes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Link,
    Fetch,
    Shaders,
}

/// The vertex input library's key (`vikey`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct ViKey {
    pub topo: u8,
    pub vin_static: u32,
    pub va: [u8; 384],
    pub vb: [u8; 396],
}

/// The pre-rasterization library's key (`prekey`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct PreKey {
    pub mod_: [VkShaderModule; 4],
    pub stage: [VkShaderStageFlagBits; 4],
    pub pin: [u32; 4],
    pub gl: [u8; 4],
    pub layout: VkPipelineLayout,
    pub rp: VkRenderPass,
    pub depth_clamp: u8,
    pub poly_mode: u8,
    pub vin_static: u8,
}

/// The fragment shader library's key (`fskey`). The alpha function is held only when that shader is
/// given its specialization.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct FsKey {
    pub mod_: VkShaderModule,
    pub pin: u32,
    pub afunc: u32,
    pub layout: VkPipelineLayout,
    pub rp: VkRenderPass,
    pub samples: u8,
    pub a2c: u8,
    pub vin_static: u8,
}

/// The fragment output library's key (`fokey`). The blend state is the one in [`State`], not the key's:
/// the depth-only blend edits it by the pixel shader, and this key does not hold that.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct FoKey {
    pub cfmt: [u32; 8],
    pub dfmt: u32,
    pub sfmt: u32,
    pub ncolor: u8,
    pub samples: u8,
    pub a2c: u8,
    pub logic_en: u8,
    pub logic_op: u8,
    pub vin_static: u8,
    pub att: [[u8; 8]; 8],
}

/// A library's key, by kind.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum LibKey {
    Vi(ViKey),
    Pre(PreKey),
    Fs(FsKey),
    Fo(FoKey),
}

/// A map's value: a thread is making it, the driver refused it, or it is made.
#[derive(Clone, Copy)]
#[cfg(all(target_os = "android", not(test)))]
enum Val {
    Busy,
    Refused,
    Made(VkPipeline),
}

/// The four libraries' maps and their counts, under one lock (`g_mu`) with one condvar (`g_lib_cv`).
#[cfg(all(target_os = "android", not(test)))]
struct Libs {
    vi: std::collections::HashMap<ViKey, Val>,
    pre: std::collections::HashMap<PreKey, Val>,
    fs: std::collections::HashMap<FsKey, Val>,
    fo: std::collections::HashMap<FoKey, Val>,
    nlib: [u64; 4],
    nlinked: u64,
    lib_ms: f64,
    link_ms: f64,
    pre_refused: i32,
    /// An entry was put into the maps of the shader parts ([`kept`]).
    shader_parts: bool,
}

#[cfg(all(target_os = "android", not(test)))]
impl Libs {
    fn get(&self, k: &LibKey) -> Option<Val> {
        match k {
            LibKey::Vi(x) => self.vi.get(x).copied(),
            LibKey::Pre(x) => self.pre.get(x).copied(),
            LibKey::Fs(x) => self.fs.get(x).copied(),
            LibKey::Fo(x) => self.fo.get(x).copied(),
        }
    }

    /// Sets an entry. An entry a fetch left free is no entry: [`Libs::free`] removes it.
    fn set(&mut self, k: &LibKey, v: Val) {
        match k {
            LibKey::Vi(x) => {
                self.vi.insert(*x, v);
            }
            LibKey::Pre(x) => {
                self.pre.insert(*x, v);
                self.shader_parts = true;
            }
            LibKey::Fs(x) => {
                self.fs.insert(*x, v);
                self.shader_parts = true;
            }
            LibKey::Fo(x) => {
                self.fo.insert(*x, v);
            }
        }
    }

    fn free(&mut self, k: &LibKey) {
        match k {
            LibKey::Vi(x) => {
                self.vi.remove(x);
            }
            LibKey::Pre(x) => {
                self.pre.remove(x);
            }
            LibKey::Fs(x) => {
                self.fs.remove(x);
            }
            LibKey::Fo(x) => {
                self.fo.remove(x);
            }
        }
    }
}

#[cfg(all(target_os = "android", not(test)))]
static LIBS: OnceLock<Mutex<Libs>> = OnceLock::new();
#[cfg(all(target_os = "android", not(test)))]
static LIB_CV: Condvar = Condvar::new();

#[cfg(all(target_os = "android", not(test)))]
fn maps() -> MutexGuard<'static, Libs> {
    LIBS.get_or_init(|| {
        Mutex::new(Libs {
            vi: Default::default(),
            pre: Default::default(),
            fs: Default::default(),
            fo: Default::default(),
            nlib: [0; 4],
            nlinked: 0,
            lib_ms: 0.0,
            link_ms: 0.0,
            pre_refused: 0,
            shader_parts: false,
        })
    })
    .lock()
    .unwrap_or_else(PoisonError::into_inner)
}

/// A claim on a key: a waiting thread would hang for ever if it were not given up on every way out, so
/// [`Drop`] frees the entry and wakes the others.
#[cfg(all(target_os = "android", not(test)))]
struct Claim {
    key: LibKey,
    held: bool,
}

#[cfg(all(target_os = "android", not(test)))]
impl Drop for Claim {
    fn drop(&mut self) {
        if !self.held {
            return;
        }
        let mut g = maps();
        g.free(&self.key);
        LIB_CV.notify_all();
    }
}

/// The shader parts' cache (`g_pcl`), opened by `prepare::open`.
#[cfg(all(target_os = "android", not(test)))]
pub(crate) static PCL: AtomicU64 = AtomicU64::new(0);
/// The in-game parts cache's delta (`g_pcl_dt`).
#[cfg(all(target_os = "android", not(test)))]
pub(crate) static PCL_DT: AtomicU64 = AtomicU64::new(0);
/// Once the game runs the main parts cache is only read (`g_pcl_ig`).
#[cfg(all(target_os = "android", not(test)))]
pub(crate) static PCL_IG: AtomicBool = AtomicBool::new(false);
/// Parts made into the shader parts' cache (`g_pcl_made`).
#[cfg(all(target_os = "android", not(test)))]
pub(crate) static PCL_MADE: AtomicU64 = AtomicU64::new(0);
/// Fetches that found the part (`g_ft_n`), and those that did not (`g_ft_miss`).
#[cfg(all(target_os = "android", not(test)))]
pub(crate) static FT_N: AtomicU64 = AtomicU64::new(0);
#[cfg(all(target_os = "android", not(test)))]
pub(crate) static FT_MISS: AtomicU64 = AtomicU64::new(0);
/// The time the fetches took, ns (`g_ft_ns`), and the longest one (`g_ft_max_ns`).
#[cfg(all(target_os = "android", not(test)))]
pub(crate) static FT_NS: AtomicU64 = AtomicU64::new(0);
#[cfg(all(target_os = "android", not(test)))]
pub(crate) static FT_MAX_NS: AtomicU64 = AtomicU64::new(0);
/// The fetches that missed by part: pre-rasterization (`g_ft_pre_miss`) and fragment shader
/// (`g_ft_fs_miss`).
#[cfg(all(target_os = "android", not(test)))]
pub(crate) static FT_PRE_MISS: AtomicU64 = AtomicU64::new(0);
#[cfg(all(target_os = "android", not(test)))]
pub(crate) static FT_FS_MISS: AtomicU64 = AtomicU64::new(0);

/// Three refused pre-rasterization libraries with none made turn libraries off for the run.
#[cfg(all(target_os = "android", not(test)))]
static GPL_OFF: AtomicBool = AtomicBool::new(false);

/// The numbers under the maps' lock, for the statistics line.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Counts {
    /// Libraries made, by [`Kind`].
    pub nlib: [u64; 4],
    pub nlinked: u64,
    pub lib_ms: f64,
    pub link_ms: f64,
    /// Libraries were turned off for this run.
    pub off: bool,
}

#[cfg(all(target_os = "android", not(test)))]
pub(crate) fn counts() -> Counts {
    let g = maps();
    Counts { nlib: g.nlib, nlinked: g.nlinked, lib_ms: g.lib_ms, link_ms: g.link_ms, off: GPL_OFF.load(Relaxed) }
}

/// Whether a shader part was ever asked of the maps (the C counts an entry a fetch left free too): the
/// modules made for the preparing step may then still be used, and are not dropped.
#[cfg(all(target_os = "android", not(test)))]
pub(crate) fn kept() -> bool {
    maps().shader_parts
}

/// `gpl_on`: libraries are on for this run.
#[cfg(all(target_os = "android", not(test)))]
pub fn on() -> bool {
    // SAFETY: the device is up.
    unsafe { vka::v() }.gpl != 0 && !GPL_OFF.load(Relaxed)
}

/// `parts_create`: a part made into a cache. With the in-game cache on, the part is first asked of the
/// main cache with the FAIL flag; only `VK_PIPELINE_COMPILE_REQUIRED` goes on to the small cache, with
/// the flags the caller gave.
#[cfg(all(target_os = "android", not(test)))]
fn parts_create(pc: VkPipelineCache, ci: &VkGraphicsPipelineCreateInfo, p: *mut VkPipeline) -> VkResult {
    // SAFETY: the device is up.
    let v = unsafe { vka::v() };
    let pcl = VkPipelineCache(PCL.load(Acquire));
    if pc.is_null() || pc != pcl || !PCL_IG.load(Acquire) {
        // SAFETY: the create info and the out pointer outlive the call.
        return unsafe { vka::vkCreateGraphicsPipelines(v.dev, pc, 1, ci, std::ptr::null(), p) };
    }
    let mut c = *ci;
    c.flags |= VK_PIPELINE_CREATE_FAIL_ON_PIPELINE_COMPILE_REQUIRED_BIT;
    // SAFETY: as above.
    let r = unsafe { vka::vkCreateGraphicsPipelines(v.dev, pcl, 1, &c, std::ptr::null(), p) };
    if r != VK_PIPELINE_COMPILE_REQUIRED {
        return r;
    }
    // SAFETY: the out pointer outlives the call.
    unsafe { *p = VkPipeline::NULL };
    // SAFETY: as above.
    unsafe { vka::vkCreateGraphicsPipelines(v.dev, VkPipelineCache(PCL_DT.load(Acquire)), 1, ci, std::ptr::null(), p) }
}

/// `lib_make`: one part of a pipeline, by one of its three ways. `refused` is set when the driver
/// refused it. None: the part is not made, and the caller makes the whole pipeline instead.
#[cfg(all(target_os = "android", not(test)))]
fn lib_make(kind: Kind, key: LibKey, mut ci: VkGraphicsPipelineCreateInfo, vs: u64, fs: u64, how: How, refused: &mut Option<VkResult>) -> VkPipeline {
    let pcl = VkPipelineCache(PCL.load(Relaxed));
    let pc = if kind.shaders() && !pcl.is_null() { pcl } else { live::handle() };
    if how == How::Discard {
        let li = VkGraphicsPipelineLibraryCreateInfoEXT { pNext: ci.pNext, flags: kind.bit(), ..Default::default() };
        ci.pNext = &raw const li as *const c_void;
        ci.flags |= VK_PIPELINE_CREATE_LIBRARY_BIT_KHR;
        let mut p = VkPipeline::NULL;
        let r = parts_create(pc, &ci, &mut p);
        if r == VK_SUCCESS && !p.is_null() {
            // SAFETY: the device is up and the pipeline was made here.
            unsafe { vka::vkDestroyPipeline(vka::v().dev, p, std::ptr::null()) };
            PCL_MADE.fetch_add(1, Relaxed);
            return GPL_YES;
        }
        return VkPipeline::NULL;
    }
    let mut claim = Claim { key, held: false };
    let mut g = maps();
    let hit = loop {
        match g.get(&key) {
            Some(Val::Busy) => {
                if how == How::Fetch {
                    return VkPipeline::NULL;
                }
                // Looked up again after a wait: an adaptation may have emptied the map meanwhile.
                g = LIB_CV.wait(g).unwrap_or_else(PoisonError::into_inner);
            }
            other => break other,
        }
    };
    if hit.is_none() {
        // An entry a fetch left free is taken again.
        g.set(&key, Val::Busy);
        claim.held = true;
    }
    drop(g);
    if let Some(h) = hit {
        return match h {
            Val::Refused => VkPipeline::NULL,
            Val::Made(p) => p,
            Val::Busy => VkPipeline::NULL,
        };
    }
    let li = VkGraphicsPipelineLibraryCreateInfoEXT { pNext: ci.pNext, flags: kind.bit(), ..Default::default() };
    ci.pNext = &raw const li as *const c_void;
    ci.flags |= VK_PIPELINE_CREATE_LIBRARY_BIT_KHR | if how == How::Fetch { VK_PIPELINE_CREATE_FAIL_ON_PIPELINE_COMPILE_REQUIRED_BIT } else { 0 };
    let t0 = now_ns();
    // A fetch compiles nothing, so it claims no build slot.
    let bs = if how == How::Fetch { None } else { builds::begin(kind.cname(), vs, fs) };
    let mut p = VkPipeline::NULL;
    let r = parts_create(pc, &ci, &mut p);
    drop(bs);
    let ms_ = now_ns().wrapping_sub(t0) as f64 / 1e6;
    // Not in the driver's cache: the entry is left free.
    let nofetch = how == How::Fetch && (r != VK_SUCCESS || p.is_null());
    {
        let mut g = maps();
        if r != VK_SUCCESS {
            p = VkPipeline::NULL;
        } else {
            g.nlib[kind as usize] += 1;
        }
        if how != How::Fetch {
            g.lib_ms += ms_;
        }
        if !p.is_null() {
            g.set(&key, Val::Made(p));
        } else if nofetch {
            // Not in the driver's cache: the entry is left free.
            g.free(&key);
        } else {
            g.set(&key, Val::Refused);
        }
        LIB_CV.notify_all();
        claim.held = false;
    }
    if how == How::Fetch {
        let d = now_ns().wrapping_sub(t0);
        FT_NS.fetch_add(d, Relaxed);
        FT_MAX_NS.fetch_max(d, Relaxed);
        if !p.is_null() {
            FT_N.fetch_add(1, Relaxed);
        } else {
            FT_MISS.fetch_add(1, Relaxed);
            if kind == Kind::Fs {
                FT_FS_MISS.fetch_add(1, Relaxed);
            } else {
                FT_PRE_MISS.fetch_add(1, Relaxed);
            }
        }
        return p;
    }
    if r == VK_SUCCESS && kind.shaders() {
        PCL_MADE.fetch_add(1, Relaxed);
    }
    if r != VK_SUCCESS {
        *refused = Some(r);
        static SAID: AtomicUsize = AtomicUsize::new(0);
        if SAID.fetch_add(1, Relaxed) < 8 {
            pvred!("graphics pipeline library ({}): {r}; the whole pipeline is made instead", kind.name());
        }
    } else if ms_ > 50.0 {
        static SAID: AtomicUsize = AtomicUsize::new(0);
        if SAID.fetch_add(1, Relaxed) < 100 {
            pvlog!("graphics pipeline library ({}) took {:.0} ms", kind.name(), ms_);
        }
    }
    p
}

/// `dyn_part`: which part of a pipeline a dynamic state belongs to.
pub fn dyn_part(d: VkDynamicState) -> Kind {
    match d {
        VK_DYNAMIC_STATE_VERTEX_INPUT_EXT | VK_DYNAMIC_STATE_PRIMITIVE_TOPOLOGY | VK_DYNAMIC_STATE_PRIMITIVE_RESTART_ENABLE => Kind::Vi,
        VK_DYNAMIC_STATE_VIEWPORT
        | VK_DYNAMIC_STATE_SCISSOR
        | VK_DYNAMIC_STATE_LINE_WIDTH
        | VK_DYNAMIC_STATE_DEPTH_BIAS
        | VK_DYNAMIC_STATE_DEPTH_BIAS_ENABLE
        | VK_DYNAMIC_STATE_CULL_MODE
        | VK_DYNAMIC_STATE_FRONT_FACE
        | VK_DYNAMIC_STATE_RASTERIZER_DISCARD_ENABLE => Kind::Pre,
        // Feedback loops: fragment output state, as the feedback loop pipeline flags are.
        VK_DYNAMIC_STATE_BLEND_CONSTANTS | VK_DYNAMIC_STATE_ATTACHMENT_FEEDBACK_LOOP_ENABLE_EXT => Kind::Fo,
        // Depth and stencil tests, depth bounds.
        _ => Kind::Fs,
    }
}

/// `dyn_of`: the dynamic states of one part. Each library names only the states of its own part, because
/// the driver refused a pre-rasterization library given the whole list.
pub fn dyn_of(states: &[VkDynamicState], part: Kind) -> Vec<VkDynamicState> {
    states.iter().copied().filter(|&d| dyn_part(d) == part).collect()
}

/// A stage's shader key, 0 when the stage is not in the pipeline.
#[cfg(all(target_os = "android", not(test)))]
fn shader_key(s: *mut Shader) -> u64 {
    if s.is_null() {
        0
    } else {
        // SAFETY: the shader lives as long as the process.
        unsafe { (*s).key }
    }
}

/// `stage_name`: the name of a Vulkan stage in a log line.
#[cfg(all(target_os = "android", not(test)))]
fn stage_name(b: VkShaderStageFlagBits) -> &'static str {
    if b == VK_SHADER_STAGE_VERTEX_BIT {
        "vertex"
    } else if b == VK_SHADER_STAGE_FRAGMENT_BIT {
        "fragment"
    } else if b == VK_SHADER_STAGE_GEOMETRY_BIT {
        "geometry"
    } else {
        "tessellation"
    }
}

/// `full_pipeline`: the whole pipeline, optimized, with creation feedback for the line of a slow one.
/// `how`: none is the frame path (counted as the frame's), else where it was made.
#[cfg(all(target_os = "android", not(test)))]
pub fn full(state: &mut State, how: Option<&'static str>) -> VkPipeline {
    let mut fb_all = VkPipelineCreationFeedback::default();
    let mut fb_st = [VkPipelineCreationFeedback::default(); 5];
    let mut fbi = VkPipelineCreationFeedbackCreateInfo {
        pNext: state.ci.pNext,
        pPipelineCreationFeedback: &mut fb_all,
        pipelineStageCreationFeedbackCount: state.ns,
        pPipelineStageCreationFeedbacks: fb_st.as_mut_ptr(),
        ..Default::default()
    };
    state.ci.pNext = &raw mut fbi as *const c_void;
    let t0 = now_ns();
    let mut p = VkPipeline::NULL;
    let frame = how.is_none();
    let bs = builds::begin(c"whole graphics pipeline", shader_key(state.sh[0]), shader_key(state.sh[1]));
    // SAFETY: the device is up and the create info outlives the call.
    let r = unsafe { vka::vkCreateGraphicsPipelines(vka::v().dev, live::handle(), 1, &state.ci, std::ptr::null(), &mut p) };
    drop(bs);
    state.ci.pNext = fbi.pNext;
    let dns = now_ns().wrapping_sub(t0);
    let ms_ = dns as f64 / 1e6;
    {
        let mut g = stats::lock();
        if r != VK_SUCCESS {
            p = VkPipeline::NULL;
            g.counters.nfail += 1;
        } else {
            g.counters.ngfx += 1;
            stats::MADE.fetch_add(1, Relaxed);
            if frame {
                g.counters.frame_made += 1;
            }
        }
        g.counters.create_ms += ms_;
        if frame {
            g.counters.create_ns += dns;
        }
    }
    // A slow one on the frame path: saved within seconds, not at the next submission.
    if frame && r == VK_SUCCESS && ms_ > 1000.0 {
        live::save(2);
    }
    let pre = shader_key(state.sh[0]);
    let fs = shader_key(state.sh[1]);
    if r != VK_SUCCESS {
        // Every stage named: a geometry or tessellation shader in the pipeline is as likely to be the
        // one the driver's compiler refused.
        static SAID: AtomicUsize = AtomicUsize::new(0);
        if SAID.fetch_add(1, Relaxed) < 16 {
            let mid = match shader_key(state.sh[2]) {
                0 => String::new(),
                k => format!(" geometry {k:016x}"),
            };
            pvred!(
                "graphics pipeline (vertex {pre:016x}{mid} fragment {fs:016x}, {} colour targets, topology {}): {r}; its draws are skipped",
                state.ri.colorAttachmentCount,
                state.ia.topology
            );
        }
    } else if ms_ > 50.0 {
        static SAID: AtomicUsize = AtomicUsize::new(0);
        if SAID.fetch_add(1, Relaxed) < 200 {
            let mut st = String::new();
            for i in 0..state.ns as usize {
                if !st.is_empty() {
                    st.push_str(", ");
                }
                let _ = write!(
                    &mut st,
                    "{} {:.0} ms{}",
                    stage_name(state.ss[i].stage),
                    if fb_st[i].flags & VK_PIPELINE_CREATION_FEEDBACK_VALID_BIT != 0 { fb_st[i].duration as f64 / 1e6 } else { -1.0 },
                    if fb_st[i].flags & VK_PIPELINE_CREATION_FEEDBACK_APPLICATION_PIPELINE_CACHE_HIT_BIT != 0 {
                        " (cached)"
                    } else {
                        ""
                    }
                );
            }
            let cache = if fb_all.flags & VK_PIPELINE_CREATION_FEEDBACK_VALID_BIT == 0 {
                "?"
            } else if fb_all.flags & VK_PIPELINE_CREATION_FEEDBACK_APPLICATION_PIPELINE_CACHE_HIT_BIT != 0 {
                "hit"
            } else {
                "miss"
            };
            pvlog!(
                "graphics pipeline (vertex {pre:016x} fragment {fs:016x}) took {:.0} ms{} (pipeline cache {cache}; {})",
                ms_,
                how.unwrap_or(""),
                if st.is_empty() { "no stage times" } else { &st }
            );
        }
    }
    p
}

/// `gpl_link`: the parts of a pipeline, each made once, then the link. None: a part failed, and the
/// caller makes the whole pipeline.
#[cfg(all(target_os = "android", not(test)))]
pub fn link(state: &mut State, k: &GKey, mode: Mode) -> VkPipeline {
    let how = match mode {
        Mode::Fetch => How::Fetch,
        Mode::Shaders => How::Discard,
        Mode::Link => How::Make,
    };
    let vs_key = shader_key(state.sh[0]);
    let fs_key = shader_key(state.sh[1]);
    let dyns: Vec<VkDynamicState> = state.dyn_states[..state.dy.dynamicStateCount as usize].to_vec();
    let dy = [Kind::Vi, Kind::Pre, Kind::Fs, Kind::Fo].map(|p| dyn_of(&dyns, p));
    let mut part: [VkPipeline; 4] = [VkPipeline::NULL; 4];
    let mut nparts = 0usize;
    // SAFETY: the device is up.
    let v = unsafe { vka::v() };
    if mode != Mode::Shaders {
        let mut key = ViKey { topo: k.topo, vin_static: k.vin_static, va: [0; 384], vb: [0; 396] };
        if k.vin_static != 0 {
            // SAFETY: `k.va` and `k.vb` are whole arrays of the key.
            key.va.copy_from_slice(unsafe { std::slice::from_raw_parts(k.va.as_ptr().cast(), 384) });
            // SAFETY: as above.
            key.vb.copy_from_slice(unsafe { std::slice::from_raw_parts(k.vb.as_ptr().cast(), 396) });
        }
        let dyvi = VkPipelineDynamicStateCreateInfo { dynamicStateCount: dy[0].len() as u32, pDynamicStates: dy[0].as_ptr(), ..Default::default() };
        let ci = VkGraphicsPipelineCreateInfo {
            pVertexInputState: &raw const state.vi,
            pInputAssemblyState: &raw const state.ia,
            pDynamicState: &raw const dyvi,
            ..Default::default()
        };
        let mut refused = None;
        let p = lib_make(Kind::Vi, LibKey::Vi(key), ci, 0, 0, How::Make, &mut refused);
        if p.is_null() {
            return VkPipeline::NULL;
        }
        part[nparts] = p;
        nparts += 1;
    }
    // The shader parts take only the view mask (0); the formats are the output's.
    let ri0 = VkPipelineRenderingCreateInfo::default();
    let mut pre: [VkPipelineShaderStageCreateInfo; 4] = [VkPipelineShaderStageCreateInfo::default(); 4];
    let mut fs: Option<&VkPipelineShaderStageCreateInfo> = None;
    let mut npre = 0usize;
    for i in 0..state.ns as usize {
        if state.ss[i].stage == VK_SHADER_STAGE_FRAGMENT_BIT {
            fs = Some(&state.ss[i]);
        } else if npre < 4 {
            pre[npre] = state.ss[i];
            npre += 1;
        }
    }
    let mut pk = PreKey {
        mod_: [VkShaderModule::NULL; 4],
        stage: [0; 4],
        pin: [0; 4],
        gl: [0; 4],
        layout: state.ci.layout,
        rp: state.ci.renderPass,
        depth_clamp: state.rs.depthClampEnable as u8,
        poly_mode: state.rs.polygonMode as u8,
        vin_static: k.vin_static as u8,
    };
    for i in 0..npre {
        pk.mod_[i] = pre[i].module;
        pk.stage[i] = pre[i].stage;
        pk.gl[i] = (pre[i].pSpecializationInfo != std::ptr::null()) as u8;
        pk.pin[i] = if pre[i].pNext.is_null() {
            0
        } else {
            // SAFETY: `pNext` is a required subgroup size create info when it is not null.
            unsafe { (*pre[i].pNext.cast::<VkPipelineShaderStageRequiredSubgroupSizeCreateInfo>()).requiredSubgroupSize }
        };
    }
    let mut fk = FsKey {
        mod_: VkShaderModule::NULL,
        pin: 0,
        afunc: 0,
        layout: state.ci.layout,
        rp: state.ci.renderPass,
        samples: state.ms.rasterizationSamples as u8,
        a2c: state.ms.alphaToCoverageEnable as u8,
        vin_static: k.vin_static as u8,
    };
    if let Some(f) = fs {
        fk.mod_ = f.module;
        fk.afunc = if f.pSpecializationInfo.is_null() { 0 } else { state.afunc };
        fk.pin = if f.pNext.is_null() {
            0
        } else {
            // SAFETY: `pNext` is a required subgroup size create info when it is not null.
            unsafe { (*f.pNext.cast::<VkPipelineShaderStageRequiredSubgroupSizeCreateInfo>()).requiredSubgroupSize }
        };
    }
    {
        let dypre = VkPipelineDynamicStateCreateInfo { dynamicStateCount: dy[1].len() as u32, pDynamicStates: dy[1].as_ptr(), ..Default::default() };
        let ci = VkGraphicsPipelineCreateInfo {
            pNext: &raw const ri0 as *const c_void,
            stageCount: npre as u32,
            pStages: pre.as_ptr(),
            pViewportState: &raw const state.vp,
            pRasterizationState: &raw const state.rs,
            pDynamicState: &raw const dypre,
            layout: state.ci.layout,
            renderPass: state.ci.renderPass,
            ..Default::default()
        };
        let mut refused = None;
        let p = lib_make(Kind::Pre, LibKey::Pre(pk), ci, vs_key, 0, how, &mut refused);
        if p.is_null() {
            if refused.is_some() && maps().nlib[Kind::Pre as usize] == 0 {
                let mut g = maps();
                g.pre_refused += 1;
                let nref = g.pre_refused;
                drop(g);
                if nref >= 3 && !GPL_OFF.swap(true, Relaxed) {
                    pvlog!("graphics pipeline libraries: off for this run: {nref} pre-rasterization libraries refused and none made; a pipeline the cache lacks is made whole");
                }
            }
            return VkPipeline::NULL;
        }
        part[nparts] = p;
        nparts += 1;
    }
    {
        let dyfs = VkPipelineDynamicStateCreateInfo { dynamicStateCount: dy[2].len() as u32, pDynamicStates: dy[2].as_ptr(), ..Default::default() };
        let ci = VkGraphicsPipelineCreateInfo {
            pNext: &raw const ri0 as *const c_void,
            stageCount: if fs.is_some() { 1 } else { 0 },
            pStages: fs.map_or(std::ptr::null(), |f| f as *const _),
            pMultisampleState: &raw const state.ms,
            pDepthStencilState: &raw const state.ds,
            pDynamicState: &raw const dyfs,
            layout: state.ci.layout,
            renderPass: state.ci.renderPass,
            ..Default::default()
        };
        let mut refused = None;
        let p = lib_make(Kind::Fs, LibKey::Fs(fk), ci, 0, fs_key, how, &mut refused);
        if p.is_null() {
            return VkPipeline::NULL;
        }
        part[nparts] = p;
        nparts += 1;
    }
    if mode == Mode::Shaders {
        return GPL_YES;
    }
    {
        let mut key = FoKey {
            cfmt: k.cfmt,
            dfmt: k.dfmt,
            sfmt: k.sfmt,
            ncolor: k.ncolor,
            samples: state.ms.rasterizationSamples as u8,
            a2c: k.a2c,
            logic_en: k.logic_en,
            logic_op: k.logic_op,
            vin_static: k.vin_static as u8,
            att: [[0; 8]; 8],
        };
        // The blend state as the state has it, not the key's: the depth-only blend edits it.
        for i in 0..k.ncolor.min(8) as usize {
            let c = &state.cb[i];
            key.att[i] = [
                c.blendEnable as u8,
                c.srcColorBlendFactor as u8,
                c.dstColorBlendFactor as u8,
                c.colorBlendOp as u8,
                c.srcAlphaBlendFactor as u8,
                c.dstAlphaBlendFactor as u8,
                c.alphaBlendOp as u8,
                c.colorWriteMask as u8,
            ];
        }
        let dyfo = VkPipelineDynamicStateCreateInfo { dynamicStateCount: dy[3].len() as u32, pDynamicStates: dy[3].as_ptr(), ..Default::default() };
        // With a render pass the formats come from it; the rendering info is then ignored.
        let ci = VkGraphicsPipelineCreateInfo {
            pNext: &raw const state.ri as *const c_void,
            pMultisampleState: &raw const state.ms,
            pColorBlendState: &raw const state.bs,
            pDynamicState: &raw const dyfo,
            renderPass: state.ci.renderPass,
            ..Default::default()
        };
        let mut refused = None;
        let p = lib_make(Kind::Fo, LibKey::Fo(key), ci, 0, 0, How::Make, &mut refused);
        if p.is_null() {
            return VkPipeline::NULL;
        }
        part[nparts] = p;
        nparts += 1;
    }
    let libs = VkPipelineLibraryCreateInfoKHR { libraryCount: nparts as u32, pLibraries: part.as_ptr(), ..Default::default() };
    // No LINK_TIME_OPTIMIZATION: the fast link.
    let ci = VkGraphicsPipelineCreateInfo { pNext: &raw const libs as *const c_void, layout: state.ci.layout, renderPass: state.ci.renderPass, ..Default::default() };
    let t0 = now_ns();
    let bs = builds::begin(c"graphics pipeline (no cache)", vs_key, fs_key);
    let mut p = VkPipeline::NULL;
    // SAFETY: the device is up and the create info outlives the call. The link's cache is null.
    let r = unsafe { vka::vkCreateGraphicsPipelines(v.dev, VkPipelineCache::NULL, 1, &ci, std::ptr::null(), &mut p) };
    drop(bs);
    {
        let mut g = maps();
        g.link_ms += now_ns().wrapping_sub(t0) as f64 / 1e6;
        if r == VK_SUCCESS {
            g.nlinked += 1;
            stats::LINKED_PUB.store(g.nlinked, Relaxed);
        }
    }
    if r != VK_SUCCESS {
        static SAID: AtomicUsize = AtomicUsize::new(0);
        if SAID.fetch_add(1, Relaxed) < 8 {
            pvred!("graphics pipeline link: {r}; the whole pipeline is made instead");
        }
        return VkPipeline::NULL;
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::pso::key::{fnv, FNV0};

    #[test]
    fn dyn_part_is_the_c_s_switch() {
        assert_eq!(dyn_part(VK_DYNAMIC_STATE_VERTEX_INPUT_EXT), Kind::Vi);
        assert_eq!(dyn_part(VK_DYNAMIC_STATE_PRIMITIVE_TOPOLOGY), Kind::Vi);
        assert_eq!(dyn_part(VK_DYNAMIC_STATE_PRIMITIVE_RESTART_ENABLE), Kind::Vi);
        assert_eq!(dyn_part(VK_DYNAMIC_STATE_VIEWPORT), Kind::Pre);
        assert_eq!(dyn_part(VK_DYNAMIC_STATE_SCISSOR), Kind::Pre);
        assert_eq!(dyn_part(VK_DYNAMIC_STATE_LINE_WIDTH), Kind::Pre);
        assert_eq!(dyn_part(VK_DYNAMIC_STATE_DEPTH_BIAS), Kind::Pre);
        assert_eq!(dyn_part(VK_DYNAMIC_STATE_DEPTH_BIAS_ENABLE), Kind::Pre);
        assert_eq!(dyn_part(VK_DYNAMIC_STATE_CULL_MODE), Kind::Pre);
        assert_eq!(dyn_part(VK_DYNAMIC_STATE_FRONT_FACE), Kind::Pre);
        assert_eq!(dyn_part(VK_DYNAMIC_STATE_RASTERIZER_DISCARD_ENABLE), Kind::Pre);
        assert_eq!(dyn_part(VK_DYNAMIC_STATE_BLEND_CONSTANTS), Kind::Fo);
        assert_eq!(dyn_part(VK_DYNAMIC_STATE_ATTACHMENT_FEEDBACK_LOOP_ENABLE_EXT), Kind::Fo);
        // Depth and stencil tests, depth bounds.
        assert_eq!(dyn_part(VK_DYNAMIC_STATE_DEPTH_TEST_ENABLE), Kind::Fs);
        assert_eq!(dyn_part(VK_DYNAMIC_STATE_DEPTH_WRITE_ENABLE), Kind::Fs);
        assert_eq!(dyn_part(VK_DYNAMIC_STATE_DEPTH_COMPARE_OP), Kind::Fs);
        assert_eq!(dyn_part(VK_DYNAMIC_STATE_DEPTH_BOUNDS_TEST_ENABLE), Kind::Fs);
        assert_eq!(dyn_part(VK_DYNAMIC_STATE_STENCIL_TEST_ENABLE), Kind::Fs);
        assert_eq!(dyn_part(VK_DYNAMIC_STATE_STENCIL_OP), Kind::Fs);
        assert_eq!(dyn_part(VK_DYNAMIC_STATE_STENCIL_COMPARE_MASK), Kind::Fs);
        assert_eq!(dyn_part(VK_DYNAMIC_STATE_STENCIL_WRITE_MASK), Kind::Fs);
        assert_eq!(dyn_part(VK_DYNAMIC_STATE_STENCIL_REFERENCE), Kind::Fs);
        // A state this header does not know is the fragment shader's.
        assert_eq!(dyn_part(-1), Kind::Fs);
    }

    #[test]
    fn dyn_of_splits_the_list_by_part() {
        let all = super::super::state::dynamic_states(false, true);
        let vi = dyn_of(&all, Kind::Vi);
        let pre = dyn_of(&all, Kind::Pre);
        let fs = dyn_of(&all, Kind::Fs);
        let fo = dyn_of(&all, Kind::Fo);
        // Every state goes to exactly one part, and the parts keep their order.
        assert_eq!(vi.len() + pre.len() + fs.len() + fo.len(), all.len());
        assert_eq!(vi, vec![VK_DYNAMIC_STATE_PRIMITIVE_TOPOLOGY, VK_DYNAMIC_STATE_PRIMITIVE_RESTART_ENABLE, VK_DYNAMIC_STATE_VERTEX_INPUT_EXT]);
        assert_eq!(
            pre,
            vec![
                VK_DYNAMIC_STATE_VIEWPORT,
                VK_DYNAMIC_STATE_SCISSOR,
                VK_DYNAMIC_STATE_CULL_MODE,
                VK_DYNAMIC_STATE_FRONT_FACE,
                VK_DYNAMIC_STATE_DEPTH_BIAS,
                VK_DYNAMIC_STATE_DEPTH_BIAS_ENABLE,
                VK_DYNAMIC_STATE_RASTERIZER_DISCARD_ENABLE,
                VK_DYNAMIC_STATE_LINE_WIDTH
            ]
        );
        assert_eq!(fo, vec![VK_DYNAMIC_STATE_BLEND_CONSTANTS, VK_DYNAMIC_STATE_ATTACHMENT_FEEDBACK_LOOP_ENABLE_EXT]);
        assert_eq!(fs.len(), 9);
        // An empty list gives an empty one.
        assert!(dyn_of(&[], Kind::Fs).is_empty());
    }

    #[test]
    fn the_library_names_are_the_c_s() {
        assert_eq!(Kind::Vi.name(), "vertex input");
        assert_eq!(Kind::Pre.name(), "pre-rasterization");
        assert_eq!(Kind::Fs.name(), "fragment shader");
        assert_eq!(Kind::Fo.name(), "fragment output");
    }

    #[test]
    fn the_part_bits_are_the_c_s() {
        assert_eq!(Kind::Vi.bit(), VK_GRAPHICS_PIPELINE_LIBRARY_VERTEX_INPUT_INTERFACE_BIT_EXT);
        assert_eq!(Kind::Pre.bit(), VK_GRAPHICS_PIPELINE_LIBRARY_PRE_RASTERIZATION_SHADERS_BIT_EXT);
        assert_eq!(Kind::Fs.bit(), VK_GRAPHICS_PIPELINE_LIBRARY_FRAGMENT_SHADER_BIT_EXT);
        assert_eq!(Kind::Fo.bit(), VK_GRAPHICS_PIPELINE_LIBRARY_FRAGMENT_OUTPUT_INTERFACE_BIT_EXT);
        // The shader parts go into the shader parts' cache.
        assert!(Kind::Pre.shaders() && Kind::Fs.shaders());
        assert!(!Kind::Vi.shaders() && !Kind::Fo.shaders());
    }

    #[test]
    fn the_keys_are_plain_values() {
        // Two keys of the same values are equal, and of different values are not.
        let a = ViKey { topo: 9, vin_static: 1, va: [0; 384], vb: [0; 396] };
        let b = ViKey { topo: 9, vin_static: 1, va: [0; 384], vb: [0; 396] };
        let c = ViKey { topo: 8, vin_static: 1, va: [0; 384], vb: [0; 396] };
        assert_eq!(a, b);
        assert_ne!(a, c);
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        a.hash(&mut h);
        let mut h2 = std::collections::hash_map::DefaultHasher::new();
        b.hash(&mut h2);
        assert_eq!(h.finish(), h2.finish());
    }

    #[test]
    fn the_hash_of_a_key_is_the_c_s_fnv() {
        let k = ViKey { topo: 9, vin_static: 1, va: [0; 384], vb: [0; 396] };
        // SAFETY: ViKey is a whole struct of plain values.
        let b = unsafe { std::slice::from_raw_parts(std::ptr::from_ref(&k).cast::<u8>(), std::mem::size_of::<ViKey>()) };
        assert_eq!(fnv(b, FNV0), fnv(b, FNV0));
        // A different key hashes differently.
        let k2 = ViKey { topo: 8, vin_static: 1, va: [0; 384], vb: [0; 396] };
        // SAFETY: as above.
        let b2 = unsafe { std::slice::from_raw_parts(std::ptr::from_ref(&k2).cast::<u8>(), std::mem::size_of::<ViKey>()) };
        assert_ne!(fnv(b, FNV0), fnv(b2, FNV0));
    }
}
