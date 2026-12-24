//! The records of the command encoder (`vka_enc.c`): what the replay thread's `vkCmd*` calls put in the
//! ring, the wrappers that put them there, and the encoder thread's switch that makes them.
//!
//! An argument is copied when the call is made, so the caller may reuse its memory at once. A record is a
//! `#[repr(C)]` struct that starts with the ring's header and the command buffer, with the arrays it names
//! copied behind it at 8-byte steps and the record's pointers aimed at those copies.
//!
//! A call the ring cannot hold — a `pNext` it does not copy, an update over 64 KiB, a descriptor write
//! whose array pointer is NULL — is made directly, after the ring has been emptied, so its place in the
//! order against the earlier calls is kept.
//!
//! # Safety
//!
//! Every wrapper here is an entry of the `vk` table that [`install`] put there only when the driver had an
//! entry of its own, and every one of them runs on the replay thread, which is the ring's one writer. The
//! `unsafe` blocks below therefore only need that, and each says so.

#![allow(non_upper_case_globals, non_snake_case)]

use super::ring::{align8, Header, Ring};
use crate::gfx::vk::*;
#[cfg(target_os = "android")]
use crate::gfx::vka;
use std::ffi::{c_int, c_void};
use std::ptr::{self, addr_of};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

// ---- the list ----

/// The deferred calls, in the one order the ids, [`Real`] and [`install`] use: each call's name, its
/// driver entry's type, and the number its id has. The step macro is given the whole list at once, as
/// `(id, name, entry type)` triples, so nothing here is written twice.
macro_rules! enc_fns {
    ($step:ident) => {
        enc_list!($step, [], 2, []);
    };
    ($step:ident, $($x:tt)*) => {
        enc_list!($step, [$($x)*], 2, []);
    };
}

/// The list itself, walked one call at a time.
macro_rules! enc_list {
    ($step:ident, [$($x:tt)*], $n:expr, [$($acc:tt)*]) => {
        enc_list!(
            $step,
            [$($x)*],
            $n,
            [$($acc)*],
            vkCmdPipelineBarrier,
            PFN_vkCmdPipelineBarrier,
            vkCmdCopyBuffer,
            PFN_vkCmdCopyBuffer,
            vkCmdUpdateBuffer,
            PFN_vkCmdUpdateBuffer,
            vkCmdFillBuffer,
            PFN_vkCmdFillBuffer,
            vkCmdCopyBufferToImage,
            PFN_vkCmdCopyBufferToImage,
            vkCmdCopyImageToBuffer,
            PFN_vkCmdCopyImageToBuffer,
            vkCmdCopyImage,
            PFN_vkCmdCopyImage,
            vkCmdBlitImage,
            PFN_vkCmdBlitImage,
            vkCmdResolveImage,
            PFN_vkCmdResolveImage,
            vkCmdClearColorImage,
            PFN_vkCmdClearColorImage,
            vkCmdClearDepthStencilImage,
            PFN_vkCmdClearDepthStencilImage,
            vkCmdClearAttachments,
            PFN_vkCmdClearAttachments,
            vkCmdBeginRendering,
            PFN_vkCmdBeginRendering,
            vkCmdEndRendering,
            PFN_vkCmdEndRendering,
            vkCmdBeginRenderPass,
            PFN_vkCmdBeginRenderPass,
            vkCmdEndRenderPass,
            PFN_vkCmdEndRenderPass,
            vkCmdBindPipeline,
            PFN_vkCmdBindPipeline,
            vkCmdBindDescriptorSets,
            PFN_vkCmdBindDescriptorSets,
            vkCmdBindVertexBuffers2,
            PFN_vkCmdBindVertexBuffers2,
            vkCmdBindIndexBuffer,
            PFN_vkCmdBindIndexBuffer,
            vkCmdBindIndexBuffer2KHR,
            PFN_vkCmdBindIndexBuffer2KHR,
            vkCmdDraw,
            PFN_vkCmdDraw,
            vkCmdDrawIndexed,
            PFN_vkCmdDrawIndexed,
            vkCmdDrawIndirect,
            PFN_vkCmdDrawIndirect,
            vkCmdDrawIndexedIndirect,
            PFN_vkCmdDrawIndexedIndirect,
            vkCmdDispatch,
            PFN_vkCmdDispatch,
            vkCmdDispatchIndirect,
            PFN_vkCmdDispatchIndirect,
            vkCmdDispatchBase,
            PFN_vkCmdDispatchBase,
            vkCmdSetViewport,
            PFN_vkCmdSetViewport,
            vkCmdSetScissor,
            PFN_vkCmdSetScissor,
            vkCmdSetCullMode,
            PFN_vkCmdSetCullMode,
            vkCmdSetFrontFace,
            PFN_vkCmdSetFrontFace,
            vkCmdSetPrimitiveTopology,
            PFN_vkCmdSetPrimitiveTopology,
            vkCmdSetDepthTestEnable,
            PFN_vkCmdSetDepthTestEnable,
            vkCmdSetDepthWriteEnable,
            PFN_vkCmdSetDepthWriteEnable,
            vkCmdSetDepthCompareOp,
            PFN_vkCmdSetDepthCompareOp,
            vkCmdSetDepthBoundsTestEnable,
            PFN_vkCmdSetDepthBoundsTestEnable,
            vkCmdSetStencilTestEnable,
            PFN_vkCmdSetStencilTestEnable,
            vkCmdSetStencilOp,
            PFN_vkCmdSetStencilOp,
            vkCmdSetStencilCompareMask,
            PFN_vkCmdSetStencilCompareMask,
            vkCmdSetStencilWriteMask,
            PFN_vkCmdSetStencilWriteMask,
            vkCmdSetStencilReference,
            PFN_vkCmdSetStencilReference,
            vkCmdSetDepthBias,
            PFN_vkCmdSetDepthBias,
            vkCmdSetDepthBiasEnable,
            PFN_vkCmdSetDepthBiasEnable,
            vkCmdSetRasterizerDiscardEnable,
            PFN_vkCmdSetRasterizerDiscardEnable,
            vkCmdSetPrimitiveRestartEnable,
            PFN_vkCmdSetPrimitiveRestartEnable,
            vkCmdSetBlendConstants,
            PFN_vkCmdSetBlendConstants,
            vkCmdSetLineWidth,
            PFN_vkCmdSetLineWidth,
            vkCmdPushDescriptorSetKHR,
            PFN_vkCmdPushDescriptorSetKHR,
            vkCmdSetVertexInputEXT,
            PFN_vkCmdSetVertexInputEXT,
            vkCmdPushConstants,
            PFN_vkCmdPushConstants,
            vkCmdDrawIndirectCount,
            PFN_vkCmdDrawIndirectCount,
            vkCmdDrawIndexedIndirectCount,
            PFN_vkCmdDrawIndexedIndirectCount,
            vkCmdBeginQuery,
            PFN_vkCmdBeginQuery,
            vkCmdEndQuery,
            PFN_vkCmdEndQuery,
            vkCmdSetAttachmentFeedbackLoopEnableEXT,
            PFN_vkCmdSetAttachmentFeedbackLoopEnableEXT
        );
    };
    ($step:ident, [$($x:tt)*], $n:expr, [$($acc:tt)*], $f:ident, $p:ident) => {
        $step!([$($acc)* ($n, $f, $p);], $($x)*);
    };
    ($step:ident, [$($x:tt)*], $n:expr, [$($acc:tt)*], $f:ident, $p:ident, $($rest:tt)*) => {
        enc_list!($step, [$($x)*], ($n + 1), [$($acc)* ($n, $f, $p);], $($rest)*);
    };
}

/// The record ids, under the name of the call, as in the C's enum: WRAP is 0 and [`CALL`] is 1, so the
/// calls start at 2.
pub(crate) mod id {
    macro_rules! enc_id {
        ([$( ($n:expr, $f:ident, $p:ident); )*], $($x:tt)*) => {
            $(pub const $f: u32 = $n;)*
        };
    }
    enc_fns!(enc_id);
}

/// The record id of a call made in order with the deferred ones, by [`call`].
pub const CALL: u32 = 1;
/// How many ids there are: the statistics count by id, over `0 .. N`.
pub const N: usize = id::vkCmdSetAttachmentFeedbackLoopEnableEXT as usize + 1;

/// The driver's entries for the deferred calls, kept by [`install`] so a wrapper can still make the call.
macro_rules! enc_real {
    ([$( ($n:expr, $f:ident, $p:ident); )*], $($x:tt)*) => {
        pub struct Real {
            $(pub $f: Option<$p>,)*
        }
    };
}
enc_fns!(enc_real);

#[cfg(target_os = "android")]
macro_rules! enc_take {
    ([$( ($n:expr, $f:ident, $p:ident); )*], $t:ident, $r:ident) => {
        $r = Real {
            $($f: $t.$f,)*
        };
    };
}
#[cfg(target_os = "android")]
macro_rules! enc_hook {
    ([$( ($n:expr, $f:ident, $p:ident); )*], $t:ident, $r:ident) => {
        $(
            if $r.$f.is_some() {
                $t.$f = Some(hook::$f);
            }
        )*
    };
}

static REAL: OnceLock<Real> = OnceLock::new();

