//! The barriers `vka_tex.c` records (`vka_barrier_at`, `vka_barrier_stages_at`, `vka_img_barrier`) and
//! the rule that decides whether a stage-scoped barrier also settles the pending dispatches. The rule is
//! pure and tested on the Mac; the three recordings need the device.
//!
//! A full barrier orders the dispatches before it, so it clears the pending dispatch command buffer; a
//! stage-scoped one does so only when compute-shader writes are made visible to all commands, reads AND
//! writes. `vka_xp_ts` (its mask is the constant 0) and `vka_bar_scoped` (always 1) are not ported.

use crate::gfx::vk::*;

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(all(target_os = "android", not(test)))]
use crate::gfx::draw::{DISP_CLEARED, DISP_PEND};

/// Whether a stage-scoped barrier settles the pending dispatches: compute-shader writes made visible to
/// all commands, reads AND writes.
pub fn settles(src: u32, src_acc: u32, dst: u32, dst_acc: u32) -> bool {
    src & VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT != 0
        && src_acc & VK_ACCESS_SHADER_WRITE_BIT != 0
        && dst == VK_PIPELINE_STAGE_ALL_COMMANDS_BIT
        && dst_acc & VK_ACCESS_MEMORY_READ_BIT != 0
        && dst_acc & VK_ACCESS_MEMORY_WRITE_BIT != 0
}

/// What a full barrier is recorded for, as the log counts them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Why {
    /// A submission's start, its textures' preparation, a game barrier, the game's buffer fills and copies.
    Submit,
    Clear,
    /// The game's copies between buffers and textures.
    Copy,
    /// Images of buffer textures copied from the memory shaders stored into ([`super::refresh`]).
    Refresh,
    /// A texture's first content.
    FirstUse,
    /// Everything else the textures do: uploads again, aliases, images remade.
    Texture,
    Dispatch,
    /// Texel buffers copied before a dispatch, and buffer textures read as images.
    Texel,
    /// A draw pass's shadow images.
    Pass,
    /// An upload batch's end.
    Batch,
    Upscaler,
    Present,
    Other,
}

const WHYS: [(Why, &str); 13] = [
    (Why::Submit, "submissions and game barriers"),
    (Why::Clear, "clears"),
    (Why::Copy, "texture copies"),
    (Why::Refresh, "stored buffer textures"),
    (Why::FirstUse, "first uses"),
    (Why::Texture, "other texture work"),
    (Why::Dispatch, "dispatches"),
    (Why::Texel, "texel buffer copies"),
    (Why::Pass, "draw passes"),
    (Why::Batch, "upload batches"),
    (Why::Upscaler, "upscaler"),
    (Why::Present, "present"),
    (Why::Other, "other"),
];

/// The cause of one recorded through the C name, by the file it gives.
pub fn why_of(file: &str) -> Why {
    for (part, why) in [
        ("upscale", Why::Upscaler),
        ("fsr3", Why::Upscaler),
        ("upload", Why::Batch),
        ("tbuf", Why::Texel),
        ("replay", Why::Submit),
        ("pass.rs", Why::Present),
        ("bloodframe", Why::Present),
    ] {
        if file.contains(part) {
            return why;
        }
    }
    Why::Other
}

/// The full barriers by cause, the scoped ones recorded in the place of full ones, and those left out.
pub struct Causes {
    full: [AtomicU64; WHYS.len()],
    scoped: AtomicU64,
    left: AtomicU64,
    said: Mutex<[u64; WHYS.len() + 2]>,
}

pub static CAUSES: Causes = Causes::new();

impl Causes {
    pub const fn new() -> Causes {
        Causes { full: [const { AtomicU64::new(0) }; WHYS.len()], scoped: AtomicU64::new(0), left: AtomicU64::new(0), said: Mutex::new([0; WHYS.len() + 2]) }
    }

    pub fn full(&self, why: Why) {
        self.full[why as usize].fetch_add(1, Ordering::Relaxed);
    }

    /// A scoped one where a full one was before.
    pub fn scoped(&self) {
        self.scoped.fetch_add(1, Ordering::Relaxed);
    }

    /// None where a full one was before.
    pub fn left_out(&self) {
        self.left.fetch_add(1, Ordering::Relaxed);
    }

