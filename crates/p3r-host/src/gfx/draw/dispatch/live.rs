//! The real calls of the dispatch and its upscalers for `draw::live::Live`.

use super::{retype, taa, Api, Later, Stages};
use crate::gfx::draw::guest::live::Host;
use crate::gfx::draw::live::Live;
use crate::gfx::draw::ubq::Ubq;
use crate::gfx::draw::{body, guest, walk, Draw, DISP_CLEARED, DISP_PEND};
use crate::gfx::draw::segs::C0At;
use crate::gfx::nvn::draw_state::DState;
use crate::gfx::nvn::obj::Prog;
use crate::gfx::pso::layout::{self, Layout};
use crate::gfx::shader::types::{ProgSh, Shader};
use crate::gfx::upscale::live::{vka_dlss_taa, Dlss, Taa};
use crate::gfx::vk::*;
use crate::gfx::vka::{self, Img};
use std::ffi::{c_char, CStr};
use std::sync::atomic::{AtomicU64, Ordering::*};

/// The image of a texture as the passes see it.
fn info(im: *mut Img) -> taa::Image {
    // SAFETY: a live image of the texture cache.
    let i = unsafe { &*im };
    let mut lv = 0;
    let ok = crate::gfx::replay::copy_buffer::img_lv(i, &mut lv);
    taa::Image { img: im as usize, w: i.w, h: i.h, aspect: i.aspect, bw: i.f.bw, samples: i.samples, lv: ok.then_some(lv) }
}

fn img_of(i: &taa::Image) -> *mut Img {
    i.img as *mut Img
}

fn dl_taa(r: &taa::Run) -> Taa {
    Taa { depth: img_of(&r.depth), m: r.m, jc: r.jc }
}

impl taa::Api for Live {
    fn upscaler(&mut self) -> Option<taa::Upscaler> {
        if crate::vka_env!("DM_UE_FSR3", 0) != 0 {
            Some(taa::Upscaler::Fsr3)
        } else {
            (crate::vka_env!("DM_UE_GSR2", 0) != 0).then_some(taa::Upscaler::Gsr2)
        }
    }

    fn fsr3_sign(&mut self) -> f32 {
        static C: vka::EnvCache = vka::EnvCache::new();
        C.get(c"DM_VK_FSR3_JSIGN", -1.0) as f32
    }

    fn rd(&mut self, q: &Ubq, addr: u64, out: &mut [u8]) -> bool {
        guest::read_word(&mut Host { cb: VkCommandBuffer::default() }, q, addr, out)
    }

    fn image(&mut self, tid: i32, cb: VkCommandBuffer) -> Option<taa::Image> {
        let im = crate::gfx::tex::id::img(tid, cb);
        (!im.is_null()).then(|| info(im))
    }

    fn own(&mut self, out: &taa::Image, cb: VkCommandBuffer) {
        crate::gfx::tex::own::tex_own(img_of(out), cb);
    }

    fn fsr3(&mut self, r: &taa::Run, jitter: [f32; 2]) -> bool {
        let tx = dl_taa(r);
        // SAFETY: the replay's thread, outside a pass; live images and a local reprojection.
        unsafe { crate::gfx::upscale::fsr3::live::vka_fsr3_taa(r.cb, img_of(&r.colour), img_of(&r.out), jitter.as_ptr(), &tx) != 0 }
    }

    fn gsr2(&mut self, r: &taa::Run, cl: u32, dl: u32) -> bool {
        let tx = dl_taa(r);
        // SAFETY: integers, floats and null pointers, valid as zero bytes.
        let mut o: Dlss = unsafe { std::mem::zeroed() };
        o.mv = [1.0, 1.0];
        o.iw = r.iw;
        o.ih = r.ih;
        o.ow = r.out.w as i32;
        o.oh = r.out.h as i32;
        o.jitter = r.jitter;
        // SAFETY: as above.
        unsafe { vka_dlss_taa(r.cb, &o, img_of(&r.colour), cl, VK_FORMAT_UNDEFINED, r.iw, r.ih, img_of(&r.out), dl, 0, &tx) != 0 }
    }

    fn written(&mut self, out: &taa::Image) {
        crate::gfx::tex::wback::written(img_of(out), -1, crate::gfx::tex::wback::Bc::Full, file!(), line!() as i32);
    }
}

impl Api for Live {
    fn on(&mut self) -> bool {
        crate::gfx::draw::live::on()
    }

    fn statics_ok(&mut self, d: &mut Draw) -> bool {
        d.statics_ok()
    }

