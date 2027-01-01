//! The images of buffer textures over memory a shader stored into through a storage texel buffer, within the
//! submission. The stores go to the guest memory itself; a reader through the pool's table samples an image
//! of the buffer, which was only uploaded again once the work was done ([`super::prepare`]). Unreal's
//! particle sort writes its order and draws by it in the same frame: the images take the bytes from the
//! memory on the GPU before the next shader that may read them.

use super::barrier;
use super::cache::{self, Cache};
use super::first;
use super::gwlog;
use super::own;
use super::plan;
use super::sys;
use crate::gfx::tex_layout::TARGET_BUFFER;
use crate::gfx::vka::tex::Img;
use crate::gfx::vk::*;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// Ranges stored into and not yet looked at, read without the lock.
static ANY: AtomicBool = AtomicBool::new(false);
/// One of them because an image over it was uploaded since: its reader may be the very next command.
static LATE: AtomicBool = AtomicBool::new(false);
/// The game recorded a barrier since the first of them: work after it may read what was stored.
static BARRIER: AtomicBool = AtomicBool::new(false);

/// Memory a shader may have stored into, and the newest GPU write when it was bound: a write recorded later
/// may not be in the memory yet when the images are copied.
#[derive(Clone, Copy)]
struct Range {
    lo: u64,
    n: u64,
    seq: u64,
    /// Bound as the buffer texture itself: an image of just this memory is replaced whatever it holds.
    view: bool,
}

#[derive(Default)]
pub struct State {
    /// Since the last [`flush`].
    wrote: Vec<Range>,
    /// Where the live buffer images start, sorted, and the largest one's bytes, as of a frame.
    starts: Vec<u64>,
    /// The starts of those made since.
    fresh: Vec<u64>,
    longest: u64,
    at: u64,
    /// Images copied, their bytes and the flushes that copied any: in all, and at the last line.
    n: u64,
    bytes: u64,
    flushes: u64,
    /// Dispatches that read the pool while a store of the same shader waited, without a barrier of the game.
    kept: u64,
    said: (u64, u64, u64, u64),
}

impl State {
    /// `im` joined the live images.
    pub fn added(&mut self, im: *mut Img) {
        // SAFETY: im is a live image.
        unsafe {
            if (*im).d.target == TARGET_BUFFER && !(*im).mem.is_null() {
                self.fresh.push((*im).mem as u64);
                self.longest = self.longest.max((*im).L.size as u64);
            }
        }
        if self.fresh.len() > 4096 {
            // nothing was stored for long: made again at the next look
            self.fresh.clear();
            self.at = u64::MAX;
        }
    }
}

fn on() -> bool {
    crate::vka_env!("DM_VK_TBUF_REFRESH", 1) != 0
}

/// Whether this frame is one `DM_VK_PART_TRACE` writes down whole: every n-th; 0, the default: none.
pub fn traced() -> bool {
    let n = crate::vka_env!("DM_VK_PART_TRACE", 0);
    n > 0 && sys::frame() % n as u64 == 0
}

/// A shader may store into `n` bytes at `addr` through a storage texel buffer or a storage buffer.
/// `view`: as a buffer texture, whose range is its own.
pub fn wrote(addr: u64, n: u64, view: bool) {
    if n != 0 && on() {
        note(&mut cache::lock(), addr, n, view);
    }
}

fn note(c: &mut Cache, lo: u64, n: u64, view: bool) {
    let seq = gwlog::GW.seq();
    match c.refresh.wrote.iter_mut().find(|r| r.lo == lo && r.n == n && r.view == view) {
        Some(r) => r.seq = seq,
        None => c.refresh.wrote.push(Range { lo, n, seq, view }),
    }
    ANY.store(true, Relaxed);
}

/// Buffer image `im` was uploaded from the bytes the CPU sees. Those of a store that is not done are not
/// among them: the image is copied from the memory before its next reader too.
pub fn uploaded(c: &mut Cache, im: *mut Img) {
    // SAFETY: im is a live image.
    let (mem, n) = unsafe { ((*im).mem as u64, (*im).L.size as u64) };
    if mem == 0 || !gwlog::GW.may_tbuf(mem, n) || !on() || !c.gw.tbuf_pending(mem, n) {
        return;
    }
    note(c, mem, n, false);
    LATE.store(true, Relaxed);
}

