//! The texture rules that are pure decisions beside `vka_tex.c`: sampler filter compatibility
//! (`vka_sampfilter.h`), which sampled texture takes its content from its pool storage
//! (`vka_texcontent.h`), the follow rule (`vka_texfollow.h`, first half), write-back following
//! (`vka_wbfollow.h`) and a cube view's layer range (`vka_cubeview.h`).

use std::mem::{offset_of, size_of};

// NVN flag values (legacy/dm/gfx/nvn/include/nvn.h), written as constants with the header's names.
/// `NVN_MEMORY_POOL_FLAGS_CPU_NO_ACCESS`.
const POOL_CPU_NO_ACCESS: u32 = 0x1;
/// `NVN_MEMORY_POOL_FLAGS_VIRTUAL`.
const POOL_VIRTUAL: u32 = 0x200;
/// `NVN_TEXTURE_FLAGS_IMAGE`.
const TEX_IMAGE: u32 = 0x4;
/// `NVN_TEXTURE_FLAGS_COMPRESSIBLE`.
const TEX_COMPRESSIBLE: u32 = 0x8;
/// `NVN_TEXTURE_FLAGS_LINEAR`.
const TEX_LINEAR: u32 = 0x10;
/// `NVN_TEXTURE_FLAGS_SPARSE`.
const TEX_SPARSE: u32 = 0x20;
/// `NVN_TEXTURE_FLAGS_LINEAR_RENDER_TARGET`.
const TEX_LINEAR_RENDER_TARGET: u32 = 0x40;
/// `NVN_MIN_FILTER_NEAREST`.
const MIN_NEAREST: u8 = 0x0;
/// `NVN_MIN_FILTER_NEAREST_MIPMAP_NEAREST`.
const MIN_NEAREST_MIPMAP_NEAREST: u8 = 0x2;
/// `NVN_MAG_FILTER_NEAREST`.
const MAG_NEAREST: u8 = 0x0;
/// `NVN_MAG_FILTER_LINEAR`.
const MAG_LINEAR: u8 = 0x1;
/// `NVN_COMPARE_MODE_COMPARE_R_TO_TEXTURE`.
const CMP_R_TO_TEXTURE: u8 = 0x1;
/// `NVN_SAMPLER_REDUCTION_MIN`.
const REDUCTION_MIN: u8 = 0x1;
/// `NVN_SAMPLER_REDUCTION_MAX`.
const REDUCTION_MAX: u8 = 0x2;

/// `VkFormatFeatureFlagBits`, asserted by vka_tex.c so the host test doesn't need Vulkan headers.
const VKSF_LINEAR: u32 = 0x1000;
const VKSF_MINMAX: u32 = 0x10000;

/// `samp_par` (nvn_obj.h): the sampler parameters, one copy shared by builder and object. Kept at +8 of
/// NVNsampler so agl's hash covers minf/magf/ws/wt.
#[repr(C)]
#[derive(Clone, Copy, PartialEq)]
pub struct Sampler {
    pub minf: u8,
    pub magf: u8,
    pub ws: u8,
    pub wt: u8,
    pub wr: u8,
    pub cmp_mode: u8,
    pub cmp_func: u8,
    pub reduction: u8,
    pub lod_min: f32,
    pub lod_max: f32,
    pub lod_bias: f32,
    pub aniso: f32,
    pub border: [f32; 4],
}

const _: () = {
    assert!(size_of::<Sampler>() == 40);
    assert!(offset_of!(Sampler, minf) == 0);
    assert!(offset_of!(Sampler, magf) == 1);
    assert!(offset_of!(Sampler, ws) == 2);
    assert!(offset_of!(Sampler, wt) == 3);
    assert!(offset_of!(Sampler, wr) == 4);
    assert!(offset_of!(Sampler, cmp_mode) == 5);
    assert!(offset_of!(Sampler, cmp_func) == 6);
    assert!(offset_of!(Sampler, reduction) == 7);
    assert!(offset_of!(Sampler, lod_min) == 8);
    assert!(offset_of!(Sampler, lod_max) == 12);
    assert!(offset_of!(Sampler, lod_bias) == 16);
    assert!(offset_of!(Sampler, aniso) == 20);
    assert!(offset_of!(Sampler, border) == 24);
};

