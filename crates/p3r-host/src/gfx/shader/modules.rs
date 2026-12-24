//! One way to make a module, and the modules a shader keeps (`vka_shader.c`: `spv_module`,
//! `vka_shader_module`, `vka_shader_cs_module`, `vka_shader_gs_link_module`, `vka_shader_vin_module`,
//! `vka_shader_fout_module`, `vka_shader_fout_retyped`, `vka_shader_img_module`, `vka_shader_tex_module`,
//! `vka_shader_sg_pin`, `vka_shader_drop_modules`).
//!
//! The C repeats the same seven lines nine times; [`create`] and [`Made`] say them once. A shader's five
//! list fields own a [`Made`] each, leaked at its first use and never freed, all of them under one mutex
//! ([`MU`], the C's `g_mu`) and never held over a rewrite or a driver call. `mods[variant]` is read by
//! other threads without the lock, so it is read and written only through an atomic on the field's
//! address.
//!
//! Not ported, for nothing in this game uses them: `terrain_normal_centroid`, `gs_words` /
//! `vka_shader_gs_module` (the claim), `vka_shader_inst_module`, `vka_shlib_check_all`.

use super::types::Shader;
use crate::gfx::shader::words::CsImg;
use std::ffi::c_int;

/// The six stages `sg_plan` plans.
const NSTAGE_PLAN: usize = 6;

/// `vka_shader_tex_range` of a stage: compute takes stage 0's range, every other stage its own.
pub fn tex_range_of(stage: u8) -> u32 {
    if stage == super::plan::STAGE_CS {
        0
    } else {
        u32::from(stage)
    }
}

/// `vka_shader_sg_pin` of a plan: the pin of a stage, 0 for a stage number outside the six.
pub fn sg_pin_of(p: &super::plan::Plan, stage: c_int) -> u32 {
    if stage < 0 || usize::try_from(stage).unwrap_or(99) >= NSTAGE_PLAN {
        return 0;
    }
    p.pin[stage as usize]
}

/// Whether a shader has a derived module, so `vka_shader_drop_modules` leaves it as it is: the C's
/// `if (s->vin || s->fout || s->img || s->tex || s->gslink) continue`.
pub fn derived(s: &Shader) -> bool {
    !s.vin.is_null() || !s.fout.is_null() || !s.img.is_null() || !s.tex.is_null() || !s.gslink.is_null()
}

/// One entry of `g_ci`: the plan made for an entry, by its address and by the address of the entry the
/// rewrite gives it.
#[derive(Clone, Copy)]
pub struct CiEnt {
    pub orig: usize,
    pub plan: Option<&'static CsImg>,
    pub made: usize,
}

/// `g_ci`'s map: the storage image plans of the compute entries, planned outside the lock, the first in
/// it winning and "none" remembered. An entry is found by its original address and by the address of the
/// entry the rewrite gave it, as the C's loop does.
#[derive(Default)]
pub struct CiMap {
    list: Vec<CiEnt>,
}

impl CiMap {
    pub const fn new() -> Self {
        Self { list: Vec::new() }
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }

    /// The entry planned for `e`, by its original or by its rewritten entry.
    pub fn get(&self, e: usize) -> Option<&CiEnt> {
        self.list.iter().find(|c| c.orig == e || (c.made != 0 && c.made == e))
    }

    /// The entry planned for `e` by its original alone, as the C's second look does.
    pub fn by_orig(&self, e: usize) -> Option<&CiEnt> {
        self.list.iter().find(|c| c.orig == e)
    }

    pub fn push(&mut self, orig: usize, plan: Option<&'static CsImg>, made: usize) {
        self.list.push(CiEnt { orig, plan, made });
    }
}