    /// The statistics line since the last one, most first; empty when there was nothing.
    pub fn line(&self, frames: f64, scope: bool) -> String {
        let mut now = [0u64; WHYS.len() + 2];
        for (n, c) in now.iter_mut().zip(self.full.iter().chain([&self.scoped, &self.left])) {
            *n = c.load(Ordering::Relaxed);
        }
        let was = std::mem::replace(&mut *self.said.lock().unwrap_or_else(|e| e.into_inner()), now);
        let d: Vec<u64> = now.iter().zip(was).map(|(n, w)| n.wrapping_sub(w)).collect();
        if frames <= 0.0 || d.iter().all(|&n| n == 0) {
            return String::new();
        }
        let per = |n: u64| n as f64 / frames;
        let mut by: Vec<(u64, &str)> = WHYS.iter().map(|&(w, name)| (d[w as usize], name)).filter(|&(n, _)| n != 0).collect();
        by.sort_by(|a, b| b.0.cmp(&a.0));
        let list: Vec<String> = by.iter().map(|&(n, name)| format!("{name} {:.1}", per(n))).collect();
        format!(
            "full barriers by cause, per frame: {}; in the place of full ones {:.1} scoped, {:.1} left to the upload batch's end (DM_VK_BAR_SCOPE={})",
            if list.is_empty() { "none".to_string() } else { list.join(", ") },
            per(d[WHYS.len()]),
            per(d[WHYS.len() + 1]),
            u8::from(scope)
        )
    }
}

/// `DM_VK_BAR_SCOPE` (live): 1, the default: scoped barriers around the copies of stored buffer textures, and
/// none after each buffer texture uploaded into an upload batch. 0: full ones, as in 1.4.0.
pub fn scope() -> bool {
    crate::vka_env!("DM_VK_BAR_SCOPE", 1) != 0
}

/// Stages, accesses: source, destination.
pub type Scope = (u32, u32, u32, u32);

/// Before a copy out of memory shaders stored into, over an image shaders sample. It [`settles`] the dispatches
/// before it. An attachment's writes are not in it: every pass ends with the barrier for its own.
pub const STORES_TO_ALL: Scope = (
    VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT | VK_PIPELINE_STAGE_ALL_GRAPHICS_BIT | VK_PIPELINE_STAGE_TRANSFER_BIT,
    VK_ACCESS_SHADER_WRITE_BIT | VK_ACCESS_TRANSFER_WRITE_BIT,
    VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
    VK_ACCESS_MEMORY_READ_BIT | VK_ACCESS_MEMORY_WRITE_BIT,
);

/// After such copies, for every reader and writer after them.
pub const COPIES_TO_ALL: Scope =
    (VK_PIPELINE_STAGE_TRANSFER_BIT, VK_ACCESS_TRANSFER_WRITE_BIT, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_ACCESS_MEMORY_READ_BIT | VK_ACCESS_MEMORY_WRITE_BIT);

/// Full barriers recorded; the replay's statistics and the control lines read it by its C name.
#[cfg(all(target_os = "android", not(test)))]
#[unsafe(no_mangle)]
pub static vka_n_bar: AtomicU64 = AtomicU64::new(0);
/// Stage-scoped barriers recorded.
#[cfg(all(target_os = "android", not(test)))]
#[unsafe(no_mangle)]
pub static vka_n_sbar: AtomicU64 = AtomicU64::new(0);

/// Clear the pending dispatch command buffer when it is this one, and count it.
#[cfg(all(target_os = "android", not(test)))]
fn clear_disp(cb: VkCommandBuffer) {
    if cb.is_null() {
        return;
    }
    if DISP_PEND.compare_exchange(cb.0, 0, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
        DISP_CLEARED.fetch_add(1, Ordering::Relaxed);
    }
}

