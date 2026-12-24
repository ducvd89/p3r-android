//! The scratch images a converting texture copy goes through (`vka_exec.c`'s `sconv_image`,
//! `sconv_image_not`).
//!
//! One per format and size class, transfer use only, kept for the process: a 1080p one is 8 MiB. At most
//! [`SCONV_N`] of them, then the conversion is refused and the plain blit runs. Every transfer op is
//! ordered after the previous one by the replay's barriers, so one image serves every copy.
//!
//! `not` excludes an image the caller already uses in this copy: a source and a destination scratch of
//! one format must be two images, because a blit cannot read and write one.

use crate::gfx::vk::*;

/// How many scratch images are kept.
pub const SCONV_N: usize = 8;

/// One kept scratch image.
#[derive(Clone, Copy, Default)]
pub struct Scratch {
    pub img: VkImage,
    pub dm: VkDeviceMemory,
    pub f: VkFormat,
    pub w: u32,
    pub h: u32,
}

/// The kept scratch images.
#[derive(Default)]
pub struct Cache {
    e: [Scratch; SCONV_N],
    n: usize,
}

impl Cache {
    pub fn new() -> Cache {
        Cache { e: [Scratch::default(); SCONV_N], n: 0 }
    }

    /// The first image of format `f` at least `w` by `h` that is not `not`.
    pub fn find(&self, f: VkFormat, w: u32, h: u32, not: VkImage) -> Option<VkImage> {
        self.e[..self.n].iter().find(|e| e.f == f && e.w >= w && e.h >= h && e.img != not).map(|e| e.img)
    }

    /// Full: no more are made.
    pub fn full(&self) -> bool {
        self.n == SCONV_N
    }

    pub fn push(&mut self, img: VkImage, dm: VkDeviceMemory, f: VkFormat, w: u32, h: u32) {
        self.e[self.n] = Scratch { img, dm, f, w, h };
        self.n += 1;
    }

    pub fn len(&self) -> usize {
        self.n
    }
}

/// What making a scratch image asks of the host.
pub trait Sconv {
    /// `V.dev`.
    fn dev(&self) -> VkDevice;
    /// `vkCreateImage`.
    fn create_image(&mut self, ci: &VkImageCreateInfo, out: &mut VkImage) -> VkResult;
    /// `vkGetImageMemoryRequirements`.
    fn image_memory_requirements(&mut self, img: VkImage, out: &mut VkMemoryRequirements);
    /// `vka_mem_type`: `u32::MAX` is none.
    fn mem_type(&mut self, bits: u32, want: VkMemoryPropertyFlags, avoid: VkMemoryPropertyFlags) -> u32;
    /// `vkAllocateMemory`.
    fn allocate_memory(&mut self, ai: &VkMemoryAllocateInfo, out: &mut VkDeviceMemory) -> VkResult;
    /// `vkBindImageMemory`.
    fn bind_image_memory(&mut self, img: VkImage, dm: VkDeviceMemory, off: VkDeviceSize) -> VkResult;
    /// `vkDestroyImage`.
    fn destroy_image(&mut self, img: VkImage);
    /// `vkFreeMemory`.
    fn free_memory(&mut self, dm: VkDeviceMemory);
    /// `vka_img_barrier`.
    fn img_barrier(&mut self, cb: VkCommandBuffer, img: VkImage, aspect: VkImageAspectFlags, from: VkImageLayout, to: VkImageLayout);
}

