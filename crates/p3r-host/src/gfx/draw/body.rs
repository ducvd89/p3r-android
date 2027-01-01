//! One draw of the replay, step by step (`vka_draw`, `draw_body`, `vka_mdi_gpu`, `skip_fs`). The numbers
//! beside the steps are the lines of the C's `vka_draw.c`. Each `draw_skip!` counts a skip and says it
//! four times at most; a plain `return` counts nothing.

use super::stats::{Times, PROF_EVERY};
use crate::gfx::pso::layout::Layout;
use crate::gfx::shader::types::{Shader, NSTAGE};

/// The keys of `DM_VK_SKIP_FS` at most.
const SKIP_KEYS: usize = 8;

/// The shader keys a switch names. Valid as zero bytes.
pub struct SkipKeys {
    /// The switches' generation the keys below were read at; 0: never (the generations start at 1).
    seen: u32,
    keys: [u64; SKIP_KEYS],
    nk: usize,
}

/// What the draws keep between each other. Valid as zero bytes.
pub struct State {
    /// `DM_VK_SKIP_FS`: draws left out by their pixel shader.
    pub skip_fs: SkipKeys,
    /// `DM_VK_SKIP_CS`: dispatches left out by their shader.
    pub skip_cs: SkipKeys,
    /// `DM_VK_LOG_CS`: dispatches logged with the buffers they use.
    pub log_cs: SkipKeys,
    /// The last draw's shaders and their layout (layouts live as long as the device).
    lsh: [*mut Shader; NSTAGE],
    llay: Layout,
    lok: bool,
    /// Draws since the last timed one.
    tick: u32,
    pt_last: u64,
    pt_ph: usize,
}

/// C's `strtoull` in base 16: the value and what follows it; `None`: no digits.
fn hex_prefix(s: &str) -> Option<(u64, &str)> {
    let mut t = s.trim_start_matches([' ', '\t', '\n', '\r', '\x0b', '\x0c']);
    let negative = t.starts_with('-');
    if t.starts_with(['+', '-']) {
        t = &t[1..];
    }
    let b = t.as_bytes();
    if b.len() > 2 && b[0] == b'0' && (b[1] | 32) == b'x' && b[2].is_ascii_hexdigit() {
        t = &t[2..];
    }
    let n = t.bytes().take_while(u8::is_ascii_hexdigit).count();
    if n == 0 {
        return None;
    }
    let v = u64::from_str_radix(&t[..n], 16).map(|v| if negative { v.wrapping_neg() } else { v }).unwrap_or(u64::MAX);
    Some((v, &t[n..]))
}

impl SkipKeys {
    /// `skip_fs` (C 2591-2598): whether the switch names the shader `key`. `env` is read again only when
    /// the switches changed.
    pub fn names(&mut self, generation: u32, env: impl FnOnce() -> Option<String>, key: u64) -> bool {
        if generation != self.seen {
            self.seen = generation;
            self.nk = 0;
            let v = env().unwrap_or_default();
            let mut s = v.as_str();
            while !s.is_empty() && self.nk < SKIP_KEYS {
                let Some((k, rest)) = hex_prefix(s) else { break };
                self.keys[self.nk] = k;
                self.nk += 1;
                // one separator of any kind
                let mut c = rest.chars();
                c.next();
                s = c.as_str();
            }
        }
        self.keys[..self.nk].contains(&key)
    }
}

impl State {
    /// C 2713: the layout of the same shaders as the last draw's.
    pub fn layout(&mut self, sh: &[*mut Shader; NSTAGE], make: impl FnOnce() -> Option<Layout>) -> Option<Layout> {
        if self.lok && self.lsh == *sh {
            return Some(self.llay);
        }
        self.lok = false;
        let lay = make()?;
        self.lsh = *sh;
        self.llay = lay;
        self.lok = true;
        Some(lay)
    }

    /// C 2624: whether this draw is the timed one of [`PROF_EVERY`].
    pub fn sample(&mut self) -> bool {
        self.tick = self.tick.wrapping_add(1);
        if self.tick < PROF_EVERY {
            return false;
        }
        self.tick = 0;
        // above every phase: the first mark adds nothing
        self.pt_ph = usize::MAX;
        true
    }

