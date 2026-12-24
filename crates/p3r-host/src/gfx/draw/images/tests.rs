use super::*;
use crate::gfx::draw::push::kit::*;
use crate::gfx::draw::Draw;

const CIS: VkDescriptorType = VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER;
const SI: VkDescriptorType = VK_DESCRIPTOR_TYPE_STORAGE_IMAGE;

/// Texture IDs: 1 is pending, 2 has storage pending, 3 and 4 are buffer textures the GPU copies, 9 is made.
#[derive(Default)]
struct Fake {
    log: Vec<String>,
    no_tbuf: bool,
    table: Vec<i32>,
    unmade: i32,
}

impl Api for Fake {
    fn tbuf_pending(&mut self) -> bool {
        !self.no_tbuf
    }
    fn is_buffer(&mut self, tid: i32) -> bool {
        tid == 3 || tid == 4
    }
    fn img_gpu(&mut self, _tid: i32, _dim: u8) -> bool {
        true
    }
    fn img_make(&mut self, tid: i32, _dim: u8, dry: bool) -> bool {
        self.log.push(format!("copy {tid} {dry}"));
        true
    }
    fn pending(&mut self, tid: i32, _dim: u8) -> bool {
        tid == 1
    }
    fn storage_pending(&mut self, tid: i32) -> bool {
        tid == 2
    }
    fn view(&mut self, tid: i32, _dim: u8, storage: i32) {
        self.log.push(format!("view {tid} {storage}"));
    }
    fn table_ids(&mut self, st: usize, _s: &Shader, ids: &mut [i32; 512], dim: &mut u8) -> usize {
        self.log.push(format!("table {st}"));
        ids[..self.table.len()].copy_from_slice(&self.table);
        *dim = 3;
        self.table.len()
    }
    fn premake(&mut self, tid: i32, dim: u8, dry: bool) -> bool {
        self.log.push(format!("premake {tid} {dim} {dry}"));
        tid == self.unmade
    }
}

fn draw(res_: &[Res]) -> Box<Draw> {
    let mut d = Draw::boxed();
    walked(&mut d.walk, 1, res_);
    d
}

#[test]
fn pending_storage_and_buffer_textures() {
    let mut rw = res(what::IMG, SI, 2);
    rw.flags = 1;
    let d = draw(&[
        res(what::TEX, CIS, 9),
        res(what::TEX, CIS, 1),
        res(what::IMG, SI, 2),
        rw,
        res(what::TEX, CIS, 2), // storage pending only matters to an image
        res(what::TEX, CIS, 3),
        res(what::IMG, CIS, 4), // the GPU's copy, not a sampled binding: nothing
        res(what::TBUF, CIS, 1),
        res(what::TEX, VK_DESCRIPTOR_TYPE_UNIFORM_TEXEL_BUFFER, 1),
        res(what::TEX, VK_DESCRIPTOR_TYPE_STORAGE_TEXEL_BUFFER, 1),
        res(what::TEX, CIS, 0),
    ]);
    let sh = stages(&[1]);
    let mut f = Fake::default();
    assert!(make(&mut f, &d.walk, &sh, false));
    assert_eq!(f.log, ["view 1 0", "view 2 3", "view 2 1", "copy 3 false"]);
    f.log.clear();
    assert!(make(&mut f, &d.walk, &sh, true));
    assert!(f.log.is_empty());
    // without pending buffer stores a buffer texture is as any other
    f.no_tbuf = true;
    assert!(make(&mut f, &d.walk, &sh, false));
    assert_eq!(f.log, ["view 1 0", "view 2 3", "view 2 1"]);
    // a storage image on a buffer texture does not read the copy
    f.log.clear();
    f.no_tbuf = false;
    let d = draw(&[res(what::IMG, SI, 3)]);
    assert!(!make(&mut f, &d.walk, &sh, false));
    assert!(f.log.is_empty());
    // a dry run stops at the copy
    let d = draw(&[res(what::TEX, CIS, 3), res(what::TEX, CIS, 4)]);
    assert!(make(&mut f, &d.walk, &sh, true));
    assert_eq!(f.log, ["copy 3 true"]);
}

