use super::*;
use std::collections::{HashMap, HashSet};

/// One placed segment: guest `BASE` up is buffer 1, offset 0.
const BASE: u64 = 0x1000_0000;
const SIZE: u64 = 0x1000_0000;
const CB: VkCommandBuffer = VkCommandBuffer(7);

#[derive(Default)]
struct Fake {
    recs: HashMap<i32, (u64, u64, VkFormat, u32)>,
    buffers: HashMap<i32, (u64, u32, i32)>,
    /// GPU writes: (lo, hi, seq).
    writes: Vec<(u64, u64, u64)>,
    seq: u64,
    pending: Vec<(u64, u64)>,
    dirty: HashSet<u64>,
    dirty_asked: u32,
    scratch: Vec<Vec<u8>>,
    no_scratch: bool,
    no_view: bool,
    fail_view_once: bool,
    views: u64,
    /// (buffer, offset, range) of every view made.
    made: Vec<(u64, u64, u64)>,
    destroyed: Vec<(u64, u64)>,
    log: Vec<&'static str>,
    gw_tbuf: Vec<(u64, u64)>,
    generation: u64,
    img_pending: u32,
    img_noview: bool,
}

impl Api for Fake {
    fn tbuf_rec(&mut self, tid: i32, _want: i32, _storage: bool) -> Option<(u64, u64, VkFormat, u32)> {
        self.recs.get(&tid).copied()
    }
    fn desc(&mut self, _tid: i32) -> String {
        self.log.push("desc");
        String::new()
    }
    fn buffer(&mut self, tid: i32) -> Option<(u64, u32, i32)> {
        self.log.push("buffer");
        self.buffers.get(&tid).copied()
    }
    /// Format 1: 4-byte float. 2: 4-byte uint.
    fn fmt(&mut self, f: i32) -> Option<TexelFmt> {
        Some(TexelFmt { bw: 1, bh: 1, kind: if f == 2 { 1 } else { 0 }, bpb: 4 })
    }
    fn limits(&mut self) -> Limits {
        Limits { align: 64, max_elems: 1000, max_2d: 2 }
    }
    fn addr_run(&mut self, addr: u64, _n: u64) -> (u64, VkBuffer, VkDeviceSize) {
        if (BASE..BASE + SIZE).contains(&addr) {
            (BASE + SIZE - addr, VkBuffer(1), addr - BASE)
        } else {
            (0, VkBuffer::NULL, 0)
        }
    }
    fn tbuf_pending(&mut self, addr: u64, n: u64) -> bool {
        let end = addr.saturating_add(n);
        self.pending.iter().any(|&(lo, hi)| lo < end && hi > addr)
    }
    fn gw_seq(&mut self) -> u64 {
        self.seq
    }
    fn gw_since(&mut self, addr: u64, n: u64, seq: u64) -> bool {
        self.writes.iter().any(|&(lo, hi, s)| s > seq && lo < addr + n && hi > addr)
    }
    fn gw_read(&mut self, _addr: u64, _out: &mut [u8]) -> bool {
        false
    }
    fn gw_tbuf(&mut self, addr: u64, n: u64) {
        self.gw_tbuf.push((addr, n));
    }
    fn mem_gen(&mut self) -> u64 {
        self.generation
    }
    fn fence_last(&mut self) -> u64 {
        40
    }
    fn frame(&mut self) -> u64 {
        0
    }
    fn scratch(&mut self, n: u64, _align: u64) -> Option<Span> {
        if self.no_scratch {
            return None;
        }
        self.scratch.push(vec![0; n as usize]);
        let ptr = self.scratch.last_mut()?.as_mut_ptr();
        Some(Span { buf: VkBuffer(1000 + self.scratch.len() as u64), ptr, off: 0 })
    }
    fn create_view(&mut self, buf: VkBuffer, _fmt: VkFormat, off: u64, range: u64) -> Option<VkBufferView> {
        if std::mem::take(&mut self.fail_view_once) || self.no_view {
            return None;
        }
        self.views += 1;
        self.made.push((buf.0, off, range));
        Some(VkBufferView(self.views))
    }
    fn destroy_view_after(&mut self, fence: u64, v: VkBufferView) {
        self.destroyed.push((fence, v.0));
    }
    fn barrier(&mut self, _cb: VkCommandBuffer) {
        self.log.push("barrier");
    }
    fn copy(&mut self, _cb: VkCommandBuffer, _src: VkBuffer, _dst: VkBuffer, _r: VkBufferCopy) {
        self.log.push("copy");
    }
    fn disp_settle(&mut self, _cb: VkCommandBuffer) {
        self.log.push("settle");
    }
    fn dirty_now(&mut self) -> u64 {
        self.log.push("now");
        5
    }
    fn dirty_protect(&mut self, _addr: u64, _n: u64) {
        self.log.push("protect");
    }
    fn dirty_since(&mut self, addr: u64, _n: u64, _stamp: u64) -> bool {
        self.dirty_asked += 1;
        self.dirty.contains(&addr)
    }
    fn img_pending(&mut self, _tid: i32, _dim: u8) -> bool {
        if self.img_pending > 0 {
            self.img_pending -= 1;
            true
        } else {
            false
        }
    }
    fn img_refresh(&mut self, _tid: i32, _dim: u8, _cb: VkCommandBuffer) {
        self.log.push("refresh");
    }
    fn img_view(&mut self, _tid: i32, _dim: u8) -> bool {
        !self.img_noview
    }
    fn id_view(&mut self, _tid: i32, _cb: VkCommandBuffer, _dim: u8) {
        self.log.push("id_view");
    }
}