    /// `PT(i)` (C 2429) of a timed draw: the ticks since the phase before go to it, when it was marked.
    pub fn mark(&mut self, times: &mut Times, i: usize, now: u64) {
        if i > 0 && self.pt_ph == i - 1 {
            times.pt[i - 1] = times.pt[i - 1].wrapping_add(now.wrapping_sub(self.pt_last));
        }
        self.pt_last = now;
        self.pt_ph = i;
    }
}

#[cfg(all(target_os = "android", not(test)))]
pub use live::{bind, cntvct, draw, mdi_gpu};

#[cfg(all(target_os = "android", not(test)))]
mod live {
    use crate::gfx::draw::area::{self, DreadAct};
    use crate::gfx::draw::dynst::Cmd;
    use crate::gfx::draw::hazard::{self, Args};
    use crate::gfx::draw::indirect::{self, Call, Issue, Start};
    use crate::gfx::draw::pass_live::PassLive;
    use crate::gfx::draw::segs::C0At;
    use crate::gfx::draw::unplaced::{Cause, COUNTS};
    use crate::gfx::draw::{drawst, fmt, guest, key, live, prog, state, vin, walk, writes, Draw};
    use crate::gfx::nvn::draw_state::DState;
    use crate::gfx::nvn::rec::{Scissor, SetRt};
    use crate::gfx::pso::key::GKey;
    use crate::gfx::pso::{layout, store};
    use crate::gfx::shader::modules;
    use crate::gfx::shader::types::{Shader, NSTAGE};
    use crate::gfx::tex::{memo, sync, viewof};
    use crate::gfx::vk::*;
    use crate::gfx::{replay, vka};
    use crate::draw_skip;
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

    unsafe extern "C" {
        // gfx/ctl/live.rs
        static vka_env_gen: AtomicU32;
    }

    const VERTEX: usize = 0;
    const FRAGMENT: usize = 1;
    const GEOMETRY: usize = 2;

    /// The counter the timings read.
    pub fn cntvct() -> u64 {
        let v: u64;
        // SAFETY: the virtual counter is readable at EL0.
        unsafe { std::arch::asm!("mrs {v}, cntvct_el0", v = out(reg) v, options(nomem, nostack)) };
        v
    }

    fn mark(d: &mut Draw, i: usize) {
        if d.prof {
            d.body.mark(&mut d.disp.stats.times, i, cntvct());
        }
    }

    /// The ticks a timed part of the sets took.
    pub fn timed<R>(d: &mut Draw, slot: usize, f: impl FnOnce(&mut Draw) -> R) -> R {
        if !d.prof {
            return f(d);
        }
        let t = cntvct();
        let r = f(d);
        d.disp.stats.times.ps[slot] = d.disp.stats.times.ps[slot].wrapping_add(cntvct().wrapping_sub(t));
        r
    }

    fn mdi_caps() -> indirect::Caps {
        // SAFETY: the device is up and its calls are loaded.
        unsafe {
            let v = vka::v();
            let calls = &*std::ptr::addr_of!(vka::vk);
            indirect::Caps {
                draw_count: v.draw_count != 0,
                max_count: v.props.limits.maxDrawIndirectCount,
                has_arrays: calls.vkCmdDrawIndirectCount.is_some(),
                has_elements: calls.vkCmdDrawIndexedIndirectCount.is_some(),
            }
        }
    }

    /// `vka_mdi_gpu` (C 2628-2634): the whole multi-draw can be one native call.
    pub fn mdi_gpu(indexed: bool, prim: i32, n: u32, stride: u32) -> bool {
        indirect::mdi_gpu(indexed, prim, n, stride, mdi_caps())
    }

