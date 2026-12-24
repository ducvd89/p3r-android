//! The barriers `vka_tex.c` records (`vka_barrier_at`, `vka_barrier_stages_at`, `vka_img_barrier`) and
//! the rule that decides whether a stage-scoped barrier also settles the pending dispatches. The rule is
//! pure and tested on the Mac; the three recordings need the device.
//!
//! A full barrier orders the dispatches before it, so it clears the pending dispatch command buffer; a
//! stage-scoped one does so only when compute-shader writes are made visible to all commands, reads AND
//! writes. `vka_xp_ts` (its mask is the constant 0) and `vka_bar_scoped` (always 1) are not ported.

use crate::gfx::vk::*;

#[cfg(all(target_os = "android", not(test)))]
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(all(target_os = "android", not(test)))]
use crate::gfx::draw::{DISP_CLEARED, DISP_PEND};

/// Whether a stage-scoped barrier settles the pending dispatches: compute-shader writes made visible to
/// all commands, reads AND writes.
pub fn settles(src: u32, src_acc: u32, dst: u32, dst_acc: u32) -> bool {
    src & VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT != 0
        && src_acc & VK_ACCESS_SHADER_WRITE_BIT != 0
        && dst == VK_PIPELINE_STAGE_ALL_COMMANDS_BIT
        && dst_acc & VK_ACCESS_MEMORY_READ_BIT != 0
        && dst_acc & VK_ACCESS_MEMORY_WRITE_BIT != 0
}

/// Full barriers recorded; the replay's statistics and the control lines read it by its C name.
#[cfg(all(target_os = "android", not(test)))]
#[unsafe(no_mangle)]
pub static vka_n_bar: AtomicU64 = AtomicU64::new(0);
/// Stage-scoped barriers recorded.
#[cfg(all(target_os = "android", not(test)))]
#[unsafe(no_mangle)]
pub static vka_n_sbar: AtomicU64 = AtomicU64::new(0);

/// Clear the pending dispatch command buffer when it is this one, and count it.
#[cfg(all(target_os = "android", not(test)))]
fn clear_disp(cb: VkCommandBuffer) {
    if cb.is_null() {
        return;
    }
    if DISP_PEND.compare_exchange(cb.0, 0, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
        DISP_CLEARED.fetch_add(1, Ordering::Relaxed);
    }
}

/// `vka_barrier_at` without the file and line: a full barrier over everything.
#[cfg(all(target_os = "android", not(test)))]
pub fn full(cb: VkCommandBuffer) {
    vka_n_bar.fetch_add(1, Ordering::Relaxed);
    clear_disp(cb);
    let mb = VkMemoryBarrier {
        sType: VK_STRUCTURE_TYPE_MEMORY_BARRIER,
        pNext: std::ptr::null(),
        srcAccessMask: VK_ACCESS_MEMORY_WRITE_BIT,
        dstAccessMask: VK_ACCESS_MEMORY_READ_BIT | VK_ACCESS_MEMORY_WRITE_BIT,
    };
    // SAFETY: cb is a command buffer being recorded; mb lives to the call.
    unsafe {
        crate::gfx::vka::vkCmdPipelineBarrier(
            cb,
            VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
            VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
            0,
            1,
            &mb,
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
        );
    }
}

/// `vka_barrier_stages_at`: a barrier scoped to src → dst with the given accesses.
#[cfg(all(target_os = "android", not(test)))]
pub fn stages(cb: VkCommandBuffer, src: u32, src_acc: u32, dst: u32, dst_acc: u32) {
    vka_n_sbar.fetch_add(1, Ordering::Relaxed);
    if settles(src, src_acc, dst, dst_acc) {
        clear_disp(cb);
    }
    let mb = VkMemoryBarrier { sType: VK_STRUCTURE_TYPE_MEMORY_BARRIER, pNext: std::ptr::null(), srcAccessMask: src_acc, dstAccessMask: dst_acc };
    // SAFETY: cb is a command buffer being recorded; mb lives to the call.
    unsafe {
        crate::gfx::vka::vkCmdPipelineBarrier(cb, src, dst, 0, 1, &mb, 0, std::ptr::null(), 0, std::ptr::null());
    }
}

/// `vka_img_barrier`: an image layout barrier over the whole mip and layer range.
#[cfg(all(target_os = "android", not(test)))]
pub fn image(cb: VkCommandBuffer, img: VkImage, aspect: u32, from: VkImageLayout, to: VkImageLayout) {
    let b = VkImageMemoryBarrier {
        sType: VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER,
        pNext: std::ptr::null(),
        srcAccessMask: VK_ACCESS_MEMORY_WRITE_BIT,
        dstAccessMask: VK_ACCESS_MEMORY_READ_BIT | VK_ACCESS_MEMORY_WRITE_BIT,
        oldLayout: from,
        newLayout: to,
        srcQueueFamilyIndex: VK_QUEUE_FAMILY_IGNORED,
        dstQueueFamilyIndex: VK_QUEUE_FAMILY_IGNORED,
        image: img,
        subresourceRange: VkImageSubresourceRange {
            aspectMask: aspect,
            baseMipLevel: 0,
            levelCount: VK_REMAINING_MIP_LEVELS,
            baseArrayLayer: 0,
            layerCount: VK_REMAINING_ARRAY_LAYERS,
        },
    };
    // SAFETY: cb is a command buffer being recorded; b lives to the call.
    unsafe {
        crate::gfx::vka::vkCmdPipelineBarrier(
            cb,
            VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
            VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
            0,
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            1,
            &b,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMPUTE: u32 = VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT;
    const ALL: u32 = VK_PIPELINE_STAGE_ALL_COMMANDS_BIT;
    const SW: u32 = VK_ACCESS_SHADER_WRITE_BIT;
    const RD: u32 = VK_ACCESS_MEMORY_READ_BIT;
    const WR: u32 = VK_ACCESS_MEMORY_WRITE_BIT;

    #[test]
    fn settles_each_condition_once_wrong() {
        // all five hold
        assert!(settles(COMPUTE, SW, ALL, RD | WR));
        // src without the compute bit
        assert!(!settles(0, SW, ALL, RD | WR));
        // src_acc without a shader write
        assert!(!settles(COMPUTE, 0, ALL, RD | WR));
        // dst not all commands
        assert!(!settles(COMPUTE, SW, COMPUTE, RD | WR));
        // dst_acc without reads
        assert!(!settles(COMPUTE, SW, ALL, WR));
        // dst_acc without writes
        assert!(!settles(COMPUTE, SW, ALL, RD));
    }
}
