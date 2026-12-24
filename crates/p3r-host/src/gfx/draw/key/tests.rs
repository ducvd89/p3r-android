//! Expected values from the key lines of `draw_body` (C 2779-2846) and `vka_psosync.h`. NVN's blend
//! factors: ZERO 1, ONE 2, SRC_ALPHA 5, ONE_MINUS_SRC_ALPHA 6, SRC1_COLOR 0x10, ONE_MINUS_SRC1_ALPHA
//! 0x13; Vulkan's: ZERO 0, ONE 1, SRC_ALPHA 6, ONE_MINUS_SRC_ALPHA 7.

use super::*;
use crate::gfx::draw::pass::State;

const ALL: Caps = Caps { fill_lines: true, depth_clamp: true, logic_op: true, dual_src: true, gl_depth: false };

fn state() -> Box<DState> {
    // SAFETY: a zeroed state is valid; reset writes the NVN defaults.
    let mut d: Box<DState> = unsafe { Box::new_zeroed().assume_init() };
    d.reset(|| 1);
    d
}

/// A pass with `kinds.len()` colour targets (0 float, 1 uint, 2 sint).
fn pass(kinds: &[u8]) -> Box<State> {
    let mut s = State::boxed();
    s.r.ncolor = kinds.len() as u32;
    s.r.samples = 1;
    s.r.df = VK_FORMAT_D32_SFLOAT;
    s.r.sf = VK_FORMAT_S8_UINT;
    for (i, &k) in kinds.iter().enumerate() {
        s.r.cf[i] = VK_FORMAT_R8G8B8A8_UNORM;
        s.r.ckind[i] = k;
    }
    s
}

fn fs() -> Fs {
    Fs { key: 0x1234, fout_mask: 0xff, uint_mask: 0, fout_types: 0, flags: 0, fcomp: [0xf; 8] }
}

struct Run {
    k: GKey,
    asked: Vec<i32>,
    retyped: Option<(u32, u32)>,
}

fn run(p: &State, d: &DState, caps: Caps, f: Option<&Fs>, modules: &[i32], rewrite_ok: bool) -> Run {
    let mut k = GKey::ZERO;
    let mut asked = Vec::new();
    let mut retyped = None;
    fill(
        &mut k,
        &p.r,
        d,
        VK_PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP,
        caps,
        f,
        |v| {
            asked.push(v);
            modules.contains(&v)
        },
        |u, s| {
            retyped = Some((u, s));
            rewrite_ok
        },
    );
    Run { k, asked, retyped }
}

fn key(p: &State, d: &DState, f: Option<&Fs>) -> GKey {
    run(p, d, ALL, f, &[], false).k
}

#[test]
fn pass_and_fixed_fields() {
    let mut p = pass(&[0]);
    p.r.samples = 4;
    let d = state();
    let k = key(&p, &d, Some(&fs()));
    assert_eq!((k.ncolor, k.samples, k.dfmt, k.sfmt), (1, 4, VK_FORMAT_D32_SFLOAT as u32, VK_FORMAT_S8_UINT as u32));
    assert_eq!(k.topo, VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST as u8); // one of each class
    assert_eq!(k.poly_mode, 0); // fill
    assert_eq!((k.depth_clamp, k.a2c, k.logic_en, k.logic_op, k.gl_depth, k.fs_variant, k.alpha_func, k.gs_fx), (0, 0, 0, 0, 0, 0, 0, 0));
    assert_eq!(k.cfmt[0], VK_FORMAT_R8G8B8A8_UNORM as u32);
    assert_eq!(k.cfmt[1], 0);
    assert_eq!(k.att[0], Att { en: 0, src: 0, dst: 0, op: 0, srca: 0, dsta: 0, opa: 0, mask: 0xf });
}

#[test]
fn poly_mode_needs_the_device() {
    let p = pass(&[0]);
    let mut d = state();
    for (mode, with, want) in [(polygon_mode::LINE, true, 1), (polygon_mode::POINT, true, 2), (polygon_mode::FILL, true, 0), (polygon_mode::LINE, false, 0), (polygon_mode::POINT, false, 0)] {
        d.poly.set_mode(mode as u32);
        let k = run(&p, &d, Caps { fill_lines: with, ..ALL }, None, &[], false).k;
        assert_eq!(k.poly_mode, want, "mode {mode} with {with}");
    }
}

