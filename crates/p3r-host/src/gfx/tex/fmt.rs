//! NVN format numbers to Vulkan (`vka_tex.c` "Formats"): the per-number table, the sRGB and raw-UNORM
//! twins, the aspect a format kind reads, and the slow path that answers one number against the
//! device's features. The pure half is compiled and tested on the Mac; `feats` and `of` need the device.

use crate::gfx::tex_layout::nvn_fmt_bpb;
use crate::gfx::vka::tex::Fmt;
use crate::gfx::vk::*;

/// `fmt_ent_of`: the NVN format number's Vulkan format, kind and sRGB flag. The 14 ASTC block sizes are
/// in the same order in both enums, so the two ranges are arithmetic; the rest is the table.
pub fn nvn(f: i32) -> (VkFormat, u8, bool) {
    if (0x79..=0x86).contains(&f) {
        return (VK_FORMAT_ASTC_4x4_UNORM_BLOCK + 2 * (f - 0x79), 0, false);
    }
    if (0x87..=0x94).contains(&f) {
        return (VK_FORMAT_ASTC_4x4_UNORM_BLOCK + 2 * (f - 0x87), 0, true);
    }
    match f {
        0x01 => (VK_FORMAT_R8_UNORM, 0, false),
        0x51 => (VK_FORMAT_R8_UINT, 1, false),
        0x52 => (VK_FORMAT_R8_SINT, 2, false),
        0x02 => (VK_FORMAT_R8_SNORM, 0, false),
        0x03 => (VK_FORMAT_R8_UINT, 1, false),
        0x04 => (VK_FORMAT_R8_SINT, 2, false),
        0x05 => (VK_FORMAT_R16_SFLOAT, 0, false),
        0x06 => (VK_FORMAT_R16_UNORM, 0, false),
        0x07 => (VK_FORMAT_R16_SNORM, 0, false),
        0x08 | 0x53 => (VK_FORMAT_R16_UINT, 1, false),
        0x09 | 0x54 => (VK_FORMAT_R16_SINT, 2, false),
        0x0A => (VK_FORMAT_R32_SFLOAT, 0, false),
        0x0B | 0x55 => (VK_FORMAT_R32_UINT, 1, false),
        0x0C | 0x56 => (VK_FORMAT_R32_SINT, 2, false),
        0x0D => (VK_FORMAT_R8G8_UNORM, 0, false),
        0x0E => (VK_FORMAT_R8G8_SNORM, 0, false),
        0x0F | 0x57 => (VK_FORMAT_R8G8_UINT, 1, false),
        0x10 | 0x58 => (VK_FORMAT_R8G8_SINT, 2, false),
        0x11 => (VK_FORMAT_R16G16_SFLOAT, 0, false),
        0x12 => (VK_FORMAT_R16G16_UNORM, 0, false),
        0x13 => (VK_FORMAT_R16G16_SNORM, 0, false),
        0x14 | 0x59 => (VK_FORMAT_R16G16_UINT, 1, false),
        0x15 | 0x5A => (VK_FORMAT_R16G16_SINT, 2, false),
        0x16 => (VK_FORMAT_R32G32_SFLOAT, 0, false),
        0x17 | 0x5B => (VK_FORMAT_R32G32_UINT, 1, false),
        0x18 | 0x5C => (VK_FORMAT_R32G32_SINT, 2, false),
        0x22 => (VK_FORMAT_R32G32B32_SFLOAT, 0, false),
        0x23 | 0x61 => (VK_FORMAT_R32G32B32_UINT, 1, false),
        0x24 | 0x62 => (VK_FORMAT_R32G32B32_SINT, 2, false),
        0x25 | 0x6D => (VK_FORMAT_R8G8B8A8_UNORM, 0, false),
        0x26 | 0x6E => (VK_FORMAT_R8G8B8A8_SNORM, 0, false),
        0x27 | 0x6F | 0x63 => (VK_FORMAT_R8G8B8A8_UINT, 1, false),
        0x28 | 0x70 | 0x64 => (VK_FORMAT_R8G8B8A8_SINT, 2, false),
        0x29 | 0x71 => (VK_FORMAT_R16G16B16A16_SFLOAT, 0, false),
        0x2A | 0x72 => (VK_FORMAT_R16G16B16A16_UNORM, 0, false),
        0x2B | 0x73 => (VK_FORMAT_R16G16B16A16_SNORM, 0, false),
        0x2C | 0x74 | 0x65 => (VK_FORMAT_R16G16B16A16_UINT, 1, false),
        0x2D | 0x75 | 0x66 => (VK_FORMAT_R16G16B16A16_SINT, 2, false),
        0x2E | 0x76 => (VK_FORMAT_R32G32B32A32_SFLOAT, 0, false),
        0x2F | 0x77 | 0x67 => (VK_FORMAT_R32G32B32A32_UINT, 1, false),
        0x30 | 0x78 | 0x68 => (VK_FORMAT_R32G32B32A32_SINT, 2, false),
        0x31 => (VK_FORMAT_S8_UINT, 4, false),
        0x32 => (VK_FORMAT_D16_UNORM, 3, false),
        0x33 => (VK_FORMAT_X8_D24_UNORM_PACK32, 3, false),
        0x34 => (VK_FORMAT_D32_SFLOAT, 3, false),
        0x35 => (VK_FORMAT_D24_UNORM_S8_UINT, 5, false),
        0x36 => (VK_FORMAT_D32_SFLOAT_S8_UINT, 5, false),
        0x37 | 0x38 => (VK_FORMAT_R8G8B8A8_UNORM, 0, true),
        0x39 => (VK_FORMAT_A4B4G4R4_UNORM_PACK16, 0, false),
        0x3A | 0x3B => (VK_FORMAT_A1B5G5R5_UNORM_PACK16, 0, false),
        0x3C => (VK_FORMAT_B5G6R5_UNORM_PACK16, 0, false),
        0x95 => (VK_FORMAT_R5G6B5_UNORM_PACK16, 0, false),
        0x97 => (VK_FORMAT_A1R5G5B5_UNORM_PACK16, 0, false),
        0x3D => (VK_FORMAT_A2B10G10R10_UNORM_PACK32, 0, false),
        0x3E | 0x6B => (VK_FORMAT_A2B10G10R10_UINT_PACK32, 1, false),
        0x69 => (VK_FORMAT_A2B10G10R10_SNORM_PACK32, 0, false),
        0x6A | 0x6C => (VK_FORMAT_A2B10G10R10_SINT_PACK32, 2, false),
        0x3F => (VK_FORMAT_B10G11R11_UFLOAT_PACK32, 0, false),
        0x40 => (VK_FORMAT_E5B9G9R9_UFLOAT_PACK32, 0, false),
        0x41 => (VK_FORMAT_BC1_RGB_UNORM_BLOCK, 0, false),
        0x42 => (VK_FORMAT_BC1_RGBA_UNORM_BLOCK, 0, false),
        0x43 => (VK_FORMAT_BC2_UNORM_BLOCK, 0, false),
        0x44 => (VK_FORMAT_BC3_UNORM_BLOCK, 0, false),
        0x45 => (VK_FORMAT_BC1_RGB_UNORM_BLOCK, 0, true),
        0x46 => (VK_FORMAT_BC1_RGBA_UNORM_BLOCK, 0, true),
        0x47 => (VK_FORMAT_BC2_UNORM_BLOCK, 0, true),
        0x48 => (VK_FORMAT_BC3_UNORM_BLOCK, 0, true),
        0x49 => (VK_FORMAT_BC4_UNORM_BLOCK, 0, false),
        0x4A => (VK_FORMAT_BC4_SNORM_BLOCK, 0, false),
        0x4B => (VK_FORMAT_BC5_UNORM_BLOCK, 0, false),
        0x4C => (VK_FORMAT_BC5_SNORM_BLOCK, 0, false),
        0x4D => (VK_FORMAT_BC7_UNORM_BLOCK, 0, false),
        0x4E => (VK_FORMAT_BC7_UNORM_BLOCK, 0, true),
        0x4F => (VK_FORMAT_BC6H_SFLOAT_BLOCK, 0, false),
        0x50 => (VK_FORMAT_BC6H_UFLOAT_BLOCK, 0, false),
        0x99 | 0x9A => (VK_FORMAT_B8G8R8A8_UNORM, 0, false),
        0x9B | 0x9C => (VK_FORMAT_B8G8R8A8_UNORM, 0, true),
        _ => (VK_FORMAT_UNDEFINED, 0, false),
    }
}