/// `sconv_image_not`: a scratch image of Vulkan format `f` at least `w` by `h`, not the one named by
/// `not`. Null: none could be had, and the copy goes on without the conversion.
pub fn image_not(s: &mut dyn Sconv, cb: VkCommandBuffer, c: &mut Cache, f: VkFormat, w: u32, h: u32, not: VkImage) -> VkImage {
    if let Some(img) = c.find(f, w, h, not) {
        return img;
    }
    if c.full() {
        crate::vred_once!(
            "converting texture copy: no scratch image left for Vulkan format {} ({}x{}): copied without the conversion",
            f,
            w,
            h
        );
        return VkImage::NULL;
    }
    let ci = VkImageCreateInfo {
        imageType: VK_IMAGE_TYPE_2D,
        format: f,
        extent: VkExtent3D { width: w, height: h, depth: 1 },
        mipLevels: 1,
        arrayLayers: 1,
        samples: VK_SAMPLE_COUNT_1_BIT,
        tiling: VK_IMAGE_TILING_OPTIMAL,
        usage: VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT,
        initialLayout: VK_IMAGE_LAYOUT_UNDEFINED,
        ..Default::default()
    };
    let mut img = VkImage::NULL;
    let mut dm = VkDeviceMemory::NULL;
    let mut r = s.create_image(&ci, &mut img);
    let mut mr = VkMemoryRequirements::default();
    if r == VK_SUCCESS {
        s.image_memory_requirements(img, &mut mr);
    }
    let ai = VkMemoryAllocateInfo { allocationSize: mr.size, memoryTypeIndex: s.mem_type(mr.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, 0), ..Default::default() };
    if r == VK_SUCCESS && ai.memoryTypeIndex == u32::MAX {
        r = VK_ERROR_OUT_OF_DEVICE_MEMORY;
    }
    if r == VK_SUCCESS {
        r = s.allocate_memory(&ai, &mut dm);
    }
    if r == VK_SUCCESS {
        r = s.bind_image_memory(img, dm, 0);
    }
    if r != VK_SUCCESS {
        crate::vred_once!(
            "converting texture copy: scratch image of Vulkan format {} {}x{} not made ({}): copied without the conversion",
            f,
            w,
            h,
            r
        );
        if !img.is_null() {
            s.destroy_image(img);
        }
        if !dm.is_null() {
            s.free_memory(dm);
        }
        return VkImage::NULL;
    }
    s.img_barrier(cb, img, VK_IMAGE_ASPECT_COLOR_BIT, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_GENERAL);
    c.push(img, dm, f, w, h);
    crate::vlog!(
        "converting texture copy: scratch image of Vulkan format {} {}x{} ({:.1} MiB)",
        f,
        w,
        h,
        mr.size as f64 / 1048576.0
    );
    img
}