#[test]
fn depth_clamp_a2c_gl_depth_logic_op() {
    let p = pass(&[0]);
    let mut d = state();
    d.depth_clamp = 1;
    d.ms.a2c = 7;
    d.color.set_logic_op(6);
    let k = run(&p, &d, Caps { gl_depth: true, ..ALL }, None, &[], false).k;
    assert_eq!((k.depth_clamp, k.a2c, k.logic_en, k.logic_op, k.gl_depth), (1, 1, 1, 6, 1));
    let k = run(&p, &d, Caps { depth_clamp: false, logic_op: false, ..ALL }, None, &[], false).k;
    assert_eq!((k.depth_clamp, k.logic_en, k.logic_op, k.gl_depth), (0, 0, 0, 0));
    d.color.set_logic_op(logic_op::COPY as u32);
    d.depth_clamp = 0;
    let k = key(&p, &d, None);
    assert_eq!((k.depth_clamp, k.logic_en, k.logic_op), (0, 0, 0));
}

#[test]
fn uint_module_when_every_written_target_is_uint() {
    let d = state();
    let p = pass(&[1, 1]);
    let r = run(&p, &d, ALL, Some(&fs()), &[1, 2], false);
    assert_eq!(r.k.fs_variant, 1);
    assert_eq!(r.asked, [1]);
    // the output class is then uint, and both targets are written
    assert_eq!((r.k.att[0].mask, r.k.att[1].mask), (0xf, 0xf));
    assert_eq!(r.retyped, None);
    // a float target that the shader writes: not all are uint
    let p = pass(&[1, 0]);
    let r = run(&p, &d, ALL, Some(&fs()), &[1], false);
    assert_eq!(r.k.fs_variant, 0);
    // a float target the shader does not write does not count
    let f = Fs { fout_mask: 1, ..fs() };
    assert_eq!(run(&p, &d, ALL, Some(&f), &[1], false).k.fs_variant, 1);
}

#[test]
fn uint_mixed_needs_exactly_the_uint_mask() {
    let d = state();
    let p = pass(&[1, 0]);
    let f = Fs { uint_mask: 1, ..fs() };
    let r = run(&p, &d, ALL, Some(&f), &[1, 2], false);
    assert_eq!(r.k.fs_variant, 2);
    assert_eq!(r.asked, [2]); // the UINT condition failed before its module was asked
    assert_eq!((r.k.att[0].mask, r.k.att[1].mask), (0xf, 0xf)); // uint target uint, float target float
    let f = Fs { uint_mask: 3, ..fs() };
    assert_eq!(run(&p, &d, ALL, Some(&f), &[2], false).k.fs_variant, 0);
    // without the module the base is used and the uint output is retyped
    let f = Fs { uint_mask: 1, ..fs() };
    let r = run(&p, &d, ALL, Some(&f), &[], true);
    assert_eq!((r.k.fs_variant, r.retyped), (4, Some((1, 0))));
}

#[test]
fn dual_module_needs_blend_on_target_0_a_src1_factor_and_the_device() {
    let p = pass(&[0]);
    let mut d = state();
    d.color.set_blend_en_bit(0, true);
    d.blend[0].set_dst_rgb(0x10);
    let r = run(&p, &d, ALL, Some(&fs()), &[3], false);
    assert_eq!((r.k.fs_variant, r.asked.as_slice()), (3, &[3][..]));
    // the dual module keeps the factor
    assert_ne!(r.k.att[0].dst, 0);
    // no dualSrcBlend: the module is not asked
    let r = run(&p, &d, Caps { dual_src: false, ..ALL }, Some(&fs()), &[3], false);
    assert_eq!((r.k.fs_variant, r.asked.len()), (0, 0));
    // no module: base
    assert_eq!(run(&p, &d, ALL, Some(&fs()), &[], false).k.fs_variant, 0);
    // no src1 factor: base
    d.blend[0].set_dst_rgb(1);
    assert_eq!(run(&p, &d, ALL, Some(&fs()), &[3], false).k.fs_variant, 0);
    // every one of the four factors counts
    for set in [BlendSt::set_src_rgb, BlendSt::set_src_a, BlendSt::set_dst_a] {
        d.blend[0] = BlendSt::new(0);
        set(&mut d.blend[0], 0x13);
        assert_eq!(run(&p, &d, ALL, Some(&fs()), &[3], false).k.fs_variant, 3);
    }
    // blending off on target 0
    d.color.set_blend_en_bit(0, false);
    d.color.set_blend_en_bit(1, true);
    assert_eq!(run(&p, &d, ALL, Some(&fs()), &[3], false).k.fs_variant, 0);
}

#[test]
fn alpha_func_needs_the_constant_and_a_test() {
    let p = pass(&[0]);
    let mut d = state();
    d.color.set_alpha_func(5);
    let f = Fs { flags: 2048, ..fs() };
    assert_eq!(key(&p, &d, Some(&f)).alpha_func, 5);
    assert_eq!(key(&p, &d, Some(&fs())).alpha_func, 0);
    assert_eq!(key(&p, &d, None).alpha_func, 0);
    d.color.set_alpha_func(alpha_func::ALWAYS as u32);
    assert_eq!(key(&p, &d, Some(&f)).alpha_func, 0);
}