/// `vksf_required`: the format features a direct combined sampler of `p` needs. 0 = none, VKSF_LINEAR,
/// or VKSF_MINMAX when the device has the min/max reduction feature and the sampler reduces by it.
pub fn filter_needs(p: &Sampler, device_minmax: bool) -> u32 {
    if (p.minf == MIN_NEAREST || p.minf == MIN_NEAREST_MIPMAP_NEAREST) && p.magf != MAG_LINEAR && !(p.aniso > 1.0) {
        return 0;
    }
    if device_minmax && (p.reduction == REDUCTION_MIN || p.reduction == REDUCTION_MAX) {
        return VKSF_MINMAX;
    }
    if p.cmp_mode == CMP_R_TO_TEXTURE {
        0
    } else {
        VKSF_LINEAR
    }
}

/// `vksf_nearest`: keep mip access (and the caller's LOD range and bias), but do not interpolate within
/// or across mip levels.
pub fn filter_nearest(p: &mut Sampler) {
    p.minf = if p.minf >= MIN_NEAREST_MIPMAP_NEAREST {
        MIN_NEAREST_MIPMAP_NEAREST
    } else {
        MIN_NEAREST
    };
    p.magf = MAG_NEAREST;
    p.aniso = 1.0;
}

/// `vka_tc_sampled_content`: which texture first used as a sample takes its content from its pool
/// storage. On a Switch a texture is its storage; NVN2 memory is coherent, so a sampled texture's content
/// is its storage at its first use (has_data is not consulted); NVN1 keeps the data check. COMPRESSIBLE
/// keeps out on NVN2 only.
pub fn sampled_content(nvn2: bool, texflags: u32, poolflags: u32, has_layout: bool, compressed: bool, fmt_kind: i32, sampled: bool, has_data: bool) -> bool {
    if !sampled || has_layout || compressed || fmt_kind >= 3 {
        return false;
    }
    if poolflags & (POOL_CPU_NO_ACCESS | POOL_VIRTUAL) != 0 {
        return false;
    }
    if texflags & (TEX_IMAGE | TEX_LINEAR | TEX_LINEAR_RENDER_TARGET | TEX_SPARSE) != 0 {
        return false;
    }
    if nvn2 {
        return texflags & TEX_COMPRESSIBLE == 0;
    }
    has_data
}

/// `vka_tf_first_shape`: the shape tex_dirty_upload tracks from its first use: a first use that reads the
/// storage, a pool the CPU writes, no packaged layout, and not IMAGE, COMPRESSIBLE or SPARSE.
pub fn first_shape(texflags: u32, poolflags: u32, has_pool: bool, has_layout: bool, sampled: bool, copy_src: bool) -> bool {
    if !(sampled || copy_src) || !has_pool || has_layout {
        return false;
    }
    if texflags & (TEX_IMAGE | TEX_COMPRESSIBLE | TEX_SPARSE) != 0 {
        return false;
    }
    poolflags & (POOL_CPU_NO_ACCESS | POOL_VIRTUAL) == 0
}

/// `vka_tf_takes`: a first use is the rule's only when the rule's first-use track or flush mark tracked
/// an image the mode-0 decisions would not.
pub fn follow_takes(tracked: bool, base_tracked: bool, first: bool, mark: bool) -> bool {
    tracked && !base_tracked && (first || mark)
}

/// `vka_tf_flush_takes`: a flush over a live image makes it a follower of the rule only when it does not
/// follow its storage already.
pub fn flush_takes(tracked: bool) -> bool {
    !tracked
}

/// `vka_tf_wb_tracked`: the write-back counts an image as tracked the way mode 0 does: tracked and not
/// the rule's alone, or the rule's in place of a profile key set in the profile.
pub fn wb_tracked(track: bool, tf: bool, tf_key: bool) -> bool {
    (track && !tf) || tf_key
}

/// `vka_tf_mode`: 0 off, 1 (the default) follow for every game with a profile key in force, 2 follow for
/// every game and the profile keys ignored.
pub fn follow_mode(env: i32) -> i32 {
    if env <= 0 {
        0
    } else if env >= 2 {
        2
    } else {
        1
    }
}

/// `vka_tf_key`: a profile key's old path is in force: the profile sets it and the mode does not ignore
/// keys.
pub fn follow_key(mode: i32, profile_key: bool) -> bool {
    profile_key && mode < 2
}

/// `vka_tf_follow`: the follow path runs for a key: follow on and the key not in force.
pub fn follow(mode: i32, profile_key: bool) -> bool {
    mode > 0 && !follow_key(mode, profile_key)
}

/// `wbf_follows`: whether a tracked texture's storage, which the CPU wrote, is uploaded into its image
/// again. A GPU-written linear texture's storage holds the image's content once the copy-back has run.
pub fn wb_follows(gpu_owned: bool, linear_wb: bool, wb_pending: bool, wb_fence: u64, done: u64) -> bool {
    if !gpu_owned {
        return true;
    }
    linear_wb && !wb_pending && wb_fence != 0 && done >= wb_fence
}

