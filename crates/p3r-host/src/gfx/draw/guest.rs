//! Guest memory as descriptors: reads as the CPU and the GPU see them, uniform and storage buffers. Also
//! [`Guest`], what the replay keeps for this part, and the real calls behind the traits of `segs`,
//! `spill`, `blank` and `peek`.

use super::ubdefer::Pending;
use super::ubq::Ubq;
use super::unplaced::{hex, Kind, COUNTS};
use super::{blank, peek, segs, spill};
use crate::gfx::shader::types::Span;
use crate::gfx::vk::*;
use crate::vred_once;

/// The size a uniform buffer of unknown size is bound with, when the device allows it.
const UBO_DEFAULT: u64 = 65536;

/// This part's field of `Draw`. Valid as zero bytes.
pub struct Guest {
    pub segs: segs::Memo,
    pub spill: spill::Spill,
    pub blank: blank::Blank,
    pub peek: peek::Peek,
}

impl Guest {
    /// A submission starts: the scratch spans of the last one go with its fence.
    pub fn reset(&mut self) {
        self.segs.reset();
    }
}

/// What this module needs of the rest of the host.
pub trait Api {
    /// Placed guest memory read directly; false: not placed.
    fn cpu_read_gpu(&mut self, addr: u64, out: &mut [u8]) -> bool;
    /// The fault-safe process read; false: a byte cannot be read.
    fn mem_read(&mut self, addr: u64, out: &mut [u8]) -> bool;
    /// Whether any GPU write is pending.
    fn gw_has(&mut self) -> bool;
    /// The pending GPU writes applied over `out`; false: not all of them are known.
    fn gw_overlay(&mut self, addr: u64, out: &mut [u8]) -> bool;
    /// The range as the GPU sees it now; false: not known.
    fn gw_read(&mut self, addr: u64, out: &mut [u8]) -> bool;
    /// How many writes besides inline updates the write log has taken.
    fn gw_other(&mut self) -> u64;
    /// How many bytes from `addr`, at most `n`, lie in one buffer (0: not placed), with the buffer and the
    /// offset in it.
    fn addr_run(&mut self, addr: u64, n: u64) -> (u64, VkBuffer, VkDeviceSize);
    fn scratch(&mut self, n: u64, align: u64) -> Option<Span>;
}

/// Guest bytes as the CPU sees them now, with the inline updates deferred in the open pass over them.
pub fn cpu_read(api: &mut impl Api, q: &Ubq, addr: u64, out: &mut [u8]) -> bool {
    let ok = api.cpu_read_gpu(addr, out) || api.mem_read(addr, out);
    if ok && !q.is_empty() {
        q.apply(addr, out);
    }
    ok
}

/// `rd_cb`: guest bytes as the GPU will see them at the draw: with the copies, fills and inline updates
/// recorded before it that the GPU has not done. An address read without them can be the one memory held
/// before an update, and the draw then pulls another object's vertices.
pub fn read_word(api: &mut impl Api, q: &Ubq, addr: u64, out: &mut [u8]) -> bool {
    if !out.is_empty() && api.gw_has() && api.cpu_read_gpu(addr, out) && api.gw_overlay(addr, out) {
        if !q.is_empty() {
            q.apply(addr, out);
        }
        return true;
    }
    cpu_read(api, q, addr, out)
}

/// The scratch block's bytes.
fn bytes<'a>(s: &Span, n: u64) -> &'a mut [u8] {
    // SAFETY: a scratch block of at least n mapped bytes that nothing else holds.
    unsafe { std::slice::from_raw_parts_mut(s.ptr, n as usize) }
}

fn info(buffer: VkBuffer, offset: VkDeviceSize, range: VkDeviceSize) -> VkDescriptorBufferInfo {
    VkDescriptorBufferInfo { buffer, offset, range }
}