/// Puts the wrappers into the `vk` table and keeps the driver's entries in [`Real`]. Once the device's
/// entry points are loaded, before anything records.
#[cfg(target_os = "android")]
pub fn install(t: &mut vka::Fns) {
    let real;
    enc_fns!(enc_take, t, real);
    enc_fns!(enc_hook, t, real);
    // SAFETY: the install runs before anything is recorded, and nothing writes `REAL` after that.
    let _ = REAL.set(real);
}

/// The driver's entries.
fn real() -> &'static Real {
    // SAFETY: `install` ran before anything was recorded.
    unsafe { REAL.get().unwrap_unchecked() }
}

/// The driver's entry for one call. A wrapper is in the table only when the driver's entry was there, and
/// nothing takes it out again.
#[inline]
fn entry<T>(f: Option<T>) -> T {
    // SAFETY: as above.
    unsafe { f.unwrap_unchecked() }
}

/// Makes one driver call: `drv!(real(), vkCmdDraw, cb, n, i, f, fi)`.
macro_rules! drv {
    ($w:expr, $f:ident, $($a:expr),*) => {
        entry($w.$f)($($a),*)
    };
}

// ---- the ring ----

/// The ring's size: a frame's ~8,000 draws make ~2 MB of calls.
const RING_BYTES: usize = 8 << 20;
/// Calls are handed over in batches of this many bytes; each store to the head wakes the encoder.
const BATCH: u64 = 4096;
/// The encoder's tail is stored every this many bytes of calls made.
const TAIL_EVERY: u64 = 16384;
/// How long the replay thread waits with WFE before it sleeps on the futex.
const SPIN_NS: u64 = 200_000;

/// The command buffer whose calls are deferred, and so the one the wrappers record into.
pub static TARGET: AtomicUsize = AtomicUsize::new(0);

static RING: OnceLock<Option<Ring>> = OnceLock::new();

/// The ring, or `None` when there is no memory for it: then nothing is deferred and every call goes
/// straight to the driver. Made once, at the first start of the encoder.
pub fn ring_or_init() -> Option<&'static Ring> {
    RING.get_or_init(|| Ring::new(RING_BYTES, BATCH, TAIL_EVERY, SPIN_NS)).as_ref()
}

/// The ring now, without making it: a wrapper that has none makes the call itself.
#[inline]
pub fn ring() -> Option<&'static Ring> {
    RING.get().and_then(|o| o.as_ref())
}

/// The ring when `cb` is the command buffer being recorded, so the call is deferred; `None` when the
/// driver must have it now. Only the replay thread records into [`TARGET`], so every other command buffer
/// goes straight through.
#[inline]
fn ring_of(cb: VkCommandBuffer) -> Option<&'static Ring> {
    if cb.0 == 0 || cb.0 != TARGET.load(Relaxed) {
        return None;
    }
    ring()
}

/// The head of a wrapper: the ring when this call is deferred, and the driver's call when it is not.
macro_rules! defer {
    ($cb:expr, $ring:ident, $direct:expr) => {
        let $ring = match ring_of($cb) {
            Some(r) => r,
            None => {
                $direct;
                return;
            }
        };
    };
}

/// A call the ring cannot hold: the ring is emptied, then the driver makes it, so its place in the order
/// against the earlier calls is kept.
#[inline]
unsafe fn fallback(ring: &Ring, f: impl FnOnce()) {
    ring.count_direct();
    // SAFETY: the one writer.
    unsafe { ring.sync() };
    f();
}

/// A write's descriptor array — the one its type reads — and its size in bytes. Inline uniform blocks and
/// acceleration structures hang off a `pNext` and are not copied.
fn info_of(w: &VkWriteDescriptorSet) -> (*const c_void, usize) {
    if is_img(w.descriptorType) {
        (w.pImageInfo.cast(), w.descriptorCount as usize * size_of::<VkDescriptorImageInfo>())
    } else if is_texel(w.descriptorType) {
        (w.pTexelBufferView.cast(), w.descriptorCount as usize * size_of::<VkBufferView>())
    } else {
        (w.pBufferInfo.cast(), w.descriptorCount as usize * size_of::<VkDescriptorBufferInfo>())
    }
}

fn is_img(t: VkDescriptorType) -> bool {
    matches!(
        t,
        VK_DESCRIPTOR_TYPE_SAMPLER
            | VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER
            | VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE
            | VK_DESCRIPTOR_TYPE_STORAGE_IMAGE
            | VK_DESCRIPTOR_TYPE_INPUT_ATTACHMENT
    )
}

fn is_texel(t: VkDescriptorType) -> bool {
    matches!(t, VK_DESCRIPTOR_TYPE_UNIFORM_TEXEL_BUFFER | VK_DESCRIPTOR_TYPE_STORAGE_TEXEL_BUFFER)
}

// ---- the records ----

// Every record starts with the ring's header and the command buffer it was made for.

#[repr(C)]
struct RBarrier {
    h: Header,
    cb: VkCommandBuffer,
    s: VkPipelineStageFlags,
    d: VkPipelineStageFlags,
    f: VkDependencyFlags,
    nm: u32,
    nb: u32,
    ni: u32,
    m: *const VkMemoryBarrier,
    b: *const VkBufferMemoryBarrier,
    i: *const VkImageMemoryBarrier,
}

#[repr(C)]
struct RCopyBuffer {
    h: Header,
    cb: VkCommandBuffer,
    s: VkBuffer,
    d: VkBuffer,
    n: u32,
    r: *const VkBufferCopy,
}

#[repr(C)]
struct RUpdate {
    h: Header,
    cb: VkCommandBuffer,
    d: VkBuffer,
    o: VkDeviceSize,
    n: VkDeviceSize,
    p: *const c_void,
}

#[repr(C)]
struct RFill {
    h: Header,
    cb: VkCommandBuffer,
    d: VkBuffer,
    o: VkDeviceSize,
    n: VkDeviceSize,
    v: u32,
}

#[repr(C)]
struct RBufferToImage {
    h: Header,
    cb: VkCommandBuffer,
    b: VkBuffer,
    im: VkImage,
    l: VkImageLayout,
    n: u32,
    r: *const VkBufferImageCopy,
}

/// A copy, a blit or a resolve: the same shapes, so one record.
#[repr(C)]
struct RImageToImage {
    h: Header,
    cb: VkCommandBuffer,
    s: VkImage,
    d: VkImage,
    sl: VkImageLayout,
    dl: VkImageLayout,
    n: u32,
    r: *const c_void,
    f: VkFilter,
}

#[repr(C)]
struct RClearImage {
    h: Header,
    cb: VkCommandBuffer,
    im: VkImage,
    l: VkImageLayout,
    v: VkClearValue,
    n: u32,
    r: *const VkImageSubresourceRange,
}

#[repr(C)]
struct RClearAttachments {
    h: Header,
    cb: VkCommandBuffer,
    na: u32,
    nr: u32,
    a: *const VkClearAttachment,
    r: *const VkClearRect,
}

#[repr(C)]
struct RRendering {
    h: Header,
    cb: VkCommandBuffer,
    ri: VkRenderingInfo,
}

#[repr(C)]
struct RRenderPass {
    h: Header,
    cb: VkCommandBuffer,
    rb: VkRenderPassBeginInfo,
    ab: VkRenderPassAttachmentBeginInfo,
    sc: VkSubpassContents,
}

#[repr(C)]
struct RBindPipeline {
    h: Header,
    cb: VkCommandBuffer,
    bp: VkPipelineBindPoint,
    p: VkPipeline,
}

#[repr(C)]
struct RBindSets {
    h: Header,
    cb: VkCommandBuffer,
    bp: VkPipelineBindPoint,
    l: VkPipelineLayout,
    first: u32,
    n: u32,
    nd: u32,
    s: *const VkDescriptorSet,
    d: *const u32,
}

#[repr(C)]
struct RBindVertexBuffers {
    h: Header,
    cb: VkCommandBuffer,
    first: u32,
    n: u32,
    b: *const VkBuffer,
    o: *const VkDeviceSize,
    sz: *const VkDeviceSize,
    st: *const VkDeviceSize,
}

#[repr(C)]
struct RBindIndexBuffer {
    h: Header,
    cb: VkCommandBuffer,
    b: VkBuffer,
    o: VkDeviceSize,
    t: VkIndexType,
}

#[repr(C)]
struct RBindIndexBuffer2 {
    h: Header,
    cb: VkCommandBuffer,
    b: VkBuffer,
    o: VkDeviceSize,
    size: VkDeviceSize,
    t: VkIndexType,
}

/// A draw (a count, instances, first vertex, first instance), an indexed draw (e is the vertex offset) or
/// a dispatch (a b c are the base, d f e the groups).
#[repr(C)]
struct RDraw {
    h: Header,
    cb: VkCommandBuffer,
    a: u32,
    b: u32,
    c: u32,
    d: u32,
    e: i32,
    f: u32,
}

#[repr(C)]
struct RIndirect {
    h: Header,
    cb: VkCommandBuffer,
    b: VkBuffer,
    o: VkDeviceSize,
    n: u32,
    st: u32,
}

/// An indirect-count draw: the records, the count, at most n records st bytes apart.
#[repr(C)]
struct RIndirectCount {
    h: Header,
    cb: VkCommandBuffer,
    b: VkBuffer,
    cb2: VkBuffer,
    o: VkDeviceSize,
    o2: VkDeviceSize,
    n: u32,
    st: u32,
}

