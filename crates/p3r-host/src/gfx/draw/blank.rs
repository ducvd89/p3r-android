//! Placeholders for unbound images: 1x1 zero images of the shapes a shader may declare, with float, sint
//! and uint views. An integer view needs an integer image from its first use (a shared RGBA8 image gives
//! it a UNORM view on some drivers), so each shape and numeric class has its own.

use crate::gfx::tex::registry::TexObj;
use crate::gfx::tex_layout::layout;
use crate::gfx::vk::*;
use crate::gfx::vka::tex::Img;

const DIM_MASK: u8 = 7;
const DIM_ARRAY: u8 = 8;
const DIM_MS: u8 = 16;
const DIM_SINT: u8 = 64;
const DIM_UINT: u8 = 128;

/// NVN_FORMAT_RGBA8, RGBA8I, RGBA8UI and their views, by numeric class (float, sint, uint).
const FORMATS: [i32; 3] = [0x25, 0x28, 0x27];
const VIEW_FORMATS: [VkFormat; 3] = [VK_FORMAT_R8G8B8A8_UNORM, VK_FORMAT_R8G8B8A8_SINT, VK_FORMAT_R8G8B8A8_UINT];
const TARGET_3D: i32 = 2;
const TARGET_CUBEMAP_ARRAY: i32 = 9;
const FLAGS_IMAGE: i32 = 4;

pub trait Api {
    fn new_serial(&mut self) -> u64;
    /// The texture's image, made when there is none; null: refused.
    fn image(&mut self, t: &TexObj) -> *mut Img;
    fn layers(&mut self, im: *mut Img) -> u32;
    /// A colour view of level 0, layers 0 to `layers`.
    fn view(&mut self, im: *mut Img, fmt: VkFormat, ty: VkImageViewType, layers: u32) -> VkImageView;
}

/// Valid as zero bytes.
pub struct Blank {
    /// By shape (cube array, 3D) and class.
    images: [[*mut Img; 3]; 2],
    /// The image keeps the address of its texture.
    tex: [[Option<Box<TexObj>>; 3]; 2],
    /// By storage, view type and class.
    cache: [[[VkImageView; 3]; 7]; 2],
}

impl Blank {
    /// `placeholder`: the view an unbound image of shape `dim` takes; null for a shape without one (1D,
    /// multisampled).
    pub fn view(&mut self, api: &mut impl Api, dim: u8, storage: bool) -> VkImageView {
        let cls = if dim & DIM_SINT != 0 {
            1
        } else if dim & DIM_UINT != 0 {
            2
        } else {
            0
        };
        let (d, a) = (dim & DIM_MASK, dim & DIM_ARRAY != 0);
        if dim & DIM_MS != 0 || d == 0 {
            return VkImageView::NULL;
        }
        let vt = match (d, a) {
            (2, _) => VK_IMAGE_VIEW_TYPE_3D,
            (3, true) => VK_IMAGE_VIEW_TYPE_CUBE_ARRAY,
            (3, false) => VK_IMAGE_VIEW_TYPE_CUBE,
            (_, true) => VK_IMAGE_VIEW_TYPE_2D_ARRAY,
            _ => VK_IMAGE_VIEW_TYPE_2D,
        };
        let at = (usize::from(storage), vt as usize, cls);
        if !self.cache[at.0][at.1][at.2].is_null() {
            return self.cache[at.0][at.1][at.2];
        }
        let shape = usize::from(d == 2);
        if self.images[shape][cls].is_null() {
            let t = self.tex[shape][cls].get_or_insert_with(Default::default);
            **t = TexObj::default();
            t.d.target = if d == 2 { TARGET_3D } else { TARGET_CUBEMAP_ARRAY };
            t.d.format = FORMATS[cls];
            t.d.width = 1;
            t.d.height = 1;
            t.d.depth = if d == 2 { 1 } else { 6 };
            t.d.levels = 1;
            t.d.flags = FLAGS_IMAGE;
            t.l = layout(&t.d);
            t.serial = api.new_serial();
            self.images[shape][cls] = api.image(t);
            if self.images[shape][cls].is_null() {
                return VkImageView::NULL;
            }
        }
        let im = self.images[shape][cls];
        let na = match vt {
            VK_IMAGE_VIEW_TYPE_CUBE | VK_IMAGE_VIEW_TYPE_CUBE_ARRAY => 6,
            VK_IMAGE_VIEW_TYPE_2D_ARRAY => api.layers(im),
            _ => 1,
        };
        let v = api.view(im, VIEW_FORMATS[cls], vt, na);
        self.cache[at.0][at.1][at.2] = v;
        v
    }