/// The game's barrier, or a pass, whose draws may store.
pub fn barrier() {
    BARRIER.store(true, Relaxed);
}

/// Whether one was recorded since the images were last looked at. `DM_VK_TBUF_REFRESH=2`: always, to compare.
pub fn after_barrier() -> bool {
    if BARRIER.load(Relaxed) || crate::vka_env!("DM_VK_TBUF_REFRESH", 1) == 2 {
        return true;
    }
    if ANY.load(Relaxed) {
        cache::lock().refresh.kept += 1;
    }
    false
}

/// Whether an image was uploaded over a store that is not done: a pass that is open must end first.
pub fn late() -> bool {
    LATE.load(Relaxed) && ANY.load(Relaxed)
}

/// [`flush`] when an image was uploaded over such a store since the last one.
pub fn flush_late(cb: VkCommandBuffer) {
    if LATE.load(Relaxed) {
        flush(cb);
    }
}

/// Before work that may read what was stored: the images over it are copied from the memory. While a pass
/// is open nothing can be copied and the ranges wait for its end.
pub fn flush(cb: VkCommandBuffer) {
    if cb.is_null() || sys::rp_is_open() {
        return;
    }
    BARRIER.store(false, Relaxed);
    if !ANY.load(Relaxed) {
        return;
    }
    ANY.store(false, Relaxed);
    LATE.store(false, Relaxed);
    let mut own = Vec::new();
    {
        let mut c = cache::lock();
        let wrote = std::mem::take(&mut c.refresh.wrote);
        let mut copied = false;
        for (im, span) in over(&mut c, &wrote) {
            // SAFETY: im is a live image.
            let shared = unsafe { (*im).m.z() };
            copy(&mut c, im, span, cb, &mut copied);
            // SAFETY: as above.
            if shared && unsafe { !(*im).m.z() } {
                // SAFETY: as above; held until its slots are written.
                unsafe { (*im).holds += 1 };
                own.push(im);
            }
        }
        if copied {
            // for every reader after them
            ordered(cb, barrier::COPIES_TO_ALL);
            c.refresh.flushes += 1;
        }
        say(&mut c.refresh);
    }
    // the pool's table still names the shared memory it had
    for im in own {
        own::slots_now(im);
        cache::lock().unhold(im);
    }
}

/// One of the two barriers around the copies.
fn ordered(cb: VkCommandBuffer, s: barrier::Scope) {
    if sys::bar_scope() {
        sys::scoped_barrier(cb, s);
    } else {
        sys::full_barrier_for(cb, barrier::Why::Refresh);
    }
}

/// The cost, a line each 600 frames.
fn say(s: &mut State) {
    let now = sys::frame();
    let (at, n, bytes, flushes) = s.said;
    if now < at.wrapping_add(600) {
        return;
    }
    if at != 0 {
        let per = |a: u64, b: u64| (a - b) as f64 / (now - at) as f64;
        sys::log(&format!(
            "buffer textures copied from the memory shaders stored into, per frame: {:.1} images, {:.2} MiB, {:.1} times with two barriers; {} dispatches read the pool after a store of their own shader without a barrier",
            per(s.n, n),
            per(s.bytes, bytes) / 1048576.0,
            per(s.flushes, flushes),
            s.kept
        ));
    }
    s.said = (now, s.n, s.bytes, s.flushes);
}

/// The images over the ranges, each once, with the part of the memory they touch and the oldest one's
/// sequence number.
fn over(c: &mut Cache, wrote: &[Range]) -> Vec<(*mut Img, Range)> {
    let now = sys::frame();
    if c.refresh.at != now {
        // once a frame: where images start other than where a store does. The addresses only, the images are
        // looked up again.
        c.refresh.at = now;
        let (mut starts, mut longest) = (std::mem::take(&mut c.refresh.starts), 0);
        starts.clear();
        for i in 0..c.live.len() {
            // SAFETY: the image is live in the list.
            unsafe {
                let im = c.live.at(i);
                if (*im).d.target == TARGET_BUFFER && !(*im).mem.is_null() {
                    starts.push((*im).mem as u64);
                    longest = longest.max((*im).L.size as u64);
                }
            }
        }
        starts.sort_unstable();
        starts.dedup();
        (c.refresh.starts, c.refresh.longest) = (starts, longest);
        c.refresh.fresh.clear();
    }
    let mut ims: Vec<(*mut Img, Range)> = Vec::new();
    for w in wrote {
        let end = w.lo.wrapping_add(w.n);
        let s = &c.refresh.starts;
        let from = s.partition_point(|&a| a.wrapping_add(c.refresh.longest) <= w.lo);
        let others = s[from..].iter().take_while(|&&a| a < end).copied().filter(|&a| a != w.lo);
        let made = c.refresh.fresh.iter().copied().filter(|&a| a != w.lo && a < end && a.wrapping_add(c.refresh.longest) > w.lo);
        for at in std::iter::once(w.lo).chain(others).chain(made) {
            for im in c.live_at(at as usize) {
                if !takes(im, w) {
                    continue;
                }
                match ims.iter_mut().find(|(o, _)| *o == im) {
                    Some((_, r)) => {
                        let hi = (r.lo + r.n).max(end);
                        r.lo = r.lo.min(w.lo);
                        *r = Range { lo: r.lo, n: hi - r.lo, seq: r.seq.min(w.seq), view: false };
                    }
                    None => ims.push((im, *w)),
                }
            }
        }
    }
    ims
}