#[repr(C)]
struct RViewportScissor {
    h: Header,
    cb: VkCommandBuffer,
    first: u32,
    n: u32,
    p: *const c_void,
}

/// The one-value states, and the few that take two or three.
#[repr(C)]
struct RVal {
    h: Header,
    cb: VkCommandBuffer,
    v: [u32; 5],
    f: [f32; 4],
}

#[repr(C)]
struct RPush {
    h: Header,
    cb: VkCommandBuffer,
    bp: VkPipelineBindPoint,
    l: VkPipelineLayout,
    set: u32,
    n: u32,
    w: *const VkWriteDescriptorSet,
}

#[repr(C)]
struct RVertexInput {
    h: Header,
    cb: VkCommandBuffer,
    nb: u32,
    na: u32,
    b: *const VkVertexInputBindingDescription2EXT,
    a: *const VkVertexInputAttributeDescription2EXT,
}

#[repr(C)]
struct RPushConstants {
    h: Header,
    cb: VkCommandBuffer,
    l: VkPipelineLayout,
    st: VkShaderStageFlags,
    o: u32,
    n: u32,
    p: *const c_void,
}

#[repr(C)]
struct RQuery {
    h: Header,
    cb: VkCommandBuffer,
    qp: VkQueryPool,
    q: u32,
    f: VkQueryControlFlags,
}

/// A function of the replay's own, made in order with the deferred calls; its argument bytes follow.
#[repr(C)]
struct RCall {
    h: Header,
    cb: VkCommandBuffer,
    f: unsafe extern "C" fn(*const c_void),
}

// ---- writing a record ----

/// Copies behind a record, at 8-byte steps.
struct Copier {
    at: *mut u8,
}

impl Copier {
    /// A copy of `bytes` bytes of `T` behind the struct. Nothing to copy (0 bytes, or a NULL `src`) leaves
    /// the place as it is and hands it back, as the C's `cpy` does.
    ///
    /// # Safety
    /// The caller is the one writer, and `src` holds `bytes` bytes when it is not NULL.
    #[inline]
    unsafe fn put<T>(&mut self, src: *const T, bytes: usize) -> *const T {
        let dst = self.at.cast::<T>();
        if !src.is_null() && bytes != 0 {
            // SAFETY: dst is the room left behind the struct, and src holds that many bytes.
            unsafe { ptr::copy_nonoverlapping(src.cast::<u8>(), self.at, bytes) };
        }
        self.at = self.at.add(align8(bytes));
        dst
    }
}

/// Room for a record of `T` and `extra` bytes of copies behind it, with the header [`Ring::alloc`] filled
/// in read back so the record can be written over it.
///
/// # Safety
/// The caller is the one writer.
unsafe fn slot<T>(ring: &'static Ring, id: u32, extra: usize) -> (Copier, Header, *mut T, usize) {
    let n = align8(size_of::<T>()) + extra;
    // SAFETY: n is a multiple of 8 of at least 8, and the caller is the one writer.
    let base = unsafe { ring.alloc(id, n) }.cast::<u8>();
    // SAFETY: the header `alloc` just filled in.
    let hd = unsafe { ptr::read(base.cast::<Header>()) };
    (Copier { at: unsafe { base.add(align8(size_of::<T>())) } }, hd, base.cast::<T>(), n)
}

/// Writes one record and hands it to the encoder.
///
/// # Safety
/// The caller is the one writer, and every pointer in the record `make` returns points into the copies
/// its own copier made.
unsafe fn record<T>(ring: &'static Ring, id: u32, extra: usize, make: impl FnOnce(Header, &mut Copier) -> T) {
    let (mut cp, hd, r, n) = unsafe { slot::<T>(ring, id, extra) };
    let v = make(hd, &mut cp);
    // A copy past the room asked for would lie where the next record goes.
    debug_assert!(cp.at as usize <= r as usize + n, "record {id}: its copies need more than its {extra} bytes");
    // SAFETY: the record's own bytes, and the header is the one `alloc` filled in.
    unsafe { r.write(v) };
    // SAFETY: n is what `alloc` handed back.
    unsafe { ring.done(n) };
}

// ---- the wrappers ----

/// The 56 wrappers, each under the name of the call it replaces.
mod hook {
    use super::*;
    use std::ffi::c_void;
    use std::ptr;

    pub(super) unsafe extern "C" fn vkCmdPipelineBarrier(
        cb: VkCommandBuffer,
        s: VkPipelineStageFlags,
        d: VkPipelineStageFlags,
        f: VkDependencyFlags,
        nm: u32,
        m: *const VkMemoryBarrier,
        nb: u32,
        b: *const VkBufferMemoryBarrier,
        ni: u32,
        i: *const VkImageMemoryBarrier,
    ) {
        defer!(cb, ring, drv!(real(), vkCmdPipelineBarrier, cb, s, d, f, nm, m, nb, b, ni, i));
        // A barrier with a pNext is not copied: the call waits for the ring and goes directly.
        for j in 0..nm as usize {
            if !(*m.add(j)).pNext.is_null() {
                // SAFETY: the one writer.
                unsafe { fallback(ring, || drv!(real(), vkCmdPipelineBarrier, cb, s, d, f, nm, m, nb, b, ni, i)) };
                return;
            }
        }
        for j in 0..nb as usize {
            if !(*b.add(j)).pNext.is_null() {
                // SAFETY: the one writer.
                unsafe { fallback(ring, || drv!(real(), vkCmdPipelineBarrier, cb, s, d, f, nm, m, nb, b, ni, i)) };
                return;
            }
        }
        for j in 0..ni as usize {
            if !(*i.add(j)).pNext.is_null() {
                // SAFETY: the one writer.
                unsafe { fallback(ring, || drv!(real(), vkCmdPipelineBarrier, cb, s, d, f, nm, m, nb, b, ni, i)) };
                return;
            }
        }
        let (mb, bb, ib) = (
            size_of::<VkMemoryBarrier>() * nm as usize,
            size_of::<VkBufferMemoryBarrier>() * nb as usize,
            size_of::<VkImageMemoryBarrier>() * ni as usize,
        );
        // SAFETY: the one writer; the barriers point into the copies behind the record.
        unsafe {
            record(ring, id::vkCmdPipelineBarrier, align8(mb) + align8(bb) + align8(ib), |h, cp| RBarrier {
                h,
                cb,
                s,
                d,
                f,
                nm,
                nb,
                ni,
                m: cp.put(m, mb),
                b: cp.put(b, bb),
                i: cp.put(i, ib),
            })
        };
    }

    pub(super) unsafe extern "C" fn vkCmdCopyBuffer(cb: VkCommandBuffer, s: VkBuffer, d: VkBuffer, n: u32, rg: *const VkBufferCopy) {
        defer!(cb, ring, drv!(real(), vkCmdCopyBuffer, cb, s, d, n, rg));
        let bytes = size_of::<VkBufferCopy>() * n as usize;
        // SAFETY: the one writer; the regions point into the copy behind the record.
        unsafe {
            record(ring, id::vkCmdCopyBuffer, align8(bytes), |h, cp| RCopyBuffer {
                h,
                cb,
                s,
                d,
                n,
                r: cp.put(rg, bytes),
            })
        };
    }

    pub(super) unsafe extern "C" fn vkCmdUpdateBuffer(cb: VkCommandBuffer, d: VkBuffer, o: VkDeviceSize, n: VkDeviceSize, p: *const c_void) {
        defer!(cb, ring, drv!(real(), vkCmdUpdateBuffer, cb, d, o, n, p));
        // More than vkCmdUpdateBuffer allows, and more than the ring is meant to hold.
        if n > 65536 {
            // SAFETY: the one writer.
            unsafe { fallback(ring, || drv!(real(), vkCmdUpdateBuffer, cb, d, o, n, p)) };
            return;
        }
        // SAFETY: the one writer; the bytes point into the copy behind the record.
        unsafe {
            record(ring, id::vkCmdUpdateBuffer, align8(n as usize), |h, cp| RUpdate {
                h,
                cb,
                d,
                o,
                n,
                p: cp.put(p, n as usize),
            })
        };
    }

    pub(super) unsafe extern "C" fn vkCmdFillBuffer(cb: VkCommandBuffer, d: VkBuffer, o: VkDeviceSize, n: VkDeviceSize, v: u32) {
        defer!(cb, ring, drv!(real(), vkCmdFillBuffer, cb, d, o, n, v));
        // SAFETY: the one writer; the record holds no pointers.
        unsafe { record(ring, id::vkCmdFillBuffer, 0, |h, _| RFill { h, cb, d, o, n, v }) };
    }

    pub(super) unsafe extern "C" fn vkCmdCopyBufferToImage(
        cb: VkCommandBuffer,
        b: VkBuffer,
        im: VkImage,
        l: VkImageLayout,
        n: u32,
        rg: *const VkBufferImageCopy,
    ) {
        defer!(cb, ring, drv!(real(), vkCmdCopyBufferToImage, cb, b, im, l, n, rg));
        let bytes = size_of::<VkBufferImageCopy>() * n as usize;
        // SAFETY: the one writer; the regions point into the copy behind the record.
        unsafe {
            record(ring, id::vkCmdCopyBufferToImage, align8(bytes), |h, cp| RBufferToImage {
                h,
                cb,
                b,
                im,
                l,
                n,
                r: cp.put(rg, bytes),
            })
        };
    }

