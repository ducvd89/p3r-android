//! The guest's samplers (`vka_tex.c` 3874-3884, 3900-3938 and 5075-5082): the registered sampler
//! parameters, the Vulkan sampler they make, and the cache of samplers already made.
//!
//! The cache is compared BYTEWISE as the C's `memcmp` is, so a `-0.0` and a `0.0` are different
//! samplers and a NaN matches only itself.

use super::registry::SAMP_IDS;
use super::sys;
use crate::gfx::tex::rules::Sampler as SampPar;
use crate::gfx::vk::*;

/// A zeroed `samp_par`: every filter, wrap and compare mode 0, every float 0.
fn zero() -> SampPar {
    // SAFETY: samp_par is 40 bytes of integers and floats, all valid as zero bytes.
    unsafe { std::mem::zeroed() }
}

/// `NVN_MIN_FILTER_NEAREST_MIPMAP_NEAREST`: at or above it the sampler has mips.
const MIN_NEAREST_MIPMAP_NEAREST: u8 = 0x2;
/// `NVN_MIN_FILTER_LINEAR`, `_LINEAR_MIPMAP_NEAREST`, `_LINEAR_MIPMAP_LINEAR`.
const MIN_LINEAR: u8 = 0x1;
const MIN_LINEAR_MIPMAP_NEAREST: u8 = 0x3;
const MIN_LINEAR_MIPMAP_LINEAR: u8 = 0x5;
/// `NVN_MIN_FILTER_NEAREST_MIPMAP_LINEAR`.
const MIN_NEAREST_MIPMAP_LINEAR: u8 = 0x4;
/// `NVN_MAG_FILTER_LINEAR`.
const MAG_LINEAR: u8 = 0x1;
/// `NVN_WRAP_MODE_*`.
const WRAP_REPEAT: u8 = 0x1;
const WRAP_MIRROR_CLAMP: u8 = 0x2;
const WRAP_MIRROR_CLAMP_TO_EDGE: u8 = 0x3;
const WRAP_MIRROR_CLAMP_TO_BORDER: u8 = 0x4;
const WRAP_CLAMP_TO_BORDER: u8 = 0x5;
const WRAP_MIRRORED_REPEAT: u8 = 0x6;
/// `NVN_COMPARE_MODE_COMPARE_R_TO_TEXTURE`.
const CMP_R_TO_TEXTURE: u8 = 0x1;
/// `NVN_SAMPLER_REDUCTION_MIN` / `_MAX`.
const REDUCTION_MIN: u8 = 0x1;
const REDUCTION_MAX: u8 = 0x2;

/// `VK_SAMPLER_REDUCTION_*` (Vulkan 1.2).
const VK_REDUCTION_MIN: VkSamplerReductionMode = 1;
const VK_REDUCTION_MAX: VkSamplerReductionMode = 2;

/// `wrap`: an NVN wrap mode to its Vulkan address mode.
pub fn wrap(w: u8) -> VkSamplerAddressMode {
    match w {
        WRAP_REPEAT => VK_SAMPLER_ADDRESS_MODE_REPEAT,
        WRAP_MIRRORED_REPEAT => VK_SAMPLER_ADDRESS_MODE_MIRRORED_REPEAT,
        WRAP_CLAMP_TO_BORDER => VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_BORDER,
        WRAP_MIRROR_CLAMP | WRAP_MIRROR_CLAMP_TO_EDGE | WRAP_MIRROR_CLAMP_TO_BORDER => VK_SAMPLER_ADDRESS_MODE_MIRROR_CLAMP_TO_EDGE,
        _ => VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
    }
}

/// What [`create_info`] decided: the create info, and the reduction mode chained to it when it was
/// applied. `applied` is false when the mode was not one of NVN's two, or the device has no
/// `samplerFilterMinmax`.
#[derive(Clone, Copy)]
pub struct SamplerDesc {
    pub ci: VkSamplerCreateInfo,
    pub red: VkSamplerReductionModeCreateInfo,
    pub applied: bool,
}

impl SamplerDesc {
    /// The create info as `vkCreateSampler` takes it, with `pNext` chained when the reduction was
    /// applied.
    pub fn info(&self) -> VkSamplerCreateInfo {
        let mut ci = self.ci;
        if self.applied {
            // SAFETY: red outlives the returned struct at the call site, which passes it straight on.
            ci.pNext = std::ptr::from_ref(&self.red).cast();
        }
        ci
    }
}