    fn rp_end(&mut self, d: &mut Draw) {
        d.rp_end();
    }

    fn program(&mut self, d: &mut Draw, p: *const Prog) -> Option<ProgSh> {
        // SAFETY: the record's program is alive while its record is replayed.
        unsafe { crate::gfx::draw::prog::lookup(&mut d.progs, p) }
    }

    fn layout(&mut self, sh: &Stages) -> Option<Layout> {
        // SAFETY: a shader lives as long as the process.
        layout::of(&sh.map(|s| unsafe { s.as_ref() }), true)
    }

    fn pipeline(&mut self, cs: *mut Shader, lay: &Layout) -> VkPipeline {
        crate::gfx::pso::compute::cs_pipeline_frame(cs, lay)
    }

    fn last_pending(&mut self) -> bool {
        crate::gfx::pso::store::last_pending()
    }

    fn gpu_addr(&mut self, addr: u64, n: u64) -> Option<(VkBuffer, VkDeviceSize)> {
        let (mut b, mut o) = (VkBuffer::NULL, 0);
        // SAFETY: both out parameters are locals.
        (unsafe { crate::gfx::mem::capi::vka_gpu_addr(addr, n, &mut b, &mut o) } != 0).then_some((b, o))
    }

    fn spill_buf(&mut self, d: &mut Draw, slice: u32) -> bool {
        // SAFETY: the device is up.
        let v = unsafe { vka::v() };
        let cb = d.cb;
        d.guest.spill.buf(&mut Host { cb }, slice, v.props.limits.maxStorageBufferRange, v.sb_align)
    }

    fn bc_pending(&mut self) -> bool {
        crate::gfx::tex::sync::any_pending()
    }

    fn class(&mut self, tid: i32) -> i32 {
        crate::gfx::tex::memo::class_rec(tid)
    }

    fn texel(&mut self, tid: i32) -> (i32, VkFormat) {
        crate::gfx::tex::id::texel(tid)
    }

    fn variant(&mut self, cs: *mut Shader, lay: &Layout, m: retype::Masks) -> VkPipeline {
        crate::gfx::pso::compute::cs_pipeline_img(cs, lay, m.um, m.sm, m.fm, m.h4, m.h2)
    }

    fn is_buffer(&mut self, tid: i32) -> bool {
        crate::gfx::tex::registry::is_buffer(tid)
    }

    fn img_gpu(&mut self, d: &mut Draw, tid: i32, dim: u8) -> bool {
        d.texel.img_gpu(self, tid, dim)
    }

    fn img_make(&mut self, d: &mut Draw, tid: i32, dim: u8) {
        d.texel.img_make(self, d.cb, tid, dim, false);
    }

    fn gcopy_end(&mut self, d: &mut Draw) {
        d.texel.gcopy_end(self, d.cb);
    }

    fn fb_loop_take(&mut self) {
        // SAFETY: the device is up.
        if unsafe { vka::v() }.fb_loop != 0 {
            crate::gfx::tex::viewof::fb_loop_take();
        }
    }

    fn refresh(&mut self, cb: VkCommandBuffer) {
        crate::gfx::tex::refresh::flush(cb);
    }

    fn refresh_barrier(&mut self) -> bool {
        crate::gfx::tex::refresh::after_barrier()
    }

    fn refresh_late(&mut self, cb: VkCommandBuffer) {
        crate::gfx::tex::refresh::flush_late(cb);
    }

    fn barrier(&mut self, cb: VkCommandBuffer) {
        crate::gfx::tex::barrier::full(cb, crate::gfx::tex::barrier::Why::Dispatch);
    }

    fn barrier_stages(&mut self, cb: VkCommandBuffer, src: u32, src_access: u32, dst: u32, dst_access: u32) {
        crate::gfx::tex::barrier::stages(cb, src, src_access, dst, dst_access);
    }

    fn pend_is(&mut self, cb: VkCommandBuffer) -> bool {
        DISP_PEND.load(Relaxed) == cb.0
    }

    fn swap_pend(&mut self, cb: VkCommandBuffer) -> VkCommandBuffer {
        VkCommandBuffer(DISP_PEND.swap(cb.0, SeqCst))
    }

    fn take_cleared(&mut self) -> u64 {
        DISP_CLEARED.swap(0, Relaxed)
    }

