use super::kit::*;
use super::*;
use crate::gfx::bind::what;
use crate::gfx::draw::Draw;

const G: VkPipelineBindPoint = VK_PIPELINE_BIND_POINT_GRAPHICS;
const C: VkPipelineBindPoint = VK_PIPELINE_BIND_POINT_COMPUTE;
const L: VkPipelineLayout = VkPipelineLayout(7);
const UB: VkDescriptorType = VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER;
const SB: VkDescriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER;

fn same(s: &mut Set0, d: &Draw, n: usize, delta: bool) -> Push {
    s.same(G, L, &d.writes.w[..n], delta)
}

#[test]
fn a_series_of_pushes() {
    let (mut d, mut s) = (Draw::boxed(), Set0::new());
    buffer(&mut d.writes, 0, UB, 1, 0, 16);
    image(&mut d.writes, 1, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, 2, 3);
    texels(&mut d.writes, 2, 4);
    assert_eq!(same(&mut s, &d, 3, true), Push::All);
    assert_eq!(same(&mut s, &d, 3, true), Push::Skip);
    // one info changed: only that write
    d.writes.bi[0].offset = 8;
    assert_eq!(same(&mut s, &d, 3, true), Push::Delta);
    assert_eq!((s.changed.len(), s.changed[0].dstBinding), (1, 0));
    assert_eq!((s.counts.skip_all, s.counts.push_all, s.counts.delta_w, s.counts.delta_all), (1, 2, 1, 3));
    d.writes.bv[2] = VkBufferView(9);
    assert_eq!(same(&mut s, &d, 3, true), Push::Delta);
    assert_eq!(s.changed[0].dstBinding, 2);
    // another driver pushes all
    d.writes.ii[1].imageView = VkImageView(5);
    assert_eq!(same(&mut s, &d, 3, false), Push::All);
    assert!(s.changed.is_empty());
    assert_eq!(same(&mut s, &d, 3, false), Push::Skip);
    // a type changed: all, and a change found before it is not kept; the memory takes everything
    d.writes.bi[0].offset = 16;
    d.writes.w[1].descriptorType = VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE;
    d.writes.bv[2] = VkBufferView(10);
    assert_eq!(same(&mut s, &d, 3, true), Push::All);
    assert!(s.changed.is_empty());
    assert_eq!(same(&mut s, &d, 3, true), Push::Skip);
    let delta = (s.counts.delta_w, s.counts.delta_all);
    // fewer writes, another layout, a forget: all
    assert_eq!(same(&mut s, &d, 2, true), Push::All);
    assert_eq!(s.same(G, VkPipelineLayout(8), &d.writes.w[..2], true), Push::All);
    assert_eq!(s.same(G, VkPipelineLayout(8), &d.writes.w[..2], true), Push::Skip);
    s.forget(G);
    assert_eq!(s.same(G, VkPipelineLayout(8), &d.writes.w[..2], true), Push::All);
    assert_eq!((s.counts.delta_w, s.counts.delta_all), delta);
    // compute has its own memory
    assert_eq!(s.same(C, VkPipelineLayout(8), &d.writes.w[..2], true), Push::All);
    assert_eq!(s.same(G, VkPipelineLayout(8), &d.writes.w[..2], true), Push::Skip);
    s.forget_all();
    assert_eq!(s.same(C, VkPipelineLayout(8), &d.writes.w[..2], true), Push::All);
    assert_eq!(s.same(G, VkPipelineLayout(8), &d.writes.w[..2], true), Push::All);
}

#[test]
fn an_array_write_empties_the_memory() {
    let (mut d, mut s) = (Draw::boxed(), Set0::new());
    buffer(&mut d.writes, 0, UB, 1, 0, 16);
    buffer(&mut d.writes, 1, UB, 2, 0, 16);
    assert_eq!(same(&mut s, &d, 2, true), Push::All);
    // on the same-shape path
    d.writes.w[1].descriptorCount = 2;
    assert_eq!(same(&mut s, &d, 2, true), Push::All);
    d.writes.w[1].descriptorCount = 1;
    assert_eq!(same(&mut s, &d, 2, true), Push::All);
    assert_eq!(s.counts.push_all, 2);
    // on the filling path
    s.forget(G);
    d.writes.w[1].descriptorCount = 0;
    assert_eq!(same(&mut s, &d, 2, true), Push::All);
    assert!(s.memory[0].is_empty());
    assert_eq!(s.counts.push_all, 2);
}

