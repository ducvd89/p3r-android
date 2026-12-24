//! Draws and dispatches of the replay (`vka_draw.c`): state records land in the queue's `DState`
//! ([`state`]), and the replay thread keeps what one submission's draws share in [`Draw`].
//!
//! `capi.rs` holds the one name the remaining C calls.

pub mod area;
pub mod blank;
pub mod body;
pub mod drawst;
pub mod dispatch;
pub mod dynst;
pub mod fmt;
pub mod guest;
pub mod hazard;
pub mod images;
pub mod indirect;
pub mod key;
pub mod pass;
pub mod peek;
pub mod prog;
pub mod progps;
pub mod push;
pub mod retype;
pub mod rtlog;
pub mod segs;
pub mod sets;
pub mod shadow;
pub mod spill;
pub mod state;
pub mod statics;
pub mod stats;
pub mod table;
pub mod taa;
pub mod texel;
pub mod ubdefer;
pub mod ubq;
pub mod ueview;
pub mod unplaced;
pub mod vin;
pub mod walk;
pub mod watch;
pub mod writes;

#[cfg(all(target_os = "android", not(test)))]
pub mod live;
#[cfg(all(target_os = "android", not(test)))]
pub mod pass_live;
#[cfg(all(target_os = "android", not(test)))]
pub mod push_live;
#[cfg(all(target_os = "android", not(test)))]
pub mod sub;
#[cfg(all(target_os = "android", not(test)))]
pub mod texel_live;

use crate::gfx::vk::VkCommandBuffer;
use std::alloc::{alloc_zeroed, handle_alloc_error, Layout};
use std::cell::UnsafeCell;
use std::ptr::addr_of_mut;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::*};

/// The replay thread's state. It is made zeroed on the heap (the later parts add large tables), and only
/// the fields that are not valid or not right as zero bytes are written afterwards, in [`Draw::boxed`].
pub struct Draw {
    /// The command buffer of the submission being recorded.
    pub cb: VkCommandBuffer,
    /// Whether this draw is timed.
    pub prof: bool,
    /// Only what changed of the dynamic state is set again.
    pub dyn_filter: bool,
    /// The submissions recorded so far: a static texel buffer is looked at once a submission.
    pub tbs_sub: u64,
    /// The image placeholders were made (outside any pass).
    pub placeholders_made: bool,
    /// Inline uniform updates not yet written to guest memory.
    pub ub: ubdefer::Pending,
    pub sets: sets::Sets,
    pub statics: statics::Statics,
    pub progs: progps::Memo,
    /// Buffer textures bound as texel buffers.
    pub texel: texel::Texel,
    pub guest: guest::Guest,
    /// The vertex input, dynamic state and index buffer the command buffer holds.
    pub bound: dynst::Bound,
    /// The open render pass.
    pub pass: pass::State,
    /// The feedback loops said so far.
    pub fbl_said: drawst::Feedback,
    /// The bindings of the draw or dispatch being recorded, and their descriptor writes.
    pub walk: table::Walk,
    pub writes: table::Writes,
    /// What the writes have said already.
    pub binds: writes::Binds,
    /// Set 0 as the last push left it, and the alias copies' texture IDs.
    pub set0: push::Set0,
    /// The dispatches' and the figures' state.
    pub disp: dispatch::State,
    /// What a draw leaves for the next.
    pub body: body::State,
}

impl Draw {
    pub fn boxed() -> Box<Draw> {
        let layout = Layout::new::<Draw>();
        // SAFETY: the layout is not empty. Every field is valid as zero bytes (integers, raw pointers,
        // handles, `false`, and arrays of those) but the ones that hold a `Vec`, which are written before
        // anything reads them. The box frees with the same layout.
        unsafe {
            let p = alloc_zeroed(layout).cast::<Draw>();
            if p.is_null() {
                handle_alloc_error(layout);
            }
            addr_of_mut!((*p).ub.q).write(ubq::Ubq::new());
            addr_of_mut!((*p).texel).write(texel::Texel::new());
            pass::State::init(addr_of_mut!((*p).pass));
            addr_of_mut!((*p).set0).write(push::Set0::new());
            addr_of_mut!((*p).tbs_sub).write(1);
            addr_of_mut!((*p).dyn_filter).write(true);
            Box::from_raw(p)
        }
    }
}

struct Global(UnsafeCell<*mut Draw>);

// SAFETY: only the thread that replays reaches the state, one at a time (the submit path hands the
// replay over under its own locks), so there is no concurrent access.
unsafe impl Sync for Global {}

static DRAW: Global = Global(UnsafeCell::new(std::ptr::null_mut()));

/// The replay's state, made at the first use.
///
/// # Safety
/// The caller is the replaying thread and holds no other borrow of the state.
pub unsafe fn draw() -> &'static mut Draw {
    // SAFETY: by the caller's contract nothing else reaches the pointer or the state.
    unsafe {
        let p = DRAW.0.get();
        if (*p).is_null() {
            *p = Box::into_raw(Draw::boxed());
        }
        &mut **p
    }
}

/// The command buffer a dispatch left a barrier pending in (`vka_disp_pend`); 0: none.
pub static DISP_PEND: AtomicUsize = AtomicUsize::new(0);
/// The pending barriers a full barrier settled since the last census (`vka_disp_cleared`).
pub static DISP_CLEARED: AtomicU64 = AtomicU64::new(0);
static STALE: AtomicBool = AtomicBool::new(false);

/// `vka_dyn_invalidate`: what the command buffer had bound is unknown. A flag, so that the texture cache and
/// the upscalers can say it while the draw path holds the state; [`Draw::take_invalidate`] applies it.
pub fn invalidate() {
    STALE.store(true, Release);
}

impl Draw {
    /// Applies [`invalidate`]: before the draw path compares with what it has bound.
    pub fn take_invalidate(&mut self) {
        if STALE.swap(false, AcqRel) {
            let set0 = &mut self.set0;
            self.bound.invalidate(|| set0.forget_all());
        }
    }
}

/// Whether draws and dispatches run: without placed guest memory the GPU would see no pool.
pub fn runs_with(placed: bool, fd_alias: bool) -> bool {
    placed || fd_alias
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_state_holds_the_c_s_initial_values() {
        let d = Draw::boxed();
        assert!(d.cb.is_null());
        assert_eq!(d.tbs_sub, 1);
        assert!(d.dyn_filter && !d.prof && !d.placeholders_made);
        assert!(!d.ub.q.overlaps(0, u64::MAX));
    }

    #[test]
    fn draws_need_placed_memory_or_its_alias() {
        assert!(runs_with(true, false));
        assert!(runs_with(false, true));
        assert!(!runs_with(false, false));
    }
}