    /// Makes the placeholders of every shape and class, outside any pass (an image's first use records a
    /// clear): for a device without null descriptors, and for written sets.
    pub fn make_all(&mut self, api: &mut impl Api) {
        for dim in [1, 2, 3, 1 | DIM_ARRAY, 3 | DIM_ARRAY] {
            for c in [0, DIM_SINT, DIM_UINT] {
                self.view(api, dim | c, false);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::draw::Draw;

    #[derive(Default)]
    struct Fake {
        serial: u64,
        /// (target, format, depth, flags, serial, address of the texture)
        images: Vec<(i32, i32, u32, i32, u64, usize)>,
        views: Vec<(u64, VkFormat, VkImageViewType, u32)>,
        fail: bool,
    }

    impl Api for Fake {
        fn new_serial(&mut self) -> u64 {
            self.serial += 1;
            self.serial
        }
        fn image(&mut self, t: &TexObj) -> *mut Img {
            self.images.push((t.d.target, t.d.format, t.d.depth, t.d.flags, t.serial, std::ptr::from_ref(t) as usize));
            assert!(t.d.width == 1 && t.d.height == 1 && t.d.levels == 1 && t.l.size > 0);
            if self.fail {
                std::ptr::null_mut()
            } else {
                self.images.len() as *mut Img
            }
        }
        fn layers(&mut self, _im: *mut Img) -> u32 {
            6
        }
        fn view(&mut self, im: *mut Img, fmt: VkFormat, ty: VkImageViewType, layers: u32) -> VkImageView {
            self.views.push((im as u64, fmt, ty, layers));
            VkImageView(self.views.len() as u64)
        }
    }

    #[test]
    fn a_cube_array_serves_the_flat_shapes() {
        let (mut f, mut d) = (Fake::default(), Draw::boxed());
        let b = &mut d.guest.blank;
        assert_eq!(b.view(&mut f, 1, false).0, 1);
        assert_eq!(b.view(&mut f, 1 | 8, false).0, 2);
        assert_eq!(b.view(&mut f, 3, false).0, 3);
        assert_eq!(b.view(&mut f, 3 | 8, false).0, 4);
        assert_eq!(f.images.len(), 1);
        assert_eq!((f.images[0].0, f.images[0].1, f.images[0].2, f.images[0].3), (9, 0x25, 6, 4));
        let want = [(1, 37, VK_IMAGE_VIEW_TYPE_2D, 1), (1, 37, VK_IMAGE_VIEW_TYPE_2D_ARRAY, 6), (1, 37, VK_IMAGE_VIEW_TYPE_CUBE, 6), (1, 37, VK_IMAGE_VIEW_TYPE_CUBE_ARRAY, 6)];
        for (got, w) in f.views.iter().zip(want) {
            assert_eq!((got.0, got.2, got.3), (w.0, w.2, w.3));
            assert_eq!(got.1, VK_FORMAT_R8G8B8A8_UNORM);
        }
        // cached; storage has its own cache over the same image
        assert_eq!(b.view(&mut f, 1, false).0, 1);
        assert_eq!(b.view(&mut f, 1, true).0, 5);
        assert_eq!(f.images.len(), 1);
    }

    #[test]
    fn classes_and_3d_have_their_own_images() {
        let (mut f, mut d) = (Fake::default(), Draw::boxed());
        let b = &mut d.guest.blank;
        b.view(&mut f, 1 | 64, false);
        b.view(&mut f, 1 | 128, false);
        b.view(&mut f, 2, false);
        let got: Vec<_> = f.images.iter().map(|i| (i.0, i.1, i.2)).collect();
        assert_eq!(got, [(9, 0x28, 6), (9, 0x27, 6), (2, 0x25, 1)]);
        assert_eq!(f.views[0].1, VK_FORMAT_R8G8B8A8_SINT);
        assert_eq!(f.views[1].1, VK_FORMAT_R8G8B8A8_UINT);
        assert_eq!((f.views[2].2, f.views[2].3), (VK_IMAGE_VIEW_TYPE_3D, 1));
    }

    #[test]
    fn no_view_for_1d_or_multisampled_and_a_refused_image_is_tried_again() {
        let (mut f, mut d) = (Fake { fail: true, ..Fake::default() }, Draw::boxed());
        let b = &mut d.guest.blank;
        assert!(b.view(&mut f, 0, false).is_null());
        assert!(b.view(&mut f, 1 | 16, false).is_null());
        assert!(f.images.is_empty());
        assert!(b.view(&mut f, 1, false).is_null());
        assert!(b.view(&mut f, 1, false).is_null());
        assert_eq!(f.images.len(), 2);
        // the same texture object, with a new serial
        assert_eq!(f.images[0].5, f.images[1].5);
        assert_eq!((f.images[0].4, f.images[1].4), (1, 2));
    }

    #[test]
    fn make_all_makes_every_shape_and_class() {
        let (mut f, mut d) = (Fake::default(), Draw::boxed());
        d.guest.blank.make_all(&mut f);
        assert_eq!(f.images.len(), 6);
        assert_eq!(f.views.len(), 15);
    }
}
