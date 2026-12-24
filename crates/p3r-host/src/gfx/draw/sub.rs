//! `vka_draw_sub_begin`: what a submission starts again.

use super::live::Live;
use crate::gfx::vk::VkCommandBuffer;

/// Recording of a submission begins in `cb`, in submission slot `slot`, whose last fence is done.
///
/// # Safety
/// On the replaying thread, with no borrow of the replay's state held.
pub unsafe fn begin(cb: VkCommandBuffer, slot: u32) {
    // SAFETY: the caller's contract.
    let d = unsafe { super::draw() };
    d.cb = cb;
    // a new command buffer: its bound state is unknown
    d.bound.invalidate(|| d.set0.forget_all());
    d.pass.miss_reset();
    // the address lookups' cache of the recording thread
    crate::gfx::mem::capi::vka_mem_rec_thread();
    d.texel.sub_begin();
    // the last submission's scratch spans go with its fence
    d.guest.reset();
    d.tbs_sub = d.tbs_sub.wrapping_add(1);
    d.prof = false;
    // SAFETY: the device is up.
    d.dyn_filter = unsafe { crate::gfx::vka::v() }.qcom_old == 0;
    d.sets.begin(&mut Live, slot);
    // SAFETY: no pointers.
    unsafe { crate::gfx::pso::capi::vka_pso_save(0) };
    // The placeholders are made here, outside any pass (their first use records a clear).
    if !d.placeholders_made && d.statics_ok() {
        d.placeholders_made = true;
        d.guest.blank.make_all(&mut super::guest::live::Host { cb });
    }
}