/// `vka_barrier_at` without the file and line: a full barrier over everything.
#[cfg(all(target_os = "android", not(test)))]
pub fn full(cb: VkCommandBuffer, why: Why) {
    vka_n_bar.fetch_add(1, Ordering::Relaxed);
    CAUSES.full(why);
    clear_disp(cb);
    let mb = VkMemoryBarrier {
        sType: VK_STRUCTURE_TYPE_MEMORY_BARRIER,
        pNext: std::ptr::null(),
        srcAccessMask: VK_ACCESS_MEMORY_WRITE_BIT,
        dstAccessMask: VK_ACCESS_MEMORY_READ_BIT | VK_ACCESS_MEMORY_WRITE_BIT,
    };
    // SAFETY: cb is a command buffer being recorded; mb lives to the call.
    unsafe {
        crate::gfx::vka::vkCmdPipelineBarrier(
            cb,
            VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
            VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
            0,
            1,
            &mb,
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
        );
    }
}

/// `vka_barrier_stages_at`: a barrier scoped to src → dst with the given accesses.
#[cfg(all(target_os = "android", not(test)))]
pub fn stages(cb: VkCommandBuffer, src: u32, src_acc: u32, dst: u32, dst_acc: u32) {
    vka_n_sbar.fetch_add(1, Ordering::Relaxed);
    if settles(src, src_acc, dst, dst_acc) {
        clear_disp(cb);
    }
    let mb = VkMemoryBarrier { sType: VK_STRUCTURE_TYPE_MEMORY_BARRIER, pNext: std::ptr::null(), srcAccessMask: src_acc, dstAccessMask: dst_acc };
    // SAFETY: cb is a command buffer being recorded; mb lives to the call.
    unsafe {
        crate::gfx::vka::vkCmdPipelineBarrier(cb, src, dst, 0, 1, &mb, 0, std::ptr::null(), 0, std::ptr::null());
    }
}

/// `vka_img_barrier`: an image layout barrier over the whole mip and layer range.
#[cfg(all(target_os = "android", not(test)))]
pub fn image(cb: VkCommandBuffer, img: VkImage, aspect: u32, from: VkImageLayout, to: VkImageLayout) {
    let all = (VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_ACCESS_MEMORY_WRITE_BIT, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_ACCESS_MEMORY_READ_BIT | VK_ACCESS_MEMORY_WRITE_BIT);
    image_stages(cb, img, aspect, from, to, all);
}

/// The layout of a new image nothing used yet, before the copies that fill it and nothing else.
#[cfg(all(target_os = "android", not(test)))]
pub fn image_new(cb: VkCommandBuffer, img: VkImage, aspect: u32, to: VkImageLayout) {
    image_stages(cb, img, aspect, VK_IMAGE_LAYOUT_UNDEFINED, to, (VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, 0, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_ACCESS_TRANSFER_WRITE_BIT));
}