/// Whether the memory is the truth for `im` after a store into `w`. An image shaders write as an image holds
/// content of its own, unless the store went through the buffer texture itself.
fn takes(im: *mut Img, w: &Range) -> bool {
    // SAFETY: im is a live image.
    unsafe {
        let (lo, n) = ((*im).mem as u64, (*im).L.size as u64);
        (*im).d.target == TARGET_BUFFER
            && lo != 0
            && lo < w.lo.wrapping_add(w.n)
            && w.lo < lo.wrapping_add(n)
            && ((*im).gpu_owned == 0 || (w.view && w.lo <= lo && lo.wrapping_add(n) <= w.lo.wrapping_add(w.n)))
            && (*im).vpool.is_null()
            && (*im).rsc == 0
            && !first::pool_dead(im)
    }
}

fn copy(c: &mut Cache, im: *mut Img, span: Range, cb: VkCommandBuffer, copied: &mut bool) {
    // SAFETY: im is a live image.
    let (mem, size, w, h, bpb) = unsafe { ((*im).mem as u64, (*im).L.size as u64, (*im).w, (*im).h, (*im).f.bpb) };
    if size == 0 || bpb == 0 || w == 0 {
        return;
    }
    // the rows the stores touch
    let pitch = w as usize * usize::from(bpb);
    let (lo, hi) = (span.lo.max(mem) - mem, (span.lo + span.n).min(mem + size) - mem);
    let r0 = (lo as usize / pitch) as u32;
    let r1 = ((hi as usize).div_ceil(pitch) as u32).min(h);
    let from = u64::from(r0) * pitch as u64;
    let need = (u64::from(r1) * pitch as u64).min(size).saturating_sub(from);
    if need == 0 {
        // past the image's last texel
        return;
    }
    let (run, buf, off) = sys::gpu_addr_run(mem + from, need);
    if run < need || off % u64::from(bpb) != 0 {
        if sys::counted("tbuf-refresh", 8) {
            // SAFETY: im is a live image.
            let serial = unsafe { (*im).serial };
            sys::red(&format!("buffer texture serial {serial} at {mem:#x} ({size} bytes): its memory is not in one piece the GPU can copy from ({run} of {need} bytes): it keeps its content until the work is done"));
        }
        return;
    }
    // SAFETY: im is a live image.
    if unsafe { (*im).m.z() } && own::own(c, im, cb) == 0 {
        return;
    }
    if !std::mem::replace(copied, true) {
        // after the stores, and what read the images before
        ordered(cb, barrier::STORES_TO_ALL);
    }
    // SAFETY: im is a live image.
    let (img, aspect) = unsafe { ((*im).img, (*im).aspect) };
    // the whole rows, then what the memory holds of the last one
    let whole = r1.min((size as usize / pitch) as u32);
    let rest = if whole < r1 { plan::tbuf_row(whole, pitch, size as usize).1 / usize::from(bpb) } else { 0 };
    let region = |y: u32, w1: u32, h1: u32| VkBufferImageCopy {
        bufferOffset: off + u64::from(y - r0) * pitch as u64,
        bufferRowLength: w,
        bufferImageHeight: 0,
        imageSubresource: VkImageSubresourceLayers { aspectMask: aspect, mipLevel: 0, baseArrayLayer: 0, layerCount: 1 },
        imageOffset: VkOffset3D { x: 0, y: y as i32, z: 0 },
        imageExtent: VkExtent3D { width: w1, height: h1, depth: 1 },
    };
    if whole > r0 {
        sys::cmd_copy_to_image(cb, buf, img, &[region(r0, w, whole - r0)]);
    }
    if rest != 0 {
        sys::cmd_copy_to_image(cb, buf, img, &[region(whole, rest as u32, 1)]);
    }
    // an open image answers by what it was uploaded from: this one by its pages' protection from now on
    super::tracked::shut(im);
    // what it was uploaded from is no longer what it holds: a CPU write that brings the old bytes back counts
    // SAFETY: im is a live image.
    unsafe { (*im).edged = 0 };
    if r0 == 0 && r1 == h {
        // it has the store and the writes before it: not uploaded for them once they are done
        // SAFETY: im is a live image.
        unsafe { (*im).gw_seen = (*im).gw_seen.max(span.seq) };
    }
    if traced() {
        // SAFETY: im is a live image.
        let (serial, owned) = unsafe { ((*im).serial, (*im).gpu_owned) };
        sys::log(&format!("part-trace frame {}: image serial {serial} at {mem:#x} ({size} bytes, gpu_owned {owned}) copied, rows {r0} to {r1} of {h}, store {:#x}+{:#x}", sys::frame(), span.lo, span.n));
    }
    c.refresh.n += 1;
    c.refresh.bytes += whole.saturating_sub(r0) as u64 * pitch as u64 + rest as u64 * u64::from(bpb);
    let n = c.refresh.n;
    if n <= 8 || n.is_power_of_two() {
        // SAFETY: im is a live image.
        let serial = unsafe { (*im).serial };
        sys::log(&format!("buffer texture serial {serial} at {mem:#x} ({size} bytes): copied from the memory a shader stored into, before its next reader ({n} so far, {} MiB in all)", c.refresh.bytes >> 20));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::tex::sys::Event;

    const CB: VkCommandBuffer = VkCommandBuffer(5);

    /// A live buffer image of `n` 4-byte elements over `mem`, in rows of 1,024.
    fn buffer(mem: usize, n: u32) -> *mut Img {
        let im = Cache::img_new();
        // SAFETY: im is this test's own.
        unsafe {
            (*im).d.target = TARGET_BUFFER;
            (*im).mem = mem as *const u8;
            (*im).L.size = (n * 4) as _;
            ((*im).w, (*im).h) = (n.min(1024), n.div_ceil(1024));
            (*im).f.bpb = 4;
            (*im).img = VkImage(mem as u64);
        }
        cache::lock().live.add(im);
        im
    }

    fn start() {
        *cache::lock() = Cache::new();
        sys::set_frame(1);
        ANY.store(false, Relaxed);
        LATE.store(false, Relaxed);
        BARRIER.store(false, Relaxed);
        sys::set_make(|m| (m.rp_open, m.bar_full) = (false, false));
        sys::take();
    }

    /// The events: a barrier's or a copy's name, and a copy's offset in the memory's buffer.
    fn events() -> Vec<(&'static str, u64)> {
        sys::take().0.iter().map(|e: &Event| if e.what == "copyimg" { (e.what, e.b) } else { (e.what, 0) }).collect()
    }

    #[test]
    fn the_images_over_a_store_are_copied_once_before_the_reader() {
        let _g = sys::test_lock();
        start();
        buffer(0x10000, 1500);
        buffer(0x20000, 16);
        flush(CB);
        assert!(events().is_empty(), "nothing was stored");
        wrote(0x10000, 6000, true);
        wrote(0x10000, 6000, true);
        flush(CB);
        // a whole row and the 476 elements of the second, between two barriers
        assert_eq!(events(), [("scopebar", 0), ("copyimg", 0), ("copyimg", 4096), ("scopebar", 0)]);
        flush(CB);
        assert!(events().is_empty());
        start();
    }

    #[test]
    fn several_images_share_one_pair_of_barriers_after_the_stores_and_before_the_reader() {
        let _g = sys::test_lock();
        start();
        for k in 1..=3usize {
            buffer(k << 16, 16);
            wrote((k as u64) << 16, 64, true);
        }
        flush(CB);
        let ev = sys::take().0;
        assert_eq!(ev.iter().map(|e| e.what).collect::<Vec<_>>(), ["scopebar", "copyimg", "copyimg", "copyimg", "scopebar"]);
        let of = |s: barrier::Scope| (u64::from(s.0), u64::from(s.1));
        assert_eq!((ev[0].a, ev[0].b), of(barrier::STORES_TO_ALL));
        assert_eq!((ev[4].a, ev[4].b), of(barrier::COPIES_TO_ALL));
        // DM_VK_BAR_SCOPE=0: as before
        sys::set_make(|m| m.bar_full = true);
        wrote(0x10000, 64, true);
        flush(CB);
        assert_eq!(events(), [("fullbar", 0), ("copyimg", 0), ("fullbar", 0)]);
        start();
    }

    #[test]
    fn a_store_no_image_lies_over_costs_nothing() {
        let _g = sys::test_lock();
        start();
        let im = buffer(0x10000, 16);
        // SAFETY: im is live.
        unsafe { (*im).gpu_owned = 1 };
        // part of an image with content of its own
        wrote(0x10000, 32, true);
        wrote(0x30000, 64, true);
        flush(CB);
        assert!(events().is_empty());
        start();
    }

    #[test]
    fn nothing_is_copied_while_a_pass_is_open() {
        let _g = sys::test_lock();
        start();
        buffer(0x10000, 16);
        sys::set_make(|m| m.rp_open = true);
        wrote(0x10000, 64, true);
        flush(CB);
        assert!(events().is_empty());
        // at the pass's end it is
        sys::set_make(|m| m.rp_open = false);
        flush(CB);
        assert_eq!(events().len(), 3);
        start();
    }

    #[test]
    fn an_image_that_starts_elsewhere_is_found_and_an_owned_one_when_all_of_it_was_stored() {
        let _g = sys::test_lock();
        start();
        let im = buffer(0x10000, 1024);
        buffer(0x11000, 16);
        wrote(0x10800, 0x100, true);
        flush(CB);
        assert_eq!(events(), [("scopebar", 0), ("copyimg", 0), ("scopebar", 0)]);
        // SAFETY: im is live.
        unsafe { (*im).gpu_owned = 1 };
        wrote(0x10000, 4096, true);
        flush(CB);
        assert_eq!(events().len(), 3);
        start();
    }

    #[test]
    fn only_the_rows_a_store_touches_are_copied() {
        let _g = sys::test_lock();
        start();
        let im = buffer(0x10000, 5000);
        // SAFETY: im is live.
        unsafe { (*im).gw_seen = 0 };
        // in the second and third row of five
        wrote(0x11ff0, 0x20, true);
        flush(CB);
        assert_eq!(events(), [("scopebar", 0), ("copyimg", 4096), ("scopebar", 0)]);
        assert_eq!(cache::lock().refresh.bytes, 8192);
        // SAFETY: im is live: its other rows may still miss a write.
        assert_eq!(unsafe { (*im).gw_seen }, 0);
        start();
    }

    #[test]
    fn a_barrier_counts_from_the_last_look() {
        let _g = sys::test_lock();
        start();
        barrier();
        flush(CB);
        assert!(!after_barrier());
        wrote(0x10000, 64, true);
        barrier();
        assert!(after_barrier());
        flush(CB);
        assert!(!after_barrier());
        start();
    }

    #[test]
    fn an_image_made_after_the_first_look_of_a_frame_is_found() {
        let _g = sys::test_lock();
        start();
        buffer(0x90000, 64);
        wrote(0x90000, 64, true);
        flush(CB);
        let _ = events();
        let im = buffer(0x10000, 5000);
        cache::lock().refresh.added(im);
        // from its second row on
        wrote(0x11000, 64, false);
        flush(CB);
        assert_eq!(events(), [("scopebar", 0), ("copyimg", 4096), ("scopebar", 0)]);
        // SAFETY: im is live: the ends' hashes are of what it was uploaded from.
        assert_eq!(unsafe { (*im).edged }, 0);
        start();
    }

    #[test]
    fn a_storage_buffer_s_store_leaves_an_image_shaders_wrote() {
        let _g = sys::test_lock();
        start();
        let im = buffer(0x10000, 1024);
        // SAFETY: im is live.
        unsafe { (*im).gpu_owned = 1 };
        wrote(0x10000, 4096, false);
        flush(CB);
        assert!(events().is_empty());
        wrote(0x10000, 4096, true);
        flush(CB);
        assert_eq!(events().len(), 3);
        start();
    }
}
