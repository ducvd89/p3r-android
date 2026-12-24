//! What the device's choices key on, without Vulkan: Qualcomm's driver and its version (`vka_auto.h`),
//! the memory type a set of bits asks for, the guest buffer's usage flags and the address a placed map
//! is asked at.

use crate::gfx::vk::{VK_MEMORY_PROPERTY_HOST_CACHED_BIT, VkBufferUsageFlags, VkMemoryPropertyFlags, VkMemoryType};

/// `VKA_DRV_QCOM`: VK_DRIVER_ID_QUALCOMM_PROPRIETARY.
pub const DRV_QCOM: i32 = 8;
/// The minor of Qualcomm's driver from which descriptor writes and dynamic vertex input are correct.
pub const QCOM_NEW_MINOR: u32 = 800;
/// The alignment a placed map is asked at when the driver reports none.
pub const PLACED_ALIGN_MIN: usize = 4096;

/// Qualcomm's own driver before 512.800, from what the driver reports and never its name: driverID 8
/// and a driverVersion of 512.x with x below 800. Qualcomm packs the version as
/// `major << 22 | minor << 12 | patch`, so another major (a later branch) or another driver ID never
/// counts.
pub fn qcom_old(driver_id: i32, driver_version: u32) -> bool {
    driver_id == DRV_QCOM && driver_version >> 22 == 512 && (driver_version >> 12 & 0x3ff) < QCOM_NEW_MINOR
}

/// The same version as Qualcomm writes it (512.676.53), for the log.
pub fn qcom_version(driver_version: u32) -> String {
    format!("{}.{}.{}", driver_version >> 22, driver_version >> 12 & 0x3ff, driver_version & 0xfff)
}

/// The first memory type whose bit is set in `bits`, has every flag of `want` and none of `avoid`;
/// `u32::MAX` when there is none.
pub fn mem_type(bits: u32, types: &[VkMemoryType], want: VkMemoryPropertyFlags, avoid: VkMemoryPropertyFlags) -> u32 {
    for (i, t) in types.iter().enumerate() {
        if bits >> i & 1 != 0 && t.propertyFlags & want == want && t.propertyFlags & avoid == 0 {
            return i as u32;
        }
    }
    u32::MAX
}

/// The first type of `bits` that is host visible and coherent, preferring a cached one: the last cached
/// type wins, and without one the first host visible type. `u32::MAX` when there is none. Unlike
/// [`mem_type`] it does not stop at the first match, because a cached type later in the list is the one
/// the guest memory wants.
pub fn mem_type_cached(bits: u32, types: &[VkMemoryType], hv: VkMemoryPropertyFlags) -> u32 {
    let mut found = u32::MAX;
    for (i, t) in types.iter().enumerate() {
        if bits >> i & 1 != 0 && t.propertyFlags & hv == hv && (found == u32::MAX || t.propertyFlags & VK_MEMORY_PROPERTY_HOST_CACHED_BIT != 0) {
            found = i as u32;
        }
    }
    found
}

/// What a guest buffer is bound as: copied to and from, bound as every kind of buffer, and given a
/// device address when the device has one.
pub fn guest_usage(bda: bool) -> VkBufferUsageFlags {
    use crate::gfx::vk::*;
    VK_BUFFER_USAGE_TRANSFER_SRC_BIT
        | VK_BUFFER_USAGE_TRANSFER_DST_BIT
        | VK_BUFFER_USAGE_UNIFORM_BUFFER_BIT
        | VK_BUFFER_USAGE_STORAGE_BUFFER_BIT
        | VK_BUFFER_USAGE_INDEX_BUFFER_BIT
        | VK_BUFFER_USAGE_VERTEX_BUFFER_BIT
        | VK_BUFFER_USAGE_INDIRECT_BUFFER_BIT
        | VK_BUFFER_USAGE_UNIFORM_TEXEL_BUFFER_BIT
        | VK_BUFFER_USAGE_STORAGE_TEXEL_BUFFER_BIT
        | if bda { VK_BUFFER_USAGE_SHADER_DEVICE_ADDRESS_BIT } else { 0 }
}

