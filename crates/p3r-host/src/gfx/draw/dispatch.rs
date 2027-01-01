//! `vka_dispatch`, the order of a dispatch against the work after it, and the census of the dispatches.
//!
//! NVN orders a dispatch against later work only through the game's barriers, so the barrier after a
//! dispatch is left pending (`vka_disp_pend`) and recorded only before other GPU work in the same command
//! buffer ([`settle`]); a full barrier recorded meanwhile settles it.

use super::segs::C0At;
use super::spill;
use super::stats;
use super::taa;
use super::retype;
use super::unplaced::{hex, Cause, Kind, COUNTS};
use super::{state, Draw};
use crate::gfx::bind::{what, NSTAGE};
use crate::gfx::nvn::draw_state::DState;
use crate::gfx::nvn::obj::Prog;
use crate::gfx::nvn::rec::Dispatch;
use crate::gfx::pso::layout::Layout;
use crate::gfx::shader::types::{ProgSh, Shader};
use crate::gfx::vk::*;
use crate::{draw_skip, draw_skip_unplaced, vlog, vred_once};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

#[cfg(all(target_os = "android", not(test)))]
pub mod live;

/// The compute stage.
const CS: usize = 5;
/// `DMSH_C0_DISPATCH` and `DMSH_C0_DISPATCH_NVN2`: where c0 holds the group counts, for the SDK of each
/// Switch.
const C0_DISPATCH: u64 = 0x200;
const C0_DISPATCH_NVN2: u64 = 4;
/// `vka_nvn2`: this game's SDK is built for the Switch 2.
const NVN2: u32 = 1;
const CENSUS: usize = 256;
/// No shader's key.
const MIXED: u64 = u64::MAX;

pub type Stages = [*mut Shader; NSTAGE];

/// What the dispatch needs of the rest of the host.
pub trait Api: taa::Api {
    /// `draws_on`.
    fn on(&mut self) -> bool;
    /// `statics`.
    fn statics_ok(&mut self, d: &mut Draw) -> bool;
    /// `vka_rp_end`.
    fn rp_end(&mut self, d: &mut Draw);
    /// `prog_ps`; `None`: not looked up.
    fn program(&mut self, d: &mut Draw, p: *const Prog) -> Option<ProgSh>;
    fn layout(&mut self, sh: &Stages) -> Option<Layout>;
    /// `vka_cs_pipeline_frame`; null while it is made in the background or when it failed.
    fn pipeline(&mut self, cs: *mut Shader, lay: &Layout) -> VkPipeline;
    /// `vka_pso_last_pending`.
    fn last_pending(&mut self) -> bool;
    /// `vka_gpu_addr`.
    fn gpu_addr(&mut self, addr: u64, n: u64) -> Option<(VkBuffer, VkDeviceSize)>;
    /// `spill_buf`: the buffer holds a slice of `slice` bytes.
    fn spill_buf(&mut self, d: &mut Draw, slice: u32) -> bool;
    /// `vka_tex_bc_sync_any_pending`.
    fn bc_pending(&mut self) -> bool;
    /// `vka_tex_id_class_rec`, `vka_tex_id_texel`, `vka_cs_pipeline_img`.
    fn class(&mut self, tid: i32) -> i32;
    fn texel(&mut self, tid: i32) -> (i32, VkFormat);
    fn variant(&mut self, cs: *mut Shader, lay: &Layout, m: retype::Masks) -> VkPipeline;
    fn is_buffer(&mut self, tid: i32) -> bool;
    /// `tbuf_img_gpu` and `tbuf_img_make` (not dry).
    fn img_gpu(&mut self, d: &mut Draw, tid: i32, dim: u8) -> bool;
    fn img_make(&mut self, d: &mut Draw, tid: i32, dim: u8);
    /// `tbuf_gcopy_end`.
    fn gcopy_end(&mut self, d: &mut Draw);
    /// `vka_tex_fb_loop_take`, on a device with feedback loops.
    fn fb_loop_take(&mut self);
    /// The images over what the dispatches before stored.
    fn refresh(&mut self, cb: VkCommandBuffer);
    /// Whether the game recorded a barrier since the first of those stores.
    fn refresh_barrier(&mut self) -> bool;
    /// The same when an image was uploaded over a store that is not done since.
    fn refresh_late(&mut self, cb: VkCommandBuffer);
    /// `vka_barrier`.
    fn barrier(&mut self, cb: VkCommandBuffer);
    fn barrier_stages(&mut self, cb: VkCommandBuffer, src: u32, src_access: u32, dst: u32, dst_access: u32);
    /// Whether `vka_disp_pend` is `cb`.
    fn pend_is(&mut self, cb: VkCommandBuffer) -> bool;
    /// Makes `cb` pending; the one before.
    fn swap_pend(&mut self, cb: VkCommandBuffer) -> VkCommandBuffer;
    /// `vka_disp_cleared`, zeroed.
    fn take_cleared(&mut self) -> u64;
    fn copy(&mut self, cb: VkCommandBuffer, src: VkBuffer, dst: VkBuffer, regions: &[VkBufferCopy]);
    fn bind_pipeline(&mut self, cb: VkCommandBuffer, p: VkPipeline);
    /// Whether `DM_VK_SKIP_CS` names the shader `key`; with `DM_VK_SKIP_CS_BIG=n` only its next n dispatches
    /// of 40 groups or more.
    fn left_out(&mut self, _d: &mut Draw, _key: u64, _groups: u64) -> bool {
        false
    }
    /// Logs the dispatch when `DM_VK_LOG_CS` names the shader `key`.
    fn log(&mut self, _d: &mut Draw, _n: usize, _key: u64, _groups: u64) {}
    fn cmd_dispatch(&mut self, cb: VkCommandBuffer, x: u32, y: u32, z: u32);
    /// `vkCmdDispatchBase` of `[base x, y, z, count x, y, z]`.
    fn cmd_dispatch_base(&mut self, cb: VkCommandBuffer, part: [u32; 6]);
    fn cmd_dispatch_indirect(&mut self, cb: VkCommandBuffer, buf: VkBuffer, off: VkDeviceSize);
    /// `vka_mod_off`: the module of a game address and the offset in it.
    fn mod_off(&mut self, addr: u64) -> Option<(String, u64)>;
}