fn res(flags: u8) -> Res {
    Res { what: 0, desc: 0, flags, dim: 0, binding: 3, elem: 0, bank: 0, tid: 0, sid: 0, addr: 0, size: 0 }
}

fn bind(t: &mut Texel, f: &mut Fake, sub: u64, tid: i32, storage: bool, flags: u8) -> u64 {
    let ub = Ubq::new();
    let ctx = Ctx { cb: CB, tbs_sub: sub, ub: &ub };
    t.view(f, &ctx, 0xabc, tid, &res(flags), storage, |_, _| true).0
}

fn one(addr: u64, bytes: u64) -> Fake {
    let mut f = Fake::default();
    f.recs.insert(1, (addr, bytes, 9, 4));
    f
}

#[test]
fn a_read_only_buffer_is_copied_once_a_submission() {
    let (mut t, mut f) = (Texel::new(), one(BASE, 256));
    let a = bind(&mut t, &mut f, 2, 1, false, 0);
    assert_eq!(bind(&mut t, &mut f, 2, 1, false, 0), a);
    assert_eq!(bind(&mut t, &mut f, 2, 1, false, 0), a);
    assert_eq!(f.made, [(1001, 0, 256)]);
    assert_eq!(f.destroyed, [(41, a)]);
    // the range was protected once, stamped before; its writes not asked in the same submission
    assert_eq!(f.log, ["now", "protect"]);
    assert_eq!(f.dirty_asked, 0);
    t.sub_begin();
    let b = bind(&mut t, &mut f, 3, 1, false, 0);
    assert_ne!(a, b);
    assert_eq!(f.made.len(), 2);
    assert_eq!(f.dirty_asked, 1);
    assert_eq!((t.counts.copies, t.counts.hits, t.counts.bytes), (2, 2, 512));
}

#[test]
fn a_gpu_write_replaces_the_copy_in_its_place() {
    let (mut t, mut f) = (Texel::new(), one(BASE, 256));
    let a = bind(&mut t, &mut f, 2, 1, false, 0);
    f.seq = 1;
    f.writes.push((BASE + 16, BASE + 20, 1));
    let b = bind(&mut t, &mut f, 2, 1, false, 0);
    assert_ne!(a, b);
    assert_eq!(t.copy_n, 1);
    assert_eq!(t.copies.iter().filter(|c| !c.v.is_null()).count(), 1);
    assert_eq!(bind(&mut t, &mut f, 2, 1, false, 0), b);
    assert_eq!((t.counts.copies, t.counts.hits), (2, 1));
    assert_eq!(t.watch.gpu_writes, 1);
}

#[test]
fn a_full_copy_table_is_reset() {
    let (mut t, mut f) = (Texel::new(), Fake::default());
    for i in 0..800 {
        f.recs.insert(i, (BASE + i as u64 * 0x1000, 256, 9, 4));
    }
    let first: Vec<u64> = (0..800).map(|i| bind(&mut t, &mut f, 2, i, false, 0)).collect();
    assert_eq!(t.counts.copies, 800);
    // 768 kept, then the reset and the other 32
    assert_eq!(t.copy_n, 32);
    assert_eq!(t.copy_gen, 2);
    assert_eq!(bind(&mut t, &mut f, 2, 799, false, 0), first[799]);
    assert_eq!(bind(&mut t, &mut f, 2, 768, false, 0), first[768]);
    assert_ne!(bind(&mut t, &mut f, 2, 0, false, 0), first[0]);
}