#[test]
fn rasterizer_discard_drops_the_pixel_shader() {
    let p = pass(&[1]);
    let mut d = state();
    d.rast_discard = 1;
    d.color.set_alpha_func(5);
    let f = Fs { flags: 2048, ..fs() };
    let r = run(&p, &d, ALL, Some(&f), &[1], true);
    assert_eq!((r.k.fs_variant, r.k.alpha_func, r.asked.len(), r.retyped), (0, 0, 0, None));
    assert_eq!(r.k.att[0].mask, 0);
}

#[test]
fn retype_float_outputs_into_integer_targets() {
    let d = state();
    let p = pass(&[1, 2, 0]);
    let r = run(&p, &d, ALL, Some(&fs()), &[], true);
    assert_eq!(r.retyped, Some((1, 2)));
    assert_eq!(r.k.fs_variant, 4);
    assert_eq!((r.k.att[0].mask, r.k.att[1].mask, r.k.att[2].mask), (0xf, 0xf, 0xf));
    // a refused rewrite: base, and the integer targets are not written
    let r = run(&p, &d, ALL, Some(&fs()), &[], false);
    assert_eq!(r.k.fs_variant, 0);
    assert_eq!((r.k.att[0].mask, r.k.att[1].mask, r.k.att[2].mask), (0, 0, 0xf));
    // outputs that are integers already are not retyped (types: 2 uint at 0, 1 sint at 1)
    let f = Fs { fout_types: 2 | 1 << 2, ..fs() };
    let r = run(&p, &d, ALL, Some(&f), &[], true);
    assert_eq!(r.retyped, None);
    assert_eq!((r.k.att[0].mask, r.k.att[1].mask), (0xf, 0xf));
    // a class that differs in kind (sint output into a uint target) is not written
    let f = Fs { fout_types: 1 | 2 << 2, ..fs() };
    let k = run(&p, &d, ALL, Some(&f), &[], true).k;
    assert_eq!((k.att[0].mask, k.att[1].mask), (0, 0));
    // an integer output into a float target is not written
    let p = pass(&[0]);
    assert_eq!(run(&p, &d, ALL, Some(&Fs { fout_types: 2, ..fs() }), &[], true).k.att[0].mask, 0);
}

#[test]
fn masks_and_missing_targets() {
    let mut p = pass(&[0, 0, 0]);
    p.r.cf[1] = 0;
    let mut d = state();
    d.chmask.mask = 0x7_5_3;
    d.color.set_blend_en_bit(1, true);
    let f = Fs { fout_mask: 0b011, fcomp: [1, 0xf, 0xf, 0, 0, 0, 0, 0], ..fs() };
    let k = key(&p, &d, Some(&f));
    assert_eq!(k.att[0].mask, 3 & 1);
    assert_eq!(k.att[1], Att { en: 0, src: 0, dst: 0, op: 0, srca: 0, dsta: 0, opa: 0, mask: 0 });
    assert_eq!(k.cfmt[1], 0);
    assert_eq!(k.att[2].mask, 0); // not written by the shader
    assert_eq!(key(&p, &d, None).att[0].mask, 0);
}

#[test]
fn blending_and_its_mask() {
    let p = pass(&[0, 0]);
    let mut d = state();
    d.color.set_blend_en_bit(0, true);
    d.blend[0].set_src_rgb(5);
    d.blend[0].set_dst_rgb(6);
    let f = Fs { fcomp: [1; 8], ..fs() };
    let k = key(&p, &d, Some(&f));
    // a blended target keeps the whole channel mask, not cut by the shader's components
    assert_eq!(k.att[0], Att { en: 1, src: 6, dst: 7, op: 0, srca: 1, dsta: 0, opa: 0, mask: 0xf });
    assert_eq!(k.att[1].mask, 1);
    // ONE, ZERO, ADD: as not blending, with the shader's components
    d.blend[0] = BlendSt::new(0);
    let k = key(&p, &d, Some(&f));
    assert_eq!(k.att[0], Att { en: 0, src: 0, dst: 0, op: 0, srca: 0, dsta: 0, opa: 0, mask: 1 });
    // any of the six differs: blended
    for set in [BlendSt::set_src_rgb, BlendSt::set_src_a] {
        d.blend[0] = BlendSt::new(0);
        set(&mut d.blend[0], 5);
        assert_eq!(key(&p, &d, Some(&f)).att[0].en, 1);
    }
    for set in [BlendSt::set_dst_rgb, BlendSt::set_dst_a] {
        d.blend[0] = BlendSt::new(0);
        set(&mut d.blend[0], 2);
        assert_eq!(key(&p, &d, Some(&f)).att[0].en, 1);
    }
    for set in [BlendSt::set_eq_rgb, BlendSt::set_eq_a] {
        d.blend[0] = BlendSt::new(0);
        set(&mut d.blend[0], 2);
        assert_eq!(key(&p, &d, Some(&f)).att[0].en, 1);
    }
    // no blending on integer targets, nor on an unwritten one
    let p = pass(&[1]);
    let f = Fs { fout_types: 2, ..fs() };
    d.blend[0] = BlendSt::new(0);
    d.blend[0].set_src_rgb(5);
    let k = key(&p, &d, Some(&f));
    assert_eq!((k.att[0].en, k.att[0].mask), (0, 0xf));
    let p = pass(&[0]);
    let f = Fs { fout_mask: 0, ..fs() };
    assert_eq!(key(&p, &d, Some(&f)).att[0], Att { en: 0, src: 0, dst: 0, op: 0, srca: 0, dsta: 0, opa: 0, mask: 0 });
}