/// The draw path's parts written beside this one.
pub trait Later {
    /// `walk_all`: every stage's bindings into `d.walk`.
    fn walk(&mut self, d: &mut Draw, s: &DState, sh: &Stages);
    /// `make_sampled_images`; `dry`: records nothing, true when there is one.
    fn make_sampled(&mut self, d: &mut Draw, s: &DState, sh: &Stages, dry: bool) -> bool;
    /// `bc_sync_reads`.
    fn bc_reads(&mut self, d: &mut Draw, sh: &Stages, keep_pass: bool, at: &str);
    /// `bind_sets` for the compute bind point.
    fn bind(&mut self, d: &mut Draw, s: &DState, sh: &Stages, lay: &Layout, c0: &mut C0At) -> bool;
}

#[derive(Clone, Copy, Default)]
struct Seen {
    key: u64,
    caller: u64,
    n: u64,
    groups: u64,
}

/// The dispatches by shader key and call site since the last census. Valid as zero bytes.
struct Census {
    e: [Seen; CENSUS],
    dropped: u64,
    frame: u64,
}

impl Census {
    fn count(&mut self, key: u64, caller: u64, groups: u64) {
        let h = (key ^ caller.wrapping_mul(0x9e3779b97f4a7c15)).wrapping_mul(0xff51afd7ed558ccd);
        for k in 0..CENSUS {
            let e = &mut self.e[((h >> 56) as usize + k) % CENSUS];
            if e.n == 0 {
                e.key = key;
                e.caller = caller;
            } else if e.key != key || e.caller != caller {
                continue;
            }
            e.n = e.n.wrapping_add(1);
            e.groups = e.groups.wrapping_add(groups);
            return;
        }
        self.dropped = self.dropped.wrapping_add(1);
    }
}

/// This part's field of [`Draw`]. Valid as zero bytes.
pub struct State {
    census: Census,
    /// Pending barriers recorded later, and never needed.
    settled: u64,
    saved: u64,
    /// The shader of the dispatches since the images over their stores were looked at: 0 none, `MIXED` several.
    since: u64,
    pub taa: taa::State,
    pub stats: stats::State,
}