    pub(super) unsafe extern "C" fn vkCmdCopyImageToBuffer(
        cb: VkCommandBuffer,
        im: VkImage,
        l: VkImageLayout,
        b: VkBuffer,
        n: u32,
        rg: *const VkBufferImageCopy,
    ) {
        defer!(cb, ring, drv!(real(), vkCmdCopyImageToBuffer, cb, im, l, b, n, rg));
        let bytes = size_of::<VkBufferImageCopy>() * n as usize;
        // SAFETY: the one writer; the regions point into the copy behind the record.
        unsafe {
            record(ring, id::vkCmdCopyImageToBuffer, align8(bytes), |h, cp| RBufferToImage {
                h,
                cb,
                b,
                im,
                l,
                n,
                r: cp.put(rg, bytes),
            })
        };
    }

    pub(super) unsafe extern "C" fn vkCmdCopyImage(
        cb: VkCommandBuffer,
        s: VkImage,
        sl: VkImageLayout,
        d: VkImage,
        dl: VkImageLayout,
        n: u32,
        rg: *const VkImageCopy,
    ) {
        defer!(cb, ring, drv!(real(), vkCmdCopyImage, cb, s, sl, d, dl, n, rg));
        let bytes = size_of::<VkImageCopy>() * n as usize;
        // SAFETY: the one writer; the regions point into the copy behind the record.
        unsafe {
            record(ring, id::vkCmdCopyImage, align8(bytes), |h, cp| RImageToImage {
                h,
                cb,
                s,
                d,
                sl,
                dl,
                n,
                r: cp.put(rg, bytes).cast(),
                f: 0,
            })
        };
    }

    pub(super) unsafe extern "C" fn vkCmdBlitImage(
        cb: VkCommandBuffer,
        s: VkImage,
        sl: VkImageLayout,
        d: VkImage,
        dl: VkImageLayout,
        n: u32,
        rg: *const VkImageBlit,
        f: VkFilter,
    ) {
        defer!(cb, ring, drv!(real(), vkCmdBlitImage, cb, s, sl, d, dl, n, rg, f));
        let bytes = size_of::<VkImageBlit>() * n as usize;
        // SAFETY: the one writer; the regions point into the copy behind the record.
        unsafe {
            record(ring, id::vkCmdBlitImage, align8(bytes), |h, cp| RImageToImage {
                h,
                cb,
                s,
                d,
                sl,
                dl,
                n,
                r: cp.put(rg, bytes).cast(),
                f,
            })
        };
    }

    pub(super) unsafe extern "C" fn vkCmdResolveImage(
        cb: VkCommandBuffer,
        s: VkImage,
        sl: VkImageLayout,
        d: VkImage,
        dl: VkImageLayout,
        n: u32,
        rg: *const VkImageResolve,
    ) {
        defer!(cb, ring, drv!(real(), vkCmdResolveImage, cb, s, sl, d, dl, n, rg));
        let bytes = size_of::<VkImageResolve>() * n as usize;
        // SAFETY: the one writer; the regions point into the copy behind the record.
        unsafe {
            record(ring, id::vkCmdResolveImage, align8(bytes), |h, cp| RImageToImage {
                h,
                cb,
                s,
                d,
                sl,
                dl,
                n,
                r: cp.put(rg, bytes).cast(),
                f: 0,
            })
        };
    }

    pub(super) unsafe extern "C" fn vkCmdClearColorImage(
        cb: VkCommandBuffer,
        im: VkImage,
        l: VkImageLayout,
        v: *const VkClearColorValue,
        n: u32,
        rg: *const VkImageSubresourceRange,
    ) {
        defer!(cb, ring, drv!(real(), vkCmdClearColorImage, cb, im, l, v, n, rg));
        let bytes = size_of::<VkImageSubresourceRange>() * n as usize;
        // SAFETY: the one writer; the ranges point into the copy behind the record.
        unsafe {
            record(ring, id::vkCmdClearColorImage, align8(bytes), |h, cp| RClearImage {
                h,
                cb,
                im,
                l,
                v: VkClearValue { color: *v },
                n,
                r: cp.put(rg, bytes),
            })
        };
    }

    pub(super) unsafe extern "C" fn vkCmdClearDepthStencilImage(
        cb: VkCommandBuffer,
        im: VkImage,
        l: VkImageLayout,
        v: *const VkClearDepthStencilValue,
        n: u32,
        rg: *const VkImageSubresourceRange,
    ) {
        defer!(cb, ring, drv!(real(), vkCmdClearDepthStencilImage, cb, im, l, v, n, rg));
        let bytes = size_of::<VkImageSubresourceRange>() * n as usize;
        // SAFETY: the one writer; the ranges point into the copy behind the record.
        unsafe {
            record(ring, id::vkCmdClearDepthStencilImage, align8(bytes), |h, cp| RClearImage {
                h,
                cb,
                im,
                l,
                v: VkClearValue { depthStencil: *v },
                n,
                r: cp.put(rg, bytes),
            })
        };
    }

    pub(super) unsafe extern "C" fn vkCmdClearAttachments(
        cb: VkCommandBuffer,
        na: u32,
        a: *const VkClearAttachment,
        nr: u32,
        rc: *const VkClearRect,
    ) {
        defer!(cb, ring, drv!(real(), vkCmdClearAttachments, cb, na, a, nr, rc));
        let (ab, rb) = (size_of::<VkClearAttachment>() * na as usize, size_of::<VkClearRect>() * nr as usize);
        // SAFETY: the one writer; both arrays point into the copies behind the record.
        unsafe {
            record(ring, id::vkCmdClearAttachments, align8(ab) + align8(rb), |h, cp| RClearAttachments {
                h,
                cb,
                na,
                nr,
                a: cp.put(a, ab),
                r: cp.put(rc, rb),
            })
        };
    }

    pub(super) unsafe extern "C" fn vkCmdBeginRendering(cb: VkCommandBuffer, ri: *const VkRenderingInfo) {
        defer!(cb, ring, drv!(real(), vkCmdBeginRendering, cb, ri));
        // An attachment with a pNext is not copied: the call waits for the ring and goes directly.
        let mut pn = !(*ri).pNext.is_null();
        for k in 0..(*ri).colorAttachmentCount as usize {
            pn |= !(*(*ri).pColorAttachments.add(k)).pNext.is_null();
        }
        if !(*ri).pDepthAttachment.is_null() {
            pn |= !(*(*ri).pDepthAttachment).pNext.is_null();
        }
        if !(*ri).pStencilAttachment.is_null() {
            pn |= !(*(*ri).pStencilAttachment).pNext.is_null();
        }
        if pn {
            // SAFETY: the one writer.
            unsafe { fallback(ring, || drv!(real(), vkCmdBeginRendering, cb, ri)) };
            return;
        }
        let one = size_of::<VkRenderingAttachmentInfo>();
        let na = (*ri).colorAttachmentCount as usize * one;
        // SAFETY: the one writer; the attachments point into the copies behind the record.
        unsafe {
            record(ring, id::vkCmdBeginRendering, align8(na) + 2 * align8(one), |h, cp| {
                let mut v = *ri;
                v.pColorAttachments = cp.put((*ri).pColorAttachments, na);
                v.pDepthAttachment = if (*ri).pDepthAttachment.is_null() { ptr::null() } else { cp.put((*ri).pDepthAttachment, one) };
                v.pStencilAttachment = if (*ri).pStencilAttachment.is_null() { ptr::null() } else { cp.put((*ri).pStencilAttachment, one) };
                RRendering { h, cb, ri: v }
            })
        };
    }

    pub(super) unsafe extern "C" fn vkCmdBeginRenderPass(cb: VkCommandBuffer, rb: *const VkRenderPassBeginInfo, sc: VkSubpassContents) {
        defer!(cb, ring, drv!(real(), vkCmdBeginRenderPass, cb, rb, sc));
        // With or without one attachment-begin info, and nothing hanging off it.
        let ab = (*rb).pNext.cast::<VkRenderPassAttachmentBeginInfo>();
        if !ab.is_null() && ((*ab).sType != VK_STRUCTURE_TYPE_RENDER_PASS_ATTACHMENT_BEGIN_INFO || !(*ab).pNext.is_null()) {
            // SAFETY: the one writer.
            unsafe { fallback(ring, || drv!(real(), vkCmdBeginRenderPass, cb, rb, sc)) };
            return;
        }
        let nv = if ab.is_null() { 0 } else { (*ab).attachmentCount as usize * size_of::<VkImageView>() };
        let nc = (*rb).clearValueCount as usize * size_of::<VkClearValue>();
        // SAFETY: the one writer; the attachments and the clear values point into the copies behind the record.
        unsafe {
            record(ring, id::vkCmdBeginRenderPass, align8(nv) + align8(nc), |h, cp| {
                let mut v = *rb;
                // No clear values: the driver is told there are none.
                v.pClearValues = if nc != 0 { cp.put((*rb).pClearValues, nc) } else { ptr::null() };
                let mut a = VkRenderPassAttachmentBeginInfo::default();
                if !ab.is_null() {
                    a = *ab;
                    a.pAttachments = cp.put((*ab).pAttachments, nv);
                    // The record moves, so its pNext is set at the replay.
                    v.pNext = ptr::null();
                } else {
                    a.sType = 0;
                }
                RRenderPass { h, cb, rb: v, ab: a, sc }
            })
        };
    }