#[test]
fn a_wrapped_generation_clears_the_copies() {
    let (mut t, mut f) = (Texel::new(), one(BASE, 256));
    t.copy_gen = u64::MAX;
    bind(&mut t, &mut f, 2, 1, false, 0);
    t.sub_begin();
    assert_eq!((t.copy_gen, t.copy_n), (1, 0));
    assert!(t.copies.iter().all(|c| c.v.is_null()));
}

#[test]
fn a_quiet_range_is_viewed_in_place_until_it_is_written() {
    let (mut t, mut f) = (Texel::new(), one(BASE + 128, 256));
    for sub in 1..=8 {
        t.sub_begin();
        bind(&mut t, &mut f, sub, 1, false, 0);
        assert!(f.made.last().unwrap().0 > 1000, "submission {sub} copies");
    }
    t.sub_begin();
    bind(&mut t, &mut f, 9, 1, false, 0);
    assert_eq!(f.made.last(), Some(&(1, 128, 256)));
    assert_eq!((t.watch.found_static, t.watch.placed), (1, 1));
    f.dirty.insert(BASE + 128);
    t.sub_begin();
    bind(&mut t, &mut f, 10, 1, false, 0);
    assert!(f.made.last().unwrap().0 > 1000);
    assert_eq!((t.watch.back, t.watch.placed), (1, 1));
}

#[test]
fn a_range_written_four_times_is_refilled() {
    let (mut t, mut f) = (Texel::new(), one(BASE, 256));
    f.dirty.insert(BASE);
    for sub in 1..=5 {
        bind(&mut t, &mut f, sub, 1, false, 0);
    }
    assert_eq!(t.watch.refilled, 1);
    // the first protection and one after each of three writes
    assert_eq!(f.log.iter().filter(|&&l| l == "protect").count(), 4);
}

#[test]
fn a_deferred_update_over_a_range_is_a_gpu_write() {
    let (mut t, mut f) = (Texel::new(), one(BASE, 256));
    let mut ub = Ubq::new();
    ub.defer(BASE + 8, &[1; 4]);
    for sub in 1..=2 {
        let ctx = Ctx { cb: CB, tbs_sub: sub, ub: &ub };
        t.view(&mut f, &ctx, 1, 1, &res(0), false, |_, _| true);
    }
    assert_eq!(t.watch.gpu_writes, 1);
}

#[test]
fn a_dispatch_reads_stored_buffers_through_gpu_copies() {
    let mut t = Texel::new();
    let mut f = Fake::default();
    f.recs.insert(1, (BASE + 8, 256, 9, 4));
    f.recs.insert(2, (BASE + 0x1008, 8000, 9, 4));
    f.pending.push((BASE, BASE + 0x10000));
    t.set_dispatch(true);
    bind(&mut t, &mut f, 2, 1, false, 0);
    bind(&mut t, &mut f, 2, 2, false, 0);
    assert_eq!(f.log, ["barrier", "copy", "copy"]);
    // 2000 elements are cut to the device's 1000
    assert_eq!(f.made, [(1001, 0, 256), (1002, 0, 4000)]);
    t.gcopy_end(&mut f, CB);
    t.gcopy_end(&mut f, CB);
    assert_eq!(f.log, ["barrier", "copy", "copy", "barrier"]);
    // an aligned one is viewed where it is, after the pending dispatch barrier
    f.log.clear();
    f.recs.insert(3, (BASE + 64, 256, 9, 4));
    bind(&mut t, &mut f, 2, 3, false, 0);
    assert_eq!(f.log, ["settle"]);
    assert_eq!(f.made.last(), Some(&(1, 64, 256)));
    assert_eq!(t.gw_seen.len(), 2);
}

#[test]
fn without_scratch_an_unaligned_stored_buffer_is_empty() {
    let (mut t, mut f) = (Texel::new(), one(BASE + 8, 256));
    f.pending.push((BASE, BASE + 0x1000));
    t.set_dispatch(true);
    f.no_scratch = true;
    let ub = Ubq::new();
    let ctx = Ctx { cb: CB, tbs_sub: 2, ub: &ub };
    assert_eq!(t.view(&mut f, &ctx, 1, 1, &res(0), false, |_, _| true).0, 0);
    assert!(!t.gcopy);
    assert!(f.log.is_empty());
    assert_eq!(t.no_view, 1);
}