/// `ubo_desc`: a uniform buffer, bound in place when the offset alignment allows and no deferred update
/// lies over it, else a copy in scratch. None: no staging memory.
pub fn ubo(api: &mut impl Api, ub: &mut Pending, ub_align: u64, ub_range: u64, addr: u64, size: u64) -> Option<VkDescriptorBufferInfo> {
    let size = if size == 0 {
        UBO_DEFAULT.min(ub_range)
    } else {
        size.min(ub_range)
    };
    let (run, buf, off) = api.addr_run(addr, size);
    if !ub.q.is_empty() && ub.q.overlaps(addr, if run != 0 { run } else { size }) {
        let sz = if run != 0 && run < size { run } else { size };
        // a shadow made earlier in this pass is reused while no update since touched its range and no
        // other write was recorded; the count is read before the shadow is made
        let other = api.gw_other();
        if let Some(i) = ub.q.memo_find(addr, sz, other) {
            return Some(info(ub.spans[i].buf, ub.spans[i].off, sz));
        }
        let s = api.scratch(sz, ub_align)?;
        let out = bytes(&s, sz);
        if !api.gw_read(addr, out) && !cpu_read(api, &ub.q, addr, out) {
            out.fill(0);
        }
        let i = ub.q.memo_put(addr, sz, other);
        let r = info(s.buf, s.off, sz);
        ub.spans[i] = s;
        return Some(r);
    }
    if run != 0 && off.checked_rem(ub_align).unwrap_or(off) == 0 && addr.checked_rem(ub_align).unwrap_or(addr) == 0 {
        return Some(info(buf, off, run));
    }
    let s = api.scratch(size, ub_align)?;
    let out = bytes(&s, size);
    if !cpu_read(api, &ub.q, addr, out) {
        out.fill(0);
        vred_once!("uniform buffer at {} is not readable: it reads zeros", hex(addr));
    } else if run != 0 {
        vred_once!("uniform buffer at {} is not {ub_align}-byte aligned: bound as a copy of the CPU's bytes", hex(addr));
    } else {
        COUNTS.unplaced(Kind::Uniform, addr);
        vred_once!("uniform buffer at {} is not in placed guest RAM: bound as a copy of the CPU's bytes", hex(addr));
    }
    Some(info(s.buf, s.off, size))
}

/// `ssbo_desc`: the whole placed run, at most the device's range. The size the game declares plays no
/// part: the console does not bounds-check global memory, and a shorter range drops the shader's stores.
pub fn ssbo(api: &mut impl Api, sb_range: u64, addr: u64) -> Option<VkDescriptorBufferInfo> {
    let (run, buf, off) = api.addr_run(addr, sb_range);
    if run == 0 {
        COUNTS.unplaced(Kind::Storage, addr);
        vred_once!("storage buffer at {} is not in placed guest RAM: it is not bound", hex(addr));
        return None;
    }
    Some(info(buf, off, run.min(sb_range)))
}

#[cfg(all(target_os = "android", not(test)))]
pub mod live {
    //! The real calls.

    use super::*;
    use crate::gfx::tex::{self, capi};
    use crate::gfx::tex::registry::TexObj;
    use crate::gfx::vka::tex::Img;
    use std::ffi::{c_int, c_void};
    use std::sync::atomic::{AtomicU32, Ordering::Acquire};

    unsafe extern "C" {
        // plat/memory.rs
        fn plat_mem_read(addr: u64, out: *mut c_void, len: usize) -> c_int;
        // gfx/ctl/live.rs
        static vka_env_gen: AtomicU32;
    }

    /// The calls of this part; `cb` is the submission's command buffer.
    pub struct Host {
        pub cb: VkCommandBuffer,
    }

    /// `vka_read_fn` for the binding walk: [`read_word`].
    ///
    /// # Safety
    /// `q` is the replay's update queue, alive and not changed during the call; `out` holds `n` bytes.
    pub unsafe extern "C" fn rd_cb(q: *mut c_void, addr: u64, out: *mut c_void, n: usize) -> c_int {
        let out: &mut [u8] = if n == 0 {
            &mut []
        } else {
            // SAFETY: the caller's n bytes.
            unsafe { std::slice::from_raw_parts_mut(out.cast(), n) }
        };
        // SAFETY: the caller's contract.
        let q = unsafe { &*q.cast::<Ubq>() };
        c_int::from(read_word(&mut Host { cb: VkCommandBuffer::default() }, q, addr, out))
    }