    pub(super) unsafe extern "C" fn vkCmdEndRenderPass(cb: VkCommandBuffer) {
        defer!(cb, ring, drv!(real(), vkCmdEndRenderPass, cb));
        // SAFETY: the one writer; the record holds no pointers.
        unsafe { record(ring, id::vkCmdEndRenderPass, 0, |h, _| RVal { h, cb, v: [0; 5], f: [0.0; 4] }) };
    }

    pub(super) unsafe extern "C" fn vkCmdEndRendering(cb: VkCommandBuffer) {
        defer!(cb, ring, drv!(real(), vkCmdEndRendering, cb));
        // SAFETY: the one writer; the record holds no pointers.
        unsafe { record(ring, id::vkCmdEndRendering, 0, |h, _| RVal { h, cb, v: [0; 5], f: [0.0; 4] }) };
    }

    pub(super) unsafe extern "C" fn vkCmdBindPipeline(cb: VkCommandBuffer, bp: VkPipelineBindPoint, p: VkPipeline) {
        defer!(cb, ring, drv!(real(), vkCmdBindPipeline, cb, bp, p));
        // SAFETY: the one writer; the record holds no pointers.
        unsafe { record(ring, id::vkCmdBindPipeline, 0, |h, _| RBindPipeline { h, cb, bp, p }) };
    }

    pub(super) unsafe extern "C" fn vkCmdBindDescriptorSets(
        cb: VkCommandBuffer,
        bp: VkPipelineBindPoint,
        l: VkPipelineLayout,
        first: u32,
        n: u32,
        s: *const VkDescriptorSet,
        nd: u32,
        d: *const u32,
    ) {
        defer!(cb, ring, drv!(real(), vkCmdBindDescriptorSets, cb, bp, l, first, n, s, nd, d));
        let (sb, db) = (size_of::<VkDescriptorSet>() * n as usize, size_of::<u32>() * nd as usize);
        // SAFETY: the one writer; both arrays point into the copies behind the record.
        unsafe {
            record(ring, id::vkCmdBindDescriptorSets, align8(sb) + align8(db), |h, cp| RBindSets {
                h,
                cb,
                bp,
                l,
                first,
                n,
                nd,
                s: cp.put(s, sb),
                // No dynamic offsets: the driver is told there are none.
                d: if nd != 0 { cp.put(d, db) } else { ptr::null() },
            })
        };
    }

    pub(super) unsafe extern "C" fn vkCmdBindVertexBuffers2(
        cb: VkCommandBuffer,
        first: u32,
        n: u32,
        b: *const VkBuffer,
        o: *const VkDeviceSize,
        sz: *const VkDeviceSize,
        st: *const VkDeviceSize,
    ) {
        defer!(cb, ring, drv!(real(), vkCmdBindVertexBuffers2, cb, first, n, b, o, sz, st));
        let a = size_of::<VkDeviceSize>() * n as usize;
        let bb = size_of::<VkBuffer>() * n as usize;
        // SAFETY: the one writer; the arrays point into the copies behind the record.
        unsafe {
            record(ring, id::vkCmdBindVertexBuffers2, align8(bb) + 3 * align8(a), |h, cp| RBindVertexBuffers {
                h,
                cb,
                first,
                n,
                b: cp.put(b, bb),
                o: cp.put(o, a),
                // The caller may leave out the sizes or the strides.
                sz: if sz.is_null() { ptr::null() } else { cp.put(sz, a) },
                st: if st.is_null() { ptr::null() } else { cp.put(st, a) },
            })
        };
    }

    pub(super) unsafe extern "C" fn vkCmdBindIndexBuffer(cb: VkCommandBuffer, b: VkBuffer, o: VkDeviceSize, t: VkIndexType) {
        defer!(cb, ring, drv!(real(), vkCmdBindIndexBuffer, cb, b, o, t));
        // SAFETY: the one writer; the record holds no pointers.
        unsafe { record(ring, id::vkCmdBindIndexBuffer, 0, |h, _| RBindIndexBuffer { h, cb, b, o, t }) };
    }

    pub(super) unsafe extern "C" fn vkCmdBindIndexBuffer2KHR(cb: VkCommandBuffer, b: VkBuffer, o: VkDeviceSize, size: VkDeviceSize, t: VkIndexType) {
        defer!(cb, ring, drv!(real(), vkCmdBindIndexBuffer2KHR, cb, b, o, size, t));
        // SAFETY: the one writer; the record holds no pointers.
        unsafe { record(ring, id::vkCmdBindIndexBuffer2KHR, 0, |h, _| RBindIndexBuffer2 { h, cb, b, o, size, t }) };
    }

    pub(super) unsafe extern "C" fn vkCmdDraw(cb: VkCommandBuffer, n: u32, i: u32, f: u32, fi: u32) {
        defer!(cb, ring, drv!(real(), vkCmdDraw, cb, n, i, f, fi));
        // SAFETY: the one writer; the record holds no pointers.
        unsafe { record(ring, id::vkCmdDraw, 0, |h, _| RDraw { h, cb, a: n, b: i, c: f, d: fi, e: 0, f: 0 }) };
    }

    pub(super) unsafe extern "C" fn vkCmdDrawIndexed(cb: VkCommandBuffer, n: u32, i: u32, f: u32, vo: i32, fi: u32) {
        defer!(cb, ring, drv!(real(), vkCmdDrawIndexed, cb, n, i, f, vo, fi));
        // SAFETY: the one writer; the record holds no pointers.
        unsafe { record(ring, id::vkCmdDrawIndexed, 0, |h, _| RDraw { h, cb, a: n, b: i, c: f, d: 0, e: vo, f: fi }) };
    }

    pub(super) unsafe extern "C" fn vkCmdDrawIndirect(cb: VkCommandBuffer, b: VkBuffer, o: VkDeviceSize, n: u32, st: u32) {
        defer!(cb, ring, drv!(real(), vkCmdDrawIndirect, cb, b, o, n, st));
        // SAFETY: the one writer; the record holds no pointers.
        unsafe { record(ring, id::vkCmdDrawIndirect, 0, |h, _| RIndirect { h, cb, b, o, n, st }) };
    }

    pub(super) unsafe extern "C" fn vkCmdDrawIndexedIndirect(cb: VkCommandBuffer, b: VkBuffer, o: VkDeviceSize, n: u32, st: u32) {
        defer!(cb, ring, drv!(real(), vkCmdDrawIndexedIndirect, cb, b, o, n, st));
        // SAFETY: the one writer; the record holds no pointers.
        unsafe { record(ring, id::vkCmdDrawIndexedIndirect, 0, |h, _| RIndirect { h, cb, b, o, n, st }) };
    }

    pub(super) unsafe extern "C" fn vkCmdDrawIndirectCount(cb: VkCommandBuffer, b: VkBuffer, o: VkDeviceSize, c: VkBuffer, co: VkDeviceSize, n: u32, st: u32) {
        defer!(cb, ring, drv!(real(), vkCmdDrawIndirectCount, cb, b, o, c, co, n, st));
        // SAFETY: the one writer; the record holds no pointers.
        unsafe { record(ring, id::vkCmdDrawIndirectCount, 0, |h, _| RIndirectCount { h, cb, b, cb2: c, o, o2: co, n, st }) };
    }

    pub(super) unsafe extern "C" fn vkCmdDrawIndexedIndirectCount(
        cb: VkCommandBuffer,
        b: VkBuffer,
        o: VkDeviceSize,
        c: VkBuffer,
        co: VkDeviceSize,
        n: u32,
        st: u32,
    ) {
        defer!(cb, ring, drv!(real(), vkCmdDrawIndexedIndirectCount, cb, b, o, c, co, n, st));
        // SAFETY: the one writer; the record holds no pointers.
        unsafe { record(ring, id::vkCmdDrawIndexedIndirectCount, 0, |h, _| RIndirectCount { h, cb, b, cb2: c, o, o2: co, n, st }) };
    }

    pub(super) unsafe extern "C" fn vkCmdDispatch(cb: VkCommandBuffer, x: u32, y: u32, z: u32) {
        defer!(cb, ring, drv!(real(), vkCmdDispatch, cb, x, y, z));
        // SAFETY: the one writer; the record holds no pointers.
        unsafe { record(ring, id::vkCmdDispatch, 0, |h, _| RDraw { h, cb, a: x, b: y, c: z, d: 0, e: 0, f: 0 }) };
    }

    pub(super) unsafe extern "C" fn vkCmdDispatchBase(cb: VkCommandBuffer, bx: u32, by: u32, bz: u32, x: u32, y: u32, z: u32) {
        defer!(cb, ring, drv!(real(), vkCmdDispatchBase, cb, bx, by, bz, x, y, z));
        // SAFETY: the one writer; the record holds no pointers.
        unsafe { record(ring, id::vkCmdDispatchBase, 0, |h, _| RDraw { h, cb, a: bx, b: by, c: bz, d: x, e: z as i32, f: y }) };
    }