#[test]
fn in_a_draw_a_stored_unaligned_buffer_takes_the_cpu_copy() {
    let (mut t, mut f) = (Texel::new(), one(BASE + 8, 256));
    f.pending.push((BASE, BASE + 0x1000));
    assert_ne!(bind(&mut t, &mut f, 2, 1, false, 0), 0);
    assert!(f.log.is_empty());
    assert_eq!(f.made, [(1001, 0, 256)]);
}

#[test]
fn a_failed_copy_of_a_viewable_buffer_views_it_in_place() {
    let (mut t, mut f) = (Texel::new(), one(BASE, 256));
    f.no_scratch = true;
    assert_ne!(bind(&mut t, &mut f, 2, 1, false, 0), 0);
    assert_eq!(f.made, [(1, 0, 256)]);
}

#[test]
fn reasons_for_a_null_view() {
    let mut t = Texel::new();
    let mut f = Fake::default();
    // no buffer texture: said unless the element is of a dynamic array
    assert_eq!(bind(&mut t, &mut f, 2, 1, false, 0x80), 0);
    assert_eq!((t.no_tbuf, f.log.len()), (0, 0));
    assert_eq!(bind(&mut t, &mut f, 2, 1, false, 0), 0);
    assert_eq!((t.no_tbuf, f.log.clone()), (1, vec!["desc"]));
    // storage outside placed memory, and at an offset the device cannot view
    f.recs.insert(2, (0x100, 256, 9, 4));
    f.recs.insert(3, (BASE + 8, 256, 9, 4));
    assert_eq!(bind(&mut t, &mut f, 2, 2, true, 1), 0);
    assert_eq!(bind(&mut t, &mut f, 2, 3, true, 1), 0);
    assert_eq!(t.no_view, 2);
    assert!(f.gw_tbuf.is_empty());
    // the view cannot be made
    f.recs.insert(4, (BASE, 256, 9, 4));
    f.no_view = true;
    assert_eq!(bind(&mut t, &mut f, 2, 4, true, 0), 0);
    assert_eq!(t.view_n, 0);
}

#[test]
fn a_store_is_noted_only_for_a_shader_that_writes() {
    let (mut t, mut f) = (Texel::new(), one(BASE, 8000));
    bind(&mut t, &mut f, 2, 1, true, 0);
    bind(&mut t, &mut f, 2, 1, true, 4);
    assert!(f.gw_tbuf.is_empty());
    bind(&mut t, &mut f, 2, 1, true, 1);
    bind(&mut t, &mut f, 2, 1, true, 2);
    assert_eq!(f.gw_tbuf, [(BASE, 4000), (BASE, 4000)]);
    // one view for all four
    assert_eq!(f.made, [(1, 0, 4000)]);
}

#[test]
fn the_views_start_again_when_full_or_the_memory_changes() {
    let (mut t, mut f) = (Texel::new(), Fake::default());
    for i in 0..1793 {
        f.recs.insert(i, (BASE + i as u64 * 0x1000, 256, 9, 4));
    }
    for i in 0..1792 {
        bind(&mut t, &mut f, 2, i, true, 0);
    }
    assert_eq!((t.view_n, t.counts.restarts, f.destroyed.len()), (1792, 0, 0));
    bind(&mut t, &mut f, 2, 1792, true, 0);
    assert_eq!((t.view_n, t.counts.restarts, f.destroyed.len()), (1, 1, 1792));
    assert!(f.destroyed.iter().all(|d| d.0 == 41));
    f.generation = 1;
    bind(&mut t, &mut f, 2, 1792, true, 0);
    // a new generation is not counted as a restart
    assert_eq!((t.view_n, t.counts.restarts, f.destroyed.len()), (1, 1, 1793));
    assert_eq!(t.counts.made, 1794);
}

#[test]
fn the_statistics_line_counts_since_the_last() {
    let (mut t, mut f) = (Texel::new(), Fake::default());
    let empty = "texel buffers per frame: 0.0 views made in place (table started again 0.00 times), 0.0 copies of the CPU's bytes (0.00 MB), 0.0 bindings of a copy made earlier in the submission";
    assert_eq!(t.stats(2.0), empty);
    f.recs.insert(1, (BASE, 256, 9, 4));
    bind(&mut t, &mut f, 2, 1, false, 0);
    bind(&mut t, &mut f, 2, 1, false, 0);
    assert_eq!(
        t.stats(2.0),
        "texel buffers per frame: 0.0 views made in place (table started again 0.00 times), 0.5 copies of the CPU's bytes (0.00 MB), 0.5 bindings of a copy made earlier in the submission; tbuf static: 0.0 bindings in place, 1 ranges watched, 0 static, 0 back to copies after a CPU or GPU write, 0 refilled (copied), 0 GPU writes seen, 0 not watched (table full), table rebuilt 0 times (0 ranges dropped)"
    );
    assert!(t.stats(2.0).starts_with(empty));
}