#[test]
fn the_pool_s_table_entries() {
    let mut d = draw(&[res(what::TEX, CIS, 9)]);
    let sh = stages(&[1]);
    let mut f = Fake { table: vec![5, 6], unmade: 6, ..Fake::default() };
    assert!(!make(&mut f, &d.walk, &sh, false));
    d.walk.pool[1] = 2;
    assert!(!make(&mut f, &d.walk, &sh, false));
    assert!(f.log.is_empty());
    d.walk.pool[1] = 1;
    assert!(make(&mut f, &d.walk, &sh, false));
    assert_eq!(f.log, ["table 1", "premake 5 3 false", "premake 6 3 false"]);
    f.log.clear();
    f.unmade = 5;
    assert!(make(&mut f, &d.walk, &sh, true));
    assert_eq!(f.log, ["table 1", "premake 5 3 true"]);
    // a stage with no shader is not looked at
    f.log.clear();
    assert!(!make(&mut f, &d.walk, &stages(&[0]), false));
    assert!(f.log.is_empty());
}

#[test]
fn sampled_images_and_their_ids() {
    let d = draw(&[
        res(what::IMG, SI, 1),
        res(what::TEX, VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE, 1),
        res(what::TEX, CIS, 3),
        res(what::TBUF, CIS, 1),
        res(what::TEX, CIS, 9),
    ]);
    let sh = stages(&[1]);
    let mut f = Fake::default();
    assert!(make_sampled(&mut f, &d.walk, &sh, false));
    assert_eq!(f.log, ["view 1 0"]);
    f.log.clear();
    assert!(make_sampled(&mut f, &d.walk, &sh, true));
    assert!(f.log.is_empty());
    let d2 = draw(&[res(what::TEX, CIS, 9)]);
    assert!(!make_sampled(&mut f, &d2.walk, &sh, false));
    let mut ids = vec![77];
    sampled_ids(&d.walk, &sh, &mut ids);
    assert_eq!(ids, [1, 3, 9]);
    sampled_ids(&d.walk, &stages(&[0]), &mut ids);
    assert!(ids.is_empty());
}

#[derive(Default)]
struct Bc {
    log: Vec<String>,
    none: bool,
    on: bool,
    pending: bool,
}

impl BcApi for Bc {
    fn any_pending(&mut self) -> bool {
        !self.none
    }
    fn sampled_ids(&mut self) -> Vec<i32> {
        self.log.push("ids".into());
        vec![4]
    }
    fn done(&mut self, _ids: Vec<i32>) {}
    fn pass_colors(&mut self) -> (bool, [*mut Img; 8], usize) {
        (self.on, [std::ptr::null_mut(); 8], 2)
    }
    fn reads_pending(&mut self, ids: &[i32], keep: &[*mut Img]) -> bool {
        self.log.push(format!("pending? {ids:?} keep {}", keep.len()));
        self.pending
    }
    fn rp_end(&mut self) {
        self.log.push("end".into());
    }
    fn flush_reads(&mut self, ids: &[i32], at: &str) {
        self.log.push(format!("flush {ids:?} {at}"));
    }
}

#[test]
fn alias_copies_before_a_read() {
    let mut b = Bc { none: true, ..Bc::default() };
    bc_reads(&mut b, true, "draw");
    assert!(b.log.is_empty());
    b.none = false;
    b.on = true;
    bc_reads(&mut b, true, "draw");
    assert_eq!(b.log, ["ids", "pending? [4] keep 2"]);
    b.log.clear();
    b.pending = true;
    bc_reads(&mut b, false, "draw");
    assert_eq!(b.log, ["ids", "pending? [4] keep 0", "end", "flush [4] draw"]);
    b.log.clear();
    b.on = false;
    bc_reads(&mut b, true, "dispatch");
    assert_eq!(b.log, ["ids", "pending? [4] keep 0", "flush [4] dispatch"]);
}