/// `sampler_of`'s decisions, without the device: every field of the create info.
pub fn create_info(p: &SampPar, lim: &VkPhysicalDeviceLimits, minmax: bool) -> SamplerDesc {
    let mip = p.minf >= MIN_NEAREST_MIPMAP_NEAREST;
    let aniso = if p.aniso > 1.0 { if p.aniso < lim.maxSamplerAnisotropy { p.aniso } else { lim.maxSamplerAnisotropy } } else { 1.0 };
    let bl = lim.maxSamplerLodBias;
    let mut bias = p.lod_bias;
    if bias > bl {
        bias = bl;
    }
    if bias < -bl {
        bias = -bl;
    }
    let white = p.border[0] > 0.5 && p.border[3] > 0.5;
    let opaque = p.border[3] > 0.5;
    let ci = VkSamplerCreateInfo {
        magFilter: if p.magf == MAG_LINEAR { VK_FILTER_LINEAR } else { VK_FILTER_NEAREST },
        minFilter: if p.minf == MIN_LINEAR || p.minf == MIN_LINEAR_MIPMAP_NEAREST || p.minf == MIN_LINEAR_MIPMAP_LINEAR {
            VK_FILTER_LINEAR
        } else {
            VK_FILTER_NEAREST
        },
        mipmapMode: if p.minf == MIN_NEAREST_MIPMAP_LINEAR || p.minf == MIN_LINEAR_MIPMAP_LINEAR {
            VK_SAMPLER_MIPMAP_MODE_LINEAR
        } else {
            VK_SAMPLER_MIPMAP_MODE_NEAREST
        },
        addressModeU: wrap(p.ws),
        addressModeV: wrap(p.wt),
        addressModeW: wrap(p.wr),
        mipLodBias: bias,
        anisotropyEnable: (aniso > 1.0) as _,
        maxAnisotropy: aniso,
        compareEnable: (p.cmp_mode == CMP_R_TO_TEXTURE) as _,
        compareOp: if p.cmp_func >= 1 && p.cmp_func <= 8 { (p.cmp_func - 1) as VkCompareOp } else { VK_COMPARE_OP_NEVER },
        minLod: p.lod_min,
        maxLod: if mip { p.lod_max } else { if p.lod_min < 0.25 { 0.25 } else { p.lod_min } },
        borderColor: if white {
            VK_BORDER_COLOR_FLOAT_OPAQUE_WHITE
        } else if opaque {
            VK_BORDER_COLOR_FLOAT_OPAQUE_BLACK
        } else {
            VK_BORDER_COLOR_FLOAT_TRANSPARENT_BLACK
        },
        ..Default::default()
    };
    // Reduction: a filtered sample takes the min or max of the texels it covers instead of their
    // weighted average. samplerFilterMinmax guarantees it for the depth formats and R32_SFLOAT among
    // others, the formats depth pyramids use.
    let mut red = VkSamplerReductionModeCreateInfo { reductionMode: p.reduction as VkSamplerReductionMode, ..Default::default() };
    let mut applied = false;
    if p.reduction == REDUCTION_MIN || p.reduction == REDUCTION_MAX {
        if minmax {
            red.reductionMode = if p.reduction == REDUCTION_MIN { VK_REDUCTION_MIN } else { VK_REDUCTION_MAX };
            applied = true;
        } else {
            sys::red_once("samp-red-minmax", &format!("sampler reduction mode {} not applied: the device has no samplerFilterMinmax", p.reduction));
        }
    } else if p.reduction != 0 {
        sys::red_once("samp-red-mode", &format!("sampler reduction mode {} not applied: not an NVN reduction mode", p.reduction));
    }
    SamplerDesc { ci, red, applied }
}

/// Byte-wise compare, as the C's `memcmp` is: a `-0.0` and a `0.0` are different, a NaN matches only
/// itself.
fn same_bytes(a: &SampPar, b: &SampPar) -> bool {
    // SAFETY: both are 40-byte POD structs of the same type.
    unsafe {
        let n = std::mem::size_of::<SampPar>();
        std::slice::from_raw_parts(std::ptr::from_ref(a).cast::<u8>(), n) == std::slice::from_raw_parts(std::ptr::from_ref(b).cast::<u8>(), n)
    }
}

