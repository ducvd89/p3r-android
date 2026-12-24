//! The bindless descriptor set (`vka_tex.c` 3886-3935): one update-after-bind set, binding 0 the texture
//! pool (sampled images), 1 the sampler pool and 2 storage images, made once from any thread before the
//! first pipeline layout.
//!
//! Every pipeline layout holds this set beside set 0, whose combined image samplers and storage images
//! count against the same limits, so `RESERVE` of each is left to set 0.

use super::pool_reads;
use super::sys;
use crate::gfx::pso::layout::STAGE_BINDINGS;
use crate::gfx::vk::*;
use std::sync::Once;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// `VKA_POOL_FB_SET`: the bitmap's set, of every pipeline layout.
pub const FB_SET: u32 = 2;
/// `VKA_POOL_FB_BINDING`.
pub const FB_BINDING: u32 = 0;
/// `VKA_PFB_VTX_STORES` / `VKA_PFB_EARLY`.
pub const PFB_VTX_STORES: u32 = 1;
pub const PFB_EARLY: u32 = 2;
/// `RESERVE = 5 * DMSH_VK_STAGE_BINDINGS`: five graphics stages, a stage's set-0 range being
/// `DMSH_VK_STAGE_BINDINGS` bindings.
const RESERVE: u32 = 5 * STAGE_BINDINGS;

/// `g_ntex_slots`, `g_nsamp_slots`, `g_nimg_slots`.
static TEX_SLOTS: AtomicU32 = AtomicU32::new(0);
static SAMP_SLOTS: AtomicU32 = AtomicU32::new(0);
static IMG_SLOTS: AtomicU32 = AtomicU32::new(0);
static DSL: AtomicU64 = AtomicU64::new(0);
static DPOOL: AtomicU64 = AtomicU64::new(0);
static SET: AtomicU64 = AtomicU64::new(0);

static ONCE: Once = Once::new();

/// `HEAD(lim)`: what of a limit is left to this set beside set 0's.
fn head(lim: u32) -> u32 {
    if lim > 2 * RESERVE {
        lim - RESERVE
    } else {
        lim / 2
    }
}

/// `bindless_init_once`'s slot counts: the device's update-after-bind limits, each halved against set 0's
/// reserve, and capped by the tables' own ranges.
pub fn sizes(p: &VkPhysicalDeviceVulkan12Properties) -> (u32, u32, u32) {
    let tex = (1u32 << 20).min(head(p.maxDescriptorSetUpdateAfterBindSampledImages.min(p.maxPerStageDescriptorUpdateAfterBindSampledImages)));
    // sized for every pool's span, not just one: a game whose command buffers bind more than one sampler
    // pool gets each later pool its own base above the first
    let samp = (4096 * 8).min(head(p.maxDescriptorSetUpdateAfterBindSamplers.min(p.maxPerStageDescriptorUpdateAfterBindSamplers)));
    let img = (1u32 << 16).min(head(p.maxDescriptorSetUpdateAfterBindStorageImages.min(p.maxPerStageDescriptorUpdateAfterBindStorageImages)));
    (tex, samp, img)
}

/// `bindless_init`: once, from any thread.
pub fn init() {
    ONCE.call_once(bindless_init_once);
}