    impl Api for Host {
        fn cpu_read_gpu(&mut self, addr: u64, out: &mut [u8]) -> bool {
            // SAFETY: out holds the bytes asked for.
            unsafe { crate::gfx::mem::capi::vka_cpu_read_gpu(addr, out.len() as u64, out.as_mut_ptr().cast()) != 0 }
        }

        fn mem_read(&mut self, addr: u64, out: &mut [u8]) -> bool {
            // SAFETY: as above; a page that cannot be read gives an error, not a fault.
            unsafe { plat_mem_read(addr, out.as_mut_ptr().cast(), out.len()) == 0 }
        }

        fn gw_has(&mut self) -> bool {
            // SAFETY: no arguments.
            unsafe { capi::vka_tex_gw_has() != 0 }
        }

        fn gw_overlay(&mut self, addr: u64, out: &mut [u8]) -> bool {
            // SAFETY: out holds its length.
            unsafe { capi::vka_tex_gw_overlay(addr, out.len() as u64, out.as_mut_ptr().cast()) != 0 }
        }

        fn gw_read(&mut self, addr: u64, out: &mut [u8]) -> bool {
            // SAFETY: out holds its length.
            unsafe { capi::vka_tex_gw_read(addr, out.len() as u64, out.as_mut_ptr().cast()) != 0 }
        }

        fn gw_other(&mut self) -> u64 {
            // SAFETY: no arguments.
            unsafe { capi::vka_tex_gw_other() }
        }

        fn addr_run(&mut self, addr: u64, n: u64) -> (u64, VkBuffer, VkDeviceSize) {
            let (mut b, mut o) = (VkBuffer::NULL, 0);
            // SAFETY: both out parameters are locals.
            let k = unsafe { crate::gfx::mem::capi::vka_gpu_addr_run(addr, n, &mut b, &mut o) };
            (k, b, o)
        }

        fn scratch(&mut self, n: u64, align: u64) -> Option<Span> {
            tex::sys::scratch(n, align)
        }
    }

    impl segs::Api for Host {
        fn scratch(&mut self, n: u64, align: u64) -> Option<Span> {
            tex::sys::scratch(n, align)
        }

        fn gmem_gen(&mut self) -> (u64, u64) {
            let g = crate::gfx::mem::capi::vka_gmem_gen();
            (g.seg, g.sparse)
        }

        fn mem_sink(&mut self) -> u64 {
            crate::gfx::mem::capi::vka_mem_sink()
        }

        fn mem_chunks(&mut self, lo: &mut [u64], hi: &mut [u64], bda: &mut [u64]) -> usize {
            let max = lo.len().min(hi.len()).min(bda.len()) as c_int;
            // SAFETY: each array holds max entries.
            let k = unsafe { crate::gfx::mem::capi::vka_mem_chunks(lo.as_mut_ptr(), hi.as_mut_ptr(), bda.as_mut_ptr(), max) };
            k.max(0) as usize
        }

        fn gml_take(&mut self) -> Option<VkDescriptorBufferInfo> {
            let mut bi = VkDescriptorBufferInfo::default();
            // SAFETY: the caller's out parameter.
            (unsafe { capi::vka_tex_gml_take(&mut bi) } != 0).then_some(bi)
        }

        fn lib_differs(&mut self) -> u32 {
            // SAFETY: no arguments.
            unsafe { crate::gfx::shader::capi::vka_shader_lib_differs() }
        }
    }

    impl spill::Api for Host {
        fn static_alloc(&mut self, n: u64, align: u64) -> Option<Span> {
            let mut s = Span { buf: VkBuffer::NULL, ptr: std::ptr::null_mut(), off: 0 };
            // SAFETY: the caller's out parameter.
            (unsafe { crate::gfx::shader::capi::vka_static(n, align, &mut s) } != 0).then_some(s)
        }
    }

    impl blank::Api for Host {
        fn new_serial(&mut self) -> u64 {
            crate::gfx::nvn::sys::new_serial()
        }

        fn image(&mut self, t: &TexObj) -> *mut Img {
            tex::get::get(t, self.cb)
        }

        fn layers(&mut self, im: *mut Img) -> u32 {
            // SAFETY: the image `image` gave.
            unsafe { (*im).layers }
        }

        fn view(&mut self, im: *mut Img, fmt: VkFormat, ty: VkImageViewType, layers: u32) -> VkImageView {
            tex::views::view(im, fmt, ty, VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, layers, None)
        }
    }