/// `srgb_twin`: the sRGB format of an UNORM one; the ASTC range steps by one (UNORM then SRGB).
pub fn srgb_twin(f: VkFormat) -> VkFormat {
    match f {
        VK_FORMAT_R8G8B8A8_UNORM => VK_FORMAT_R8G8B8A8_SRGB,
        VK_FORMAT_B8G8R8A8_UNORM => VK_FORMAT_B8G8R8A8_SRGB,
        VK_FORMAT_BC1_RGB_UNORM_BLOCK => VK_FORMAT_BC1_RGB_SRGB_BLOCK,
        VK_FORMAT_BC1_RGBA_UNORM_BLOCK => VK_FORMAT_BC1_RGBA_SRGB_BLOCK,
        VK_FORMAT_BC2_UNORM_BLOCK => VK_FORMAT_BC2_SRGB_BLOCK,
        VK_FORMAT_BC3_UNORM_BLOCK => VK_FORMAT_BC3_SRGB_BLOCK,
        VK_FORMAT_BC7_UNORM_BLOCK => VK_FORMAT_BC7_SRGB_BLOCK,
        _ if (VK_FORMAT_ASTC_4x4_UNORM_BLOCK..=VK_FORMAT_ASTC_12x12_SRGB_BLOCK).contains(&f) => f + 1,
        _ => f,
    }
}