    fn copy(&mut self, cb: VkCommandBuffer, src: VkBuffer, dst: VkBuffer, regions: &[VkBufferCopy]) {
        // SAFETY: cb is being recorded outside a pass; the regions live to the call.
        unsafe { vka::vkCmdCopyBuffer(cb, src, dst, regions.len() as u32, regions.as_ptr()) };
    }

    fn bind_pipeline(&mut self, cb: VkCommandBuffer, p: VkPipeline) {
        // SAFETY: cb is being recorded.
        unsafe { vka::vkCmdBindPipeline(cb, VK_PIPELINE_BIND_POINT_COMPUTE, p) };
    }

    fn log(&mut self, d: &mut Draw, n: usize, key: u64, groups: u64) {
        if crate::gfx::tex::refresh::traced() {
            trace_texels(d, n, key, groups);
        }
        unsafe extern "C" {
            static vka_env_gen: std::sync::atomic::AtomicU32;
        }
        // SAFETY: a static of gfx/ctl/live.rs.
        let generation = unsafe { vka_env_gen.load(std::sync::atomic::Ordering::Relaxed) };
        if d.body.log_cs.names(generation, || crate::env::get("DM_VK_LOG_CS"), key) {
            log_buffers(d, n, key, groups);
        }
    }

    fn left_out(&mut self, d: &mut Draw, key: u64, groups: u64) -> bool {
        unsafe extern "C" {
            static vka_env_gen: std::sync::atomic::AtomicU32;
        }
        // SAFETY: a static of gfx/ctl/live.rs.
        let generation = unsafe { vka_env_gen.load(std::sync::atomic::Ordering::Relaxed) };
        if !d.body.skip_cs.names(generation, || crate::env::get("DM_VK_SKIP_CS"), key) {
            return false;
        }
        static DROPPED: AtomicU64 = AtomicU64::new(0);
        let n = crate::env::int("DM_VK_SKIP_CS_BIG", 0);
        if n <= 0 {
            return true;
        }
        let drop = groups >= 40 && DROPPED.fetch_add(1, Relaxed) < n as u64;
        if drop {
            crate::vlog!("cs {key:016x} of {groups} groups left out (DM_VK_SKIP_CS_BIG)");
        }
        drop
    }
    fn cmd_dispatch(&mut self, cb: VkCommandBuffer, x: u32, y: u32, z: u32) {
        // SAFETY: cb is being recorded, outside a pass, with the pipeline and sets bound.
        unsafe { vka::vkCmdDispatch(cb, x, y, z) };
    }

    fn cmd_dispatch_base(&mut self, cb: VkCommandBuffer, p: [u32; 6]) {
        // SAFETY: as above.
        unsafe { vka::vkCmdDispatchBase(cb, p[0], p[1], p[2], p[3], p[4], p[5]) };
    }

    fn cmd_dispatch_indirect(&mut self, cb: VkCommandBuffer, buf: VkBuffer, off: VkDeviceSize) {
        // SAFETY: as above; the arguments were resolved in placed memory.
        unsafe { vka::vkCmdDispatchIndirect(cb, buf, off) };
    }

    fn mod_off(&mut self, addr: u64) -> Option<(String, u64)> {
        let (mut name, mut off): (*const c_char, u64) = (std::ptr::null(), 0);
        // SAFETY: both out parameters are locals.
        let found = unsafe { crate::gfx::mem::capi::vka_mod_off(addr, &mut name, &mut off) } != 0;
        // SAFETY: the module's NUL-terminated name, which lives as long as the module.
        (found && !name.is_null()).then(|| (unsafe { CStr::from_ptr(name) }.to_string_lossy().into_owned(), off))
    }
}

/// `tick_us`: µs for one tick of the counter the timings read.
pub fn tick_us() -> f64 {
    let f: u64;
    // SAFETY: the counter's frequency register is readable at EL0.
    unsafe { std::arch::asm!("mrs {f}, cntfrq_el0", f = out(reg) f, options(nomem, nostack)) };
    1e6 / f as f64
}

impl Later for Live {
    fn walk(&mut self, d: &mut Draw, s: &DState, sh: &Stages) {
        // SAFETY: the device is up.
        let align = unsafe { vka::v() }.sb_align;
        let q = std::ptr::from_ref(&d.ub.q).cast_mut().cast::<std::ffi::c_void>();
        // SAFETY: the dispatch's shader is made; the reader only reads the update queue.
        unsafe { walk::walk_all(&mut d.walk, s, sh, align, Some(guest::live::rd_cb), q) };
    }

    fn make_sampled(&mut self, d: &mut Draw, s: &DState, sh: &Stages, dry: bool) -> bool {
        d.make_sampled_images(s, sh, dry)
    }

