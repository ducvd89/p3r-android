use super::*;
use crate::gfx::nvn::obj::Tex;
use crate::gfx::vk::*;

fn zrt() -> SetRt {
    // SAFETY: integers and raw pointers.
    unsafe { std::mem::zeroed() }
}

fn view(flags: u8) -> View {
    let mut v = View::new();
    v.flags = flags;
    v
}

#[test]
fn a_view_range_is_compared_only_when_set() {
    let (mut a, mut b) = (view(0), view(0));
    (a.base_level, a.min_layer, a.format) = (1, 2, 3);
    assert!(view_same(&a, &b));
    for flags in [1u8, 2, 4] {
        (a.flags, b.flags) = (flags, flags);
        assert!(!view_same(&a, &b), "{flags}");
        assert!(view_same(&a, &a));
    }
    // set_target / set_swizzle / set_dsmode are not compared
    (a.flags, b.flags) = (8, 16);
    assert!(view_same(&a, &b));
    (a.flags, b.flags) = (1, 0);
    assert!(!view_same(&a, &b));
}

#[test]
fn targets_are_compared_by_textures_and_views() {
    let t = Tex::new();
    let p: *const Tex = &t;
    let mut a = zrt();
    a.n = 2;
    a.color[0] = p;
    let mut b = a;
    assert!(rt_same(&a, true, &b, true));
    assert!(rt_same(&a, false, &b, false));
    assert!(!rt_same(&a, true, &b, false));
    // a null colour compares nothing but whether it has a view
    (a.has_cview[1], b.has_cview[1]) = (1, 1);
    a.cview[1] = view(1);
    assert!(rt_same(&a, true, &b, true));
    b.has_cview[1] = 0;
    assert!(!rt_same(&a, true, &b, true));
    b.has_cview[1] = 1;
    (a.has_cview[0], b.has_cview[0]) = (1, 1);
    a.cview[0] = view(1);
    assert!(!rt_same(&a, true, &b, true));
    a.cview[0] = view(0);
    b.depth = p;
    assert!(!rt_same(&a, true, &b, true));
    b.depth = std::ptr::null();
    b.n = 1;
    assert!(!rt_same(&a, true, &b, true));
    // entries past n are not looked at
    b.n = 2;
    b.color[5] = p;
    assert!(rt_same(&a, true, &b, true));
}

fn sc(x: i32, y: i32, w: i32, h: i32) -> Scissor {
    Scissor { x, y, w, h }
}

#[test]
fn the_scissor_clamps_only_the_low_side() {
    assert_eq!(scissor(&sc(-5, -6, 10, 20)), (0, 0, 5, 14));
    assert_eq!(scissor(&sc(i32::MAX, 1, i32::MAX, 2)), (i64::from(i32::MAX), 1, 2 * i64::from(i32::MAX), 3));
}

#[test]
fn a_very_large_pass_is_cut_to_the_scissor() {
    let s = sc(100, 100, 1000, 500);
    let go = |w, h, s: &Scissor| cut(w, h, Some(s), false, false, false);
    assert_eq!(go(4096, 4096, &s), Some((1100, 600)));
    // below 16M pixels
    assert_eq!(go(4096, 4095, &s), None);
    assert_eq!(cut(4096, 4096, None, false, false, false), None);
    assert_eq!(cut(4096, 4096, Some(&s), true, false, false), None);
    assert_eq!(cut(4096, 4096, Some(&s), false, true, false), None);
    assert_eq!(cut(4096, 4096, Some(&s), false, false, true), None);
    // exactly half is cut, more is not
    assert_eq!(go(4096, 4096, &sc(0, 0, 4096, 2048)), Some((4096, 2048)));
    assert_eq!(go(4096, 4096, &sc(0, 0, 4096, 2049)), None);
    // empty
    assert_eq!(go(4096, 4096, &sc(10, 10, 0, 5)), None);
    // the high side is clipped at the target
    assert_eq!(go(8192, 4096, &sc(0, 0, 100, 9000)), Some((100, 4096)));
}

fn clear(ci: i32, asp: u32, nl: u32, x: i32, y: i32, w: u32, h: u32) -> PClear {
    // SAFETY: integers, pointers and unions of numbers.
    let mut c: PClear = unsafe { std::mem::zeroed() };
    (c.ci, c.asp, c.nl) = (ci, asp, nl);
    c.rc = VkRect2D { offset: VkOffset2D { x, y }, extent: VkExtent2D { width: w, height: h } };
    c
}

