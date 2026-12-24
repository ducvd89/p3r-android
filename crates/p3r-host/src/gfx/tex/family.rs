//! What `vka_imgfam.h` and `vka_zshare.h` leave of the image families and of zero-shared memory, and
//! `class_twin` (`vka_tex.c` 4411-4432): pure logic, free of Vulkan and Android.
//!
//! The heaps are in `gfx/imgmem`; what is here is the shape test, the census of the live descriptions of
//! the family's shape, the two zero-sharing tests and the format of a texel's other numeric class.

use crate::gfx::tex_layout::TexDesc;
use crate::gfx::vk::*;

/// `VKIF_NVN_TARGET_2D`, `VKIF_NVN_FLAGS` (IMAGE | COMPRESSIBLE) and `VKIF_NVN_POOL_CPU_NO_ACCESS`.
const NVN_TARGET_2D: u32 = 0x1;
const NVN_FLAGS: u32 = 0x4 | 0x8;
const POOL_CPU_NO_ACCESS: u32 = 0x1;

/// `VKZ_CAP`: upstream's cap against a giant depth duplication, which also left out Mario Kart World's
/// 341 MiB colour images.
const CAP: u64 = 32 * 1024 * 1024;

/// `vkif_shape`: 1 = the texture may share an allocation with its resolution variants.
pub fn shape(d: &TexDesc, has_layout: bool, has_pool: bool, pool_flags: u32, pool_sparse: bool) -> bool {
    has_pool
        && !has_layout
        && d.flags as u32 == NVN_FLAGS
        && d.target as u32 == NVN_TARGET_2D
        && d.depth as u32 <= 1
        && d.levels as u32 <= 1
        && d.samples as u32 <= 1
        && d.stride == 0
        && pool_flags & POOL_CPU_NO_ACCESS != 0
        && !pool_sparse
}

/// `vkif_desc`: one live description of the family's shape.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Desc {
    pub serial: u64,
    pub pool: u64,
    pub off: i64,
    pub format: u32,
    pub w: u32,
    pub h: u32,
}

/// `vkif_census`: the live descriptions, by serial.
#[derive(Default)]
pub struct Census(Vec<Desc>);

impl Census {
    pub fn new() -> Census {
        Census(Vec::new())
    }

    /// `vkif_add`: an initialize again of the same serial replaces it.
    pub fn add(&mut self, d: Desc) {
        self.del(d.serial);
        self.0.push(d);
    }

    /// `vkif_del`: the last one takes its place.
    pub fn del(&mut self, serial: u64) {
        if let Some(i) = self.0.iter().position(|e| e.serial == serial) {
            self.0.swap_remove(i);
        }
    }

    /// `vkif_drop_pool`: the pool finalized, its descriptions go. The walk goes on at the same index.
    pub fn drop_pool(&mut self, pool: u64) {
        let mut i = 0;
        while i < self.0.len() {
            if self.0[i].pool == pool {
                self.0[i] = *self.0.last().unwrap();
                self.0.pop();
            } else {
                i += 1;
            }
        }
    }

    /// `g_ifam.n`.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// `vkif_family`: 1 when another live description of (pool, off, format) has another size;
    /// (lw, lh) the largest by texels of them, this one included.
    pub fn family(&self, pool: u64, off: i64, format: u32, w: u32, h: u32) -> (bool, u32, u32) {
        let mut fam = false;
        let (mut lw, mut lh) = (w, h);
        for d in &self.0 {
            if d.pool != pool || d.off != off || d.format != format {
                continue;
            }
            if d.w != w || d.h != h {
                fam = true;
            }
            if (d.w as u64) * (d.h as u64) > (lw as u64) * (lh as u64) {
                (lw, lh) = (d.w, d.h);
            }
        }
        (fam, lw, lh)
    }
}

/// `vkz_max` with `env_mb` = -1 (DM_VK_ZSHARE_MAX_MB not set): a depth or stencil image keeps the cap, a
/// colour image has none on Turnip, where sharing them is measured.
pub fn zshare_max(depth: bool, turnip: bool) -> u64 {
    if depth {
        return CAP;
    }
    if turnip {
        0
    } else {
        CAP
    }
}