impl State {
    /// Pending barriers recorded where the state was not at hand ([`live::settle_outside`]).
    pub fn add_settled(&mut self, n: u64) {
        self.settled = self.settled.wrapping_add(n);
    }

    /// `vka_disp_census`'s line, and the window started again. `cleared`: the pending barriers a full
    /// barrier settled.
    pub fn census_line(&mut self, frame: u64, cleared: u64, mut mod_off: impl FnMut(u64) -> Option<(String, u64)>) -> Option<String> {
        let c = &self.census;
        let nf = frame.saturating_sub(c.frame);
        let mut all = c.dropped;
        let mut idx = [0usize; 6];
        let mut n = 0;
        for i in 0..CENSUS {
            if c.e[i].n == 0 {
                continue;
            }
            all = all.wrapping_add(c.e[i].n);
            let mut j = if n < 6 {
                n += 1;
                n - 1
            } else if c.e[i].n > c.e[idx[5]].n {
                5
            } else {
                continue;
            };
            idx[j] = i;
            while j > 0 && c.e[idx[j - 1]].n < c.e[idx[j]].n {
                idx.swap(j - 1, j);
                j -= 1;
            }
        }
        let line = (nf != 0 && all != 0).then(|| {
            let per = |v: u64| v as f64 / nf as f64;
            let unneeded = self.saved.wrapping_add(cleared.saturating_sub(self.settled));
            let mut b = format!(
                "dispatches up to frame {frame}: {:.1} a frame; barriers after them recorded {:.1} a frame, not needed {:.1} (DM_VK_DISPATCH_ORDER); most:",
                per(all),
                per(self.settled),
                per(unneeded)
            );
            for (k, &i) in idx[..n].iter().enumerate() {
                let e = &c.e[i];
                let (name, off) = mod_off(e.caller).unwrap_or_else(|| ("?".into(), e.caller));
                b.push_str(&format!(
                    "{} {:016x} from {name}+{} {:.1} a frame ({:.0} groups each)",
                    if k > 0 { "," } else { "" },
                    e.key,
                    hex(off),
                    per(e.n),
                    e.groups as f64 / e.n as f64
                ));
            }
            // the C's buffer of 900 bytes
            let mut at = b.len().min(899);
            while !b.is_char_boundary(at) {
                at -= 1;
            }
            b.truncate(at);
            b
        });
        self.census.e = [Seen::default(); CENSUS];
        self.census.dropped = 0;
        self.census.frame = frame;
        self.settled = 0;
        self.saved = 0;
        line
    }
}

/// `vka_disp_census`.
pub fn census(api: &mut impl Api, st: &mut State, frame: u64) {
    let cleared = api.take_cleared();
    if let Some(line) = st.census_line(frame, cleared, |a| api.mod_off(a)) {
        vlog!("{line}");
    }
}

/// `vka_disp_settle`: records the barrier the last dispatch in `cb` left pending.
pub fn settle(api: &mut impl Api, st: &mut State, cb: VkCommandBuffer) {
    if cb.is_null() || !api.pend_is(cb) {
        return;
    }
    st.settled = st.settled.wrapping_add(1);
    // scoped to the compute writes; it clears the pending mark
    api.barrier_stages(
        cb,
        VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
        VK_ACCESS_SHADER_WRITE_BIT,
        VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
        VK_ACCESS_MEMORY_READ_BIT | VK_ACCESS_MEMORY_WRITE_BIT,
    );
}

/// The retype's calls for one shader and layout.
struct Variants<'a, A> {
    api: &'a mut A,
    cs: *mut Shader,
    lay: &'a Layout,
}

impl<A: Api> retype::Api for Variants<'_, A> {
    fn class(&mut self, tid: i32) -> i32 {
        self.api.class(tid)
    }
    fn texel(&mut self, tid: i32) -> (i32, VkFormat) {
        self.api.texel(tid)
    }
    fn variant(&mut self, m: retype::Masks) -> VkPipeline {
        self.api.variant(self.cs, self.lay, m)
    }
    fn last_pending(&mut self) -> bool {
        self.api.last_pending()
    }
}

/// The compute stage's walked results, none when the walk failed.
fn walked(d: &Draw) -> usize {
    d.walk.results(CS).len()
}