#[test]
fn an_image_reads_the_gpu_copy_only_over_pending_stores() {
    let (mut t, mut f) = (Texel::new(), Fake::default());
    f.buffers.insert(1, (BASE, 100, 1));
    // nothing stored anywhere: the texture is not even looked at
    assert!(!t.img_gpu(&mut f, 1, 1));
    assert!(f.log.is_empty());
    f.pending.push((BASE, BASE + 4));
    // the draw's first answer holds
    assert!(!t.img_gpu(&mut f, 1, 1));
    t.img_reset();
    assert!(t.img_gpu(&mut f, 1, 1));
    // another class (uint binding, float format), an array, 3D: no
    assert!(!t.img_gpu(&mut f, 1, 1 | 128));
    assert!(!t.img_gpu(&mut f, 1, 1 | 8));
    assert!(!t.img_gpu(&mut f, 1, 2));
    // uint format on a uint binding: yes
    f.buffers.insert(2, (BASE, 100, 2));
    assert!(t.img_gpu(&mut f, 2, 128));
    // off the texel grid, too tall for the device's 2D images (2 rows), not placed
    f.buffers.insert(3, (BASE + 2, 100, 1));
    f.buffers.insert(4, (BASE, 2 * 16384 + 1, 1));
    f.buffers.insert(5, (BASE, 2 * 16384, 1));
    f.buffers.insert(6, (0x100, 100, 1));
    f.pending.push((0x100, 0x104));
    assert!(!t.img_gpu(&mut f, 3, 1));
    assert!(!t.img_gpu(&mut f, 4, 1));
    assert!(t.img_gpu(&mut f, 5, 1));
    assert!(!t.img_gpu(&mut f, 6, 1));
    assert_eq!(t.img_seen, [BASE, BASE + 2, 0x100]);
}

#[test]
fn the_gpu_copy_is_bound_once_made() {
    let (mut t, mut f) = (Texel::new(), Fake::default());
    f.buffers.insert(1, (BASE, 100, 1));
    f.pending.push((BASE, BASE + 4));
    assert!(t.img_gpu(&mut f, 1, 1));
    f.log.clear();
    assert!(!t.img_bound(1, 1));
    // dry: needed, nothing recorded
    f.img_pending = 1;
    assert!(t.img_make(&mut f, CB, 1, 1, true));
    assert!(f.log.is_empty() && !t.img_bound(1, 1));
    f.img_pending = 1;
    assert!(t.img_make(&mut f, CB, 1, 1, false));
    assert_eq!(f.log, ["refresh"]);
    assert!(t.img_bound(1, 1));
    // current: nothing to do, and it is fresh
    t.img_reset();
    assert!(t.img_gpu(&mut f, 1, 1));
    assert!(!t.img_make(&mut f, CB, 1, 1, false));
    assert!(t.img_bound(1, 1));
}

#[test]
fn without_a_current_copy_the_row_image_is_made() {
    for (pending, noview) in [(2, false), (1, true)] {
        let (mut t, mut f) = (Texel::new(), Fake::default());
        f.buffers.insert(1, (BASE, 100, 1));
        f.pending.push((BASE, BASE + 4));
        assert!(t.img_gpu(&mut f, 1, 1));
        f.log.clear();
        f.img_pending = pending;
        f.img_noview = noview;
        assert!(t.img_make(&mut f, CB, 1, 1, false));
        assert_eq!(f.log, ["refresh", "id_view"]);
        assert!(!t.img_bound(1, 1));
    }
}

#[test]
fn a_failed_gpu_copy_falls_to_the_cpu_s() {
    let (mut t, mut f) = (Texel::new(), one(BASE + 8, 256));
    f.pending.push((BASE, BASE + 0x1000));
    t.set_dispatch(true);
    f.fail_view_once = true;
    assert_ne!(bind(&mut t, &mut f, 2, 1, false, 0), 0);
    assert!(f.log.is_empty() && !t.gcopy);
    assert_eq!(f.made, [(1002, 0, 256)]);
    assert_eq!(t.counts.copies, 1);
}