#[test]
fn a_second_source_without_a_dual_module_reads_as_zero() {
    let p = pass(&[0]);
    let mut d = state();
    d.color.set_blend_en_bit(0, true);
    d.blend[0].set_src_rgb(0x10); // SRC1_COLOR reads as zero
    d.blend[0].set_dst_rgb(0x11); // ONE_MINUS_SRC1_COLOR reads as one
    let k = run(&p, &d, ALL, Some(&fs()), &[], false).k;
    assert_eq!((k.att[0].en, k.att[0].src, k.att[0].dst), (1, 0, 1));
    // and ONE / ZERO after that is no blending
    d.blend[0].set_src_rgb(0x11);
    d.blend[0].set_dst_rgb(0x10);
    let k = run(&p, &d, ALL, Some(&fs()), &[], false).k;
    assert_eq!(k.att[0], Att { en: 0, src: 0, dst: 0, op: 0, srca: 0, dsta: 0, opa: 0, mask: 0xf });
}

#[test]
fn texture_masks_already_in_the_key_stay() {
    let p = pass(&[0]);
    let d = state();
    let mut k = GKey::ZERO;
    k.tex_u[1] = 5;
    k.vin_u = 3;
    fill(&mut k, &p.r, &d, VK_PRIMITIVE_TOPOLOGY_POINT_LIST, ALL, None, |_| false, |_, _| false);
    assert_eq!((k.tex_u[1], k.vin_u, k.topo), (5, 3, VK_PRIMITIVE_TOPOLOGY_POINT_LIST as u8));
}

#[test]
fn why_a_pipeline_is_made_now() {
    assert_eq!(why(false, 64, 64, 1), WHY_SMALL);
    assert_eq!(why(true, 64, 64, 1), WHY_SMALL);
    assert_eq!(why(false, 65, 64, 1), 0);
    assert_eq!(why(false, 64, 65, 0), 0);
    assert_eq!(why(false, 128, 128, 2), WHY_SMALL);
    assert_eq!(why(false, 128, 128, 1), 0);
    assert_eq!(why(false, 129, 128, 6), 0);
    assert_eq!(why(false, 0, 64, 1), 0);
    assert_eq!(why(false, 64, 0, 1), 0);
    assert_eq!(why(true, 1280, 720, 1), WHY_WRITES);
    assert_eq!(now_count(0, 0, 6), 6);
    assert_eq!(now_count(1, 0, 6), -1);
    assert_eq!(now_count(0, 1, 6), -1);
    assert_eq!(now_count(0, 0, -1), -1);
}

#[test]
fn a_missing_pipeline() {
    let mut s = pass(&[0]);
    (s.r.full_w, s.r.full_h, s.r.layers) = (32, 32, 1);
    let p = VkPipeline(5);
    // there: nothing is asked
    assert_eq!(pipeline(p, || panic!(), || panic!(), &s.r, 3, |_, _, _, _| panic!()), Some(p));
    // small target: made now, with the why, count and size
    let mut got = None;
    let r = pipeline(VkPipeline::NULL, || true, || false, &s.r, 3, |w, c, x, y| {
        got = Some((w, c, x, y));
        p
    });
    assert_eq!((r, got), (Some(p), Some((WHY_SMALL, 3, 32, 32))));
    // made now and refused: not warm
    let before = COUNTS.warm_skips();
    assert_eq!(pipeline(VkPipeline::NULL, || true, || false, &s.r, 3, |_, _, _, _| VkPipeline::NULL), None);
    assert_eq!(COUNTS.warm_skips(), before);
    // large target: skipped while a thread makes it
    (s.r.full_w, s.r.full_h) = (1280, 720);
    assert_eq!(pipeline(VkPipeline::NULL, || true, || false, &s.r, 3, |_, _, _, _| panic!()), None);
    assert!(COUNTS.warm_skips() > before);
}