    /// `vka_draw` (C 2621-2627): one draw of the queue whose state is `s`, one in [`super::PROF_EVERY`]
    /// timed.
    ///
    /// # Safety
    /// On the replaying thread. The state's programs live as long as its record.
    pub unsafe fn draw(d: &mut Draw, s: &mut DState, rt: &SetRt, has_rt: bool, sc: &Scissor, has_sc: bool, call: Call) {
        if !d.body.sample() {
            // SAFETY: the caller's contract.
            unsafe { body(d, s, rt, has_rt, sc, has_sc, call) };
            return;
        }
        d.prof = true;
        let t0 = cntvct();
        // SAFETY: the caller's contract.
        unsafe { body(d, s, rt, has_rt, sc, has_sc, call) };
        let times = &mut d.disp.stats.times;
        times.tot = times.tot.wrapping_add(cntvct().wrapping_sub(t0));
        times.n = times.n.wrapping_add(1);
        d.prof = false;
    }

    /// `rp_begin` with what the draw's walk answers.
    #[allow(clippy::too_many_arguments)]
    fn rp_begin(d: &mut Draw, s: &DState, sh: &[*mut Shader; NSTAGE], rt: &SetRt, has_rt: bool, sc: &Scissor, has_sc: bool, same: bool) -> bool {
        let cb = d.cb;
        let mut later = walk::PassLater { walk: &d.walk, sh, d: s, dy: &mut d.bound.dy, img: |tid| crate::gfx::tex::id::img(tid, cb) };
        d.pass.begin(&mut PassLive { ub: &mut d.ub }, &mut later, cb, rt, has_rt, sc, has_sc, s, same)
    }

    /// `bind_sets`: every stage's writes, then the push.
    pub fn bind(d: &mut Draw, s: &DState, sh: &[*mut Shader; NSTAGE], lay: &layout::Layout, bp: VkPipelineBindPoint, c0: Option<&mut C0At>) -> bool {
        // read once for all the stages
        // SAFETY: no arguments.
        let (frame, fence) = unsafe { (replay::capi::vka_frame(), crate::gfx::fence::live::vka_fence_last()) };
        d.bind_sets(s, sh, lay, bp, c0, |d, st, shader, c0: Option<&mut C0At>| {
            let mut w = writes::live::Writer {
                cb: d.cb,
                tbs_sub: d.tbs_sub,
                frame,
                fence,
                ub: &mut d.ub,
                guest: &mut d.guest,
                texel: &mut d.texel,
                rtl: &mut d.pass.rtl,
                statics: &d.statics,
                times: d.prof.then_some(&mut d.disp.stats.times),
            };
            let fixed = w.fixed();
            // SAFETY: a made shader, alive as long as the process.
            unsafe { writes::stage_writes(&mut w, &mut d.binds, &mut d.writes, &fixed, s, st, shader, d.walk.results(st), d.walk.pool[st], c0) }
        })
    }