#[cfg(all(target_os = "android", not(test)))]
fn image_stages(cb: VkCommandBuffer, img: VkImage, aspect: u32, from: VkImageLayout, to: VkImageLayout, (src, src_acc, dst, dst_acc): Scope) {
    let b = VkImageMemoryBarrier {
        sType: VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER,
        pNext: std::ptr::null(),
        srcAccessMask: src_acc,
        dstAccessMask: dst_acc,
        oldLayout: from,
        newLayout: to,
        srcQueueFamilyIndex: VK_QUEUE_FAMILY_IGNORED,
        dstQueueFamilyIndex: VK_QUEUE_FAMILY_IGNORED,
        image: img,
        subresourceRange: VkImageSubresourceRange {
            aspectMask: aspect,
            baseMipLevel: 0,
            levelCount: VK_REMAINING_MIP_LEVELS,
            baseArrayLayer: 0,
            layerCount: VK_REMAINING_ARRAY_LAYERS,
        },
    };
    // SAFETY: cb is a command buffer being recorded; b lives to the call.
    unsafe {
        crate::gfx::vka::vkCmdPipelineBarrier(
            cb,
            src,
            dst,
            0,
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            1,
            &b,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMPUTE: u32 = VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT;
    const ALL: u32 = VK_PIPELINE_STAGE_ALL_COMMANDS_BIT;
    const SW: u32 = VK_ACCESS_SHADER_WRITE_BIT;
    const RD: u32 = VK_ACCESS_MEMORY_READ_BIT;
    const WR: u32 = VK_ACCESS_MEMORY_WRITE_BIT;

    #[test]
    fn the_barrier_before_a_refresh_settles_the_dispatches_and_covers_the_game_s() {
        use crate::gfx::gbar::rule::{Host, host_barrier};
        let (s, sa, d, da) = STORES_TO_ALL;
        assert!(settles(s, sa, d, da));
        assert_eq!(host_barrier(s, d, sa, da, false), Host::Full);
        // draws store too, and the image may have been copied into before
        assert!(s & VK_PIPELINE_STAGE_ALL_GRAPHICS_BIT != 0 && s & VK_PIPELINE_STAGE_TRANSFER_BIT != 0 && sa & VK_ACCESS_TRANSFER_WRITE_BIT != 0);
        // the one after orders the copies for everything, and says nothing about dispatches
        let (s, sa, d, da) = COPIES_TO_ALL;
        assert!(!settles(s, sa, d, da));
        assert_eq!(host_barrier(s, d, sa, da, false), Host::SinceNone);
    }

    #[test]
    fn a_game_barrier_around_a_refresh_is_kept_or_covered() {
        use crate::gfx::gbar::rule::{Barrier, Cmd, State, Stats};
        let (mut g, mut n) = (State::new(), Stats::default());
        // a full barrier, a dispatch, the game's barrier, then the refresh: covered by its first one
        g.command(Cmd::Full, &mut n);
        g.command(Cmd::Dispatch, &mut n);
        assert!(g.game(0, &mut n));
        assert_eq!(g.command(Cmd::Full, &mut n), None);
        // the copy; the barrier after it is work of its own that leaves nothing unordered
        assert_eq!(g.command(Cmd::Work, &mut n), None);
        assert_eq!(g.command(Cmd::Work, &mut n), None);
        g.since = crate::gfx::gbar::rule::Since::None;
        // the next dispatch and the game's barrier after it are decided as after a full one
        g.command(Cmd::Dispatch, &mut n);
        assert!(g.game(0, &mut n));
        assert_eq!(g.command(Cmd::Dispatch, &mut n), Some(Barrier::Narrow { indirect: false }));
        assert_eq!((n.full, n.settled, n.owed), (0, 0, 0));
    }

    #[test]
    fn the_causes_are_listed_most_first_since_the_last_line() {
        let c = Causes::new();
        assert_eq!(c.line(300.0, true), "");
        for _ in 0..600 {
            c.full(Why::Submit);
            c.scoped();
        }
        for _ in 0..900 {
            c.full(Why::FirstUse);
        }
        c.left_out();
        assert_eq!(
            c.line(300.0, true),
            "full barriers by cause, per frame: first uses 3.0, submissions and game barriers 2.0; in the place of full ones 2.0 scoped, 0.0 left to the upload batch's end (DM_VK_BAR_SCOPE=1)"
        );
        assert_eq!(c.line(300.0, true), "");
        c.left_out();
        assert!(c.line(1.0, false).starts_with("full barriers by cause, per frame: none; in the place of full ones 0.0 scoped, 1.0 left"));
    }

    #[test]
    fn every_cause_has_its_name_and_the_files_theirs() {
        for (i, (w, _)) in WHYS.iter().enumerate() {
            assert_eq!(*w as usize, i);
        }
        for (f, w) in [
            ("upscale/live.rs", Why::Upscaler),
            ("fsr3/live.rs", Why::Upscaler),
            ("upload/live.rs", Why::Batch),
            ("tbuf/live.rs", Why::Texel),
            ("pass.rs", Why::Present),
            ("bloodframe.rs", Why::Present),
            ("shot.rs", Why::Other),
        ] {
            assert_eq!(why_of(f), w, "{f}");
        }
    }

    #[test]
    fn settles_each_condition_once_wrong() {
        // all five hold
        assert!(settles(COMPUTE, SW, ALL, RD | WR));
        // src without the compute bit
        assert!(!settles(0, SW, ALL, RD | WR));
        // src_acc without a shader write
        assert!(!settles(COMPUTE, 0, ALL, RD | WR));
        // dst not all commands
        assert!(!settles(COMPUTE, SW, COMPUTE, RD | WR));
        // dst_acc without reads
        assert!(!settles(COMPUTE, SW, ALL, WR));
        // dst_acc without writes
        assert!(!settles(COMPUTE, SW, ALL, RD));
    }
}