/// `g_sreg`, `g_sdirty`, `g_sres`, `g_samp` and `vka_samp_default`'s static: a field of `Cache`, under
/// the cache's lock.
pub struct Samplers {
    /// `g_sreg` and `g_nsreg`: the registered parameters, by ID. The length is the C's capacity.
    pub sreg: Vec<SampPar>,
    /// `g_sdirty`, `g_sdflag`.
    pub sdirty: super::registry::DirtyList,
    /// `g_sres` and `g_nsres`: a registered sampler and its nearest-only variant, found once per
    /// registration. Cleared at the registration that replaces it.
    pub sres: Vec<[VkSampler; 2]>,
    /// `g_samp` and `g_nsamp`: the samplers made so far, by their parameters.
    pub samp: Vec<(SampPar, VkSampler)>,
    /// `vka_samp_default`'s static.
    pub def: VkSampler,
}

impl Default for Samplers {
    fn default() -> Samplers {
        Samplers { sreg: Vec::new(), sdirty: Default::default(), sres: Vec::new(), samp: Vec::new(), def: VkSampler::NULL }
    }
}

impl Samplers {
    /// `mtl_reg_samp`: IDs below 0 or from 32,768 on are ignored.
    pub fn register(&mut self, id: i32, p: &SampPar) {
        if id < 0 || id >= SAMP_IDS {
            return;
        }
        if (id as usize) >= self.sreg.len() {
            let mut n = if self.sreg.len() != 0 { self.sreg.len() } else { 256 };
            while n <= id as usize {
                n *= 2;
            }
            self.sreg.resize(n, zero());
        }
        // invalidate both variants
        if (id as usize) < self.sres.len() {
            self.sres[id as usize] = [VkSampler::NULL; 2];
        }
        self.sreg[id as usize] = *p;
        self.sdirty.add(4096 * 8, id);
        super::registry::raise_sver(id);
    }

    /// `&g_sreg[id]`: the parameters of a registered sampler.
    pub fn par(&self, id: i32) -> SampPar {
        self.sreg.get(id as usize).copied().unwrap_or_else(zero)
    }

    /// `sampler_of`: the cache compared bytewise, at most `maxSamplerAllocationCount`. A refused sampler
    /// is not cached.
    pub fn of(&mut self, p: &SampPar, lim: &VkPhysicalDeviceLimits, minmax: bool) -> VkSampler {
        for e in &self.samp {
            if same_bytes(&e.0, p) {
                return e.1;
            }
        }
        if self.samp.len() as u32 >= lim.maxSamplerAllocationCount {
            sys::red_once("samp-limit", &format!("guest sampler cache reached the device sampler limit ({})", lim.maxSamplerAllocationCount));
            return VkSampler::NULL;
        }
        let d = create_info(p, lim, minmax);
        let s = sys::create_sampler(&d.info());
        if s.0 == 0 {
            return VkSampler::NULL;
        }
        self.samp.push((*p, s));
        s
    }