    pub(super) unsafe extern "C" fn vkCmdDispatchIndirect(cb: VkCommandBuffer, b: VkBuffer, o: VkDeviceSize) {
        defer!(cb, ring, drv!(real(), vkCmdDispatchIndirect, cb, b, o));
        // SAFETY: the one writer; the record holds no pointers.
        unsafe { record(ring, id::vkCmdDispatchIndirect, 0, |h, _| RIndirect { h, cb, b, o, n: 0, st: 0 }) };
    }

    pub(super) unsafe extern "C" fn vkCmdSetViewport(cb: VkCommandBuffer, first: u32, n: u32, v: *const VkViewport) {
        defer!(cb, ring, drv!(real(), vkCmdSetViewport, cb, first, n, v));
        let bytes = size_of::<VkViewport>() * n as usize;
        // SAFETY: the one writer; the viewports point into the copy behind the record.
        unsafe {
            record(ring, id::vkCmdSetViewport, align8(bytes), |h, cp| RViewportScissor {
                h,
                cb,
                first,
                n,
                p: cp.put(v, bytes).cast(),
            })
        };
    }

    pub(super) unsafe extern "C" fn vkCmdSetScissor(cb: VkCommandBuffer, first: u32, n: u32, v: *const VkRect2D) {
        defer!(cb, ring, drv!(real(), vkCmdSetScissor, cb, first, n, v));
        let bytes = size_of::<VkRect2D>() * n as usize;
        // SAFETY: the one writer; the rectangles point into the copy behind the record.
        unsafe {
            record(ring, id::vkCmdSetScissor, align8(bytes), |h, cp| RViewportScissor {
                h,
                cb,
                first,
                n,
                p: cp.put(v, bytes).cast(),
            })
        };
    }

    /// A state that is one value: the record holds it as a number, as the C's `ONE` does.
    macro_rules! one {
        ($f:ident, $t:ty) => {
            pub(super) unsafe extern "C" fn $f(cb: VkCommandBuffer, v: $t) {
                defer!(cb, ring, drv!(real(), $f, cb, v));
                // SAFETY: the one writer; the record holds no pointers.
                unsafe { record(ring, super::id::$f, 0, |h, _| RVal { h, cb, v: [v as u32, 0, 0, 0, 0], f: [0.0; 4] }) };
            }
        };
    }
    one!(vkCmdSetCullMode, VkCullModeFlags);
    one!(vkCmdSetFrontFace, VkFrontFace);
    one!(vkCmdSetPrimitiveTopology, VkPrimitiveTopology);
    one!(vkCmdSetDepthTestEnable, VkBool32);
    one!(vkCmdSetDepthWriteEnable, VkBool32);
    one!(vkCmdSetDepthCompareOp, VkCompareOp);
    one!(vkCmdSetDepthBoundsTestEnable, VkBool32);
    one!(vkCmdSetStencilTestEnable, VkBool32);
    one!(vkCmdSetDepthBiasEnable, VkBool32);
    one!(vkCmdSetRasterizerDiscardEnable, VkBool32);
    one!(vkCmdSetPrimitiveRestartEnable, VkBool32);
    one!(vkCmdSetAttachmentFeedbackLoopEnableEXT, VkImageAspectFlags);

    /// A state that is a face mask and one value.
    macro_rules! two {
        ($f:ident) => {
            pub(super) unsafe extern "C" fn $f(cb: VkCommandBuffer, fc: VkStencilFaceFlags, v: u32) {
                defer!(cb, ring, drv!(real(), $f, cb, fc, v));
                // SAFETY: the one writer; the record holds no pointers.
                unsafe { record(ring, super::id::$f, 0, |h, _| RVal { h, cb, v: [fc, v, 0, 0, 0], f: [0.0; 4] }) };
            }
        };
    }
    two!(vkCmdSetStencilCompareMask);
    two!(vkCmdSetStencilWriteMask);
    two!(vkCmdSetStencilReference);

    pub(super) unsafe extern "C" fn vkCmdSetStencilOp(
        cb: VkCommandBuffer,
        fc: VkStencilFaceFlags,
        a: VkStencilOp,
        b: VkStencilOp,
        c: VkStencilOp,
        d: VkCompareOp,
    ) {
        defer!(cb, ring, drv!(real(), vkCmdSetStencilOp, cb, fc, a, b, c, d));
        // SAFETY: the one writer; the record holds no pointers.
        unsafe {
            record(ring, super::id::vkCmdSetStencilOp, 0, |h, _| RVal {
                h,
                cb,
                v: [fc, a as u32, b as u32, c as u32, d as u32],
                f: [0.0; 4],
            })
        };
    }

    pub(super) unsafe extern "C" fn vkCmdSetDepthBias(cb: VkCommandBuffer, a: f32, b: f32, c: f32) {
        defer!(cb, ring, drv!(real(), vkCmdSetDepthBias, cb, a, b, c));
        // SAFETY: the one writer; the record holds no pointers.
        unsafe { record(ring, super::id::vkCmdSetDepthBias, 0, |h, _| RVal { h, cb, v: [0; 5], f: [a, b, c, 0.0] }) };
    }

    pub(super) unsafe extern "C" fn vkCmdSetBlendConstants(cb: VkCommandBuffer, c: *const f32) {
        defer!(cb, ring, drv!(real(), vkCmdSetBlendConstants, cb, c));
        // SAFETY: the one writer; the record holds no pointers.
        unsafe {
            record(ring, super::id::vkCmdSetBlendConstants, 0, |h, _| {
                let mut v = RVal { h, cb, v: [0; 5], f: [0.0; 4] };
                // SAFETY: four floats, as the driver reads them.
                ptr::copy_nonoverlapping(c, v.f.as_mut_ptr(), 4);
                v
            })
        };
    }

    pub(super) unsafe extern "C" fn vkCmdSetLineWidth(cb: VkCommandBuffer, w: f32) {
        defer!(cb, ring, drv!(real(), vkCmdSetLineWidth, cb, w));
        // SAFETY: the one writer; the record holds no pointers.
        unsafe { record(ring, super::id::vkCmdSetLineWidth, 0, |h, _| RVal { h, cb, v: [0; 5], f: [w, 0.0, 0.0, 0.0] }) };
    }

    pub(super) unsafe extern "C" fn vkCmdPushDescriptorSetKHR(
        cb: VkCommandBuffer,
        bp: VkPipelineBindPoint,
        l: VkPipelineLayout,
        set: u32,
        n: u32,
        w: *const VkWriteDescriptorSet,
    ) {
        defer!(cb, ring, drv!(real(), vkCmdPushDescriptorSetKHR, cb, bp, l, set, n, w));
        let wb = size_of::<VkWriteDescriptorSet>() * n as usize;
        let mut extra = align8(wb);
        for k in 0..n as usize {
            let src = unsafe { &*w.add(k) };
            // A write with a pNext, or one whose array the driver left NULL, is not copied.
            let (arr, bytes) = info_of(src);
            if !src.pNext.is_null() || arr.is_null() {
                // SAFETY: the one writer.
                unsafe { fallback(ring, || drv!(real(), vkCmdPushDescriptorSetKHR, cb, bp, l, set, n, w)) };
                return;
            }
            extra += align8(bytes);
        }
        // SAFETY: the one writer; the writes and their arrays point into the copies behind the record.
        unsafe {
            record(ring, super::id::vkCmdPushDescriptorSetKHR, extra, |h, cp| {
                let n = n as usize;
                let ww = cp.put(w, wb).cast::<VkWriteDescriptorSet>().cast_mut();
                for k in 0..n {
                    let src = &*w.add(k);
                    let (arr, bytes) = info_of(src);
                    let p = cp.put(arr, bytes);
                    // Only the array the write's type reads was copied; the other two pointers are NULL.
                    let mut v = *src;
                    v.pImageInfo = ptr::null();
                    v.pBufferInfo = ptr::null();
                    v.pTexelBufferView = ptr::null();
                    if is_img(src.descriptorType) {
                        v.pImageInfo = p.cast();
                    } else if is_texel(src.descriptorType) {
                        v.pTexelBufferView = p.cast();
                    } else {
                        v.pBufferInfo = p.cast();
                    }
                    // SAFETY: the copy of the write is behind the record, and this is its own field.
                    ww.add(k).write(v);
                }
                RPush { h, cb, bp, l, set, n: n as u32, w: ww }
            })
        };
    }

    pub(super) unsafe extern "C" fn vkCmdSetVertexInputEXT(
        cb: VkCommandBuffer,
        nb: u32,
        b: *const VkVertexInputBindingDescription2EXT,
        na: u32,
        a: *const VkVertexInputAttributeDescription2EXT,
    ) {
        defer!(cb, ring, drv!(real(), vkCmdSetVertexInputEXT, cb, nb, b, na, a));
        // A description with a pNext is not copied: the call waits for the ring and goes directly.
        for j in 0..nb as usize {
            if !(*b.add(j)).pNext.is_null() {
                // SAFETY: the one writer.
                unsafe { fallback(ring, || drv!(real(), vkCmdSetVertexInputEXT, cb, nb, b, na, a)) };
                return;
            }
        }
        for j in 0..na as usize {
            if !(*a.add(j)).pNext.is_null() {
                // SAFETY: the one writer.
                unsafe { fallback(ring, || drv!(real(), vkCmdSetVertexInputEXT, cb, nb, b, na, a)) };
                return;
            }
        }
        let (bb, ab) = (
            size_of::<VkVertexInputBindingDescription2EXT>() * nb as usize,
            size_of::<VkVertexInputAttributeDescription2EXT>() * na as usize,
        );
        // SAFETY: the one writer; both arrays point into the copies behind the record.
        unsafe {
            record(ring, super::id::vkCmdSetVertexInputEXT, align8(bb) + align8(ab), |h, cp| RVertexInput {
                h,
                cb,
                nb,
                na,
                b: cp.put(b, bb),
                a: cp.put(a, ab),
            })
        };
    }

