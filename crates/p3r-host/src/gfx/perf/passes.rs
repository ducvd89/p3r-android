//! `DM_VK_PASS_TIMES=1`, a research switch (live): GPU time per render pass and per stretch of compute and copies
//! between passes, added up over 300 frames by size, attachments and shaders.
//!
//! The hooks lie under the encoder, so they run where the driver is called, in the command buffer's order. A
//! timestamp at the bottom of the pipe before and after each pass: work runs one after another on this GPU, so the
//! time between two of them is what was done there.

use crate::gfx::vk::*;
use crate::gfx::vka;
use std::collections::{HashMap, VecDeque};
use std::ffi::{CStr, c_void};
use std::fmt::Write as _;
use std::ptr::{addr_of, addr_of_mut, null};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, PoisonError};

/// Two a pass: about 40 frames of them.
const QUERIES: u32 = 8192;
/// Passes back before a result is read: some 12 frames, all done by then.
const LATE: usize = 1200;

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
struct Tag {
    w: u32,
    h: u32,
    colors: u32,
    depth: bool,
    /// Attachments read from memory at the start, and written to it at the end.
    loads: u32,
    stores: u32,
    first: u64,
    last: u64,
}

struct One {
    q: u32,
    tag: Tag,
    pipes: u32,
    /// The dispatches since the pass before, and the shader of the first and last of them.
    before: (u32, u64, u64),
}

#[derive(Default)]
struct State {
    pool: u64,
    at: u32,
    /// By command buffer: the present records its own beside the replay.
    open: HashMap<usize, One>,
    done: VecDeque<One>,
    before: (u32, u64, u64),
    bound: [u64; 2],
    last_end: u64,
    sums: HashMap<Tag, (u32, u32, f64)>,
    between: HashMap<(u64, u64), (u32, u32, f64)>,
    missed: u32,
}

static ON: AtomicBool = AtomicBool::new(false);
static STATE: Mutex<Option<State>> = Mutex::new(None);
/// Pipeline to shader key.
static NAMES: Mutex<Option<HashMap<u64, u64>>> = Mutex::new(None);

struct Next {
    begin: PFN_vkCmdBeginRendering,
    end: PFN_vkCmdEndRendering,
    bind: PFN_vkCmdBindPipeline,
    dispatch: PFN_vkCmdDispatch,
    base: PFN_vkCmdDispatchBase,
    indirect: PFN_vkCmdDispatchIndirect,
    reset: PFN_vkCmdResetQueryPool,
    stamp: PFN_vkCmdWriteTimestamp,
    results: PFN_vkGetQueryPoolResults,
    create: PFN_vkCreateQueryPool,
}
static NEXT: OnceLock<Next> = OnceLock::new();

fn next() -> &'static Next {
    NEXT.get().expect("a hook is in the table only once this is set")
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    f(STATE.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert_with(State::default))
}

/// The replay binds `pipe` for the shader `key`.
pub fn name(pipe: u64, key: u64) {
    if ON.load(Relaxed) {
        NAMES.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert_with(HashMap::new).insert(pipe, key);
    }
}

fn key_of(pipe: u64) -> u64 {
    NAMES.lock().unwrap_or_else(PoisonError::into_inner).as_ref().and_then(|n| n.get(&pipe).copied()).unwrap_or(0)
}

impl State {
    /// Two queries, reset in `cb`; None without a pool.
    unsafe fn take(&mut self, cb: VkCommandBuffer) -> Option<u32> {
        let n = next();
        if self.pool == 0 {
            let ci = VkQueryPoolCreateInfo { sType: VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO, queryType: VK_QUERY_TYPE_TIMESTAMP, queryCount: QUERIES, ..Default::default() };
            let mut p = VkQueryPool::NULL;
            // SAFETY: the device is up; ci and p outlive the call.
            if unsafe { (n.create)(vka::v().dev, &ci, null(), &mut p) } != VK_SUCCESS {
                return None;
            }
            self.pool = p.0;
        }
        let q = self.at;
        self.at = (q + 2) % QUERIES;
        // SAFETY: outside a pass; these two were read long ago.
        unsafe { (n.reset)(cb, VkQueryPool(self.pool), q, 2) };
        Some(q)
    }