    /// `vka_samp_default`: one static sampler, clamp to edge on all three axes, `maxLod` 0.25.
    pub fn default(&mut self) -> VkSampler {
        if self.def.0 != 0 {
            return self.def;
        }
        let ci = VkSamplerCreateInfo {
            addressModeU: VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
            addressModeV: VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
            addressModeW: VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
            maxLod: 0.25,
            ..Default::default()
        };
        self.def = sys::create_sampler(&ci);
        self.def
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::registry::sver;

    fn lim() -> VkPhysicalDeviceLimits {
        let mut l = VkPhysicalDeviceLimits::default();
        l.maxSamplerAllocationCount = 4000;
        l.maxSamplerLodBias = 2.0;
        l.maxSamplerAnisotropy = 16.0;
        l
    }

    fn par() -> SampPar {
        zero()
    }

    #[test]
    fn the_parameters_layout() {
        assert_eq!(std::mem::size_of::<SampPar>(), 40);
    }

    #[test]
    fn the_wrap_modes() {
        // the C's switch, every arm and the default
        assert_eq!(wrap(WRAP_REPEAT), VK_SAMPLER_ADDRESS_MODE_REPEAT);
        assert_eq!(wrap(WRAP_MIRRORED_REPEAT), VK_SAMPLER_ADDRESS_MODE_MIRRORED_REPEAT);
        assert_eq!(wrap(WRAP_CLAMP_TO_BORDER), VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_BORDER);
        assert_eq!(wrap(WRAP_MIRROR_CLAMP), VK_SAMPLER_ADDRESS_MODE_MIRROR_CLAMP_TO_EDGE);
        assert_eq!(wrap(WRAP_MIRROR_CLAMP_TO_EDGE), VK_SAMPLER_ADDRESS_MODE_MIRROR_CLAMP_TO_EDGE);
        assert_eq!(wrap(WRAP_MIRROR_CLAMP_TO_BORDER), VK_SAMPLER_ADDRESS_MODE_MIRROR_CLAMP_TO_EDGE);
        assert_eq!(wrap(0), VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE); // CLAMP
        assert_eq!(wrap(200), VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE); // the default
    }

    #[test]
    fn the_filters_of_every_minification_mode() {
        let l = lim();
        // all six NVN minification modes
        let modes: [(u8, VkFilter, VkSamplerMipmapMode); 6] = [
            (0x0, VK_FILTER_NEAREST, VK_SAMPLER_MIPMAP_MODE_NEAREST),
            (0x1, VK_FILTER_LINEAR, VK_SAMPLER_MIPMAP_MODE_NEAREST),
            (0x2, VK_FILTER_NEAREST, VK_SAMPLER_MIPMAP_MODE_NEAREST),
            (0x3, VK_FILTER_LINEAR, VK_SAMPLER_MIPMAP_MODE_NEAREST),
            (0x4, VK_FILTER_NEAREST, VK_SAMPLER_MIPMAP_MODE_LINEAR),
            (0x5, VK_FILTER_LINEAR, VK_SAMPLER_MIPMAP_MODE_LINEAR),
        ];
        for (m, f, mm) in modes {
            let mut p = par();
            p.minf = m;
            let d = create_info(&p, &l, false);
            assert_eq!(d.ci.minFilter, f, "minf {}", m);
            assert_eq!(d.ci.mipmapMode, mm, "minf {}", m);
        }
        // the magnification filter is its own
        let mut p = par();
        p.magf = MAG_LINEAR;
        assert_eq!(create_info(&p, &l, false).ci.magFilter, VK_FILTER_LINEAR);
        p.magf = 0;
        assert_eq!(create_info(&p, &l, false).ci.magFilter, VK_FILTER_NEAREST);
    }

    #[test]
    fn anisotropy_and_bias_are_clamped() {
        let l = lim();
        let mut p = par();
        p.aniso = 64.0;
        assert_eq!(create_info(&p, &l, false).ci.maxAnisotropy, 16.0);
        p.aniso = 4.0;
        assert_eq!(create_info(&p, &l, false).ci.maxAnisotropy, 4.0);
        p.aniso = 1.0;
        let d = create_info(&p, &l, false);
        assert_eq!(d.ci.maxAnisotropy, 1.0);
        assert_eq!(d.ci.anisotropyEnable, 0);
        p.aniso = 2.0;
        assert_eq!(create_info(&p, &l, false).ci.anisotropyEnable, 1);
        // the bias is clamped both ways
        p.lod_bias = 9.0;
        assert_eq!(create_info(&p, &l, false).ci.mipLodBias, 2.0);
        p.lod_bias = -9.0;
        assert_eq!(create_info(&p, &l, false).ci.mipLodBias, -2.0);
        p.lod_bias = 0.5;
        assert_eq!(create_info(&p, &l, false).ci.mipLodBias, 0.5);
    }

    #[test]
    fn max_lod_without_mips_is_at_least_a_quarter() {
        let l = lim();
        let mut p = par();
        p.minf = 0x1; // no mips
        p.lod_min = -1.0;
        p.lod_max = 8.0;
        assert_eq!(create_info(&p, &l, false).ci.maxLod, 0.25);
        p.lod_min = 3.0;
        assert_eq!(create_info(&p, &l, false).ci.maxLod, 3.0);
        // with mips the maximum is the sampler's own
        p.minf = 0x2;
        assert_eq!(create_info(&p, &l, false).ci.maxLod, 8.0);
    }

    #[test]
    fn the_border_colour_and_the_compare_op() {
        let l = lim();
        let mut p = par();
        p.border[0] = 1.0;
        p.border[3] = 1.0;
        assert_eq!(create_info(&p, &l, false).ci.borderColor, VK_BORDER_COLOR_FLOAT_OPAQUE_WHITE);
        p.border[0] = 0.0;
        assert_eq!(create_info(&p, &l, false).ci.borderColor, VK_BORDER_COLOR_FLOAT_OPAQUE_BLACK);
        p.border[3] = 0.0;
        assert_eq!(create_info(&p, &l, false).ci.borderColor, VK_BORDER_COLOR_FLOAT_TRANSPARENT_BLACK);
        // the compare op is the NVN function minus one, and never outside 1..=8
        p.cmp_func = 1;
        assert_eq!(create_info(&p, &l, false).ci.compareOp, 0);
        p.cmp_func = 8;
        assert_eq!(create_info(&p, &l, false).ci.compareOp, 7);
        p.cmp_func = 0;
        assert_eq!(create_info(&p, &l, false).ci.compareOp, VK_COMPARE_OP_NEVER);
        p.cmp_func = 9;
        assert_eq!(create_info(&p, &l, false).ci.compareOp, VK_COMPARE_OP_NEVER);
        p.cmp_mode = CMP_R_TO_TEXTURE;
        assert_eq!(create_info(&p, &l, false).ci.compareEnable, 1);
    }

    #[test]
    fn the_reduction_is_applied_only_with_minmax() {
        let l = lim();
        let mut p = par();
        p.reduction = REDUCTION_MIN;
        let d = create_info(&p, &l, true);
        assert!(d.applied);
        assert_eq!(d.red.reductionMode, VK_REDUCTION_MIN);
        p.reduction = REDUCTION_MAX;
        assert_eq!(create_info(&p, &l, true).red.reductionMode, VK_REDUCTION_MAX);
        // no samplerFilterMinmax: nothing is chained, and a line is logged
        let d = create_info(&p, &l, false);
        assert!(!d.applied);
        assert!(d.ci.pNext.is_null());
        // any other mode is not NVN's
        p.reduction = 7;
        let d = create_info(&p, &l, true);
        assert!(!d.applied);
        assert!(d.ci.pNext.is_null());
    }

    #[test]
    fn the_cache_is_compared_by_bytes() {
        sys::set_make(|m| m.samplers = vec![(VK_SUCCESS, VkSampler(11)), (VK_SUCCESS, VkSampler(22))]);
        let mut s: Samplers = Default::default();
        let l = lim();
        let mut p = par();
        p.lod_bias = 0.0;
        let a = s.of(&p, &l, false);
        assert_eq!(a.0, 11);
        // the same bytes: the same sampler, and nothing new made
        let mut q = p;
        q.aniso = p.aniso.to_bits() as f32; // the same bits
        assert_eq!(s.of(&q, &l, false).0, a.0);
        assert_eq!(s.samp.len(), 1);
        // a different byte: another sampler, even one bit of a float
        q.lod_bias = -0.0; // the sign bit alone
        assert_eq!(s.of(&q, &l, false).0, 22);
        assert_eq!(s.samp.len(), 2);
    }

    #[test]
    fn a_refused_sampler_is_not_cached() {
        let mut s: Samplers = Default::default();
        let mut l = lim();
        l.maxSamplerAllocationCount = 0;
        let p = par();
        assert_eq!(s.of(&p, &l, false).0, 0);
        assert!(s.samp.is_empty());
    }

    #[test]
    fn a_registration_grows_the_table_and_invalidates_both_variants() {
        let mut s: Samplers = Default::default();
        let p = par();
        s.sres.push([VkSampler(1), VkSampler(2)]);
        s.register(-1, &p); // below 0: ignored
        assert!(s.sreg.is_empty());
        s.register(0, &p);
        assert_eq!(s.sreg.len(), 256); // the C's first growth
        assert_eq!(s.sres[0], [VkSampler::NULL; 2]);
        s.register(300, &p);
        assert_eq!(s.sreg.len(), 512); // 256 -> 512, past 300
        assert_eq!(s.sreg[300].lod_bias, 0.0);
        s.register(40_000, &p); // past 32,768: ignored
        assert_eq!(s.sreg.len(), 512);
        assert_eq!(s.sdirty.len(), 2);
        assert_eq!(sver(0), 1);
        assert_eq!(sver(300), 1);
    }

    #[test]
    fn the_default_sampler_is_made_once() {
        sys::set_make(|m| m.samplers = vec![(VK_SUCCESS, VkSampler(7))]);
        let mut s: Samplers = Default::default();
        let a = s.default();
        assert_eq!(a.0, 7);
        assert_eq!(s.default().0, 7);
        assert_eq!(sys::take().0.iter().filter(|e| e.what == "sampler").count(), 0);
    }
}
