//! The shape a buffer texture is read as, the size of its image and the regions that copy it: pure
//! arithmetic, so the numbers are tested off the device.
//!
//! A 1D fetch the translator cannot tell from a buffer read is read as 2D rows of [`ROW`] texels; it may
//! also be read as a 1D image. Vulkan cannot sample a buffer through an image descriptor, so the image is
//! filled by a copy the GPU makes from the same guest memory.

/// The rows of the 2D image a buffer texture is read as.
pub const ROW: u32 = 16384;

// DMSH_VK_DIM_* (legacy/dm/gfx/nvn/dmsh_abi_vk.h): SPIR-V's Dim in the low three bits, then these.
const DIM_MASK: u8 = 7;
const DIM_ARRAY: u8 = 8;
const DIM_MS: u8 = 16;
const DIM_DEPTH: u8 = 32;

/// The image shape a buffer texture can be read as: no array, no multisample, no depth compare.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Shape {
    /// Not a 1D or a 2D image (an array, multisampled, a depth compare, or a 3D, cube or buffer dim).
    None,
    /// A 1D image of the whole buffer.
    Dim1,
    /// 2D rows of [`ROW`] texels.
    Dim2,
}

impl Shape {
    /// The shape of a binding of `dim`.
    pub fn of(dim: u8) -> Shape {
        if dim & (DIM_ARRAY | DIM_MS | DIM_DEPTH) != 0 {
            return Shape::None;
        }
        match dim & DIM_MASK {
            0 => Shape::Dim1,
            1 => Shape::Dim2,
            _ => Shape::None,
        }
    }

    /// True for the 2D rows.
    pub fn rows(self) -> bool {
        self == Shape::Dim2
    }
}

/// The image's size, and whether a 1D image had to be cut to fit the device.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Size {
    pub w: u32,
    pub h: u32,
    /// A 1D image holds only its first `w` texels: the rest reads as zero.
    pub cut: bool,
}

/// The size of the image of `elems` texels read as `shape`, or None when the device cannot take it: the
/// 2D rows must fit the device's 2D images in both width and height, a 1D image is cut to its limit.
pub fn size(elems: u32, shape: Shape, max2d: u32, max1d: u32) -> Option<Size> {
    if shape.rows() {
        let w = elems.min(ROW);
        // u32 as in C: elems + ROW - 1 wraps for a buffer of nearly 4 GiB.
        let h = elems.wrapping_add(ROW - 1) / ROW;
        (w <= max2d && h <= max2d).then_some(Size { w, h, cut: false })
    } else {
        Some(Size { w: elems.min(max1d), h: 1, cut: elems > max1d })
    }
}

/// One region of the copy from the guest memory into the image.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Region {
    /// Where it starts in the guest memory.
    pub off: u64,
    /// The row length and the height it takes in the memory (0: as wide as its extent).
    pub row: u32,
    pub height: u32,
    /// The row it lands on in the image.
    pub y: i32,
    /// Its extent in the image.
    pub w: u32,
    pub h: u32,
}

/// The regions that copy `elems` texels of `bpb` bytes from `off` into the image: up to two for the 2D
/// rows (the full rows, then the rest), one for the 1D image of width `w`.
pub fn regions(off: u64, elems: u32, shape: Shape, w: u32, bpb: u32) -> Vec<Region> {
    let mut r = Vec::new();
    if shape.rows() {
        let full = elems / ROW;
        let rem = elems % ROW;
        if full != 0 {
            r.push(Region { off, row: ROW, height: full, y: 0, w: ROW, h: full });
        }
        if rem != 0 {
            r.push(Region {
                off: off + u64::from(full) * u64::from(ROW) * u64::from(bpb),
                row: rem,
                height: 1,
                y: full as i32,
                w: rem,
                h: 1,
            });
        }
    } else {
        r.push(Region { off, row: 0, height: 0, y: 0, w, h: 1 });
    }
    r
}