    fn bc_reads(&mut self, d: &mut Draw, sh: &Stages, keep_pass: bool, at: &str) {
        d.bc_reads(sh, keep_pass, at);
    }

    fn bind(&mut self, d: &mut Draw, s: &DState, sh: &Stages, lay: &Layout, c0: &mut C0At) -> bool {
        body::bind(d, s, sh, lay, VK_PIPELINE_BIND_POINT_COMPUTE, Some(c0))
    }
}

/// Pending barriers [`settle_outside`] recorded since the last census.
static SETTLED_OUTSIDE: AtomicU64 = AtomicU64::new(0);

/// `vka_disp_settle` where only a part of the state is at hand.
pub fn settle_outside(cb: VkCommandBuffer) {
    if cb.is_null() || DISP_PEND.load(Relaxed) != cb.0 {
        return;
    }
    SETTLED_OUTSIDE.fetch_add(1, Relaxed);
    // as [`super::settle`]; the barrier clears the pending mark
    crate::gfx::tex::barrier::stages(
        cb,
        VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
        VK_ACCESS_SHADER_WRITE_BIT,
        VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
        VK_ACCESS_MEMORY_READ_BIT | VK_ACCESS_MEMORY_WRITE_BIT,
    );
}

/// `vka_disp_settle`.
pub fn settle(d: &mut Draw, cb: VkCommandBuffer) {
    super::settle(&mut Live, &mut d.disp, cb);
}

/// `vka_disp_census`.
pub fn census(d: &mut Draw, frame: u64) {
    d.disp.add_settled(SETTLED_OUTSIDE.swap(0, Relaxed));
    super::census(&mut Live, &mut d.disp, frame);
}

/// `DM_VK_LOG_CS`: the memory a dispatch uses, at most 4,000 lines a run.
/// `DM_VK_PART_TRACE`: the buffer textures a dispatch stores into, and the first words the memory holds now, which
/// are an earlier frame's.
fn trace_texels(d: &Draw, n: usize, key: u64, groups: u64) {
    use crate::gfx::draw::dispatch::CS;
    let mut s = String::new();
    for r in d.walk.r[CS][..n].iter().filter(|r| r.what == crate::gfx::bind::what::IMG && i32::from(r.desc) == VK_DESCRIPTOR_TYPE_STORAGE_TEXEL_BUFFER) {
        let Some((addr, elems, fmt)) = crate::gfx::tex::id::buffer(r.tid) else {
            s += &format!("; binding {} ID {}: no buffer texture", r.binding, r.tid);
            continue;
        };
        let mut b = [0u8; 32];
        let read = crate::sys::mem_read(addr as u64, &mut b);
        let words: Vec<String> = b.chunks_exact(4).map(|w| format!("{:x}", u32::from_le_bytes([w[0], w[1], w[2], w[3]]))).collect();
        s += &format!("; binding {} ID {} at {addr:#x}, {elems} elements, format {fmt:#x}: {}", r.binding, r.tid, if read { words.join(" ") } else { "not readable".into() });
    }
    if !s.is_empty() || d.walk.pool[CS] != 0 {
        crate::vlog!("part-trace frame {}: cs {key:016x} {groups} groups, reads the pool {}{s}", crate::gfx::tex::sys::frame(), d.walk.pool[CS] != 0);
    }
}

fn log_buffers(d: &Draw, n: usize, key: u64, groups: u64) {
    static LINES: AtomicU64 = AtomicU64::new(0);
    if LINES.fetch_add(1, Relaxed) >= 4000 {
        return;
    }
    let mut s = String::new();
    for r in &d.walk.r[crate::gfx::draw::dispatch::CS][..n] {
        if r.addr != 0 {
            s += &format!(" {}+{:#x}{}", crate::gfx::draw::unplaced::hex(r.addr), r.size, if i32::from(r.desc) == VK_DESCRIPTOR_TYPE_STORAGE_BUFFER { "w" } else { "" });
            // a table of buffer addresses: what it holds
            let mut b = [0u8; 0x50];
            if (0x10..=0x100).contains(&r.size) && crate::sys::mem_read(r.addr, &mut b) {
                for w in b[..(r.size as usize).min(0x50) & !7].chunks_exact(8) {
                    s += &format!(",{:x}", u64::from_le_bytes(w.try_into().unwrap_or_default()));
                }
            }
        }
    }
    crate::vlog!("cs {key:016x} {groups} groups:{s}");
}