    pub(super) unsafe extern "C" fn vkCmdPushConstants(
        cb: VkCommandBuffer,
        l: VkPipelineLayout,
        st: VkShaderStageFlags,
        o: u32,
        n: u32,
        p: *const c_void,
    ) {
        defer!(cb, ring, drv!(real(), vkCmdPushConstants, cb, l, st, o, n, p));
        // SAFETY: the one writer; the values point into the copy behind the record.
        unsafe {
            record(ring, super::id::vkCmdPushConstants, align8(n as usize), |h, cp| RPushConstants {
                h,
                cb,
                l,
                st,
                o,
                n,
                p: cp.put(p, n as usize),
            })
        };
    }

    pub(super) unsafe extern "C" fn vkCmdBeginQuery(cb: VkCommandBuffer, qp: VkQueryPool, q: u32, f: VkQueryControlFlags) {
        defer!(cb, ring, drv!(real(), vkCmdBeginQuery, cb, qp, q, f));
        // SAFETY: the one writer; the record holds no pointers.
        unsafe { record(ring, super::id::vkCmdBeginQuery, 0, |h, _| RQuery { h, cb, qp, q, f }) };
    }

    pub(super) unsafe extern "C" fn vkCmdEndQuery(cb: VkCommandBuffer, qp: VkQueryPool, q: u32) {
        defer!(cb, ring, drv!(real(), vkCmdEndQuery, cb, qp, q));
        // SAFETY: the one writer; the record holds no pointers.
        unsafe { record(ring, super::id::vkCmdEndQuery, 0, |h, _| RQuery { h, cb, qp, q, f: 0 }) };
    }
}

// ---- the encoder thread ----

/// Makes one record on the encoder thread. A record of an id it does not know is skipped, as in the C.
///
/// # Safety
/// `h` is a record the ring holds, written by the replay thread and published before the head was stored.
pub unsafe fn run(h: *const Header) {
    let r = real();
    match (*h).id {
        id::vkCmdPipelineBarrier => {
            let x = h.cast::<RBarrier>();
            // SAFETY: the record's fields, and an empty array is told as NULL.
            unsafe {
                drv!(
                    r,
                    vkCmdPipelineBarrier,
                    (*x).cb,
                    (*x).s,
                    (*x).d,
                    (*x).f,
                    (*x).nm,
                    if (*x).nm != 0 { (*x).m } else { ptr::null() },
                    (*x).nb,
                    if (*x).nb != 0 { (*x).b } else { ptr::null() },
                    (*x).ni,
                    if (*x).ni != 0 { (*x).i } else { ptr::null() }
                )
            };
        }
        id::vkCmdCopyBuffer => {
            let x = h.cast::<RCopyBuffer>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdCopyBuffer, (*x).cb, (*x).s, (*x).d, (*x).n, (*x).r) };
        }
        id::vkCmdUpdateBuffer => {
            let x = h.cast::<RUpdate>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdUpdateBuffer, (*x).cb, (*x).d, (*x).o, (*x).n, (*x).p) };
        }
        id::vkCmdFillBuffer => {
            let x = h.cast::<RFill>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdFillBuffer, (*x).cb, (*x).d, (*x).o, (*x).n, (*x).v) };
        }
        id::vkCmdCopyBufferToImage => {
            let x = h.cast::<RBufferToImage>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdCopyBufferToImage, (*x).cb, (*x).b, (*x).im, (*x).l, (*x).n, (*x).r) };
        }
        id::vkCmdCopyImageToBuffer => {
            let x = h.cast::<RBufferToImage>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdCopyImageToBuffer, (*x).cb, (*x).im, (*x).l, (*x).b, (*x).n, (*x).r) };
        }
        id::vkCmdCopyImage => {
            let x = h.cast::<RImageToImage>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdCopyImage, (*x).cb, (*x).s, (*x).sl, (*x).d, (*x).dl, (*x).n, (*x).r.cast()) };
        }
        id::vkCmdBlitImage => {
            let x = h.cast::<RImageToImage>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdBlitImage, (*x).cb, (*x).s, (*x).sl, (*x).d, (*x).dl, (*x).n, (*x).r.cast(), (*x).f) };
        }
        id::vkCmdResolveImage => {
            let x = h.cast::<RImageToImage>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdResolveImage, (*x).cb, (*x).s, (*x).sl, (*x).d, (*x).dl, (*x).n, (*x).r.cast()) };
        }
        id::vkCmdClearColorImage => {
            let x = h.cast::<RClearImage>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdClearColorImage, (*x).cb, (*x).im, (*x).l, addr_of!((*x).v.color), (*x).n, (*x).r) };
        }
        id::vkCmdClearDepthStencilImage => {
            let x = h.cast::<RClearImage>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdClearDepthStencilImage, (*x).cb, (*x).im, (*x).l, addr_of!((*x).v.depthStencil), (*x).n, (*x).r) };
        }
        id::vkCmdClearAttachments => {
            let x = h.cast::<RClearAttachments>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdClearAttachments, (*x).cb, (*x).na, (*x).a, (*x).nr, (*x).r) };
        }
        id::vkCmdBeginRendering => {
            let x = h.cast::<RRendering>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdBeginRendering, (*x).cb, addr_of!((*x).ri)) };
        }
        id::vkCmdEndRendering => {
            let x = h.cast::<RVal>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdEndRendering, (*x).cb) };
        }
        id::vkCmdBeginRenderPass => {
            let x = h.cast::<RRenderPass>();
            // The driver gets a copy on the stack: the record's pNext aims at the record, which moves.
            let mut rb = unsafe { (*x).rb };
            if unsafe { (*x).ab.sType } != 0 {
                rb.pNext = unsafe { addr_of!((*x).ab) }.cast();
            }
            // SAFETY: the copy and the record's fields.
            unsafe { drv!(r, vkCmdBeginRenderPass, (*x).cb, &rb, (*x).sc) };
        }
        id::vkCmdEndRenderPass => {
            let x = h.cast::<RVal>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdEndRenderPass, (*x).cb) };
        }
        id::vkCmdBindPipeline => {
            let x = h.cast::<RBindPipeline>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdBindPipeline, (*x).cb, (*x).bp, (*x).p) };
        }
        id::vkCmdBindDescriptorSets => {
            let x = h.cast::<RBindSets>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdBindDescriptorSets, (*x).cb, (*x).bp, (*x).l, (*x).first, (*x).n, (*x).s, (*x).nd, (*x).d) };
        }
        id::vkCmdBindVertexBuffers2 => {
            let x = h.cast::<RBindVertexBuffers>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdBindVertexBuffers2, (*x).cb, (*x).first, (*x).n, (*x).b, (*x).o, (*x).sz, (*x).st) };
        }
        id::vkCmdBindIndexBuffer => {
            let x = h.cast::<RBindIndexBuffer>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdBindIndexBuffer, (*x).cb, (*x).b, (*x).o, (*x).t) };
        }
        id::vkCmdBindIndexBuffer2KHR => {
            let x = h.cast::<RBindIndexBuffer2>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdBindIndexBuffer2KHR, (*x).cb, (*x).b, (*x).o, (*x).size, (*x).t) };
        }
        id::vkCmdDraw => {
            let x = h.cast::<RDraw>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdDraw, (*x).cb, (*x).a, (*x).b, (*x).c, (*x).d) };
        }
        id::vkCmdDrawIndexed => {
            let x = h.cast::<RDraw>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdDrawIndexed, (*x).cb, (*x).a, (*x).b, (*x).c, (*x).e, (*x).f) };
        }
        id::vkCmdDrawIndirect => {
            let x = h.cast::<RIndirect>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdDrawIndirect, (*x).cb, (*x).b, (*x).o, (*x).n, (*x).st) };
        }
        id::vkCmdDrawIndexedIndirect => {
            let x = h.cast::<RIndirect>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdDrawIndexedIndirect, (*x).cb, (*x).b, (*x).o, (*x).n, (*x).st) };
        }
        id::vkCmdDrawIndirectCount => {
            let x = h.cast::<RIndirectCount>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdDrawIndirectCount, (*x).cb, (*x).b, (*x).o, (*x).cb2, (*x).o2, (*x).n, (*x).st) };
        }
        id::vkCmdDrawIndexedIndirectCount => {
            let x = h.cast::<RIndirectCount>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdDrawIndexedIndirectCount, (*x).cb, (*x).b, (*x).o, (*x).cb2, (*x).o2, (*x).n, (*x).st) };
        }
        id::vkCmdDispatch => {
            let x = h.cast::<RDraw>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdDispatch, (*x).cb, (*x).a, (*x).b, (*x).c) };
        }
        id::vkCmdDispatchBase => {
            let x = h.cast::<RDraw>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdDispatchBase, (*x).cb, (*x).a, (*x).b, (*x).c, (*x).d, (*x).f, (*x).e as u32) };
        }
        id::vkCmdDispatchIndirect => {
            let x = h.cast::<RIndirect>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdDispatchIndirect, (*x).cb, (*x).b, (*x).o) };
        }
        id::vkCmdSetViewport => {
            let x = h.cast::<RViewportScissor>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdSetViewport, (*x).cb, (*x).first, (*x).n, (*x).p.cast()) };
        }
        id::vkCmdSetScissor => {
            let x = h.cast::<RViewportScissor>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdSetScissor, (*x).cb, (*x).first, (*x).n, (*x).p.cast()) };
        }
        id::vkCmdSetCullMode => {
            let x = h.cast::<RVal>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdSetCullMode, (*x).cb, (*x).v[0]) };
        }
        id::vkCmdSetFrontFace => {
            let x = h.cast::<RVal>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdSetFrontFace, (*x).cb, (*x).v[0] as i32) };
        }
        id::vkCmdSetPrimitiveTopology => {
            let x = h.cast::<RVal>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdSetPrimitiveTopology, (*x).cb, (*x).v[0] as i32) };
        }
        id::vkCmdSetDepthTestEnable => {
            let x = h.cast::<RVal>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdSetDepthTestEnable, (*x).cb, (*x).v[0]) };
        }
        id::vkCmdSetDepthWriteEnable => {
            let x = h.cast::<RVal>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdSetDepthWriteEnable, (*x).cb, (*x).v[0]) };
        }
        id::vkCmdSetDepthCompareOp => {
            let x = h.cast::<RVal>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdSetDepthCompareOp, (*x).cb, (*x).v[0] as i32) };
        }
        id::vkCmdSetDepthBoundsTestEnable => {
            let x = h.cast::<RVal>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdSetDepthBoundsTestEnable, (*x).cb, (*x).v[0]) };
        }
        id::vkCmdSetStencilTestEnable => {
            let x = h.cast::<RVal>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdSetStencilTestEnable, (*x).cb, (*x).v[0]) };
        }
        id::vkCmdSetStencilOp => {
            let x = h.cast::<RVal>();
            // SAFETY: the record's fields.
            unsafe {
                drv!(
                    r,
                    vkCmdSetStencilOp,
                    (*x).cb,
                    (*x).v[0],
                    (*x).v[1] as i32,
                    (*x).v[2] as i32,
                    (*x).v[3] as i32,
                    (*x).v[4] as i32
                )
            };
        }
        id::vkCmdSetStencilCompareMask => {
            let x = h.cast::<RVal>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdSetStencilCompareMask, (*x).cb, (*x).v[0], (*x).v[1]) };
        }
        id::vkCmdSetStencilWriteMask => {
            let x = h.cast::<RVal>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdSetStencilWriteMask, (*x).cb, (*x).v[0], (*x).v[1]) };
        }
        id::vkCmdSetStencilReference => {
            let x = h.cast::<RVal>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdSetStencilReference, (*x).cb, (*x).v[0], (*x).v[1]) };
        }
        id::vkCmdSetDepthBias => {
            let x = h.cast::<RVal>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdSetDepthBias, (*x).cb, (*x).f[0], (*x).f[1], (*x).f[2]) };
        }
        id::vkCmdSetDepthBiasEnable => {
            let x = h.cast::<RVal>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdSetDepthBiasEnable, (*x).cb, (*x).v[0]) };
        }
        id::vkCmdSetRasterizerDiscardEnable => {
            let x = h.cast::<RVal>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdSetRasterizerDiscardEnable, (*x).cb, (*x).v[0]) };
        }
        id::vkCmdSetPrimitiveRestartEnable => {
            let x = h.cast::<RVal>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdSetPrimitiveRestartEnable, (*x).cb, (*x).v[0]) };
        }
        id::vkCmdSetBlendConstants => {
            let x = h.cast::<RVal>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdSetBlendConstants, (*x).cb, addr_of!((*x).f).cast()) };
        }
        id::vkCmdSetLineWidth => {
            let x = h.cast::<RVal>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdSetLineWidth, (*x).cb, (*x).f[0]) };
        }
        id::vkCmdPushDescriptorSetKHR => {
            let x = h.cast::<RPush>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdPushDescriptorSetKHR, (*x).cb, (*x).bp, (*x).l, (*x).set, (*x).n, (*x).w) };
        }
        id::vkCmdSetVertexInputEXT => {
            let x = h.cast::<RVertexInput>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdSetVertexInputEXT, (*x).cb, (*x).nb, (*x).b, (*x).na, (*x).a) };
        }
        id::vkCmdPushConstants => {
            let x = h.cast::<RPushConstants>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdPushConstants, (*x).cb, (*x).l, (*x).st, (*x).o, (*x).n, (*x).p) };
        }
        id::vkCmdBeginQuery => {
            let x = h.cast::<RQuery>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdBeginQuery, (*x).cb, (*x).qp, (*x).q, (*x).f) };
        }
        id::vkCmdEndQuery => {
            let x = h.cast::<RQuery>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdEndQuery, (*x).cb, (*x).qp, (*x).q) };
        }
        id::vkCmdSetAttachmentFeedbackLoopEnableEXT => {
            let x = h.cast::<RVal>();
            // SAFETY: the record's fields.
            unsafe { drv!(r, vkCmdSetAttachmentFeedbackLoopEnableEXT, (*x).cb, (*x).v[0]) };
        }
        CALL => {
            let x = h.cast::<RCall>();
            // The argument bytes follow the record.
            // SAFETY: the record's field, and the bytes behind it.
            unsafe { ((*x).f)((h as *const u8).add(align8(size_of::<RCall>())).cast()) };
        }
        _ => {}
    }
}