#[test]
fn a_write_without_info_has_words_of_ones() {
    let (mut d, mut s) = (Draw::boxed(), Set0::new());
    buffer(&mut d.writes, 0, UB, 1, 0, 16);
    d.writes.w[0].pBufferInfo = std::ptr::null();
    assert_eq!(same(&mut s, &d, 1, true), Push::All);
    assert_eq!(s.memory[0], [7, 1, UB as u64 * (1 << 32) + (1 << 48), 1, 1, 1]);
}

#[derive(Default)]
struct Fake {
    log: Vec<String>,
    no_null: bool,
    no_set: bool,
    bindless: u64,
    pfb: u64,
}

impl Api for Fake {
    fn delta_driver(&mut self) -> bool {
        true
    }
    fn null_desc(&mut self) -> bool {
        !self.no_null
    }
    fn placeholder(&mut self, dim: u8, storage: bool) -> VkImageView {
        self.log.push(format!("placeholder {dim} {storage}"));
        VkImageView(if dim == 1 { 100 } else { 0 })
    }
    fn null_buffer(&mut self, storage: bool) -> (VkBuffer, VkDeviceSize) {
        (VkBuffer(if storage { 50 } else { 60 }), 4)
    }
    fn push_set(&mut self, bp: VkPipelineBindPoint, _l: VkPipelineLayout, w: &[VkWriteDescriptorSet]) {
        self.log.push(format!("push {bp} {}", w.len()));
    }
    fn set_alloc(&mut self, l: VkDescriptorSetLayout) -> VkDescriptorSet {
        self.log.push(format!("alloc {}", l.0));
        VkDescriptorSet(u64::from(!self.no_set) * 33)
    }
    fn update_sets(&mut self, w: &[VkWriteDescriptorSet]) {
        self.log.push(format!("update {} {}", w.len(), w[0].dstSet.0));
    }
    fn bind_sets(&mut self, _bp: VkPipelineBindPoint, _l: VkPipelineLayout, first: u32, sets: &[VkDescriptorSet]) {
        self.log.push(format!("bind {first} {:?}", sets.iter().map(|s| s.0).collect::<Vec<_>>()));
    }
    fn pfb_draw(&mut self) {
        self.log.push("pfb".into());
    }
    fn bindless_set(&mut self) -> VkDescriptorSet {
        VkDescriptorSet(self.bindless)
    }
    fn pfb_set(&mut self) -> VkDescriptorSet {
        VkDescriptorSet(self.pfb)
    }
}

#[test]
fn null_images_and_buffers_of_a_written_set() {
    let (mut d, mut f) = (Draw::boxed(), Fake::default());
    let x = &mut d.writes;
    image(x, 0, VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE, 0, 0);
    image(x, 1, VK_DESCRIPTOR_TYPE_STORAGE_IMAGE, 0, 0);
    image(x, 2, VK_DESCRIPTOR_TYPE_SAMPLER, 8, 0);
    image(x, 3, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, 8, 0);
    image(x, 4, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, 8, 9);
    buffer(x, 5, SB, 0, 0, VK_WHOLE_SIZE);
    buffer(x, 6, UB, 0, 0, VK_WHOLE_SIZE);
    buffer(x, 7, UB, 2, 0, 16);
    texels(x, 8, 0);
    x.dim[..9].copy_from_slice(&[1, 1, 1, 16, 1, 0, 0, 0, 0]);
    x.n = 9;
    f.no_null = true;
    no_nulls(x, &mut f);
    assert!(f.log.is_empty());
    assert_eq!(x.bi[5].buffer.0, 0);
    f.no_null = false;
    no_nulls(x, &mut f);
    assert_eq!(f.log, ["placeholder 1 false", "placeholder 1 true", "placeholder 16 false"]);
    let views: Vec<u64> = x.ii[..5].iter().map(|i| i.imageView.0).collect();
    assert_eq!(views, [100, 100, 0, 0, 9]);
    assert_eq!((x.bi[5].buffer.0, x.bi[5].offset, x.bi[5].range), (50, 4, 65536));
    assert_eq!((x.bi[6].buffer.0, x.bi[6].offset, x.bi[6].range), (60, 4, 65536));
    assert_eq!(x.bi[7].range, 16);
    assert_eq!(x.bv[8].0, 0);
}