    fn collect(&mut self) {
        // SAFETY: the device is up.
        let (dev, period) = unsafe { (vka::v().dev, f64::from(vka::v().props.limits.timestampPeriod)) };
        while self.done.len() > LATE {
            let Some(o) = self.done.pop_front() else { return };
            let mut r = [0u64; 2];
            // SAFETY: r holds both results.
            let ok = unsafe { (next().results)(dev, VkQueryPool(self.pool), o.q, 2, 16, r.as_mut_ptr().cast::<c_void>(), 8, VK_QUERY_RESULT_64_BIT as _) };
            if ok != VK_SUCCESS {
                self.missed += 1;
                continue;
            }
            let ms = |a: u64, b: u64| b.saturating_sub(a) as f64 * period / 1e6;
            if self.last_end != 0 && r[0] >= self.last_end && ms(self.last_end, r[0]) < 100.0 {
                let e = self.between.entry((o.before.1, o.before.2)).or_default();
                *e = (e.0 + 1, e.1 + o.before.0, e.2 + ms(self.last_end, r[0]));
            }
            self.last_end = r[1];
            let e = self.sums.entry(o.tag).or_default();
            *e = (e.0 + 1, e.1 + o.pipes, e.2 + ms(r[0], r[1]));
        }
    }
}

unsafe extern "C" fn begin(cb: VkCommandBuffer, ri: *const VkRenderingInfo) {
    let n = next();
    if ON.load(Relaxed) {
        // SAFETY: the caller's rendering info, whole during the call.
        let i = unsafe { &*ri };
        // SAFETY: as many colour attachments as it says.
        let colors = unsafe { std::slice::from_raw_parts(if i.colorAttachmentCount == 0 { std::ptr::NonNull::dangling().as_ptr() } else { i.pColorAttachments }, i.colorAttachmentCount as usize) };
        let (mut loads, mut stores) = (0, 0);
        // SAFETY: null or an attachment.
        for a in colors.iter().chain(unsafe { i.pDepthAttachment.as_ref() }).filter(|a| !a.imageView.is_null()) {
            loads += u32::from(a.loadOp == VK_ATTACHMENT_LOAD_OP_LOAD);
            stores += u32::from(a.storeOp == VK_ATTACHMENT_STORE_OP_STORE);
        }
        let tag = Tag {
            w: i.renderArea.extent.width,
            h: i.renderArea.extent.height,
            colors: colors.iter().filter(|a| !a.imageView.is_null()).count() as u32,
            // SAFETY: null or an attachment.
            depth: unsafe { i.pDepthAttachment.as_ref() }.is_some_and(|a| !a.imageView.is_null()),
            loads,
            stores,
            ..Tag::default()
        };
        with(|s| {
            // SAFETY: cb is recorded here, outside a pass.
            if let Some(q) = unsafe { s.take(cb) } {
                // SAFETY: as above.
                unsafe { (n.stamp)(cb, VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT, VkQueryPool(s.pool), q) };
                let before = std::mem::take(&mut s.before);
                s.open.insert(cb.0 as usize, One { q, tag, pipes: 0, before });
            }
        });
    }
    // SAFETY: the caller's.
    unsafe { (n.begin)(cb, ri) };
}

unsafe extern "C" fn end(cb: VkCommandBuffer) {
    // SAFETY: the caller's.
    unsafe { (next().end)(cb) };
    if ON.load(Relaxed) {
        with(|s| {
            if let Some(o) = s.open.remove(&(cb.0 as usize)) {
                // SAFETY: the pass is over; the query was reset at its start.
                unsafe { (next().stamp)(cb, VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT, VkQueryPool(s.pool), o.q + 1) };
                s.done.push_back(o);
                s.collect();
            }
        });
    }
}

unsafe extern "C" fn bind(cb: VkCommandBuffer, point: VkPipelineBindPoint, p: VkPipeline) {
    if ON.load(Relaxed) {
        let k = key_of(p.0);
        with(|s| {
            if point == VK_PIPELINE_BIND_POINT_COMPUTE {
                s.bound[1] = k;
            } else if let Some(o) = s.open.get_mut(&(cb.0 as usize)) {
                o.pipes += 1;
                if o.tag.first == 0 {
                    o.tag.first = k;
                }
                o.tag.last = k;
            }
        });
    }
    // SAFETY: the caller's.
    unsafe { (next().bind)(cb, point, p) };
}

fn dispatched() {
    if ON.load(Relaxed) {
        with(|s| {
            let k = s.bound[1];
            let first = if s.before.0 == 0 { k } else { s.before.1 };
            s.before = (s.before.0 + 1, first, k);
        });
    }
}

unsafe extern "C" fn dispatch(cb: VkCommandBuffer, x: u32, y: u32, z: u32) {
    dispatched();
    // SAFETY: the caller's.
    unsafe { (next().dispatch)(cb, x, y, z) };
}

unsafe extern "C" fn dispatch_base(cb: VkCommandBuffer, bx: u32, by: u32, bz: u32, x: u32, y: u32, z: u32) {
    dispatched();
    // SAFETY: the caller's.
    unsafe { (next().base)(cb, bx, by, bz, x, y, z) };
}