/// `sconv_image`: a scratch image of Vulkan format `f` at least `w` by `h`.
pub fn image(s: &mut dyn Sconv, cb: VkCommandBuffer, c: &mut Cache, f: VkFormat, w: u32, h: u32) -> VkImage {
    image_not(s, cb, c, f, w, h, VkImage::NULL)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CB: VkCommandBuffer = VkCommandBuffer(1);

    /// A pretend host: the images it makes are numbers, and the calls are written down.
    struct Rec {
        calls: Vec<String>,
        next: u64,
        create: VkResult,
        alloc: VkResult,
        bind: VkResult,
        mem_type: u32,
        size: u64,
    }

    impl Rec {
        fn new() -> Rec {
            Rec { calls: Vec::new(), next: 50, create: VK_SUCCESS, alloc: VK_SUCCESS, bind: VK_SUCCESS, mem_type: 1, size: 8 * 1048576 }
        }
    }

    impl Sconv for Rec {
        fn dev(&self) -> VkDevice {
            VkDevice(1)
        }
        fn create_image(&mut self, ci: &VkImageCreateInfo, out: &mut VkImage) -> VkResult {
            self.calls.push(format!("create_image {} {}x{}", ci.format, ci.extent.width, ci.extent.height));
            if self.create != VK_SUCCESS {
                return self.create;
            }
            self.next += 1;
            *out = VkImage(self.next);
            VK_SUCCESS
        }
        fn image_memory_requirements(&mut self, _img: VkImage, out: &mut VkMemoryRequirements) {
            out.size = self.size;
            out.alignment = 16;
            out.memoryTypeBits = 7;
        }
        fn mem_type(&mut self, _bits: u32, _want: VkMemoryPropertyFlags, _avoid: VkMemoryPropertyFlags) -> u32 {
            self.mem_type
        }
        fn allocate_memory(&mut self, ai: &VkMemoryAllocateInfo, out: &mut VkDeviceMemory) -> VkResult {
            self.calls.push(format!("allocate {}", ai.allocationSize));
            if self.alloc != VK_SUCCESS {
                return self.alloc;
            }
            self.next += 1;
            *out = VkDeviceMemory(self.next);
            VK_SUCCESS
        }
        fn bind_image_memory(&mut self, img: VkImage, dm: VkDeviceMemory, _off: VkDeviceSize) -> VkResult {
            self.calls.push(format!("bind {} {}", img.0, dm.0));
            self.bind
        }
        fn destroy_image(&mut self, img: VkImage) {
            self.calls.push(format!("destroy_image {}", img.0));
        }
        fn free_memory(&mut self, dm: VkDeviceMemory) {
            self.calls.push(format!("free_memory {}", dm.0));
        }
        fn img_barrier(&mut self, _cb: VkCommandBuffer, img: VkImage, _a: VkImageAspectFlags, _f: VkImageLayout, _t: VkImageLayout) {
            self.calls.push(format!("barrier {}", img.0));
        }
    }

    #[test]
    fn an_image_of_the_same_format_and_a_bigger_size_is_reused() {
        let mut s = Rec::new();
        let mut c = Cache::new();
        let a = image(&mut s, CB, &mut c, 37, 64, 64);
        assert_ne!(a, VkImage::NULL);
        assert_eq!(c.len(), 1);
        // a smaller request is answered by the same image
        assert_eq!(image(&mut s, CB, &mut c, 37, 32, 32), a);
        assert_eq!(c.len(), 1);
        // a bigger one is not
        let b = image(&mut s, CB, &mut c, 37, 128, 64);
        assert_ne!(b, a);
        assert_eq!(c.len(), 2);
        // nor is another format's
        assert_ne!(image(&mut s, CB, &mut c, 38, 64, 64), a);
        assert_eq!(c.len(), 3);
        assert_eq!(s.calls[0], "create_image 37 64x64");
    }

    #[test]
    fn the_excluded_image_is_the_one_not_taken() {
        let mut s = Rec::new();
        let mut c = Cache::new();
        let a = image(&mut s, CB, &mut c, 37, 64, 64);
        // a source and a destination scratch of one format must be two images
        let b = image_not(&mut s, CB, &mut c, 37, 64, 64, a);
        assert_ne!(b, a);
        assert_eq!(c.len(), 2);
        // and asking for the one already taken again gives it back
        assert_eq!(image_not(&mut s, CB, &mut c, 37, 64, 64, b), a);
    }

    #[test]
    fn eight_are_kept_and_the_ninth_is_refused() {
        let mut s = Rec::new();
        let mut c = Cache::new();
        for i in 0..SCONV_N {
            assert_ne!(image(&mut s, CB, &mut c, 40 + i as i32, 8, 8), VkImage::NULL);
        }
        assert!(c.full());
        assert_eq!(image(&mut s, CB, &mut c, 99, 8, 8), VkImage::NULL);
        // but one already kept is still answered
        assert_ne!(image(&mut s, CB, &mut c, 40, 4, 4), VkImage::NULL);
    }

    #[test]
    fn a_scratch_that_cannot_be_made_is_given_back() {
        let mut s = Rec::new();
        s.create = VK_ERROR_OUT_OF_DEVICE_MEMORY;
        let mut c = Cache::new();
        assert_eq!(image(&mut s, CB, &mut c, 37, 64, 64), VkImage::NULL);
        assert_eq!(c.len(), 0);
        // the memory of an image that was made but not bound is freed with it
        let mut s = Rec::new();
        s.bind = VK_ERROR_OUT_OF_DEVICE_MEMORY;
        let mut c = Cache::new();
        assert_eq!(image(&mut s, CB, &mut c, 37, 64, 64), VkImage::NULL);
        assert_eq!(c.len(), 0);
        assert!(s.calls.contains(&"destroy_image 51".to_string()));
        assert!(s.calls.contains(&"free_memory 52".to_string()));
        // and no memory type is none
        let mut s = Rec::new();
        s.mem_type = u32::MAX;
        let mut c = Cache::new();
        assert_eq!(image(&mut s, CB, &mut c, 37, 64, 64), VkImage::NULL);
        assert!(!s.calls.iter().any(|c| c.starts_with("allocate")));
    }
}