fn bindless_init_once() {
    if !sys::uab() {
        sys::red("no update-after-bind descriptor indexing: the texture and sampler pools have no tables");
        return;
    }
    let p = sys::props12();
    let (tex, samp, img) = sizes(&p);
    TEX_SLOTS.store(tex, Ordering::Relaxed);
    SAMP_SLOTS.store(samp, Ordering::Relaxed);
    IMG_SLOTS.store(img, Ordering::Relaxed);
    // The bitmap's set has a set of its own, made with it: asked before the layout is made.
    let pfb = pool_reads::avail();
    let nb = if img != 0 { 3 } else { 2 };
    let mut b = [VkDescriptorSetLayoutBinding::default(); 3];
    b[0] = VkDescriptorSetLayoutBinding { binding: 0, descriptorType: VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE, descriptorCount: tex, stageFlags: VK_SHADER_STAGE_ALL, pImmutableSamplers: std::ptr::null() };
    b[1] = VkDescriptorSetLayoutBinding { binding: 1, descriptorType: VK_DESCRIPTOR_TYPE_SAMPLER, descriptorCount: samp, stageFlags: VK_SHADER_STAGE_ALL, pImmutableSamplers: std::ptr::null() };
    b[2] = VkDescriptorSetLayoutBinding { binding: 2, descriptorType: VK_DESCRIPTOR_TYPE_STORAGE_IMAGE, descriptorCount: img, stageFlags: VK_SHADER_STAGE_ALL, pImmutableSamplers: std::ptr::null() };
    let bf = VK_DESCRIPTOR_BINDING_UPDATE_AFTER_BIND_BIT | VK_DESCRIPTOR_BINDING_PARTIALLY_BOUND_BIT | VK_DESCRIPTOR_BINDING_UPDATE_UNUSED_WHILE_PENDING_BIT;
    let bfs = [bf, bf, bf];
    let mut ps = [VkDescriptorPoolSize::default(); 3];
    ps[0] = VkDescriptorPoolSize { r#type: VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE, descriptorCount: tex };
    ps[1] = VkDescriptorPoolSize { r#type: VK_DESCRIPTOR_TYPE_SAMPLER, descriptorCount: samp };
    ps[2] = VkDescriptorPoolSize { r#type: VK_DESCRIPTOR_TYPE_STORAGE_IMAGE, descriptorCount: img };
    let bfi = VkDescriptorSetLayoutBindingFlagsCreateInfo { bindingCount: nb, pBindingFlags: bfs.as_ptr(), ..Default::default() };
    let li = VkDescriptorSetLayoutCreateInfo {
        pNext: std::ptr::from_ref(&bfi).cast(),
        flags: VK_DESCRIPTOR_SET_LAYOUT_CREATE_UPDATE_AFTER_BIND_POOL_BIT,
        bindingCount: nb,
        pBindings: b.as_ptr(),
        ..Default::default()
    };
    // each handle is kept as soon as it is made: the layout stays when the pool or the set fails
    let (r, dsl) = sys::desc_layout(&li);
    DSL.store(dsl.0, Ordering::Release);
    if r != VK_SUCCESS {
        sys::red(&format!("bindless set ({tex} textures, {samp} samplers, {img} images): {r}"));
        return;
    }
    let pi = VkDescriptorPoolCreateInfo {
        flags: VK_DESCRIPTOR_POOL_CREATE_UPDATE_AFTER_BIND_BIT,
        maxSets: 1,
        poolSizeCount: nb,
        pPoolSizes: ps.as_ptr(),
        ..Default::default()
    };
    let (r, dpool) = sys::desc_pool(&pi);
    DPOOL.store(dpool.0, Ordering::Release);
    if r != VK_SUCCESS {
        sys::red(&format!("bindless set ({tex} textures, {samp} samplers, {img} images): {r}"));
        return;
    }
    let ai = VkDescriptorSetAllocateInfo { descriptorPool: dpool, descriptorSetCount: 1, pSetLayouts: std::ptr::from_ref(&dsl), ..Default::default() };
    let (r, set) = sys::desc_alloc(&ai);
    if r != VK_SUCCESS {
        sys::red(&format!("bindless set ({tex} textures, {samp} samplers, {img} images): {r}"));
        return;
    }
    SET.store(set.0, Ordering::Release);
    sys::log(&format!(
        "bindless tables: {tex} textures, {samp} samplers, {img} images (update after bind){}",
        if pfb { "; the pool reads' bitmap in a set of its own" } else { "" }
    ));
}

/// `vka_tex_bindless_ready`: the tables made before the first pipeline layout, once, from any thread.
pub fn ready() {
    if sys::has_dev() {
        init();
    }
}

/// `vka_bindless_set`: VK_NULL_HANDLE when the tables were not made.
pub fn set() -> VkDescriptorSet {
    VkDescriptorSet(SET.load(Ordering::Acquire))
}

/// `vka_bindless_layout`.
pub fn layout() -> VkDescriptorSetLayout {
    VkDescriptorSetLayout(DSL.load(Ordering::Acquire))
}

/// The texture pool's slot count.
pub fn tex_slots() -> u32 {
    TEX_SLOTS.load(Ordering::Relaxed)
}

/// The sampler pool's slot count.
pub fn samp_slots() -> u32 {
    SAMP_SLOTS.load(Ordering::Relaxed)
}

/// The storage images' slot count.
pub fn img_slots() -> u32 {
    IMG_SLOTS.load(Ordering::Relaxed)
}

/// The slot counts a test sets, without making the set.
#[cfg(test)]
pub fn set_slots(tex: u32, samp: u32, img: u32) {
    TEX_SLOTS.store(tex, Ordering::Relaxed);
    SAMP_SLOTS.store(samp, Ordering::Relaxed);
    IMG_SLOTS.store(img, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p12(ds_img: u32, ps_img: u32, ds_samp: u32, ps_samp: u32, ds_stor: u32, ps_stor: u32) -> VkPhysicalDeviceVulkan12Properties {
        VkPhysicalDeviceVulkan12Properties {
            maxDescriptorSetUpdateAfterBindSampledImages: ds_img,
            maxPerStageDescriptorUpdateAfterBindSampledImages: ps_img,
            maxDescriptorSetUpdateAfterBindSamplers: ds_samp,
            maxPerStageDescriptorUpdateAfterBindSamplers: ps_samp,
            maxDescriptorSetUpdateAfterBindStorageImages: ds_stor,
            maxPerStageDescriptorUpdateAfterBindStorageImages: ps_stor,
            ..Default::default()
        }
    }

    #[test]
    fn the_reserve_and_the_head() {
        assert_eq!(RESERVE, 320);
        // a limit past twice the reserve keeps the reserve's worth for set 0
        assert_eq!(head(1000), 680);
        // one at or under it is halved
        assert_eq!(head(640), 320);
        assert_eq!(head(100), 50);
        assert_eq!(head(0), 0);
    }

    #[test]
    fn the_slot_counts_come_from_the_smaller_of_the_two_limits() {
        // a generous device: every table takes its own cap
        let (tex, samp, img) = sizes(&p12(1 << 21, 1 << 21, 1 << 21, 1 << 21, 1 << 21, 1 << 21));
        assert_eq!(tex, 1 << 20);
        assert_eq!(samp, 4096 * 8);
        assert_eq!(img, 1 << 16);
        // a stage's limit below a layout's decides
        let (tex, _, _) = sizes(&p12(1 << 21, 700, 1 << 21, 1 << 21, 1 << 21, 1 << 21));
        assert_eq!(tex, 700 - RESERVE);
        // the samplers are capped by the tables' own span, not by the device's
        let (_, samp, _) = sizes(&p12(1 << 21, 1 << 21, 400, 1 << 21, 1 << 21, 1 << 21));
        assert_eq!(samp, head(400));
    }

    #[test]
    fn no_images_leaves_two_bindings() {
        let (_, _, img) = sizes(&p12(1 << 21, 1 << 21, 1 << 21, 1 << 21, 0, 0));
        assert_eq!(img, 0);
        // nb is 3 only when there are storage images
        assert_eq!(if img != 0 { 3 } else { 2 }, 2);
    }
}