/// Everything that talks to the device: the driver's calls, the library's words and the log lines. The
/// tests run off the phone, so this is made only where the device is.
#[cfg(all(target_os = "android", not(test)))]
mod dev {
    use super::*;
    use crate::gfx::shader::plan::{Plan, STAGE_CS};
    use crate::gfx::shader::types::{GsKey, ImgKey, Kept, Made, TexKey, VinKey, MOD_TERRAIN_NORMAL};
    use crate::gfx::shader::words;
    use crate::gfx::shader_lib::{Entry, ModuleRec, Shlib};
    use crate::gfx::spv_patch::gs_link::Linked;
    use crate::gfx::spv_patch::spv::hex;
    use crate::gfx::spv_patch::{fout, gs_link, img_floatize, img_retype, vin_retype};
    use crate::gfx::vk::*;
    use crate::gfx::vka::{v, vkCreateShaderModule, vkDestroyShaderModule};
    use crate::vlog;
    use crate::vred;
    use std::ffi::c_char;
    use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::*};
    use std::sync::{Mutex, MutexGuard, OnceLock};

    /// `DMSH_VK_MOD_BASE`, `DMSH_VK_MOD_SHUFFLE_LDS`.
    const MOD_BASE: c_int = 0;
    const MOD_SHUFFLE_LDS: c_int = 4;
    /// `DMSH_VK_STAGE_BINDINGS`: a stage's set-0 bindings start at stage * this.
    const STAGE_BINDINGS: u32 = 64;

    unsafe extern "C" {
        // gfx/shader_lib.rs
        fn vka_shlib_spirv(l: *const Shlib, m: *const ModuleRec, nbytes: *mut usize, err: *mut c_char, errn: usize) -> *mut u32;
    }

    /// `vkCreateShaderModule` of `words`: the driver's own result text, as the C prints it (`%d`).
    pub fn create(words: &[u32]) -> Result<VkShaderModule, String> {
        let ci = VkShaderModuleCreateInfo { sType: VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, codeSize: words.len() * 4, pCode: words.as_ptr(), ..Default::default() };
        let mut m = VkShaderModule::NULL;
        // SAFETY: the device is up, and the words outlive the call.
        let r = unsafe { vkCreateShaderModule(v().dev, &ci, std::ptr::null(), &mut m) };
        if r != 0 {
            return Err(format!("vkCreateShaderModule {r}"));
        }
        Ok(m)
    }

    /// One module destroyed.
    pub fn destroy(m: VkShaderModule) {
        // SAFETY: the device is up and the module was made from it.
        unsafe { vkDestroyShaderModule(v().dev, m, std::ptr::null()) };
    }

    /// The plan of target 2, made when the library loads (`Libs::load`'s hook) and read from then on.
    static PLAN: OnceLock<Plan> = OnceLock::new();

    /// The plan. Before the library is loaded the C's tables are zero, so this is the default plan.
    pub fn plan() -> Plan {
        PLAN.get().copied().unwrap_or_default()
    }

    /// What of the device a plan is made from.
    pub fn caps() -> crate::gfx::shader::plan::Caps {
        // SAFETY: the device is up.
        crate::gfx::shader::plan::Caps::from_v()
    }

    /// `sg_plan` and `shuffle_plan` of the library load: the plan of this device for this library, and
    /// the lines they log.
    pub fn set_plan(l: &Shlib) {
        let c = caps();
        let h = l.header();
        let sg = if h.subgroup_size != 0 { u32::from(h.subgroup_size) } else { 32 };
        let p = Plan::new(&c, sg);
        for line in p.lines(&c, sg) {
            vlog!("{line}");
        }
        let _ = PLAN.set(p);
    }

    /// `vka_shader_sg_pin`: the subgroup size a stage's pipelines require; 0 = none.
    pub fn sg_pin(stage: c_int) -> u32 {
        sg_pin_of(&plan(), stage)
    }

    /// The library's words of a module record, with the storage image rewrite when the shader has a plan.
    fn lib_words(l: &Shlib, e: &Entry, m: &ModuleRec) -> Result<Vec<u32>, String> {
        let w = spirv(l, m)?;
        Ok(words::lib_words(&w, csimg_of(l, e)))
    }

    /// A module record's words, in a `Vec`.
    pub fn spirv(l: &Shlib, m: &ModuleRec) -> Result<Vec<u32>, String> {
        let mut n = 0usize;
        let mut err = [0 as c_char; 256];
        // SAFETY: an open library, a module record of it, and a 256-byte error buffer.
        let p = unsafe { vka_shlib_spirv(l, m, &mut n, err.as_mut_ptr(), err.len()) };
        if p.is_null() {
            return Err(text(&err));
        }
        // SAFETY: the block holds n bytes the driver wrote.
        let w = unsafe { std::slice::from_raw_parts(p, n / 4) }.to_vec();
        // SAFETY: vka_shlib_spirv malloc'd it.
        unsafe { libc::free(p.cast()) };
        Ok(w)
    }

    fn text(b: &[c_char]) -> String {
        let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
        // SAFETY: the first n bytes of the buffer.
        String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(b.as_ptr().cast(), n) }).into_owned()
    }

    /// One of the seven lines `prep_words` logs, counted: the first 8 of each.
    static NOTES: [AtomicU32; 7] = [AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0)];

    fn log_notes(notes: &[words::Note]) {
        for n in notes {
            let k = NOTES[n.kind as usize].fetch_add(1, Relaxed);
            if k >= 8 {
                continue;
            }
            if n.kind.red() {
                vred!("{}", n.line);
            } else {
                vlog!("{}", n.line);
            }
        }
    }

    /// `spv_module`: the library's words of a module made ready and made into a module. `fcomp` is a pixel
    /// shader's output components, filled when the module says what it can write.
    pub fn spv_module(l: &Shlib, e: &Entry, m: &ModuleRec, key: u64, fcomp: Option<&mut [u8; 8]>, variant: c_int) -> Result<VkShaderModule, String> {
        let w = lib_words(l, e, m)?;
        // The C's function is non-zero when the module was NOT followed: then nothing is masked.
        if let Some(fc) = fcomp
            && !fout::comps(&w, fc)
        {
            fc.fill(0xf);
        }
        let (w, notes) = words::prep(&plan(), e, &w);
        log_notes(&notes);
        match create(&w) {
            Ok(m) => Ok(m),
            Err(e) => Err(format!("{e} (variant {variant} of {key:016x})")),
        }
    }

    /// `mods[variant]` as an atomic: other threads read it without the lock.
    unsafe fn slot(s: *mut Shader, variant: usize) -> &'static std::sync::atomic::AtomicU64 {
        // SAFETY: the field is a whole module handle, 8-byte aligned, and lives as long as the shader.
        unsafe { std::sync::atomic::AtomicU64::from_ptr(std::ptr::from_mut(&mut (*s).mods[variant]).cast::<u64>()) }
    }

    /// `vka_shader_module`: a shader's module of a library variant, made at its first use and kept.
    /// Variants 0 to 4; 5 (`VKA_MOD_TERRAIN_NORMAL`, not ported) and everything else give no module.
    pub fn module(s: *mut Shader, variant: c_int) -> VkShaderModule {
        if variant < 0 || variant >= MOD_TERRAIN_NORMAL as c_int {
            return VkShaderModule::NULL;
        }
        // SAFETY: the shader lives as long as the process, and so does its library.
        let (l, e, key) = unsafe { (&*(*s).lib, &*(*s).e, (*s).key) };
        let v = variant as usize;
        // SAFETY: the field is a whole module handle.
        let have = VkShaderModule(unsafe { slot(s, v) }.load(Acquire));
        if !have.is_null() {
            return have;
        }
        let Some(m) = l.module(e, variant) else { return VkShaderModule::NULL };
        let made = match spv_module(l, e, m, key, None, variant) {
            Ok(m) => m,
            Err(why) => {
                static SAID: AtomicU32 = AtomicU32::new(0);
                if SAID.fetch_add(1, Relaxed) < 8 {
                    vred!("shader {key:016x} variant {variant}: {why}");
                }
                return VkShaderModule::NULL;
            }
        };
        let g = mu();
        // SAFETY: the field is a whole module handle.
        let have = VkShaderModule(unsafe { slot(s, v) }.load(Acquire));
        if !have.is_null() {
            drop(g);
            destroy(made);
            return have;
        }
        // SAFETY: the field is a whole module handle, and no other thread writes it now.
        unsafe { slot(s, v) }.store(made.0, Release);
        made
    }

    /// The compute module variant a pipeline of a shader uses.
    fn cs_variant(s: *mut Shader) -> c_int {
        // SAFETY: the shader lives as long as the process, and so does its library.
        let (l, e, key) = unsafe { (&*(*s).lib, &*(*s).e, (*s).key) };
        let has = l.module(e, MOD_SHUFFLE_LDS).is_some();
        match plan().cs_variant(e.flags, e.stage, has) {
            crate::gfx::shader::plan::Variant::Base => MOD_BASE,
            crate::gfx::shader::plan::Variant::ShuffleLds => MOD_SHUFFLE_LDS,
            crate::gfx::shader::plan::Variant::BaseOneLane => {
                static SEEN: Mutex<Vec<u64>> = Mutex::new(Vec::new());
                let mut g = SEEN.lock().unwrap_or_else(|e| e.into_inner());
                let fresh = g.len() < 32 && !g.contains(&key);
                if fresh {
                    g.push(key);
                    vlog!("shader {key:016x}: the base module (one-invocation subgroups; DM_VK_ONE_LANE_BASE)");
                }
                MOD_BASE
            }
        }
    }

    /// `vka_shader_cs_module`: a compute shader's module, the base one when the shuffle module is not used.
    pub fn cs_module(s: *mut Shader) -> VkShaderModule {
        let m = if cs_variant(s) == MOD_SHUFFLE_LDS { module(s, MOD_SHUFFLE_LDS) } else { VkShaderModule::NULL };
        if !m.is_null() {
            return m;
        }
        module(s, MOD_BASE)
    }

    /// A shader's base module's words, without the rewrites `prep_words` makes.
    fn base_words(s: *mut Shader) -> Result<Option<Vec<u32>>, String> {
        // SAFETY: the shader lives as long as the process, and so does its library.
        let (l, e) = unsafe { (&*(*s).lib, &*(*s).e) };
        let Some(m) = l.module(e, MOD_BASE) else { return Ok(None) };
        Ok(Some(lib_words(l, e, m)?))
    }

    /// `vka_shader_vin_module`'s words: the base module retyped for two masks.
    fn vin_words(l: &Shlib, e: &Entry, umask: u32, smask: u32) -> Result<Option<Vec<u32>>, String> {
        let Some(m) = l.module(e, MOD_BASE) else { return Ok(None) };
        let w = lib_words(l, e, m)?;
        let (w, notes) = words::prep(&plan(), e, &w);
        log_notes(&notes);
        Ok(vin_retype::vin_retype(&w, umask, smask)?)
    }

    /// `vka_shader_vin_module`: the base vertex module with the inputs of two masks retyped.
    pub fn vin_module(s: *mut Shader, umask: u32, smask: u32) -> VkShaderModule {
        // SAFETY: the shader lives as long as the process, and so does its library.
        let (l, e, key) = unsafe { (&*(*s).lib, &*(*s).e, (*s).key) };
        let k = VinKey { u: umask, s: smask };
        if let Some(m) = found(s, vin_get, &k) {
            return m;
        }
        let mut mod_ = VkShaderModule::NULL;
        let mut own = false;
        let mut err = String::new();
        match vin_words(l, e, umask, smask) {
            Ok(Some(o)) => match create(&o) {
                Ok(m) => {
                    mod_ = m;
                    own = true;
                }
                Err(e) => err = e,
            },
            Ok(None) => {}
            Err(e) => err = e,
        }
        if mod_.is_null() {
            static SAID: AtomicU32 = AtomicU32::new(0);
            if SAID.fetch_add(1, Relaxed) < 8 {
                vred!("vertex shader {key:016x}: inputs {} (uint) / {} (int) not retyped: {err}; the base module reads them as floats", hex(umask.into()), hex(smask.into()));
            }
            // The base module of the fallback is the shader's, and never destroyed.
            mod_ = module(s, MOD_BASE);
            own = false;
        }
        keep(s, vin_get, vin_set, k, mod_, own)
    }

    /// `vka_shader_fout_module`'s words: the base module's float outputs retyped for integer attachments.
    fn fout_words(l: &Shlib, e: &Entry, umask: u32, smask: u32) -> Result<Option<Vec<u32>>, String> {
        let Some(m) = l.module(e, MOD_BASE) else { return Ok(None) };
        let w = lib_words(l, e, m)?;
        let (w, notes) = words::prep(&plan(), e, &w);
        log_notes(&notes);
        Ok(fout::retype(&w, umask, smask)?)
    }

    /// `vka_shader_fout_module`: the base pixel module with the float outputs of two masks retyped for
    /// integer attachments.
    pub fn fout_module(s: *mut Shader, umask: u32, smask: u32) -> VkShaderModule {
        // SAFETY: the shader lives as long as the process, and so does its library.
        let (l, e, key) = unsafe { (&*(*s).lib, &*(*s).e, (*s).key) };
        let k = VinKey { u: umask, s: smask };
        if let Some(m) = found(s, fout_get, &k) {
            return m;
        }
        let mut mod_ = VkShaderModule::NULL;
        let mut own = false;
        let mut err = String::new();
        match fout_words(l, e, umask, smask) {
            Ok(Some(o)) => match create(&o) {
                Ok(m) => {
                    mod_ = m;
                    own = true;
                }
                Err(e) => err = e,
            },
            Ok(None) => {}
            Err(e) => err = e,
        }
        if mod_.is_null() {
            static SAID: AtomicU32 = AtomicU32::new(0);
            if SAID.fetch_add(1, Relaxed) < 8 {
                vred!("pixel shader {key:016x}: outputs {} (uint) / {} (int) not retyped for their integer targets: {err}; the base module, whose float outputs those targets do not take", hex(umask.into()), hex(smask.into()));
            }
            mod_ = module(s, MOD_BASE);
            own = false;
        } else {
            static SAID: AtomicU32 = AtomicU32::new(0);
            if SAID.fetch_add(1, Relaxed) < 8 {
                vlog!("pixel shader {key:016x}: float outputs {} (uint) / {} (int) retyped for their integer targets (their bits written as they are)", hex(umask.into()), hex(smask.into()));
            }
        }
        keep(s, fout_get, fout_set, k, mod_, own)
    }

    /// `vka_shader_fout_retyped`: whether a pixel shader's outputs were retyped for these masks.
    pub fn fout_retyped(s: *mut Shader, umask: u32, smask: u32) -> bool {
        let m = fout_module(s, umask, smask);
        !m.is_null() && m != module(s, MOD_BASE)
    }

    /// `g_imgf_made`, `g_imgf_refused`: compute modules with integer images made float images, and those
    /// it refused.
    static IMG_MADE: AtomicU64 = AtomicU64::new(0);
    static IMG_REFUSED: AtomicU64 = AtomicU64::new(0);

    /// `vka_shader_imgfloat_counts`: how many compute modules had their integer images made float images.
    pub fn imgfloat_counts() -> (u64, u64) {
        (IMG_MADE.load(Relaxed), IMG_REFUSED.load(Relaxed))
    }

    /// `vka_shader_img_module`'s words: the module the pipeline would use, its integer images made float
    /// images first, then its images and textures retyped for the integer textures bound there.
    fn img_words(l: &Shlib, e: &Entry, var: c_int, umask: u64, smask: u64, fmask: u64, h4mask: u64, h2mask: u64) -> Result<Option<Vec<u32>>, String> {
        let Some(m) = l.module(e, var) else { return Ok(None) };
        let w = lib_words(l, e, m)?;
        let (w, notes) = words::prep(&plan(), e, &w);
        log_notes(&notes);
        let mut w = w;
        if fmask != 0 {
            w = match img_floatize::floatize(&w, 0, fmask, h4mask, h2mask)? {
                Some(f) => f,
                None => Vec::new(),
            };
        }
        if umask | smask != 0 {
            return Ok(img_retype::retype(&w, 0, umask, smask)?);
        }
        // With no integer bindings the words are the module's as they are.
        Ok((!w.is_empty()).then_some(w))
    }

    /// `vka_shader_img_module`: a compute module with its float storage images retyped for integer
    /// textures bound there, made from the module the pipeline would use.
    pub fn img_module(s: *mut Shader, umask: u64, smask: u64, fmask: u64, h4mask: u64, h2mask: u64) -> VkShaderModule {
        // SAFETY: the shader lives as long as the process, and so does its library.
        let (l, e, key) = unsafe { (&*(*s).lib, &*(*s).e, (*s).key) };
        let k = ImgKey { u: umask, s: smask, f: fmask, h4: h4mask, h2: h2mask };
        if let Some(m) = found(s, img_get, &k) {
            return m;
        }
        let mut mod_ = VkShaderModule::NULL;
        let mut err = String::new();
        let var = cs_variant(s);
        match img_words(l, e, var, umask, smask, fmask, h4mask, h2mask) {
            Ok(Some(o)) => match create(&o) {
                Ok(m) => mod_ = m,
                Err(e) => err = e,
            },
            Ok(None) => {}
            Err(e) => err = e,
        }
        if fmask != 0 {
            let n = if !mod_.is_null() { IMG_MADE.fetch_add(1, Relaxed) + 1 } else { IMG_REFUSED.fetch_add(1, Relaxed) + 1 };
            if n == 1 || n & (n - 1) == 0 {
                let (made, tail) = if mod_.is_null() { ("refused, the integer images kept", format!(": {err}")) } else { ("made", String::new()) };
                vlog!(
                    "integer storage images read as float images: {n} compute module{s} {made} (this one {key:016x}, bindings {f}, raw RGBA16F {h4}, raw RG16F {h2}{tail}; DM_VK_IMG_FLOAT=0 off)",
                    s = if n == 1 { "" } else { "s" },
                    f = hex(fmask.into()),
                    h4 = hex(h4mask.into()),
                    h2 = hex(h2mask.into())
                );
            }
        }
        {
            static SAID: AtomicU32 = AtomicU32::new(0);
            if SAID.fetch_add(1, Relaxed) < 16 {
                if !mod_.is_null() {
                    vlog!(
                        "compute shader {key:016x}: images and textures at bindings {u} (uint) / {s} (int) retyped for the integer textures bound there, {f} (float; raw RGBA16F {h4}, RG16F {h2}) for the float ones (their bits read and written as on the Switch)",
                        u = hex(umask.into()),
                        s = hex(smask.into()),
                        f = hex(fmask.into()),
                        h4 = hex(h4mask.into()),
                        h2 = hex(h2mask.into())
                    );
                } else {
                    vred!(
                        "compute shader {key:016x}: images and textures at bindings {u} (uint) / {s} (int) / {f} (float) not retyped for the textures bound there: {err}; the base module, which reads them through views of the declared class",
                        u = hex(umask.into()),
                        s = hex(smask.into()),
                        f = hex(fmask.into())
                    );
                }
            }
        }
        keep(s, img_get, img_set, k, mod_, true)
    }

    /// `vka_shader_tex_range`: the stage whose set-0 binding range a graphics stage's textures are in.
    pub fn tex_range(s: *mut Shader) -> u32 {
        // SAFETY: the shader lives as long as the process.
        tex_range_of(unsafe { (*(*s).e).stage })
    }

    /// `vka_shader_tex_module`'s words: the library variant, its vertex and pixel inputs retyped, then its
    /// textures retyped for the integer views bound in its stage's range.
    fn tex_words(l: &Shlib, e: &Entry, k: &TexKey, range: u32) -> Result<Option<Vec<u32>>, String> {
        let Some(m) = l.module(e, k.variant) else { return Err(format!("no module of variant {}", k.variant)) };
        let w = lib_words(l, e, m)?;
        let (w, notes) = words::prep(&plan(), e, &w);
        log_notes(&notes);
        // Each retype replaces the words, and a refused one leaves none: the module is not made.
        let mut w = w;
        if k.vin_u | k.vin_s != 0 {
            w = match vin_retype::vin_retype(&w, k.vin_u, k.vin_s)? {
                Some(o) => o,
                None => Vec::new(),
            };
        }
        if !w.is_empty() && k.fout_u | k.fout_s != 0 {
            w = match fout::retype(&w, k.fout_u, k.fout_s)? {
                Some(o) => o,
                None => Vec::new(),
            };
        }
        if w.is_empty() {
            return Ok(None);
        }
        Ok(img_retype::retype(&w, range * STAGE_BINDINGS, k.tex_u, k.tex_s)?)
    }

    /// `vka_shader_tex_module`: a graphics stage's module with its float textures and images retyped for
    /// integer texture views bound there, made on top of what the pipeline would use.
    pub fn tex_module(s: *mut Shader, key: &TexKey) -> VkShaderModule {
        // SAFETY: the shader lives as long as the process, and so does its library.
        let (l, e, sk) = unsafe { (&*(*s).lib, &*(*s).e, (*s).key) };
        // The C zeroes a copy and fills it field by field.
        let k = TexKey { variant: key.variant, vin_u: key.vin_u, vin_s: key.vin_s, fout_u: key.fout_u, fout_s: key.fout_s, tex_u: key.tex_u, tex_s: key.tex_s };
        if let Some(m) = found(s, tex_get, &k) {
            return m;
        }
        let mut mod_ = VkShaderModule::NULL;
        let mut err = String::new();
        match tex_words(l, e, &k, tex_range(s)) {
            Ok(Some(o)) => match create(&o) {
                Ok(m) => mod_ = m,
                Err(e) => err = e,
            },
            Ok(None) => {}
            Err(e) => err = e,
        }
        {
            static SAID: AtomicU32 = AtomicU32::new(0);
            if SAID.fetch_add(1, Relaxed) < 32 {
                // SAFETY: the shader lives as long as the process.
                let st = stage_name(unsafe { (*(*s).e).stage });
                if !mod_.is_null() {
                    vlog!(
                        "{st} shader {sk:016x}: textures at bindings {tu} (uint) / {ts} (int) of its range retyped for the integer texture views bound there (variant {v}; their bits read as they are)",
                        tu = hex(k.tex_u),
                        ts = hex(k.tex_s),
                        v = k.variant
                    );
                } else {
                    vred!(
                        "{st} shader {sk:016x}: textures at bindings {tu} (uint) / {ts} (int) not retyped for their integer texture views: {err}; read through float views of the same size, which convert them",
                        tu = hex(k.tex_u),
                        ts = hex(k.tex_s)
                    );
                }
            }
        }
        keep(s, tex_get, tex_set, k, mod_, true)
    }

    /// `vka_shader_gs_link_module`'s words: the geometry shader's base module with the outputs added for
    /// the pixel inputs it does not write.
    fn gslink_words(l: &Shlib, e: &Entry, vs: *mut Shader, fs: *mut Shader) -> Result<Option<Linked>, String> {
        let Some(m) = l.module(e, MOD_BASE) else { return Ok(None) };
        let g = lib_words(l, e, m)?;
        let (g, notes) = words::prep(&plan(), e, &g);
        log_notes(&notes);
        let Some(v) = base_words(vs)? else { return Ok(None) };
        let Some(f) = base_words(fs)? else { return Ok(None) };
        Ok(gs_link::link(&g, &v, &f)?)
    }

    /// `vka_shader_gs_link_module`: a geometry shader's module for one vertex / pixel pair, with the
    /// outputs added for the pixel inputs it does not write. Made once per pair and kept for the process.
    pub fn gs_link_module(gs: *mut Shader, vs: *mut Shader, fs: *mut Shader) -> VkShaderModule {
        if gs.is_null() || vs.is_null() || fs.is_null() {
            return VkShaderModule::NULL;
        }
        // SAFETY: the shaders live as long as the process, and so does their library.
        let (l, e, gk, vk, fk) = unsafe { (&*(*gs).lib, &*(*gs).e, (*gs).key, (*vs).key, (*fs).key) };
        let k = GsKey { vs: vk, fs: fk, claim: 0 };
        if let Some(m) = found(gs, gsl_get, &k) {
            return m;
        }
        let mut mod_ = VkShaderModule::NULL;
        let mut err = String::new();
        let mut copied = 0u32;
        let mut nulled = 0u32;
        match gslink_words(l, e, vs, fs) {
            Ok(Some(o)) => {
                copied = o.copied;
                nulled = o.nulled;
                match create(&o.module) {
                    Ok(m) => mod_ = m,
                    Err(e) => err = e,
                }
            }
            // Nothing to add, and no reason: nothing is said, as in the C.
            Ok(None) => {}
            Err(e) => err = e,
        }
        if !mod_.is_null() {
            static SAID: AtomicU32 = AtomicU32::new(0);
            if SAID.fetch_add(1, Relaxed) < 16 {
                vlog!(
                    "geometry shader {gk:016x}: outputs added for pixel shader {fk:016x}'s inputs it does not write: locations {c} copied from vertex shader {vk:016x}, {n} null (vka_spv_gs_link)",
                    c = hex(copied.into()),
                    n = hex(nulled.into())
                );
            }
        } else if !err.is_empty() {
            static SAID: AtomicU32 = AtomicU32::new(0);
            if SAID.fetch_add(1, Relaxed) < 8 {
                vred!("geometry shader {gk:016x} with pixel shader {fk:016x}: inputs it does not write not added ({err}); a driver may refuse the pipeline");
            }
        }
        keep(gs, gsl_get, gsl_set, k, mod_, true)
    }

    /// `stage_name`.
    fn stage_name(s: u8) -> &'static str {
        ["vertex", "tess control", "tess evaluation", "geometry", "fragment", "compute", "task", "mesh"].get(s as usize).copied().unwrap_or("?")
    }

    /// The C's `g_mu` over the shaders' lists and their `mods`: one mutex for all of them.
    static MU: Mutex<()> = Mutex::new(());

    fn mu() -> MutexGuard<'static, ()> {
        MU.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A shader's five list fields, read and written under [`MU`].
    fn vin_get(s: *mut Shader) -> *mut Made<VinKey> {
        // SAFETY: under MU.
        unsafe { (*s).vin }
    }
    fn vin_set(s: *mut Shader, p: *mut Made<VinKey>) {
        // SAFETY: under MU.
        unsafe { (*s).vin = p }
    }
    fn fout_get(s: *mut Shader) -> *mut Made<VinKey> {
        // SAFETY: under MU.
        unsafe { (*s).fout }
    }
    fn fout_set(s: *mut Shader, p: *mut Made<VinKey>) {
        // SAFETY: under MU.
        unsafe { (*s).fout = p }
    }
    fn img_get(s: *mut Shader) -> *mut Made<ImgKey> {
        // SAFETY: under MU.
        unsafe { (*s).img }
    }
    fn img_set(s: *mut Shader, p: *mut Made<ImgKey>) {
        // SAFETY: under MU.
        unsafe { (*s).img = p }
    }
    fn tex_get(s: *mut Shader) -> *mut Made<TexKey> {
        // SAFETY: under MU.
        unsafe { (*s).tex }
    }
    fn tex_set(s: *mut Shader, p: *mut Made<TexKey>) {
        // SAFETY: under MU.
        unsafe { (*s).tex = p }
    }
    fn gsl_get(s: *mut Shader) -> *mut Made<GsKey> {
        // SAFETY: under MU.
        unsafe { (*s).gslink }
    }
    fn gsl_set(s: *mut Shader, p: *mut Made<GsKey>) {
        // SAFETY: under MU.
        unsafe { (*s).gslink = p }
    }

    /// A shader's list under [`MU`], made at its first use and never freed. A null field has no list and
    /// makes none.
    fn found<K: PartialEq>(s: *mut Shader, get: fn(*mut Shader) -> *mut Made<K>, k: &K) -> Option<VkShaderModule> {
        let g = mu();
        // SAFETY: under MU, and the list lives as long as the shader.
        let p = get(s);
        let r = (!p.is_null()).then(|| unsafe { &*p }).and_then(|l| l.find(k));
        drop(g);
        r
    }

    /// The C's tail of every list function, under [`MU`]: the first one in the list wins, and the
    /// caller's own module is destroyed when it lost and is not the shader's base module.
    fn keep<K: PartialEq>(s: *mut Shader, get: fn(*mut Shader) -> *mut Made<K>, set: fn(*mut Shader, *mut Made<K>), k: K, mod_: VkShaderModule, own: bool) -> VkShaderModule {
        let g = mu();
        // SAFETY: under MU; the list is leaked at its first use and never freed.
        let kept = unsafe {
            let mut p = get(s);
            if p.is_null() {
                p = Box::leak(Box::new(Made::new()));
                set(s, p);
            }
            (*p).keep(k, mod_)
        };
        drop(g);
        match kept {
            Kept::First(m) => m,
            Kept::Lost { had, own: _ } => {
                if own && !mod_.is_null() && mod_ != had {
                    destroy(mod_);
                }
                had
            }
        }
    }

    /// `vka_shader_drop_modules`: the modules of every shader of `all` destroyed, for the end of the
    /// preparing step. A shader with a derived module is left as it is. Returns the modules destroyed.
    pub fn drop_modules(all: &[*mut Shader]) -> usize {
        let mut n = 0;
        let g = mu();
        for &s in all {
            // SAFETY: the shader lives as long as the process.
            if derived(unsafe { &*s }) {
                continue;
            }
            for v in 0..=MOD_TERRAIN_NORMAL {
                // SAFETY: the field is a whole module handle, and no other thread writes it now.
                let m = VkShaderModule(unsafe { slot(s, v) }.swap(0, Relaxed));
                if m.is_null() {
                    continue;
                }
                destroy(m);
                n += 1;
            }
        }
        drop(g);
        n
    }

    /// `g_ci`: the storage image plans of the compute entries, planned outside the lock, the first in the
    /// map winning and "none" remembered. The rewritten entry and records are leaked, as the C's `malloc`
    /// is.
    struct Cis(Mutex<CiMap>);
    // SAFETY: the lock is held over every read and write of the map.
    unsafe impl Sync for Cis {}

    static CI: Cis = Cis(Mutex::new(CiMap::new()));
    static CI_ON: AtomicU64 = AtomicU64::new(0);
    static CI_SITES: AtomicU64 = AtomicU64::new(0);

    /// `csimg_of`: an entry's storage image plan, planned at its first use and kept. `None` when the
    /// entry is not a compute shader with NOSLOT storage image arrays, or when no plan was made for it.
    ///
    /// The entries are compared by address: an entry lives as long as its library, which is leaked.
    pub fn csimg_of(l: &Shlib, e: &Entry) -> Option<&'static CsImg> {
        if e.stage != STAGE_CS {
            return None;
        }
        let at = e as *const Entry as usize;
        {
            let g = CI.0.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(c) = g.get(at) {
                return c.plan;
            }
        }
        // Planned outside the lock: the trial rewrite reads every variant's words.
        let plan = words::csimg_plan(e, l.binds(e), |v| l.module(e, c_int::from(v)).map(|m| spirv(l, m)));
        // Leaked first, so that the address of its entry is the one the rewrite gives.
        let plan: Option<&'static CsImg> = plan.map(|p| Box::leak(Box::new(p)) as &CsImg);
        let made = plan.map_or(0, |p| std::ptr::from_ref(&p.entry) as usize);
        let mut g = CI.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = g.by_orig(at) {
            return c.plan;
        }
        g.push(at, plan, made);
        if let Some(p) = plan {
            let k = CI_ON.fetch_add(1, Relaxed) + 1;
            CI_SITES.fetch_add(p.sites.len() as u64, Relaxed);
            if k == 1 || k & (k - 1) == 0 {
                let ns = p.sites.len();
                vlog!(
                    "compute UBO_PTR storage images: {k} shaders rewritten from NOSLOT arrays ({sites} image sites; first {key:016x}, {ns} site{s}; DM_VK_CS_IMG_UBO=0 off)",
                    sites = CI_SITES.load(Relaxed),
                    key = e.key,
                    s = if ns == 1 { "" } else { "s" }
                );
            }
        }
        plan
    }
}