/// `VKA_VIEW_STORAGE` / `VKA_VIEW_RO`.
pub const VIEW_STORAGE: i32 = 1;
pub const VIEW_RO: i32 = 2;

/// `wbf_view_of_binding`: a draw's image binding as the storage argument. A shader image the shader only
/// reads is read-only.
pub fn view_of_binding(storage: bool, flags: u32, rw: u32) -> i32 {
    if !storage {
        0
    } else if flags & rw != 0 {
        VIEW_STORAGE
    } else {
        VIEW_STORAGE | VIEW_RO
    }
}

/// `wbf_view_writes`: whether the view marks its image GPU-written: a storage view the shader writes.
pub fn view_writes(view: i32) -> bool {
    view & VIEW_STORAGE != 0 && view & VIEW_RO == 0
}

/// `cube_view_range`: a cube view's layer range as Vulkan counts it. NVN counts a cube view's layers in
/// cubes; Vulkan counts faces. Only an explicit count that is not whole cubes of faces is read in cubes,
/// and only over a cube-compatible image. Returns (first layer, layers, 1 for a cube target or 2 for a
/// shader cube), or None when the range is left as it was.
pub fn cube_range(set: bool, m0: u32, n: u32, cube_target: bool, shader_cube: bool, compat: bool, faces: u32) -> Option<(u32, u32, i32)> {
    if !set || n == 0 || n % 6 == 0 || !compat {
        return None;
    }
    if cube_target {
        if ((m0 as u64) + (n as u64)) * 6 > faces as u64 {
            return None;
        }
        return Some((m0.wrapping_mul(6), n.wrapping_mul(6), 1));
    }
    if shader_cube && n < 6 && (m0 as u64) + 6 <= faces as u64 {
        return Some((m0, 6, 2));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn samp() -> Sampler {
        Sampler {
            minf: MIN_NEAREST,
            magf: MAG_NEAREST,
            ws: 0,
            wt: 0,
            wr: 0,
            cmp_mode: 0,
            cmp_func: 0,
            reduction: 0,
            lod_min: 0.0,
            lod_max: 1.0,
            lod_bias: 0.0,
            aniso: 1.0,
            border: [0.0; 4],
        }
    }

    #[test]
    fn sampler_layout() {
        assert_eq!(size_of::<Sampler>(), 40);
    }

    #[test]
    fn filter_needs_rules() {
        let mut p = samp();
        // nearest min, nearest mag, aniso 1: no feature
        assert_eq!(filter_needs(&p, false), 0);
        p.magf = MAG_LINEAR; // magnifying linear: needs linear
        assert_eq!(filter_needs(&p, false), VKSF_LINEAR);
        p.magf = MAG_NEAREST;
        p.aniso = 2.0; // aniso > 1: needs linear
        assert_eq!(filter_needs(&p, false), VKSF_LINEAR);
        // min/max reduction with the device feature
        p.reduction = REDUCTION_MAX;
        assert_eq!(filter_needs(&p, true), VKSF_MINMAX);
        assert_eq!(filter_needs(&p, false), VKSF_LINEAR);
        // compare mode needs nothing
        let mut q = samp();
        q.cmp_mode = CMP_R_TO_TEXTURE;
        q.magf = MAG_LINEAR;
        assert_eq!(filter_needs(&q, false), 0);
    }

    #[test]
    fn filter_nearest_keeps_mips() {
        let mut p = samp();
        p.minf = MIN_NEAREST_MIPMAP_NEAREST;
        p.magf = MAG_LINEAR;
        p.aniso = 4.0;
        filter_nearest(&mut p);
        assert_eq!(p.minf, MIN_NEAREST_MIPMAP_NEAREST);
        assert_eq!(p.magf, MAG_NEAREST);
        assert_eq!(p.aniso, 1.0);
        let mut q = samp();
        q.minf = MIN_NEAREST;
        filter_nearest(&mut q);
        assert_eq!(q.minf, MIN_NEAREST);
    }

    #[test]
    fn sampled_content_rules() {
        // NVN2: coherent, no data check, COMPRESSIBLE keeps out
        assert!(sampled_content(true, 0, 0, false, false, 0, true, false));
        assert!(!sampled_content(true, TEX_COMPRESSIBLE, 0, false, false, 0, true, false));
        // NVN1: needs data
        assert!(sampled_content(false, 0, 0, false, false, 0, true, true));
        assert!(!sampled_content(false, 0, 0, false, false, 0, true, false));
        // exclusions
        assert!(!sampled_content(true, 0, 0, false, false, 0, false, true)); // not sampled
        assert!(!sampled_content(true, 0, 0, true, false, 0, true, true)); // layout
        assert!(!sampled_content(true, 0, 0, false, true, 0, true, true)); // compressed
        assert!(!sampled_content(true, 0, 0, false, false, 3, true, true)); // depth/stencil
        assert!(!sampled_content(true, 0, POOL_VIRTUAL, false, false, 0, true, true));
        assert!(!sampled_content(true, TEX_IMAGE, 0, false, false, 0, true, true));
        assert!(!sampled_content(true, TEX_LINEAR, 0, false, false, 0, true, true));
    }

    #[test]
    fn first_shape_rules() {
        assert!(first_shape(0, 0, true, false, true, false));
        assert!(first_shape(0, 0, true, false, false, true)); // copy source
        assert!(!first_shape(0, 0, true, false, false, false)); // neither
        assert!(!first_shape(0, 0, false, false, true, false)); // no pool
        assert!(!first_shape(0, 0, true, true, true, false)); // layout
        assert!(!first_shape(TEX_SPARSE, 0, true, false, true, false));
        assert!(!first_shape(0, POOL_CPU_NO_ACCESS, true, false, true, false));
    }

    #[test]
    fn follow_and_wb_rules() {
        assert!(follow_takes(true, false, true, false));
        assert!(!follow_takes(true, true, true, false)); // base tracked
        assert!(!follow_takes(true, false, false, false)); // neither path
        assert!(flush_takes(false));
        assert!(!flush_takes(true)); // it already follows its storage
        assert!(wb_tracked(true, false, false));
        assert!(!wb_tracked(true, true, false)); // the rule's alone
        assert!(wb_tracked(false, false, true)); // a profile key
        assert_eq!(follow_mode(0), 0);
        assert_eq!(follow_mode(-1), 0);
        assert_eq!(follow_mode(1), 1);
        assert_eq!(follow_mode(2), 2);
        assert_eq!(follow_mode(5), 2);
        assert!(follow_key(1, true));
        assert!(!follow_key(2, true)); // mode 2 ignores keys
        assert!(follow(1, false));
        assert!(!follow(1, true)); // key in force
        assert!(follow(2, true)); // mode 2 follows even with a key
        assert!(!follow(0, false));
        // wb_follows
        assert!(wb_follows(false, false, false, 0, 0)); // not gpu owned
        assert!(wb_follows(true, true, false, 5, 5));
        assert!(!wb_follows(true, true, true, 5, 5)); // pending
        assert!(!wb_follows(true, true, false, 5, 4)); // not done
        assert!(!wb_follows(true, false, false, 5, 5)); // not linear wb
        assert!(!wb_follows(true, true, false, 0, 5)); // no fence
    }

    #[test]
    fn view_binding_rules() {
        assert_eq!(view_of_binding(false, 0, 0), 0);
        assert_eq!(view_of_binding(true, 0x10, 0x10), VIEW_STORAGE); // rw
        assert_eq!(view_of_binding(true, 0x10, 0x20), VIEW_STORAGE | VIEW_RO); // read-only
        assert!(view_writes(VIEW_STORAGE));
        assert!(!view_writes(VIEW_STORAGE | VIEW_RO));
        assert!(!view_writes(0));
    }

    #[test]
    fn cube_range_rules() {
        // a cube view of 1 cube over a 6-face image: first 0, 6 faces, kind 1
        assert_eq!(cube_range(true, 0, 1, true, false, true, 6), Some((0, 6, 1)));
        // a count of whole cubes (6) is left as faces
        assert_eq!(cube_range(true, 0, 6, true, false, true, 36), None);
        // not compatible, or not set, or n 0
        assert_eq!(cube_range(true, 0, 1, true, false, false, 6), None);
        assert_eq!(cube_range(false, 0, 1, true, false, true, 6), None);
        assert_eq!(cube_range(true, 0, 0, true, false, true, 6), None);
        // over the image's faces
        assert_eq!(cube_range(true, 1, 1, true, false, true, 6), None); // (1+1)*6 = 12 > 6
        // a shader cube of another target: six faces from its first layer, kind 2
        assert_eq!(cube_range(true, 6, 3, false, true, true, 12), Some((6, 6, 2)));
        assert_eq!(cube_range(true, 6, 6, false, true, true, 12), None); // n % 6 == 0
        assert_eq!(cube_range(true, 12, 3, false, true, true, 12), None); // m0 + 6 > faces
    }
}