/// `raw_unorm_twin`: the raw UNORM format of an sRGB one.
pub fn raw_unorm_twin(f: VkFormat) -> VkFormat {
    match f {
        VK_FORMAT_R8G8B8A8_SRGB => VK_FORMAT_R8G8B8A8_UNORM,
        VK_FORMAT_B8G8R8A8_SRGB => VK_FORMAT_B8G8R8A8_UNORM,
        VK_FORMAT_A8B8G8R8_SRGB_PACK32 => VK_FORMAT_A8B8G8R8_UNORM_PACK32,
        _ => f,
    }
}

/// `aspect_of`: the aspect a format kind reads (3 depth, 4 stencil, 5 both, else colour).
pub fn aspect_of(kind: i32) -> u32 {
    match kind {
        3 => VK_IMAGE_ASPECT_DEPTH_BIT,
        4 => VK_IMAGE_ASPECT_STENCIL_BIT,
        5 => VK_IMAGE_ASPECT_DEPTH_BIT | VK_IMAGE_ASPECT_STENCIL_BIT,
        _ => VK_IMAGE_ASPECT_COLOR_BIT,
    }
}

/// `compressed`: a block-compressed format.
pub fn compressed(f: &Fmt) -> bool {
    f.compressed()
}

/// `fmt_of_slow` without its log line: answer NVN format `nf` against the device. `feats` asks the
/// device's optimal-tiling features of a Vulkan format; `bpb` gives (bw, bh, bpb). The error is the
/// Vulkan format the C's red line prints — the one after the two depth replacements.
pub fn resolve(nf: i32, feats: &mut dyn FnMut(VkFormat) -> u32, bpb: &dyn Fn(i32) -> (i32, i32, i32)) -> Result<Fmt, VkFormat> {
    let (vk0, kind, srgb) = nvn(nf);
    let (bw, bh, bpb) = bpb(nf);
    let mut vk = vk0;
    // the two depth formats are replaced BEFORE the test for UNDEFINED
    if vk == VK_FORMAT_D24_UNORM_S8_UINT && feats(vk) & VK_FORMAT_FEATURE_DEPTH_STENCIL_ATTACHMENT_BIT == 0 {
        vk = VK_FORMAT_D32_SFLOAT_S8_UINT;
    }
    if vk == VK_FORMAT_X8_D24_UNORM_PACK32 && feats(vk) & VK_FORMAT_FEATURE_DEPTH_STENCIL_ATTACHMENT_BIT == 0 {
        vk = VK_FORMAT_D32_SFLOAT;
    }
    if vk == VK_FORMAT_UNDEFINED || bpb == 0 || feats(vk) & (VK_FORMAT_FEATURE_TRANSFER_DST_BIT | VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT) == 0 {
        return Err(vk);
    }
    Ok(Fmt {
        vk,
        view: if srgb { srgb_twin(vk) } else { vk },
        kind,
        srgb: srgb as u8,
        bpb: bpb as u8,
        bw: bw as u8,
        bh: bh as u8,
    })
}

// ---- the device side ----

use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, AtomicU64};
#[cfg(all(target_os = "android", not(test)))]
use std::sync::atomic::Ordering;