    /// `draw_body` (C 2648-3160).
    ///
    /// # Safety
    /// As [`draw`].
    unsafe fn body(d: &mut Draw, s: &mut DState, rt: &SetRt, has_rt: bool, sc: &Scissor, has_sc: bool, mut call: Call) {
        // 2649: no command buffer, draws off, no static buffers
        if d.cb.is_null() || !live::on() || !d.statics_ok() {
            COUNTS.skip();
            return;
        }
        // 2650: nothing to draw
        if call.empty() {
            return;
        }
        // 2651
        if let Some(t) = call.unknown_index_type() {
            draw_skip!("unknown index type {t}: skipped");
            return;
        }
        d.take_invalidate();
        // 2655
        if s.inited == 0 {
            s.reset(state::stamp);
        }
        // 2656-2662: indirect-count multi-draws
        let cb = d.cb;
        let multi = match indirect::mdi_start(&call, mdi_caps(), |a, out| guest::cpu_read(&mut guest::live::Host { cb }, &d.ub.q, a, out)) {
            Start::Go(m) => m,
            Start::Later => return,
            Start::PastCount => {
                d.rtlog_skip(rt, has_rt, s, "not drawn: past its multi-draw's count as the CPU reads it");
                return;
            }
        };
        // 2663
        s.b.base_instance = call.base_instance();
        // 2664-2668: the shaders
        let mut sh: [*mut Shader; NSTAGE] = [std::ptr::null_mut(); NSTAGE];
        let mut bad = 0;
        mark(d, 0);
        for st in 0..5 {
            // SAFETY: the state's programs live while its records are replayed.
            match prog::resolve(s.bst[st], st as u32, &mut bad, |p| unsafe { prog::lookup(&mut d.progs, p) }) {
                Some(x) => sh[st] = x,
                None => {
                    draw_skip!("draw skipped: no shader library");
                    return;
                }
            }
        }
        if bad != 0 {
            COUNTS.skip();
            COUNTS.skip_device(Cause::Shader);
            return;
        }
        if sh[VERTEX].is_null() {
            draw_skip!("draw with no vertex shader bound: skipped");
            return;
        }
        // 2672
        if drawst::all_culled(s) {
            d.rtlog_skip(rt, has_rt, s, "not drawn: both faces culled");
            return;
        }
        // 2673-2677
        let prim = call.prim();
        let (topo, expand) = fmt::topology(prim);
        if expand < 0 {
            draw_skip!("primitive type {prim} not on Vulkan: the draw is skipped");
            return;
        }
        let mut inst = call.instances();
        // 2689-2705: quads and line loops drawn indirectly read their record here
        if expand != 0 && call.ind() != 0 {
            let mut api = indirect::Live { cb, q: &d.ub.q };
            let Some(n) = indirect::expand_indirect(&mut api, &mut call) else { return };
            inst = n;
            s.b.base_instance = call.base_instance();
        }
        // SAFETY: resolved shaders live as long as the process.
        let fs_key = unsafe { sh[FRAGMENT].as_ref() }.map(|x| x.key);
        // 2706
        if let Some(k) = fs_key {
            if d.body.skip_fs.names(unsafe { vka_env_gen.load(Relaxed) }, || crate::env::get("DM_VK_SKIP_FS"), k) {
                COUNTS.skip();
                return;
            }
        }
        mark(d, 1);
        // 2710-2714: the layout
        // SAFETY: shaders live as long as the process.
        let Some(lay) = d.body.layout(&sh, || layout::of(&sh.map(|x| unsafe { x.as_ref() }), false)) else {
            draw_skip!("draw skipped: no pipeline layout");
            return;
        };
        mark(d, 2);
        // SAFETY: the device is up.
        let v = unsafe { vka::v() };
        // 2717: the walk
        timed(d, 0, |d| {
            let q = std::ptr::from_ref(&d.ub.q).cast_mut().cast::<c_void>();
            // SAFETY: the draw's shaders are made; the reader only reads the update queue.
            unsafe { walk::walk_all(&mut d.walk, s, &sh, v.sb_align, Some(guest::live::rd_cb), q) };
        });
        // 2731-2734: the key starts here: integer buffer textures are classed before their images are made
        let mut k = GKey::ZERO;
        walk::tex_masks(&mut d.walk, &sh, &mut k.tex_u, &mut k.tex_s, &mut walk::live::Live);
        // 2735
        d.texel.img_reset();
        // 2737-2745: images first used by this draw, and the alias copies it samples
        let images_pending = d.make_images(s, &sh, true);
        if images_pending || sync::any_pending() {
            if images_pending && d.make_sampled_images(s, &sh, true) {
                if d.pass.r.on {
                    d.rp_end();
                }
                d.make_sampled_images(s, &sh, false);
            }
            let keep = !images_pending && d.rp_keeps(rt, has_rt, sc, has_sc, s);
            d.bc_reads(&sh, keep, "draw sampled texture");
        }
        if images_pending {
            d.rp_end();
            d.make_images(s, &sh, false);
        }
        // an image just uploaded over a store that is not done is copied from the memory before the pass
        if d.pass.r.on && crate::gfx::tex::refresh::late() {
            d.rp_end();
        }
        // 2748: a game barrier taken inside the pass is needed here
        let rast = s.rast_discard != 0;
        if d.pass.r.on
            && d.pass.r.bar_pending
            // SAFETY: the draw's shaders are alive.
            && hazard::bar_hazard(&d.walk, &sh, rast, || unsafe { walk::draw_writes(&d.walk, &sh, s) }, memo::in_pass_rec)
        {
            d.pass.bar_late = d.pass.bar_late.wrapping_add(1);
            d.rp_end();
        }
        // 2749: deferred uniform updates the draw could see
        if d.pass.r.on && !d.ub.q.is_empty() {
            let args = match &call {
                Call::Arrays(dw) => Args::Arrays(dw),
                Call::Elements(di) => Args::Indexed(di),
            };
            if d.ub_hazard(s, &sh, args, multi.n, multi.stride) {
                d.rp_end();
            }
        }
        // 2751-2772: depth the draw samples in the pass it goes on in
        let same = d.pass.open_for(rt, has_rt);
        let mut depth_checked_pass = u64::MAX;
        if same && (d.pass.r.df != 0 || d.pass.r.sf != 0) {
            let mut ds = false;
            if d.pass.r.rt_cont || !d.pass.r.dread || d.pass.r.dwrote {
                ds = d.depth_sampled(s, &sh);
                depth_checked_pass = COUNTS.render_passes();
            }
            let dw_d = d.depth_writes_d(s);
            let dw = d.depth_writes(s);
            let act = area::dloop_action(ds, dw_d, v.fb_loop != 0, false);
            let r = &d.pass.r;
            let split = !(ds && r.rt_cont) && !(dw && r.dread) && area::dfeed_split(ds, r.dwrote, act, true);
            if split {
                d.pass.dfeed_note(fs_key.unwrap_or(0));
            }
            if (ds && d.pass.r.rt_cont) || (dw && d.pass.r.dread) || split {
                d.rp_end();
            } else if act == DreadAct::Mark {
                d.pass.r.dread = true;
            } else if act == DreadAct::Keep {
                if v.fb_loop != 0 {
                    d.pass.r.dloop = true;
                }
                d.dloop_note(sh[FRAGMENT]);
            }
        }
        // 2773
        if !rp_begin(d, s, &sh, rt, has_rt, sc, has_sc, same) {
            COUNTS.skip();
            return;
        }
        // 2774-2784: a new pass needs its own look
        if (d.pass.r.df != 0 || d.pass.r.sf != 0) && !d.pass.r.dread && depth_checked_pass != COUNTS.render_passes() && d.depth_sampled(s, &sh) {
            let act = area::dloop_action(true, d.depth_writes_d(s), v.fb_loop != 0, false);
            // a clear the pass began with is ended before the draw samples that depth
            if area::dfeed_split(true, d.pass.r.dwrote, act, true) {
                d.pass.dfeed_note(fs_key.unwrap_or(0));
                d.rp_end();
                if !rp_begin(d, s, &sh, rt, has_rt, sc, has_sc, false) {
                    COUNTS.skip();
                    return;
                }
            }
            if act == DreadAct::Keep {
                if v.fb_loop != 0 {
                    d.pass.r.dloop = true;
                }
                d.dloop_note(sh[FRAGMENT]);
            } else {
                d.pass.r.dread = true;
            }
        }
        // 2785-2787
        if d.depth_writes(s) {
            d.pass.r.dwrote = true;
        }
        // SAFETY: the draw's shaders are alive.
        if !d.pass.r.swrite && unsafe { walk::draw_writes(&d.walk, &sh, s) } {
            d.pass.r.swrite = true;
        }
        s.b.samples = d.pass.r.samples;
        // 2788-2846: the key
        // SAFETY: a made shader's entry is readable.
        let fs = unsafe { sh[FRAGMENT].as_ref() }.map(|x| unsafe {
            let e = &*x.e;
            key::Fs { key: x.key, fout_mask: e.fout_mask, uint_mask: e.uint_mask, fout_types: e.fout_types, flags: e.flags, fcomp: x.fcomp }
        });
        let caps = key::Caps {
            fill_lines: v.fill_lines != 0,
            depth_clamp: v.depth_clamp != 0,
            logic_op: v.logic_op != 0,
            dual_src: v.dual_src != 0,
            // SAFETY: no arguments.
            gl_depth: unsafe { replay::capi::vka_depth_zero() } == 0,
        };
        let ps = sh[FRAGMENT];
        key::fill(&mut k, &d.pass.r, s, topo, caps, fs.as_ref(), |m| !modules::module(ps, m).is_null(), |u, i| modules::fout_retyped(ps, u, i));
        mark(d, 3);
        // 2849: vertex input
        let vcaps = vin::Caps {
            max_bindings: v.max_vin_bindings,
            divisor: v.divisor != 0,
            scaled_cvt: v.vin_scaled_cvt != 0,
            dynamic: v.vin_dyn != 0,
        };
        // SAFETY: the vertex shader is made and alive.
        unsafe { d.bound.vin.build_kept(vcaps, s, &*sh[VERTEX], &mut k) };
        mark(d, 4);
        // 2851-2864: the pipeline
        let p = store::gfx_pipeline(&sh, &lay, &k);
        let found = key::pipeline(
            p,
            store::last_pending,
            // SAFETY: the draw's shaders are alive.
            || rast || unsafe { walk::draw_writes(&d.walk, &sh, s) },
            &d.pass.r,
            key::now_count(call.ind(), call.mdi_cnt(), call.count()),
            |why, count, w, h| store::gfx_pipeline_now(&sh, why, count, w, h),
        );
        let Some(p) = found else { return };
        // 2874
        d.take_invalidate();
        #[cfg(all(target_os = "android", not(test)))]
        crate::gfx::perf::passes::name(p.0, fs_key.unwrap_or(0));
        d.bound.bind_pipeline(&mut Cmd(cb), d.dyn_filter, p);
        mark(d, 5);
        // 2878: feedback loops: from this draw's views only
        if v.fb_loop != 0 {
            viewof::fb_loop_take();
        }
        // 2913
        if !bind(d, s, &sh, &lay, VK_PIPELINE_BIND_POINT_GRAPHICS, None) {
            COUNTS.skip();
            return;
        }
        mark(d, 6);
        // 2915
        let fbl_seen = if v.fb_loop != 0 { viewof::fb_loop_take() } else { 0 };
        // 2923: vertex buffers
        d.take_invalidate();
        d.bound.vin.bind_kept(&mut Cmd(cb), v.vin_dyn != 0, s, &d.statics.zero, &d.statics.vdef);
        // 2926-3024: viewport, scissor, rasterizer, depth, stencil, bias, restart, feedback loop
        let env = drawst::Env {
            // SAFETY: no arguments.
            origin_ll: unsafe { replay::capi::vka_origin_ll() } != 0,
            // SAFETY: no arguments.
            queue_origin_ll: unsafe { replay::capi::vka_queue_origin_ll() } != 0,
            depth_bias_clamp: v.depth_bias_clamp != 0,
            fb_loop: v.fb_loop != 0,
        };
        let c = drawst::Call {
            scissor: has_sc.then_some(sc),
            topo,
            itype: call.itype(),
            has_gs: !sh[GEOMETRY].is_null(),
            fbl_seen,
            fs_key: fs_key.unwrap_or(0),
        };
        let mut cmd = Cmd(cb);
        let applied = drawst::apply(d.bound.set(&mut cmd, d.dyn_filter), s, &mut d.pass.r, env, &mut d.fbl_said, &c);
        let drawst::Applied::Done { restart } = applied else { return };
        // 3091: counting samples passed
        // SAFETY: a pass is open.
        unsafe { replay::capi::vka_oq_draw() };
        mark(d, 7);
        // 3095-3154: the draw
        let issue = Issue { expand, instances: inst, base_instance: s.b.base_instance, multi, restart, idx8: v.idx8 != 0 };
        let mut api = indirect::Live { cb, q: &d.ub.q };
        if indirect::issue(&mut api, &mut d.bound.ib, &mut Cmd(cb), &call, &issue) {
            mark(d, 8);
        }
    }
}

#[cfg(test)]
mod tests;