/// The entry to retire when a table is full: the first of `last`, in order, with the smallest value. The
/// scan is strict, so on equal values the lowest index stays.
pub fn lru(last: impl Iterator<Item = u64>) -> usize {
    let mut slot = 0;
    let mut low = u64::MAX;
    for (i, v) in last.enumerate() {
        if v < low {
            low = v;
            slot = i;
        }
    }
    slot
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shape_rules() {
        assert_eq!(Shape::of(0), Shape::Dim1);
        assert_eq!(Shape::of(1), Shape::Dim2);
        assert_eq!(Shape::of(2), Shape::None);
        assert_eq!(Shape::of(3), Shape::None);
        assert_eq!(Shape::of(5), Shape::None);
        assert_eq!(Shape::of(DIM_ARRAY), Shape::None);
        assert_eq!(Shape::of(DIM_MS), Shape::None);
        assert_eq!(Shape::of(DIM_DEPTH), Shape::None);
        assert_eq!(Shape::of(1 | DIM_ARRAY), Shape::None);
        // The sampled type bits are not shape.
        assert_eq!(Shape::of(1 | 64), Shape::Dim2); // DMSH_VK_DIM_SINT
        assert_eq!(Shape::of(128), Shape::Dim1); // DMSH_VK_DIM_UINT
        assert!(Shape::Dim2.rows());
        assert!(!Shape::Dim1.rows());
        assert!(!Shape::None.rows());
    }

    #[test]
    fn size_2d_rows() {
        let s = size(100, Shape::Dim2, 16384, 16384).unwrap();
        assert_eq!((s.w, s.h, s.cut), (100, 1, false));
        let s = size(ROW, Shape::Dim2, 16384, 16384).unwrap();
        assert_eq!((s.w, s.h, s.cut), (ROW, 1, false));
        let s = size(ROW + 1, Shape::Dim2, 16384, 16384).unwrap();
        assert_eq!((s.w, s.h, s.cut), (ROW, 2, false));
        // A row of exactly the limit fits; one more texel does not.
        assert!(size(ROW * 16384, Shape::Dim2, 16384, 16384).is_some());
        assert!(size(ROW * 16384 + 1, Shape::Dim2, 16384, 16384).is_none());
        assert!(size(ROW, Shape::Dim2, ROW - 1, 16384).is_none());
    }

    #[test]
    fn size_2d_wraps_like_c() {
        // u32: elems + ROW - 1 wraps, so the height of a buffer of nearly 4 GiB is small again.
        let h = size(u32::MAX, Shape::Dim2, u32::MAX, u32::MAX).unwrap().h;
        assert_eq!(h, u32::MAX.wrapping_add(ROW - 1) / ROW);
    }

    #[test]
    fn size_1d_is_cut() {
        let s = size(100, Shape::Dim1, 16384, 16384).unwrap();
        assert_eq!((s.w, s.h, s.cut), (100, 1, false));
        let s = size(70000, Shape::Dim1, 16384, 4096).unwrap();
        assert_eq!((s.w, s.h, s.cut), (4096, 1, true));
    }

    #[test]
    fn regions_2d() {
        let r = regions(0x1000, 3 * ROW + 5, Shape::Dim2, ROW, 4);
        assert_eq!(r.len(), 2);
        assert_eq!(r[0], Region { off: 0x1000, row: ROW, height: 3, y: 0, w: ROW, h: 3 });
        assert_eq!(r[1], Region { off: 0x1000 + 3 * u64::from(ROW) * 4, row: 5, height: 1, y: 3, w: 5, h: 1 });
        // A whole number of rows is one region.
        let r = regions(0, 2 * ROW, Shape::Dim2, ROW, 4);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].height, 2);
        // Fewer texels than a row: only the rest.
        let r = regions(8, 5, Shape::Dim2, ROW, 4);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0], Region { off: 8, row: 5, height: 1, y: 0, w: 5, h: 1 });
    }

    #[test]
    fn regions_1d() {
        let r = regions(0x20, 70000, Shape::Dim1, 4096, 4);
        assert_eq!(r, [Region { off: 0x20, row: 0, height: 0, y: 0, w: 4096, h: 1 }]);
    }

    #[test]
    fn lru_keeps_the_lowest_index_on_equal() {
        assert_eq!(lru([5, 5, 5].into_iter()), 0);
        assert_eq!(lru([9, 1, 4].into_iter()), 1);
        assert_eq!(lru([1, 9, 4].into_iter()), 0);
        assert_eq!(lru([].into_iter()), 0);
        assert_eq!(lru([u64::MAX].into_iter()), 0);
    }
}