    impl peek::Api for Host {
        fn env_gen(&mut self) -> u32 {
            // SAFETY: a C-named global that is an atomic.
            unsafe { vka_env_gen.load(Acquire) }
        }

        fn env_keys(&mut self) -> Option<String> {
            crate::env::non_empty("DM_VK_TEX_PEEK")
        }

        fn max_lines(&mut self) -> i32 {
            crate::vka_env!("DM_VK_LOG_LINES", 400)
        }

        fn frame(&mut self) -> u64 {
            tex::sys::frame()
        }

        fn tex_peek(&mut self, id: i32) -> String {
            tex::id::peek(id)
        }

        fn tex_desc(&mut self, id: i32) -> String {
            tex::id::desc(id)
        }

        fn samp_peek(&mut self, id: i32) -> String {
            tex::id::samp_peek(id)
        }

        fn class_rec(&mut self, id: i32) -> i32 {
            tex::memo::class_rec(id)
        }

        fn log(&mut self, line: &str) {
            crate::vlog!("{line}");
        }
    }

    /// `vka_drv_memo_stats`: the line, empty when nothing happened.
    pub fn memo_stats(memo: &mut segs::Memo, pushes: &mut segs::PushCounts) -> String {
        use crate::gfx::device::hooks;
        use std::sync::atomic::Ordering::Relaxed;
        // SAFETY: written once, when the device is made.
        let on = unsafe { hooks::vka_desc_lock_on } != 0;
        let lock = on.then(|| (hooks::vka_desc_lock_calls.load(Relaxed), hooks::vka_desc_lock_waits.load(Relaxed)));
        memo.stats(pushes, lock)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::draw::Draw;

    const BASE: u64 = 0x10000;
    const PLACED: u64 = 0x1000;

    /// Guest memory [BASE, BASE + PLACED) is placed; [BASE + PLACED, BASE + 2 * PLACED) is only readable.
    struct Fake {
        mem: Vec<u8>,
        /// A pending GPU write over one byte: address and value; `None`: none.
        gw: Option<(u64, u8)>,
        overlay_ok: bool,
        other: u64,
        blocks: Vec<Box<[u8]>>,
        calls: Vec<&'static str>,
        /// Added to the offset in the buffer.
        bias: u64,
    }

    impl Fake {
        fn new() -> Fake {
            Fake {
                mem: (0..2 * PLACED).map(|i| i as u8).collect(),
                gw: None,
                overlay_ok: true,
                other: 0,
                blocks: Vec::new(),
                calls: Vec::new(),
                bias: 0,
            }
        }

        fn read(&self, addr: u64, out: &mut [u8], top: u64) -> bool {
            if addr < BASE || addr + out.len() as u64 > BASE + top {
                return false;
            }
            let at = (addr - BASE) as usize;
            out.copy_from_slice(&self.mem[at..at + out.len()]);
            true
        }

        fn over(&self, addr: u64, out: &mut [u8]) {
            if let Some((a, v)) = self.gw {
                if a >= addr && a < addr + out.len() as u64 {
                    out[(a - addr) as usize] = v;
                }
            }
        }
    }

    impl Api for Fake {
        fn cpu_read_gpu(&mut self, addr: u64, out: &mut [u8]) -> bool {
            self.calls.push("gpu");
            self.read(addr, out, PLACED)
        }
        fn mem_read(&mut self, addr: u64, out: &mut [u8]) -> bool {
            self.calls.push("mem");
            self.read(addr, out, 2 * PLACED)
        }
        fn gw_has(&mut self) -> bool {
            self.gw.is_some()
        }
        fn gw_overlay(&mut self, addr: u64, out: &mut [u8]) -> bool {
            self.calls.push("overlay");
            if self.overlay_ok {
                self.over(addr, out);
            }
            self.overlay_ok
        }
        fn gw_read(&mut self, addr: u64, out: &mut [u8]) -> bool {
            self.calls.push("gwread");
            if !self.read(addr, out, PLACED) {
                return false;
            }
            self.over(addr, out);
            true
        }
        fn gw_other(&mut self) -> u64 {
            self.calls.push("other");
            self.other
        }
        fn addr_run(&mut self, addr: u64, n: u64) -> (u64, VkBuffer, VkDeviceSize) {
            if addr < BASE || addr >= BASE + PLACED {
                return (0, VkBuffer::NULL, 0);
            }
            (n.min(BASE + PLACED - addr), VkBuffer(7), addr - BASE + self.bias)
        }
        fn scratch(&mut self, n: u64, _align: u64) -> Option<Span> {
            self.calls.push("scratch");
            self.blocks.push(vec![0xaa; n as usize].into_boxed_slice());
            let ptr = self.blocks.last_mut().unwrap().as_mut_ptr();
            Some(Span { buf: VkBuffer(100 + self.blocks.len() as u64), ptr, off: 0 })
        }
    }

    fn get(f: &Fake, d: &VkDescriptorBufferInfo) -> Vec<u8> {
        f.blocks[(d.buffer.0 - 101) as usize].to_vec()
    }

    fn triple(d: VkDescriptorBufferInfo) -> (u64, u64, u64) {
        (d.buffer.0, d.offset, d.range)
    }

    #[test]
    fn a_uniform_buffer_is_bound_in_place_over_its_run() {
        let (mut f, mut d) = (Fake::new(), Draw::boxed());
        let r = ubo(&mut f, &mut d.ub, 64, 0x20000, BASE + 0x40, 0x100).unwrap();
        assert_eq!(triple(r), (7, 0x40, 0x100));
        // the run, not the size: 64 KiB asked for, the placed rest given
        let r = ubo(&mut f, &mut d.ub, 64, 0x20000, BASE + 0x40, 0).unwrap();
        assert_eq!(triple(r), (7, 0x40, PLACED - 0x40));
        assert!(f.blocks.is_empty());
    }

    #[test]
    fn size_zero_and_too_large_differ() {
        let (mut f, mut d) = (Fake::new(), Draw::boxed());
        // not placed: the copy has the size itself
        let at = BASE + PLACED;
        assert_eq!(ubo(&mut f, &mut d.ub, 64, 0x20000, at, 0).unwrap().range, 65536.min(0x20000));
        assert_eq!(ubo(&mut f, &mut d.ub, 64, 0x100, at, 0).unwrap().range, 0x100);
        assert_eq!(ubo(&mut f, &mut d.ub, 64, 0x200, at, 0x300).unwrap().range, 0x200);
        assert_eq!(ubo(&mut f, &mut d.ub, 64, 0x20000, at, 0x10001).unwrap().range, 0x10001);
    }

    #[test]
    fn a_misaligned_or_unplaced_buffer_is_copied() {
        let (mut f, mut d) = (Fake::new(), Draw::boxed());
        let r = ubo(&mut f, &mut d.ub, 64, 0x20000, BASE + 0x21, 16).unwrap();
        assert_eq!(triple(r), (101, 0, 16));
        assert_eq!(get(&f, &r), (0x21..0x31).collect::<Vec<u8>>());
        let r = ubo(&mut f, &mut d.ub, 64, 0x20000, BASE + PLACED + 1, 4).unwrap();
        assert_eq!(get(&f, &r), [1, 2, 3, 4]);
    }

    #[test]
    fn both_the_offset_and_the_address_must_be_aligned() {
        let (mut f, mut d) = (Fake::new(), Draw::boxed());
        f.bias = 0x20;
        // the address aligned, the offset not; then the other way round
        assert_eq!(ubo(&mut f, &mut d.ub, 64, 0x20000, BASE + 0x40, 16).unwrap().buffer.0, 101);
        assert_eq!(ubo(&mut f, &mut d.ub, 64, 0x20000, BASE + 0x20, 16).unwrap().buffer.0, 102);
        f.bias = 0;
        assert_eq!(ubo(&mut f, &mut d.ub, 64, 0x20000, BASE + 0x40, 16).unwrap().buffer.0, 7);
    }

    #[test]
    fn an_unreadable_buffer_reads_zeros() {
        let (mut f, mut d) = (Fake::new(), Draw::boxed());
        let r = ubo(&mut f, &mut d.ub, 64, 0x20000, 0x40, 8).unwrap();
        assert_eq!(get(&f, &r), [0; 8]);
    }

    #[test]
    fn a_deferred_update_makes_a_shadow_that_is_reused_until_a_write() {
        let (mut f, mut d) = (Fake::new(), Draw::boxed());
        d.ub.q.defer(BASE + 4, &[9, 9]);
        let a = ubo(&mut f, &mut d.ub, 64, 0x20000, BASE, 8).unwrap();
        assert_eq!(triple(a), (101, 0, 8));
        assert_eq!(get(&f, &a), [0, 1, 2, 3, 4, 5, 6, 7], "the fake's GPU view has no queued update");
        assert_eq!(f.calls, ["other", "scratch", "gwread"]);
        let b = ubo(&mut f, &mut d.ub, 64, 0x20000, BASE, 8).unwrap();
        assert_eq!(triple(b), triple(a));
        // another write was recorded
        f.other = 1;
        let c = ubo(&mut f, &mut d.ub, 64, 0x20000, BASE, 8).unwrap();
        assert_eq!(triple(c), (102, 0, 8));
        // a changed update in the range
        d.ub.q.defer(BASE + 4, &[8, 8]);
        let e = ubo(&mut f, &mut d.ub, 64, 0x20000, BASE, 8).unwrap();
        assert_eq!(triple(e), (103, 0, 8));
    }

    #[test]
    fn a_shadow_the_gpu_view_does_not_know_is_read_by_the_cpu_with_the_updates() {
        let (mut f, mut d) = (Fake::new(), Draw::boxed());
        d.ub.q.defer(BASE + PLACED + 1, &[9]);
        let a = ubo(&mut f, &mut d.ub, 64, 0x20000, BASE + PLACED, 4).unwrap();
        assert_eq!(get(&f, &a), [0, 9, 2, 3]);
        // neither view can read it: zeros
        d.ub.q.defer(0x100, &[9]);
        let b = ubo(&mut f, &mut d.ub, 64, 0x20000, 0x100, 4).unwrap();
        assert_eq!(get(&f, &b), [0; 4]);
    }

    #[test]
    fn a_deferred_shadow_is_cut_to_the_run() {
        let (mut f, mut d) = (Fake::new(), Draw::boxed());
        d.ub.q.defer(BASE + PLACED - 4, &[9]);
        let a = ubo(&mut f, &mut d.ub, 64, 0x20000, BASE + PLACED - 8, 64).unwrap();
        assert_eq!(a.range, 8);
    }

    #[test]
    fn a_storage_buffer_is_the_whole_run_up_to_the_device_range() {
        let mut f = Fake::new();
        assert_eq!(triple(ssbo(&mut f, 0x100000, BASE + 0x10).unwrap()), (7, 0x10, PLACED - 0x10));
        assert_eq!(ssbo(&mut f, 0x80, BASE).unwrap().range, 0x80);
        assert!(ssbo(&mut f, 0x80, BASE + PLACED).is_none());
    }

    #[test]
    fn a_word_is_read_with_the_pending_writes_and_updates() {
        let (mut f, mut d) = (Fake::new(), Draw::boxed());
        let mut w = [0u8; 4];
        // nothing pending: the plain read
        assert!(read_word(&mut f, &d.ub.q, BASE, &mut w));
        assert_eq!((w, f.calls.clone()), ([0, 1, 2, 3], vec!["gpu"]));
        f.calls.clear();
        f.gw = Some((BASE + 1, 0x55));
        d.ub.q.defer(BASE + 2, &[0x66]);
        assert!(read_word(&mut f, &d.ub.q, BASE, &mut w));
        assert_eq!((w, f.calls.clone()), ([0, 0x55, 0x66, 3], vec!["gpu", "overlay"]));
        f.calls.clear();
        // the overlay does not know: read again, without it
        f.overlay_ok = false;
        assert!(read_word(&mut f, &d.ub.q, BASE, &mut w));
        assert_eq!((w, f.calls.clone()), ([0, 1, 0x66, 3], vec!["gpu", "overlay", "gpu"]));
        // not placed: the process read; nowhere: false
        assert!(read_word(&mut f, &d.ub.q, BASE + PLACED, &mut w));
        assert!(!read_word(&mut f, &d.ub.q, 0x10, &mut w));
    }
}