/// The groups of a direct dispatch, negative counts as none.
fn groups(dp: &Dispatch) -> u64 {
    let n = |v: i32| u64::from(v.max(0) as u32);
    n(dp.x).wrapping_mul(n(dp.y)).wrapping_mul(n(dp.z))
}

/// `vka_dispatch`: the dispatch record `dp` of the queue whose state is `s`.
///
/// # Safety
/// On the replaying thread. The shaders `api` resolves live as long as the process.
pub unsafe fn dispatch<A: Api + Later>(api: &mut A, d: &mut Draw, s: &mut DState, dp: &Dispatch) {
    let cb = d.cb;
    if cb.is_null() || !api.on() || !api.statics_ok(d) {
        COUNTS.skip();
        return;
    }
    if s.inited == 0 {
        s.reset(state::stamp);
    }
    // the pass ends before the shader is looked at
    api.rp_end(d);
    let mut sh: Stages = [std::ptr::null_mut(); NSTAGE];
    let mut bad = 0;
    match super::prog::resolve(s.cprog, CS as u32, &mut bad, |p| api.program(d, p)) {
        Some(p) => sh[CS] = p,
        None => {
            draw_skip!("dispatch skipped: no shader library");
            return;
        }
    }
    if bad != 0 {
        COUNTS.skip();
        COUNTS.skip_device(Cause::Shader);
        return;
    }
    let cs = sh[CS];
    if cs.is_null() {
        draw_skip!("dispatch with no compute shader bound: skipped");
        return;
    }
    // SAFETY: a resolved shader lives as long as the process.
    let key = unsafe { (*cs).key };
    // a test switch: what is lost when this shader's work does not arrive
    if api.left_out(d, key, groups(dp)) {
        COUNTS.skip();
        return;
    }
    let Some(lay) = api.layout(&sh) else {
        draw_skip!("dispatch skipped: no pipeline layout");
        return;
    };
    let mut p = api.pipeline(cs, &lay);
    if p.is_null() {
        COUNTS.skip();
        if api.last_pending() {
            COUNTS.skip_warm();
        } else {
            COUNTS.skip_device(Cause::Pipeline);
        }
        return;
    }
    s.b.dispatch = [dp.x as u32, dp.y as u32, dp.z as u32];
    s.b.nvn2 = NVN2;
    let (mut ib, mut io) = (VkBuffer::NULL, 0);
    if dp.ind != 0 {
        match api.gpu_addr(dp.ind, 12) {
            Some((b, o)) if o & 3 == 0 => (ib, io) = (b, o),
            _ => {
                draw_skip_unplaced!(Kind::Indirect, dp.ind, "indirect dispatch arguments at {} are not in placed guest RAM: skipped", hex(dp.ind));
                return;
            }
        }
    }
    // shared memory in the spill buffer: the slices this dispatch binds
    // SAFETY: a made shader.
    let sb = unsafe { spill::bytes(cs) };
    let mut ns = 0;
    if sb != 0 {
        if !api.spill_buf(d, sb) {
            draw_skip!("dispatch of {key:016x} skipped: no shared memory spill buffer of {sb} bytes");
            return;
        }
        let cap = d.guest.spill.cap() / u64::from(sb);
        let total = if dp.ind != 0 { cap } else { groups(dp) };
        ns = total.min(cap).max(1);
        d.guest.spill.range = ns * u64::from(sb);
        if dp.ind != 0 {
            vred_once!("indirect dispatch of a program with its shared memory in the spill buffer ({key:016x}): its {ns} slices are shared by workgroups that many apart");
        }
    }
    let mut c0 = C0At::default();
    api.walk(d, s, &sh);
    // The images of buffers the dispatches before stored into, for a shader that reads the pool. Those of one
    // shader in a row without a barrier of the game between them cannot read each other's stores.
    if d.walk.pool[CS] != 0 && ((d.disp.since != 0 && d.disp.since != key) || api.refresh_barrier()) {
        api.refresh(cb);
        d.disp.since = 0;
    }
    d.disp.since = if d.disp.since == 0 || d.disp.since == key { key } else { MIXED };
    // sampled images and their BC alias writes before the dispatch's writes
    if api.bc_pending() || api.make_sampled(d, s, &sh, true) {
        api.make_sampled(d, s, &sh, false);
        api.bc_reads(d, &sh, false, "dispatch sampled texture");
    }
    let n = walked(d);
    // SAFETY: as above; the declared formats are set when the shader is made.
    let (idecl, decl_views) = unsafe { (&(*cs).idecl, (*cs).idecl_views != 0) };
    let mut v = Variants { api: &mut *api, cs, lay: &lay };
    match retype::retype(&mut v, idecl, decl_views, &mut d.walk.r[CS][..n], p) {
        Some(q) => p = q,
        None => {
            // its retyped variant is being made in the background
            COUNTS.skip();
            COUNTS.skip_warm();
            return;
        }
    }
    if taa::KEYS.contains(&key) && taa::run(api, &mut d.disp.taa, &d.ub.q, &d.walk.r[CS][..n], cb, s.b.tex_first, s.b.tex_base) {
        COUNTS.dispatch();
        return;
    }
    // buffer textures read as images: their copies (no pass is open)
    d.texel.img_reset();
    for i in 0..n {
        let r = d.walk.r[CS][i];
        if r.what == what::TEX && r.tid != 0 && i32::from(r.desc) != VK_DESCRIPTOR_TYPE_STORAGE_IMAGE && api.is_buffer(r.tid) && api.img_gpu(d, r.tid, r.dim) {
            api.img_make(d, r.tid, r.dim);
        }
    }
    api.refresh_late(cb);
    d.texel.set_dispatch(true);
    api.log(d, n, key, groups(dp));
    let refused = COUNTS.storage().0;
    let ok = api.bind(d, s, &sh, &lay, &mut c0);
    let (now, at) = COUNTS.storage();
    if now != refused {
        static SAID: AtomicU32 = AtomicU32::new(0);
        if SAID.fetch_add(1, Relaxed) < 24 {
            vlog!("dispatch of {key:016x} ({} groups): {} storage buffers not bound, the last at {}: what it writes there is lost", groups(dp), now - refused, hex(at));
        }
    }
    d.texel.set_dispatch(false);
    // the barrier after the texel buffer copies the GPU makes, whether it is recorded or not
    api.gcopy_end(d);
    api.fb_loop_take();
    if !ok {
        COUNTS.skip();
        return;
    }
    // the group counts the GPU wrote, into c0's dispatch words before the dispatch reads them
    if dp.ind != 0 && !c0.buf.is_null() {
        // a copy: after the dispatches before it
        settle(api, &mut d.disp, cb);
        let region = |to| VkBufferCopy { srcOffset: io, dstOffset: c0.off + to, size: 12 };
        let c = [region(C0_DISPATCH), region(C0_DISPATCH_NVN2)];
        api.copy(cb, ib, c0.buf, &c[..if s.b.nvn2 != 0 { 2 } else { 1 }]);
        api.barrier(cb);
    }
    #[cfg(all(target_os = "android", not(test)))]
    crate::gfx::perf::passes::name(p.0, key);
    api.bind_pipeline(cb, p);
    if dp.ind != 0 {
        api.cmd_dispatch_indirect(cb, ib, io);
    } else if dp.x > 0 && dp.y > 0 && dp.z > 0 {
        let (x, y, z) = (dp.x as u32, dp.y as u32, dp.z as u32);
        if sb != 0 && groups(dp) > ns {
            // more groups than slices: parts, a barrier between two
            for (i, part) in spill::parts(x, y, z, ns).enumerate() {
                if i > 0 {
                    api.barrier(cb);
                }
                api.cmd_dispatch_base(cb, part);
            }
        } else {
            api.cmd_dispatch(cb, x, y, z);
        }
    }
    d.disp.census.count(key, dp.caller, if dp.ind != 0 { 0 } else { groups(dp) });
    if sb != 0 {
        // frees the spill buffer for the next dispatch
        api.barrier(cb);
    } else if api.swap_pend(cb) == cb {
        // the one the dispatch before this one left: never recorded
        d.disp.saved = d.disp.saved.wrapping_add(1);
    }
    COUNTS.dispatch();
}

#[cfg(test)]
mod tests;