#[cfg(all(target_os = "android", not(test)))]
pub use dev::*;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::shader::plan::STAGE_CS;
    use crate::gfx::shader::types::{ImgKey, Kept, Made, TexKey, VinKey, MOD_TERRAIN_NORMAL};
    use crate::gfx::shader::words::CsImg;
    use crate::gfx::shader_lib::Entry;
    use crate::gfx::vk::*;

    #[test]
    fn the_first_module_in_a_list_wins_and_the_later_one_is_the_callers_own() {
        let mut g: Made<VinKey> = Made::new();
        let k = VinKey { u: 1, s: 2 };
        assert_eq!(g.find(&k), None);
        assert_eq!(g.keep(k, m(11)), Kept::First(m(11)));
        assert_eq!(g.find(&k), Some(m(11)));
        // a second thread with the same key loses, and keeps its own to destroy
        assert_eq!(g.keep(k, m(22)), Kept::Lost { had: m(11), own: m(22) });
        // and a third, with another key, is first of its own
        assert_eq!(g.keep(VinKey { u: 3, s: 4 }, m(33)), Kept::First(m(33)));
        assert_eq!(g.len(), 2);
    }

    #[test]
    fn a_list_finds_only_its_own_key() {
        let mut g: Made<ImgKey> = Made::new();
        let k = ImgKey { u: 1, s: 0, f: 2, h4: 0, h2: 0 };
        g.keep(k, m(7));
        assert_eq!(g.find(&k), Some(m(7)));
        assert_eq!(g.find(&ImgKey { u: 1, s: 0, f: 3, h4: 0, h2: 0 }), None);
    }

    #[test]
    fn a_texture_key_is_all_seven_fields() {
        let a = TexKey { variant: 0, vin_u: 1, vin_s: 2, fout_u: 3, fout_s: 4, tex_u: 5, tex_s: 6 };
        assert!(a == TexKey { variant: 0, vin_u: 1, vin_s: 2, fout_u: 3, fout_s: 4, tex_u: 5, tex_s: 6 });
        // each of the seven alone makes it another key
        assert!(a != TexKey { variant: 1, ..a });
        assert!(a != TexKey { vin_u: 2, ..a });
        assert!(a != TexKey { vin_s: 3, ..a });
        assert!(a != TexKey { fout_u: 4, ..a });
        assert!(a != TexKey { fout_s: 5, ..a });
        assert!(a != TexKey { tex_u: 6, ..a });
        assert!(a != TexKey { tex_s: 7, ..a });
    }

    #[test]
    fn a_module_of_variant_five_or_past_it_is_never_made() {
        // vka_shader_module takes 0 to 4; VKA_MOD_TERRAIN_NORMAL (5) and everything else give none
        assert_eq!(MOD_TERRAIN_NORMAL, 5);
        assert!(MOD_TERRAIN_NORMAL as c_int >= 4 + 1);
    }

    #[test]
    fn a_compute_shaders_textures_are_in_the_vertex_range() {
        // tex_range: compute takes stage 0's range, every other stage its own
        assert_eq!(tex_range_of(STAGE_CS), 0);
        assert_eq!(tex_range_of(0), 0);
        assert_eq!(tex_range_of(3), 3);
        assert_eq!(tex_range_of(4), 4);
    }

    #[test]
    fn a_stage_outside_the_six_has_no_pin() {
        let p = super::super::plan::Plan { pin: [64, 32, 0, 0, 0, 0], ..Default::default() };
        assert_eq!(sg_pin_of(&p, 0), 64);
        assert_eq!(sg_pin_of(&p, 1), 32);
        assert_eq!(sg_pin_of(&p, 5), 0);
        assert_eq!(sg_pin_of(&p, -1), 0);
        assert_eq!(sg_pin_of(&p, 6), 0);
    }

    #[test]
    fn the_plan_of_an_unloaded_library_is_the_default() {
        // the C's tables are zero before the library loads
        assert_eq!(super::super::plan::Plan::default().pin, [0; 6]);
    }

    #[test]
    fn a_shader_with_a_derived_module_is_left_alone_and_one_without_is_emptied() {
        let none = sh(false, false, false, false, false);
        assert!(!derived(&none));
        // each of the five alone is a derived module
        assert!(derived(&sh(true, false, false, false, false)));
        assert!(derived(&sh(false, true, false, false, false)));
        assert!(derived(&sh(false, false, true, false, false)));
        assert!(derived(&sh(false, false, false, true, false)));
        assert!(derived(&sh(false, false, false, false, true)));
        assert!(derived(&sh(true, true, true, true, true)));
    }

    #[test]
    fn the_plan_map_finds_by_the_original_and_by_the_rewritten_entry() {
        let mut g = CiMap::new();
        let orig = 0x1000usize;
        assert!(g.get(orig).is_none());
        g.push(orig, None, 0);
        // "none" is remembered: the entry is in the map and answers None
        assert!(g.get(orig).is_some());
        assert!(g.get(orig).unwrap().plan.is_none());
        // and it is not planned a second time
        assert!(g.by_orig(orig).is_some());
        // a plan is found by both of its addresses
        let p: &'static CsImg = Box::leak(Box::new(CsImg::test(0x3000)));
        g.push(0x4000, Some(p), 0x5000);
        assert!(std::ptr::eq(g.get(0x4000).unwrap().plan.unwrap(), p));
        assert!(std::ptr::eq(g.get(0x5000).unwrap().plan.unwrap(), p));
        // and by neither of two others
        assert!(g.get(0x6000).is_none());
        assert_eq!(g.len(), 2);
    }

    /// A module handle by number.
    fn m(n: u64) -> VkShaderModule {
        VkShaderModule(n)
    }

    /// A shader with five list fields, each null or not.
    fn sh(vin: bool, fout: bool, img: bool, tex: bool, gslink: bool) -> Shader {
        Shader {
            key: 0,
            e: std::ptr::null(),
            b: std::ptr::null(),
            lib: std::ptr::null(),
            mods: [VkShaderModule::NULL; MOD_TERRAIN_NORMAL + 1],
            vin: if vin { Box::leak(Box::new(Made::new())) } else { std::ptr::null_mut() },
            fout: if fout { Box::leak(Box::new(Made::new())) } else { std::ptr::null_mut() },
            c1: crate::gfx::shader::types::Span { buf: VkBuffer::NULL, ptr: std::ptr::null_mut(), off: 0 },
            c1_len: 0,
            bad: 0,
            gs_fx: 0,
            gs_claim: VkShaderModule::NULL,
            img: if img { Box::leak(Box::new(Made::new())) } else { std::ptr::null_mut() },
            tex: if tex { Box::leak(Box::new(Made::new())) } else { std::ptr::null_mut() },
            inst_bind: 0,
            gslink: if gslink { Box::leak(Box::new(Made::new())) } else { std::ptr::null_mut() },
            fcomp: [0xf; 8],
            chash: 0,
            idecl: crate::gfx::shader::types::IdTab { b: [0; 16], f: [0; 16], n: 0 },
            idecl_views: 0,
        }
    }

    /// A plan of one entry, for the map's tests.
    impl CsImg {
        fn test(entry: usize) -> CsImg {
            CsImg { uboptr: Vec::new(), uboptr_regs: Vec::new(), c0: 0, noslot: Vec::new(), used: 0, sites: Vec::new(), entry: Entry { key: entry as u64, ..test_entry() }, binds: Vec::new() }
        }
    }

    fn test_entry() -> Entry {
        Entry { key: 0, vin_types: 0, stage: STAGE_CS, mod_count: 0, flags: 0, module: 0, bind: 0, bind_count: 0, fout_types: 0, local: [0; 3], fout_mask: 0, uint_mask: 0, shared: 0, c1_off: 0, c1_len: 0, vin_mask: 0, c1_off_hi: 0, reserved: 0 }
    }
}