/// `vkz_candidate`: dense, single-sampled, not 3D, not block-compressed, not linear and not a display
/// texture, and its storage takes at least `min` and at most `max` bytes (0: no upper limit).
pub fn zshare_candidate(storage: u64, min: u64, max: u64, res: bool, samples: u32, is3d: bool, compressed: bool, linear_or_display: bool) -> bool {
    min != 0
        && storage >= min
        && (max == 0 || storage <= max)
        && !res
        && samples <= 1
        && !is3d
        && !compressed
        && !linear_or_display
}

/// `rawview_on`: DM_VK_UBWC_RAWVIEW, default 1 for every game.
pub const RAWVIEW: i32 = 1;

/// `class_twin`: the format of the same texel size and channel layout in numeric class `cls` (0 float /
/// unorm, 1 uint, 2 sint), else `VK_FORMAT_UNDEFINED`.
pub fn class_twin(v: VkFormat, cls: usize) -> VkFormat {
    const T: [[VkFormat; 3]; 9] = [
        [VK_FORMAT_R8_UNORM, VK_FORMAT_R8_UINT, VK_FORMAT_R8_SINT],
        [VK_FORMAT_R8G8_UNORM, VK_FORMAT_R8G8_UINT, VK_FORMAT_R8G8_SINT],
        [VK_FORMAT_R8G8B8A8_UNORM, VK_FORMAT_R8G8B8A8_UINT, VK_FORMAT_R8G8B8A8_SINT],
        [VK_FORMAT_R16_SFLOAT, VK_FORMAT_R16_UINT, VK_FORMAT_R16_SINT],
        [VK_FORMAT_R16G16_SFLOAT, VK_FORMAT_R16G16_UINT, VK_FORMAT_R16G16_SINT],
        [VK_FORMAT_R16G16B16A16_SFLOAT, VK_FORMAT_R16G16B16A16_UINT, VK_FORMAT_R16G16B16A16_SINT],
        [VK_FORMAT_R32_SFLOAT, VK_FORMAT_R32_UINT, VK_FORMAT_R32_SINT],
        [VK_FORMAT_R32G32_SFLOAT, VK_FORMAT_R32G32_UINT, VK_FORMAT_R32G32_SINT],
        [VK_FORMAT_R32G32B32A32_SFLOAT, VK_FORMAT_R32G32B32A32_UINT, VK_FORMAT_R32G32B32A32_SINT],
    ];
    for row in T {
        if row.contains(&v) {
            return row[cls];
        }
    }
    if v == VK_FORMAT_R16_UNORM || v == VK_FORMAT_R16_SNORM {
        return match cls {
            1 => VK_FORMAT_R16_UINT,
            2 => VK_FORMAT_R16_SINT,
            _ => VK_FORMAT_UNDEFINED,
        };
    }
    if v == VK_FORMAT_R16G16_UNORM || v == VK_FORMAT_R16G16_SNORM {
        return match cls {
            1 => VK_FORMAT_R16G16_UINT,
            2 => VK_FORMAT_R16G16_SINT,
            _ => VK_FORMAT_UNDEFINED,
        };
    }
    // A packed 4-byte texel with no integer layout of its own, read through a uint / int shader image:
    // the texel's 32-bit word, as Maxwell's raw image load gives it.
    if RAWVIEW != 0
        && (v == VK_FORMAT_B10G11R11_UFLOAT_PACK32
            || v == VK_FORMAT_E5B9G9R9_UFLOAT_PACK32
            || v == VK_FORMAT_A2B10G10R10_UNORM_PACK32
            || v == VK_FORMAT_A2R10G10B10_UNORM_PACK32
            || v == VK_FORMAT_B8G8R8A8_UNORM
            || v == VK_FORMAT_B8G8R8A8_SRGB
            || v == VK_FORMAT_R8G8B8A8_SRGB)
    {
        return match cls {
            1 => VK_FORMAT_R32_UINT,
            2 => VK_FORMAT_R32_SINT,
            _ => VK_FORMAT_UNDEFINED,
        };
    }
    VK_FORMAT_UNDEFINED
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::tex_layout::{TARGET_2D, TARGET_2D_ARRAY};

    const P: u64 = 0xB001;
    const Q: u64 = 0xC002;

    fn desc(target: i32, flags: i32, depth: u32, levels: u32, samples: u32, stride: u32) -> TexDesc {
        TexDesc { target, flags, depth, levels, samples: samples as i32, stride, ..Default::default() }
    }

    #[test]
    fn the_family_shape() {
        let ok = desc(TARGET_2D, 0x4 | 0x8, 0, 1, 1, 0);
        assert!(shape(&ok, false, true, POOL_CPU_NO_ACCESS, false));
        assert!(!shape(&ok, true, true, POOL_CPU_NO_ACCESS, false)); // a packaged layout
        assert!(!shape(&ok, false, false, POOL_CPU_NO_ACCESS, false)); // no pool
        assert!(!shape(&ok, false, true, 0, false)); // the pool is not CPU_NO_ACCESS
        assert!(!shape(&ok, false, true, POOL_CPU_NO_ACCESS, true)); // a sparse pool
        assert!(!shape(&desc(TARGET_2D_ARRAY, 0xc, 0, 1, 1, 0), false, true, POOL_CPU_NO_ACCESS, false));
        assert!(!shape(&desc(TARGET_2D, 0xc, 2, 1, 1, 0), false, true, POOL_CPU_NO_ACCESS, false));
        assert!(!shape(&desc(TARGET_2D, 0xc, 0, 2, 1, 0), false, true, POOL_CPU_NO_ACCESS, false));
        assert!(!shape(&desc(TARGET_2D, 0xc, 0, 1, 4, 0), false, true, POOL_CPU_NO_ACCESS, false));
        assert!(!shape(&desc(TARGET_2D, 0xc, 0, 1, 1, 64), false, true, POOL_CPU_NO_ACCESS, false));
    }

    #[test]
    fn families_of_three_sizes_and_ties() {
        let mut c = Census::new();
        assert!(c.is_empty());
        c.add(Desc { serial: 1, pool: P, off: 0, format: 37, w: 64, h: 64 });
        c.add(Desc { serial: 2, pool: P, off: 0, format: 37, w: 128, h: 128 });
        c.add(Desc { serial: 3, pool: P, off: 0, format: 37, w: 96, h: 96 });
        assert_eq!(c.len(), 3);
        // another size lies there: a family, and the largest is 128x128
        assert_eq!(c.family(P, 0, 37, 64, 64), (true, 128, 128));
        // another pool, offset or format: its own memory
        assert_eq!(c.family(Q, 0, 37, 64, 64), (false, 64, 64));
        assert_eq!(c.family(P, 8, 37, 64, 64), (false, 64, 64));
        assert_eq!(c.family(P, 0, 38, 64, 64), (false, 64, 64));
        // a size no other has: still a family when another lies there, and the largest is this one
        assert_eq!(c.family(P, 0, 37, 256, 256), (true, 256, 256));
        // a tie keeps the first of the equals: 32x64 and 64x32 are both 2048 texels
        let mut t = Census::new();
        t.add(Desc { serial: 1, pool: 1, off: 0, format: 0, w: 32, h: 64 });
        t.add(Desc { serial: 2, pool: 1, off: 0, format: 0, w: 64, h: 32 });
        assert_eq!(t.family(1, 0, 0, 16, 16), (true, 32, 64));
    }

    #[test]
    fn removal_in_the_middle_and_by_pool() {
        let mut c = Census::new();
        for k in 0..5u64 {
            c.add(Desc { serial: k, pool: if k < 3 { 1 } else { 2 }, off: 0, format: 0, w: 8, h: 8 });
        }
        // an initialize again of the same serial replaces it
        c.add(Desc { serial: 2, pool: 1, off: 0, format: 0, w: 16, h: 16 });
        assert_eq!(c.len(), 5);
        assert_eq!(c.0.iter().filter(|d| d.serial == 2).count(), 1);
        assert_eq!(c.family(1, 0, 0, 8, 8), (true, 16, 16));
        // del in the middle: the last takes its place
        c.del(2);
        assert_eq!(c.len(), 4);
        assert!(!c.0.iter().any(|d| d.serial == 2));
        // the pool's descriptions go, the walk going on at the same index
        c.drop_pool(1);
        assert_eq!(c.len(), 2);
        assert!(c.0.iter().all(|d| d.pool == 2));
        c.del(99); // not there
        assert_eq!(c.len(), 2);
    }

    #[test]
    fn zero_sharing_limits() {
        assert_eq!(zshare_max(true, true), CAP);
        assert_eq!(zshare_max(true, false), CAP);
        assert_eq!(zshare_max(false, true), 0);
        assert_eq!(zshare_max(false, false), CAP);
        // the candidate test
        assert!(zshare_candidate(8 << 20, 4 << 20, 0, false, 1, false, false, false));
        assert!(zshare_candidate(4 << 20, 4 << 20, 0, false, 1, false, false, false)); // at the lower limit
        assert!(!zshare_candidate(2 << 20, 4 << 20, 0, false, 1, false, false, false));
        assert!(!zshare_candidate(8 << 20, 4 << 20, 4 << 20, false, 1, false, false, false));
        assert!(!zshare_candidate(8 << 20, 0, 0, false, 1, false, false, false)); // no lower limit
        assert!(!zshare_candidate(8 << 20, 4 << 20, 0, true, 1, false, false, false));
        assert!(!zshare_candidate(8 << 20, 4 << 20, 0, false, 2, false, false, false));
        assert!(!zshare_candidate(8 << 20, 4 << 20, 0, false, 1, true, false, false));
        assert!(!zshare_candidate(8 << 20, 4 << 20, 0, false, 1, false, true, false));
        assert!(!zshare_candidate(8 << 20, 4 << 20, 0, false, 1, false, false, true));
    }

    #[test]
    fn class_twins() {
        assert_eq!(class_twin(VK_FORMAT_R8_UNORM, 1), VK_FORMAT_R8_UINT);
        assert_eq!(class_twin(VK_FORMAT_R8_UINT, 0), VK_FORMAT_R8_UNORM);
        assert_eq!(class_twin(VK_FORMAT_R8G8B8A8_UNORM, 2), VK_FORMAT_R8G8B8A8_SINT);
        assert_eq!(class_twin(VK_FORMAT_R16G16B16A16_SFLOAT, 1), VK_FORMAT_R16G16B16A16_UINT);
        assert_eq!(class_twin(VK_FORMAT_R32G32B32A32_SFLOAT, 2), VK_FORMAT_R32G32B32A32_SINT);
        // the 16-bit unorm and snorm ones have no float twin
        assert_eq!(class_twin(VK_FORMAT_R16_UNORM, 1), VK_FORMAT_R16_UINT);
        assert_eq!(class_twin(VK_FORMAT_R16_SNORM, 2), VK_FORMAT_R16_SINT);
        assert_eq!(class_twin(VK_FORMAT_R16_UNORM, 0), VK_FORMAT_UNDEFINED);
        assert_eq!(class_twin(VK_FORMAT_R16G16_SNORM, 1), VK_FORMAT_R16G16_UINT);
        // a packed 4-byte texel: the texel's 32-bit word
        assert_eq!(class_twin(VK_FORMAT_B10G11R11_UFLOAT_PACK32, 1), VK_FORMAT_R32_UINT);
        assert_eq!(class_twin(VK_FORMAT_A2R10G10B10_UNORM_PACK32, 2), VK_FORMAT_R32_SINT);
        assert_eq!(class_twin(VK_FORMAT_B8G8R8A8_SRGB, 1), VK_FORMAT_R32_UINT);
        assert_eq!(class_twin(VK_FORMAT_R8G8B8A8_SRGB, 0), VK_FORMAT_UNDEFINED);
        // nothing of it
        assert_eq!(class_twin(VK_FORMAT_BC1_RGB_UNORM_BLOCK, 1), VK_FORMAT_UNDEFINED);
        assert_eq!(class_twin(VK_FORMAT_UNDEFINED, 1), VK_FORMAT_UNDEFINED);
    }
}
