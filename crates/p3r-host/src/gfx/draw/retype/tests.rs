use super::*;

const BASE: VkPipeline = VkPipeline(1);
const VARIANT: VkPipeline = VkPipeline(2);
const DIM_2D: u8 = 1;

fn res(what: u8, desc: i32, binding: u16, tid: i32) -> Res {
    Res { what, desc: desc as u8, flags: 0, dim: DIM_2D, binding, elem: 0, bank: 0, tid, sid: 0, addr: 0, size: 0 }
}
fn img(binding: u16, tid: i32) -> Res {
    res(what::IMG, VK_DESCRIPTOR_TYPE_STORAGE_IMAGE, binding, tid)
}

/// Texture ids: 1 uint, 2 sint, 3 float RGBA16F, 4 float RG16F, 5 float R32, 6 RGBA8.
#[derive(Default)]
struct Fake {
    asked: Vec<Masks>,
    answers: Vec<(VkPipeline, bool)>,
    pending: bool,
}
impl Api for Fake {
    fn class(&mut self, tid: i32) -> i32 {
        match tid {
            1 => 1,
            2 => 2,
            _ => 0,
        }
    }
    fn texel(&mut self, tid: i32) -> (i32, VkFormat) {
        match tid {
            3 => (8, 97),
            4 => (4, 83),
            5 => (4, 100),
            _ => (4, 37),
        }
    }
    fn variant(&mut self, m: Masks) -> VkPipeline {
        self.asked.push(m);
        let (p, pending) = if self.answers.is_empty() { (VARIANT, false) } else { self.answers.remove(0) };
        self.pending = pending;
        p
    }
    fn last_pending(&mut self) -> bool {
        self.pending
    }
}

fn tab(entries: &[(u16, u32)]) -> IdTab {
    let mut t = IdTab { b: [0; 16], f: [0; 16], n: entries.len() as u8 };
    for (i, &(b, f)) in entries.iter().enumerate() {
        t.b[i] = b;
        t.f[i] = f;
    }
    t
}
fn dims(r: &[Res]) -> Vec<u8> {
    r.iter().map(|x| x.dim).collect()
}

#[test]
fn the_float_rule_is_the_header_s() {
    assert_eq!([98, 99, 101, 102, 107, 108, 100, 0].map(int_bytes), [4, 4, 8, 8, 16, 16, 0, 0]);
    assert_eq!(float_rule(100, 100, 4, false), Float::None);
    assert_eq!(float_rule(98, 100, 0, false), Float::None);
    assert_eq!(float_rule(98, 100, 4, true), Float::None);
    assert_eq!(float_rule(98, 100, 4, false), Float::Cast);
    assert_eq!(float_rule(98, 83, 4, false), Float::H2);
    assert_eq!(float_rule(98, 37, 4, false), Float::None);
    assert_eq!(float_rule(101, 97, 8, false), Float::H4);
    assert_eq!(float_rule(101, 103, 8, false), Float::Cast);
    assert_eq!(float_rule(101, 83, 4, false), Float::None);
    assert_eq!(float_rule(108, 37, 4, true), Float::Cast);
    assert_eq!(float_rule(107, 109, 16, true), Float::None);
    assert_eq!(find(&tab(&[(3, 98), (5, 101)]), 5), 101);
    assert_eq!(find(&tab(&[(3, 98)]), 4), 0);
}

#[test]
fn nothing_to_retype_asks_nothing() {
    let mut f = Fake::default();
    let mut r = [img(0, 3), res(what::TEX, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, 1, 4), res(what::BUF, VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 2, 0), img(70, 1)];
    assert_eq!(retype(&mut f, &tab(&[]), false, &mut r, BASE), Some(BASE));
    assert!(f.asked.is_empty());
}

#[test]
fn each_class_of_each_kind_of_record() {
    let mut f = Fake::default();
    let mut r = [
        img(0, 1),
        res(what::TEX, VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE, 1, 2),
        res(what::TBUF, VK_DESCRIPTOR_TYPE_UNIFORM_TEXEL_BUFFER, 2, 1),
        res(what::IMG, VK_DESCRIPTOR_TYPE_STORAGE_TEXEL_BUFFER, 3, 2),
        // a texel buffer record of a texture kind is not looked at
        res(what::TEX, VK_DESCRIPTOR_TYPE_UNIFORM_TEXEL_BUFFER, 4, 1),
    ];
    assert_eq!(retype(&mut f, &tab(&[]), false, &mut r, BASE), Some(VARIANT));
    assert_eq!(f.asked, [Masks { um: 0b101, sm: 0b1010, ..Masks::default() }]);
    assert_eq!(dims(&r), [DIM_2D | DIM_UINT, DIM_2D | DIM_SINT, DIM_2D | DIM_UINT, DIM_2D | DIM_SINT, DIM_2D]);
}