unsafe extern "C" fn dispatch_indirect(cb: VkCommandBuffer, b: VkBuffer, o: VkDeviceSize) {
    dispatched();
    // SAFETY: the caller's.
    unsafe { (next().indirect)(cb, b, o) };
}

/// Puts the hooks under the encoder's. gfx/device/start.rs, before `vka_enc_install`; only when the switch is in the
/// environment at the start (0 or 1), so a player's table is as it was.
pub fn install() {
    if crate::env::get("DM_VK_PASS_TIMES").is_none() {
        return;
    }
    // SAFETY: device creation: one thread, nothing records yet.
    unsafe {
        let Some(gdpa) = (*addr_of!(vka::vk)).vkGetDeviceProcAddr else { return };
        let get = |n: &CStr| gdpa(vka::v().dev, n.as_ptr());
        let t = &mut *addr_of_mut!(vka::vk);
        let Some(n) = (|| {
            Some(Next {
                begin: t.vkCmdBeginRendering?,
                end: t.vkCmdEndRendering?,
                bind: t.vkCmdBindPipeline?,
                dispatch: t.vkCmdDispatch?,
                base: t.vkCmdDispatchBase?,
                indirect: t.vkCmdDispatchIndirect?,
                reset: std::mem::transmute::<Option<PFN_vkVoidFunction>, Option<PFN_vkCmdResetQueryPool>>(get(c"vkCmdResetQueryPool"))?,
                stamp: std::mem::transmute::<Option<PFN_vkVoidFunction>, Option<PFN_vkCmdWriteTimestamp>>(get(c"vkCmdWriteTimestamp"))?,
                results: std::mem::transmute::<Option<PFN_vkVoidFunction>, Option<PFN_vkGetQueryPoolResults>>(get(c"vkGetQueryPoolResults"))?,
                create: std::mem::transmute::<Option<PFN_vkVoidFunction>, Option<PFN_vkCreateQueryPool>>(get(c"vkCreateQueryPool"))?,
            })
        })() else {
            crate::vred!("pass times: an entry point is missing");
            return;
        };
        if NEXT.set(n).is_err() {
            return;
        }
        t.vkCmdBeginRendering = Some(begin);
        t.vkCmdEndRendering = Some(end);
        t.vkCmdBindPipeline = Some(bind);
        t.vkCmdDispatch = Some(dispatch);
        t.vkCmdDispatchBase = Some(dispatch_base);
        t.vkCmdDispatchIndirect = Some(dispatch_indirect);
    }
    crate::vlog!("pass times: ready (DM_VK_PASS_TIMES)");
}

/// Once a frame, on the replay thread: takes the switch, and every 300 frames writes the lines.
pub fn frame(frame: u64) {
    if NEXT.get().is_none() {
        return;
    }
    let on = crate::vka_env!("DM_VK_PASS_TIMES", 0) != 0;
    if ON.swap(on, Relaxed) != on || !on || !frame.is_multiple_of(300) {
        return;
    }
    let (sums, between, missed) = with(|s| (std::mem::take(&mut s.sums), std::mem::take(&mut s.between), std::mem::take(&mut s.missed)));
    let total = |v: &mut dyn Iterator<Item = f64>| v.sum::<f64>() / 300.0;
    crate::vlog!(
        "pass times up to frame {frame}, ms a frame: {:.2} in {} kinds of passes, {:.2} between them; {missed} not read",
        total(&mut sums.values().map(|v| v.2)),
        sums.len(),
        total(&mut between.values().map(|v| v.2))
    );
    let mut all: Vec<(f64, String)> = Vec::new();
    for (t, (n, pipes, ms)) in sums {
        let mut s = String::new();
        let _ = write!(
            s,
            "{}x{} {} colour{} loads {} stores {} x{:.1}, {:.0} pipelines, {:016x}..{:016x}",
            t.w,
            t.h,
            t.colors,
            if t.depth { " + depth" } else { "" },
            t.loads,
            t.stores,
            f64::from(n) / 300.0,
            f64::from(pipes) / f64::from(n),
            t.first,
            t.last
        );
        all.push((ms / 300.0, s));
    }
    for ((a, b), (n, d, ms)) in between {
        all.push((ms / 300.0, format!("between passes x{:.1}, {:.1} dispatches, {a:016x}..{b:016x}", f64::from(n) / 300.0, f64::from(d) / f64::from(n))));
    }
    all.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (ms, s) in all.iter().take(40) {
        crate::vlog!("pass times: {ms:.2} ms {s}");
    }
}