#[test]
fn pushed_set_written_set_and_the_pool() {
    let (mut d, mut s) = (Draw::boxed(), Set0::new());
    let lay = Layout { layout: L, set0: VkDescriptorSetLayout(3), push: 1, ndesc: 1 };
    let mut f = Fake::default();
    // nothing to push, nothing pushed
    assert!(push(&mut s, &mut f, &mut d.writes, &lay, G, false));
    assert!(f.log.is_empty());
    buffer(&mut d.writes, 0, UB, 1, 0, 16);
    d.writes.n = 1;
    f.bindless = 5;
    f.pfb = 6;
    assert!(push(&mut s, &mut f, &mut d.writes, &lay, G, true));
    assert_eq!(f.log, ["push 0 1", "pfb", "bind 1 [5, 6]"]);
    f.log.clear();
    f.pfb = 0;
    assert!(push(&mut s, &mut f, &mut d.writes, &lay, G, true));
    assert_eq!(f.log, ["pfb", "bind 1 [5]"]);
    f.log.clear();
    f.bindless = 0;
    assert!(push(&mut s, &mut f, &mut d.writes, &lay, G, true));
    assert_eq!(f.log, ["pfb"]);
    // a set: the last push is forgotten, also when no set can be had
    let set = Layout { push: 0, ..lay };
    f.log.clear();
    f.no_set = true;
    assert!(!push(&mut s, &mut f, &mut d.writes, &set, G, true));
    assert_eq!(f.log, ["alloc 3"]);
    assert!(s.memory[0].is_empty());
    f.log.clear();
    f.no_set = false;
    assert!(push(&mut s, &mut f, &mut d.writes, &set, G, false));
    assert_eq!(f.log, ["alloc 3", "update 1 33", "bind 0 [33]"]);
    f.log.clear();
    d.writes.n = 0;
    assert!(push(&mut s, &mut f, &mut d.writes, &set, G, false));
    assert_eq!(f.log, ["alloc 3", "bind 0 [33]"]);
}

struct Walked {
    d: Box<Draw>,
    seen: Vec<(usize, bool)>,
    fail_at: usize,
}

impl Stages for Walked {
    fn walk(&self) -> &Walk {
        &self.d.walk
    }
    fn writes_reset(&mut self) {
        self.d.writes.n = 0;
    }
    fn stage_writes(&mut self, st: usize, s: &Shader, c0: Option<&mut C0At>) -> bool {
        assert_eq!(s.key, st as u64 + 1);
        self.seen.push((st, c0.is_some()));
        st != self.fail_at
    }
}

#[test]
fn the_stages_of_a_draw() {
    let mut x = Walked { d: Draw::boxed(), seen: Vec::new(), fail_at: 99 };
    x.d.writes.n = 4;
    let sh = stages(&[0, 1, 5]);
    let mut c0 = C0At::default();
    x.d.walk.pool[0] = 2; // dynamic handle arrays only
    assert_eq!(collect(&mut x, &sh, true, G, Some(&mut c0)), Some(false));
    assert_eq!(x.seen, [(0, false), (5, true)]);
    assert_eq!(x.d.writes.n, 0);
    x.seen.clear();
    x.d.walk.pool[1] = 3;
    assert_eq!(collect(&mut x, &sh, false, G, None), Some(true));
    assert_eq!(x.seen, [(0, false), (1, false), (5, false)]);
    x.seen.clear();
    x.fail_at = 1;
    assert_eq!(collect(&mut x, &sh, false, G, None), None);
    assert_eq!(x.seen, [(0, false), (1, false)]);
    // a failed walk, unless its stage does not run
    x.fail_at = 99;
    x.seen.clear();
    walked(&mut x.d.walk, 1, &[res(what::BUF, UB, 0)]);
    x.d.walk.n[1] = -1;
    assert_eq!(collect(&mut x, &sh, false, G, None), None);
    assert_eq!(x.seen, [(0, false)]);
    assert!(collect(&mut x, &sh, true, G, None).is_some());
}

#[test]
fn a_geometry_shader_that_writes_is_not_drawn() {
    let mut x = Walked { d: Draw::boxed(), seen: Vec::new(), fail_at: 99 };
    let sh = stages(&[0, 2]);
    assert!(collect(&mut x, &sh, false, G, None).is_some());
    // SAFETY: the test's own shader.
    unsafe { (*sh[2]).gs_fx = 1 };
    assert_eq!(collect(&mut x, &sh, false, G, None), None);
    assert!(collect(&mut x, &sh, false, C, None).is_some());
}