fn ext(w: u32, h: u32) -> VkExtent2D {
    VkExtent2D { width: w, height: h }
}

#[test]
fn a_clear_goes_to_the_load_op_the_pass_or_before_it() {
    let cnl = [1, 2, 0, 0, 0, 0, 0, 0];
    let cext = [ext(64, 64), ext(128, 64), ext(0, 0), ext(0, 0), ext(0, 0), ext(0, 0), ext(0, 0), ext(0, 0)];
    let a = Attached { ncolor: 2, color: 0b11, layers: 1, cnl: &cnl, cext: &cext, dnl: 1, dext: ext(64, 64), depth: true, stencil: false };
    let go = |c: &PClear, late| place(c, &a, 64, 64, late);
    let col = VK_IMAGE_ASPECT_COLOR_BIT;
    assert_eq!(go(&clear(0, col, 1, 0, 0, 64, 64), false), Place::Load);
    assert_eq!(go(&clear(0, col, 1, 0, 0, 64, 64), true), Place::Inside);
    assert_eq!(go(&clear(0, col, 1, 1, 0, 63, 64), false), Place::Inside);
    assert_eq!(go(&clear(0, col, 1, 0, 0, 65, 64), false), Place::Outside);
    assert_eq!(go(&clear(0, col, 2, 0, 0, 64, 64), false), Place::Outside);
    // attachment 1 has other layers than the pass
    assert_eq!(go(&clear(1, col, 2, 0, 0, 64, 64), false), Place::Outside);
    assert_eq!(go(&clear(2, col, 1, 0, 0, 64, 64), false), Place::Outside);
    assert_eq!(go(&clear(9, col, 1, 0, 0, 64, 64), false), Place::Outside);
    assert_eq!(go(&clear(-1, VK_IMAGE_ASPECT_DEPTH_BIT, 1, 0, 0, 64, 64), false), Place::Load);
    assert_eq!(go(&clear(-1, VK_IMAGE_ASPECT_STENCIL_BIT, 1, 0, 0, 64, 64), false), Place::Outside);
    // the attachment is larger than the render area: not a load op
    let b = Attached { cext: &cext, dext: ext(128, 64), ..a };
    assert_eq!(place(&clear(-1, VK_IMAGE_ASPECT_DEPTH_BIT, 1, 0, 0, 64, 64), &b, 64, 64, false), Place::Inside);
}

#[test]
fn rasterized_colours_need_output_mask_and_components() {
    let mut comp = [0xf; 8];
    comp[2] = 0;
    assert_eq!(draw_rast_colors(false, Some((0b1111, comp)), 0x000f_ff0f), 0b1001);
    assert_eq!(draw_rast_colors(false, Some((0b0111, [0xf; 8])), 0xfff), 0b0111);
    assert_eq!(draw_rast_colors(false, Some((0b0101, [0xf; 8])), 0x0f0), 0);
    assert_eq!(draw_rast_colors(true, Some((0xff, [0xf; 8])), u32::MAX), 0);
    assert_eq!(draw_rast_colors(false, None, u32::MAX), 0);
}

#[test]
fn the_store_op_rule() {
    assert!(keeps_color_store(0, 0, 0xff, 0xff));
    // a DONT_CARE colour now rasterized
    assert!(!keeps_color_store(1, 1, 1, 0));
    // a loaded, stored colour now written as an image only
    assert!(!keeps_color_store(1, 0, 0, 1));
    assert!(keeps_color_store(1, 0, 1, 1));
    assert!(keeps_color_store(1, 1, 0, 1));
    assert!(keeps_color_store(0, 0, 0, 1));
}

#[test]
fn depth_feedback() {
    assert_eq!(dloop_action(false, true, true, true), DreadAct::None);
    assert_eq!(dloop_action(true, false, true, true), DreadAct::Mark);
    assert_eq!(dloop_action(true, true, false, false), DreadAct::Mark);
    assert_eq!(dloop_action(true, true, true, false), DreadAct::Keep);
    assert_eq!(dloop_action(true, true, false, true), DreadAct::Keep);
    assert!(dfeed_split(true, true, DreadAct::Mark, true));
    assert!(!dfeed_split(true, true, DreadAct::Keep, true));
    assert!(!dfeed_split(true, false, DreadAct::Mark, true));
    assert!(!dfeed_split(false, true, DreadAct::Mark, true));
    assert!(!dfeed_split(true, true, DreadAct::Mark, false));
}