/// The core VkFormat range (0..=ASTC_12x12_SRGB), answered from an atomic by format number.
const CORE_N: usize = 185;
const UNKNOWN: u32 = u32::MAX;
static FEATS: [AtomicU32; CORE_N] = [const { AtomicU32::new(UNKNOWN) }; CORE_N];
static FEATS_MU: Mutex<()> = Mutex::new(());
/// The rest: the C's 128-entry linear cache under a mutex.
static REST: Mutex<Vec<(VkFormat, u32)>> = Mutex::new(Vec::new());

#[cfg(all(target_os = "android", not(test)))]
fn query(f: VkFormat) -> u32 {
    let mut p = VkFormatProperties::default();
    // SAFETY: p is a valid out parameter; v() is the started device.
    unsafe { crate::gfx::vka::vkGetPhysicalDeviceFormatProperties(crate::gfx::vka::v().pd, f, &mut p) };
    p.optimalTilingFeatures
}

/// `feats`: the device's optimal-tiling features of a Vulkan format, cached (a driver call at most once
/// a format).
#[cfg(all(target_os = "android", not(test)))]
pub fn feats(f: VkFormat) -> u32 {
    if (f as usize) < CORE_N {
        let cur = FEATS[f as usize].load(Ordering::Acquire);
        if cur != UNKNOWN {
            return cur;
        }
        let _g = FEATS_MU.lock().unwrap_or_else(|e| e.into_inner());
        let cur = FEATS[f as usize].load(Ordering::Acquire);
        if cur != UNKNOWN {
            return cur;
        }
        let ff = query(f);
        FEATS[f as usize].store(ff, Ordering::Release);
        return ff;
    }
    let mut g = REST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(&(_, ff)) = g.iter().find(|&&(cf, _)| cf == f) {
        return ff;
    }
    let ff = query(f);
    if g.len() < 128 {
        g.push((f, ff));
    }
    ff
}

/// `vka_fmt_of`'s memo: 512 slots, each worked out once and published with release after the value.
static MEMO: [OnceLock<Option<Fmt>>; 512] = [const { OnceLock::new() }; 512];
/// The red line, once a format number modulo 256.
static LOGGED: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

fn bpb_of(nf: i32) -> (i32, i32, i32) {
    let (mut bw, mut bh) = (0i32, 0i32);
    // SAFETY: nvn_fmt_bpb writes bw and bh through the pointers.
    let bpb = unsafe { nvn_fmt_bpb(nf, &mut bw, &mut bh) };
    (bw, bh, bpb)
}

#[cfg(not(all(target_os = "android", not(test))))]
fn slow(nf: i32) -> Option<Fmt> {
    match resolve(nf, &mut |v| super::sys::feats(v), &bpb_of) {
        Ok(f) => Some(f),
        Err(_) => None,
    }
}

#[cfg(all(target_os = "android", not(test)))]
fn slow(nf: i32) -> Option<Fmt> {
    match resolve(nf, &mut feats, &bpb_of) {
        Ok(f) => Some(f),
        Err(vk) => {
            let b = (nf as u32) & 255;
            let bit = 1u64 << (b & 63);
            if LOGGED[(b >> 6) as usize].fetch_or(bit, Ordering::Relaxed) & bit == 0 {
                crate::vred!("NVN format {:#x} has no Vulkan format on this device (VkFormat {})", nf, vk);
            }
            None
        }
    }
}

/// `vka_fmt_of` in a unit test: the device's features come from the stand-in, and nothing is memoised.
#[cfg(not(all(target_os = "android", not(test))))]
pub fn of(nf: i32) -> Option<Fmt> {
    slow(nf)
}