#[test]
fn a_mixed_or_array_binding_keeps_its_floats() {
    let mut f = Fake::default();
    let mut elem = img(1, 1);
    elem.elem = 1;
    // binding 0: uint and sint; binding 1: an element (float) and uint; binding 2: uint and a float
    let mut r = [img(0, 1), img(0, 2), img(1, 1), elem, img(2, 1), img(2, 3), img(3, 1)];
    assert_eq!(retype(&mut f, &tab(&[]), false, &mut r, BASE), Some(VARIANT));
    assert_eq!(f.asked, [Masks { um: 0b1000, ..Masks::default() }]);
    assert_eq!(dims(&r), [1, 1, 1, 1, 1, 1, 1 | DIM_UINT]);
}

#[test]
fn a_record_that_already_has_a_class_is_not_retyped_but_gets_the_masks_bit() {
    let mut f = Fake::default();
    let mut r = [img(0, 1), res(what::TEX, VK_DESCRIPTOR_TYPE_SAMPLER, 0, 1)];
    r[1].dim = 1 | DIM_SINT;
    assert_eq!(retype(&mut f, &tab(&[]), false, &mut r, BASE), Some(VARIANT));
    assert_eq!(dims(&r), [1 | DIM_UINT, 1 | DIM_SINT | DIM_UINT]);
}

fn int_image(binding: u16, tid: i32) -> Res {
    let mut x = img(binding, tid);
    x.dim |= DIM_UINT;
    x
}

#[test]
fn integer_images_over_float_textures_read_floats() {
    let mut f = Fake::default();
    // RGBA16F as RG32UI: H4; RG16F as R32UI: H2; R32F as R32UI: cast; RGBA8 as R32UI: kept; a uint texture: its own
    let mut r = [int_image(0, 3), int_image(1, 4), int_image(2, 5), int_image(3, 6), int_image(4, 1)];
    let t = tab(&[(0, 101), (1, 98), (2, 98), (3, 98), (4, 98)]);
    assert_eq!(retype(&mut f, &t, false, &mut r, BASE), Some(VARIANT));
    assert_eq!(f.asked, [Masks { fm: 0b111, h4: 0b001, h2: 0b010, ..Masks::default() }]);
    assert_eq!(dims(&r), [1, 1, 1, 1 | DIM_UINT, 1 | DIM_UINT]);
    // the declared views give the bits of the same size: no variant
    let mut f = Fake::default();
    let mut r = [int_image(1, 4), int_image(2, 5)];
    assert_eq!(retype(&mut f, &t, true, &mut r, BASE), Some(BASE));
}

#[test]
fn a_variant_being_made_skips_and_the_records_stay() {
    let mut f = Fake { answers: vec![(VkPipeline::NULL, true)], ..Fake::default() };
    let mut r = [img(0, 1)];
    assert_eq!(retype(&mut f, &tab(&[]), false, &mut r, BASE), None);
    assert_eq!(dims(&r), [1]);
}

#[test]
fn a_failed_variant_without_floats_is_the_base() {
    let mut f = Fake { answers: vec![(VkPipeline::NULL, false)], ..Fake::default() };
    let mut r = [img(0, 1)];
    assert_eq!(retype(&mut f, &tab(&[]), false, &mut r, BASE), Some(BASE));
    assert_eq!((f.asked.len(), dims(&r)), (1, vec![1]));
}

#[test]
fn a_failed_float_variant_is_retried_without_floats() {
    let t = tab(&[(1, 98)]);
    let mk = || [img(0, 1), int_image(1, 5)];
    // the retry makes it: the floats' records keep their integer class
    let mut f = Fake { answers: vec![(VkPipeline::NULL, false), (VARIANT, false)], ..Fake::default() };
    let mut r = mk();
    assert_eq!(retype(&mut f, &t, false, &mut r, BASE), Some(VARIANT));
    assert_eq!(f.asked, [Masks { um: 1, fm: 2, ..Masks::default() }, Masks { um: 1, ..Masks::default() }]);
    assert_eq!(dims(&r), [1 | DIM_UINT, 1 | DIM_UINT]);
    // the retry is being made
    let mut f = Fake { answers: vec![(VkPipeline::NULL, false), (VkPipeline::NULL, true)], ..Fake::default() };
    assert_eq!(retype(&mut f, &t, false, &mut mk(), BASE), None);
    // the retry fails
    let mut f = Fake { answers: vec![(VkPipeline::NULL, false), (VkPipeline::NULL, false)], ..Fake::default() };
    assert_eq!(retype(&mut f, &t, false, &mut mk(), BASE), Some(BASE));
    // only floats: no retry
    let mut f = Fake { answers: vec![(VkPipeline::NULL, false)], ..Fake::default() };
    assert_eq!(retype(&mut f, &t, false, &mut [int_image(1, 5)], BASE), Some(BASE));
    assert_eq!(f.asked.len(), 1);
}