/// `fn(arg copy)` on the encoder thread, in order with the deferred calls; 0 when the encoder is off and
/// the caller must make the call itself.
///
/// # Safety
/// The replay thread, and `arg` holds `n` bytes.
pub unsafe fn call(f: unsafe extern "C" fn(*const c_void), arg: *const c_void, n: usize) -> c_int {
    let cb = TARGET.load(Relaxed);
    if cb == 0 {
        return 0;
    }
    // SAFETY: the ring was made when recording started, and the caller is the one writer.
    let ring = match ring() {
        Some(r) => r,
        None => return 0,
    };
    // SAFETY: the one writer; the argument bytes are copied behind the record, where `run` finds them.
    unsafe {
        record(ring, CALL, align8(n), |h, cp| {
            cp.put(arg, n);
            RCall { h, cb: VkCommandBuffer(cb), f }
        })
    };
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ids_are_the_order_of_the_list() {
        assert_eq!(id::vkCmdPipelineBarrier, 2);
        assert_eq!(id::vkCmdCopyBuffer, 3);
        assert_eq!(id::vkCmdSetAttachmentFeedbackLoopEnableEXT, N as u32 - 1);
        assert_eq!(N, 58);
        assert_eq!(CALL, 1);
    }

    #[test]
    fn a_copy_lands_behind_the_struct_and_advances_by_eight() {
        // SAFETY: a block of our own, and the sources are of the sizes asked for.
        unsafe {
            let mut buf = [0u8; 64];
            let mut cp = Copier { at: buf.as_mut_ptr() };
            let src = [1u32, 2, 3, 4];
            let p = cp.put(src.as_ptr(), size_of::<u32>() * 4);
            assert_eq!(p as *const u8, buf.as_ptr());
            assert_eq!(*p, 1);
            assert_eq!(cp.at, buf.as_mut_ptr().add(16));
            // Nothing to copy still hands back the place, and still takes its room.
            let q = cp.put(ptr::null(), 0);
            assert_eq!(q as *const u8, buf.as_mut_ptr().add(16));
            assert_eq!(cp.at, buf.as_mut_ptr().add(16));
            let r = cp.put(src.as_ptr(), 5);
            assert_eq!(r as *const u8, buf.as_mut_ptr().add(16));
            assert_eq!(cp.at, buf.as_mut_ptr().add(24));
        }
    }

    #[test]
    fn a_write_array_is_the_one_its_type_reads() {
        let w = VkWriteDescriptorSet { descriptorType: VK_DESCRIPTOR_TYPE_SAMPLER, ..Default::default() };
        assert!(info_of(&w).0.is_null());
        let mut w = VkWriteDescriptorSet {
            descriptorType: VK_DESCRIPTOR_TYPE_UNIFORM_TEXEL_BUFFER,
            descriptorCount: 3,
            ..Default::default()
        };
        assert_eq!(info_of(&w).1, 3 * size_of::<VkBufferView>());
        w.descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_TEXEL_BUFFER;
        assert_eq!(info_of(&w).1, 3 * size_of::<VkBufferView>());
        w.descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER;
        assert_eq!(info_of(&w).1, 3 * size_of::<VkDescriptorBufferInfo>());
        w.descriptorType = VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER;
        assert_eq!(info_of(&w).1, 3 * size_of::<VkDescriptorImageInfo>());
    }
}