/// `vka_fmt_of`: by NVN format, answered once for the 512 in range, worked out each time outside it.
#[cfg(all(target_os = "android", not(test)))]
pub fn of(nf: i32) -> Option<Fmt> {
    if nf >= 0 && (nf as usize) < 512 {
        MEMO[nf as usize].get_or_init(|| slow(nf)).clone()
    } else {
        slow(nf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_feats(_vk: VkFormat) -> u32 {
        VK_FORMAT_FEATURE_DEPTH_STENCIL_ATTACHMENT_BIT | VK_FORMAT_FEATURE_TRANSFER_DST_BIT | VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT
    }

    #[test]
    fn nvn_table() {
        assert_eq!(nvn(0x25), (VK_FORMAT_R8G8B8A8_UNORM, 0, false));
        assert_eq!(nvn(0x6D), (VK_FORMAT_R8G8B8A8_UNORM, 0, false));
        assert_eq!(nvn(0x37), (VK_FORMAT_R8G8B8A8_UNORM, 0, true));
        assert_eq!(nvn(0x35), (VK_FORMAT_D24_UNORM_S8_UINT, 5, false));
        assert_eq!(nvn(0x31), (VK_FORMAT_S8_UINT, 4, false));
        // the ASTC ranges are arithmetic
        assert_eq!(nvn(0x79), (VK_FORMAT_ASTC_4x4_UNORM_BLOCK, 0, false));
        assert_eq!(nvn(0x86), (VK_FORMAT_ASTC_4x4_UNORM_BLOCK + 2 * 13, 0, false));
        assert_eq!(nvn(0x87), (VK_FORMAT_ASTC_4x4_UNORM_BLOCK, 0, true));
        assert_eq!(nvn(0x00), (VK_FORMAT_UNDEFINED, 0, false));
        assert_eq!(nvn(0xFF), (VK_FORMAT_UNDEFINED, 0, false));
    }

    #[test]
    fn twins_and_aspect() {
        assert_eq!(srgb_twin(VK_FORMAT_R8G8B8A8_UNORM), VK_FORMAT_R8G8B8A8_SRGB);
        assert_eq!(srgb_twin(VK_FORMAT_ASTC_4x4_UNORM_BLOCK), VK_FORMAT_ASTC_4x4_UNORM_BLOCK + 1);
        assert_eq!(srgb_twin(VK_FORMAT_R8_UNORM), VK_FORMAT_R8_UNORM);
        assert_eq!(raw_unorm_twin(VK_FORMAT_R8G8B8A8_SRGB), VK_FORMAT_R8G8B8A8_UNORM);
        assert_eq!(raw_unorm_twin(VK_FORMAT_R8_UNORM), VK_FORMAT_R8_UNORM);
        assert_eq!(aspect_of(3), VK_IMAGE_ASPECT_DEPTH_BIT);
        assert_eq!(aspect_of(4), VK_IMAGE_ASPECT_STENCIL_BIT);
        assert_eq!(aspect_of(5), VK_IMAGE_ASPECT_DEPTH_BIT | VK_IMAGE_ASPECT_STENCIL_BIT);
        assert_eq!(aspect_of(0), VK_IMAGE_ASPECT_COLOR_BIT);
    }

    #[test]
    fn resolve_replaces_depth_before_undefined() {
        // D24_S8 without the depth-stencil feature is replaced by D32_SFLOAT_S8, which is accepted
        let mut no_ds = |vk: VkFormat| if vk == VK_FORMAT_D24_UNORM_S8_UINT { 0 } else { all_feats(vk) };
        let r = resolve(0x35, &mut no_ds, &bpb_of);
        assert_eq!(r.unwrap().vk, VK_FORMAT_D32_SFLOAT_S8_UINT);
        // X8_D24 without it is replaced by D32_SFLOAT
        let mut no_ds2 = |vk: VkFormat| if vk == VK_FORMAT_X8_D24_UNORM_PACK32 { 0 } else { all_feats(vk) };
        assert_eq!(resolve(0x33, &mut no_ds2, &bpb_of).unwrap().vk, VK_FORMAT_D32_SFLOAT);
        // an undefined format is the error, and the error is the replaced one
        assert_eq!(resolve(0x00, &mut |_| all_feats(0), &bpb_of).err(), Some(VK_FORMAT_UNDEFINED));
    }

    #[test]
    fn resolve_needs_transfer_or_sampled() {
        // neither transfer-destination nor sampled: refused
        let mut none = |_vk: VkFormat| 0;
        assert!(resolve(0x25, &mut none, &bpb_of).is_err());
        // only sampled is enough
        let mut sampled = |_vk: VkFormat| VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT;
        assert!(resolve(0x25, &mut sampled, &bpb_of).is_ok());
        // only transfer-destination is enough
        let mut td = |_vk: VkFormat| VK_FORMAT_FEATURE_TRANSFER_DST_BIT;
        assert!(resolve(0x25, &mut td, &bpb_of).is_ok());
        // bpb 0 is refused
        assert!(resolve(0x25, &mut |_| all_feats(0), &|_nf| (1, 1, 0)).is_err());
    }

    #[test]
    fn compressed_flag() {
        let mut f = Fmt::default();
        assert!(!compressed(&f));
        f.bw = 4;
        assert!(compressed(&f));
        f.bw = 1;
        f.bh = 2;
        assert!(compressed(&f));
    }
}