/// The first address at or after `base` that `align` divides, `align` at least a page.
pub fn place_at(base: usize, align: usize) -> usize {
    let align = align.max(PLACED_ALIGN_MIN);
    base + (align - base % align) % align
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::vk::{VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, VK_MEMORY_PROPERTY_HOST_CACHED_BIT, VK_MEMORY_PROPERTY_HOST_COHERENT_BIT, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT};

    fn ty(flags: VkMemoryPropertyFlags) -> VkMemoryType {
        VkMemoryType { propertyFlags: flags, heapIndex: 0 }
    }

    const HV: VkMemoryPropertyFlags = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;

    #[test]
    fn qualcomm_before_512_800() {
        // 0x802a4000 = 512.676.0 (the AYN Thor's Adreno 740), 0x802fa029 = 512.762.41 (Snapdragon 8 Gen 3)
        assert!(qcom_old(DRV_QCOM, 0x802a4000));
        assert!(qcom_old(DRV_QCOM, 0x802fa029));
        // the borders of the minor
        assert!(qcom_old(DRV_QCOM, 512 << 22 | 799 << 12));
        assert!(!qcom_old(DRV_QCOM, 512 << 22 | 800 << 12));
        assert!(!qcom_old(DRV_QCOM, 512 << 22 | 801 << 12));
        // another major never counts, and neither does another driver ID
        assert!(!qcom_old(DRV_QCOM, 511 << 22 | 799 << 12));
        assert!(!qcom_old(DRV_QCOM, 513 << 22 | 0));
        assert!(!qcom_old(18, 512 << 22 | 0)); // Turnip
        assert!(!qcom_old(0, 512 << 22 | 0));
    }

    #[test]
    fn the_version_in_words() {
        assert_eq!(qcom_version(0x802a4000), "512.676.0");
        assert_eq!(qcom_version(0x802fa029), "512.762.41");
        assert_eq!(qcom_version(512 << 22 | 800 << 12 | 4095), "512.800.4095");
    }

    #[test]
    fn the_first_type_that_fits() {
        let t = [ty(HV), ty(HV | VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT), ty(0)];
        assert_eq!(mem_type(!0, &t, HV, 0), 0);
        assert_eq!(mem_type(0b10, &t, HV, 0), 1);
        assert_eq!(mem_type(0b110, &t, HV | VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, 0), 1);
        // a type with a flag to avoid is passed over, and one whose bit is clear is not a candidate
        assert_eq!(mem_type(!0, &t, HV, VK_MEMORY_PROPERTY_HOST_CACHED_BIT), 0);
        assert_eq!(mem_type(0b001, &t, HV | VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, 0), u32::MAX);
        assert_eq!(mem_type(!0, &[], HV, 0), u32::MAX);
        // want 0 takes the first type whose bit is set
        assert_eq!(mem_type(0b100, &t, 0, 0), 2);
    }

    #[test]
    fn the_cached_type_wins_over_the_first() {
        let t = [ty(HV), ty(HV | VK_MEMORY_PROPERTY_HOST_CACHED_BIT), ty(HV)];
        assert_eq!(mem_type_cached(!0, &t, HV), 1);
        let t = [ty(HV), ty(HV), ty(HV | VK_MEMORY_PROPERTY_HOST_CACHED_BIT)];
        assert_eq!(mem_type_cached(!0, &t, HV), 2);
        let t = [ty(HV), ty(HV)];
        // no cached type: the first host visible one stays
        assert_eq!(mem_type_cached(!0, &t, HV), 0);
        assert_eq!(mem_type_cached(0b01, &t, HV), 0);
        assert_eq!(mem_type_cached(0b100, &t, HV), u32::MAX);
    }

    #[test]
    fn the_guest_buffer_usage() {
        let u = guest_usage(false);
        assert_eq!(u & crate::gfx::vk::VK_BUFFER_USAGE_SHADER_DEVICE_ADDRESS_BIT, 0);
        assert_ne!(u & crate::gfx::vk::VK_BUFFER_USAGE_TRANSFER_SRC_BIT, 0);
        assert_ne!(u & crate::gfx::vk::VK_BUFFER_USAGE_STORAGE_TEXEL_BUFFER_BIT, 0);
        assert_ne!(guest_usage(true) & crate::gfx::vk::VK_BUFFER_USAGE_SHADER_DEVICE_ADDRESS_BIT, 0);
    }

    #[test]
    fn the_placed_address_is_aligned() {
        assert_eq!(place_at(0x1000, 4096), 0x1000);
        assert_eq!(place_at(0x1234, 4096), 0x2000);
        // an alignment below a page is a page
        assert_eq!(place_at(0x1234, 1), 0x2000);
        assert_eq!(place_at(0, 65536), 0);
        assert_eq!(place_at(1, 65536), 65536);
    }
}