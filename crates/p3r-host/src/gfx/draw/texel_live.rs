//! The real calls of [`super::texel::Api`].

use super::texel::{Api, Limits, TexelFmt};
use crate::gfx::shader::types::Span;
use crate::gfx::tex::{capi, fmt, id, memo};
use crate::gfx::vk::*;
use crate::gfx::{tbuf, vka};
use std::ffi::{c_int, c_void};

/// The deferred destruction of a view.
unsafe extern "C" fn destroy_view(v: *mut c_void) {
    // SAFETY: the device is up, and the fence that used the view is done.
    unsafe { vka::vkDestroyBufferView(vka::v().dev, VkBufferView(v as u64), std::ptr::null()) };
}

impl Api for super::live::Live {
    fn tbuf_rec(&mut self, tid: i32, want: i32, storage: bool) -> Option<(u64, u64, VkFormat, u32)> {
        memo::tbuf_rec(tid, want, c_int::from(storage)).map(|(a, n, f, t)| (a as u64, n, f, t))
    }

    fn desc(&mut self, tid: i32) -> String {
        let mut s = id::desc(tid);
        let mut n = s.len().min(319);
        while !s.is_char_boundary(n) {
            n -= 1;
        }
        s.truncate(n);
        s
    }

    fn buffer(&mut self, tid: i32) -> Option<(u64, u32, i32)> {
        id::buffer(tid).map(|(a, e, f)| (a as u64, e, f))
    }

    fn fmt(&mut self, nvn_format: i32) -> Option<TexelFmt> {
        fmt::of(nvn_format).map(|f| TexelFmt { bw: f.bw, bh: f.bh, kind: f.kind, bpb: f.bpb })
    }

    fn limits(&mut self) -> Limits {
        // SAFETY: the device is up.
        let l = unsafe { &vka::v().props.limits };
        Limits { align: l.minTexelBufferOffsetAlignment, max_elems: l.maxTexelBufferElements, max_2d: l.maxImageDimension2D }
    }

    fn addr_run(&mut self, addr: u64, n: u64) -> (u64, VkBuffer, VkDeviceSize) {
        let (mut b, mut o) = (VkBuffer::NULL, 0);
        // SAFETY: both out parameters are locals.
        let k = unsafe { crate::gfx::mem::capi::vka_gpu_addr_run(addr, n, &mut b, &mut o) };
        (k, b, o)
    }

    fn tbuf_pending(&mut self, addr: u64, n: u64) -> bool {
        // SAFETY: no pointers.
        unsafe { capi::vka_tex_gw_tbuf_pending(addr, n) != 0 }
    }

    fn gw_seq(&mut self) -> u64 {
        // SAFETY: no pointers.
        unsafe { capi::vka_tex_gw_seq() }
    }

    fn gw_since(&mut self, addr: u64, n: u64, seq: u64) -> bool {
        // SAFETY: no pointers.
        unsafe { capi::vka_tex_gw_since(addr, n, seq) != 0 }
    }

    fn gw_read(&mut self, addr: u64, out: &mut [u8]) -> bool {
        // SAFETY: out holds its length.
        unsafe { capi::vka_tex_gw_read(addr, out.len() as u64, out.as_mut_ptr().cast()) != 0 }
    }

    fn gw_tbuf(&mut self, addr: u64, n: u64) {
        // SAFETY: no pointers.
        unsafe { capi::vka_tex_gw_tbuf(addr, n) };
        crate::gfx::tex::refresh::wrote(addr, n, true);
    }

    fn mem_gen(&mut self) -> u64 {
        crate::gfx::mem::capi::vka_mem_gen()
    }

    fn fence_last(&mut self) -> u64 {
        crate::gfx::fence::live::vka_fence_last()
    }

    fn frame(&mut self) -> u64 {
        // SAFETY: no arguments.
        unsafe { crate::gfx::replay::capi::vka_frame() }
    }

    fn scratch(&mut self, n: u64, align: u64) -> Option<Span> {
        crate::gfx::tex::sys::scratch(n, align)
    }

    fn create_view(&mut self, buf: VkBuffer, fmt: VkFormat, off: u64, range: u64) -> Option<VkBufferView> {
        let ci = VkBufferViewCreateInfo {
            sType: VK_STRUCTURE_TYPE_BUFFER_VIEW_CREATE_INFO,
            buffer: buf,
            format: fmt,
            offset: off,
            range,
            ..Default::default()
        };
        let mut v = VkBufferView::NULL;
        // SAFETY: the device is up; the struct outlives the call.
        let r = unsafe { vka::vkCreateBufferView(vka::v().dev, &ci, std::ptr::null(), &mut v) };
        (r == VK_SUCCESS).then_some(v)
    }

    fn destroy_view_after(&mut self, fence: u64, v: VkBufferView) {
        // SAFETY: the function takes the handle back from the pointer's value.
        unsafe { crate::gfx::fence::live::vka_after(fence, Some(destroy_view), v.0 as *mut c_void) };
    }

    fn barrier(&mut self, cb: VkCommandBuffer) {
        crate::gfx::tex::barrier::full(cb, crate::gfx::tex::barrier::Why::Texel);
    }

    fn copy(&mut self, cb: VkCommandBuffer, src: VkBuffer, dst: VkBuffer, region: VkBufferCopy) {
        // SAFETY: the command buffer is being recorded, outside a pass.
        unsafe { vka::vkCmdCopyBuffer(cb, src, dst, 1, &region) };
    }

    fn disp_settle(&mut self, cb: VkCommandBuffer) {
        super::dispatch::live::settle_outside(cb);
    }

    fn dirty_now(&mut self) -> u64 {
        crate::gfx::dirty::nvn_dirty_now()
    }

    fn dirty_protect(&mut self, addr: u64, n: u64) {
        crate::gfx::dirty::nvn_dirty_protect(addr as *const c_void, n as usize);
    }

    fn dirty_since(&mut self, addr: u64, n: u64, stamp: u64) -> bool {
        crate::gfx::dirty::nvn_dirty_since(addr as *const c_void, n as usize, stamp) != 0
    }

    fn img_pending(&mut self, tid: i32, dim: u8) -> bool {
        // SAFETY: the replay thread.
        unsafe { tbuf::live::vka_tbuf_pending(tid, dim) != 0 }
    }

    fn img_refresh(&mut self, tid: i32, dim: u8, cb: VkCommandBuffer) {
        // SAFETY: cb is being recorded, outside a pass.
        unsafe { tbuf::live::vka_tbuf_refresh(tid, dim, cb) };
    }

    fn img_view(&mut self, tid: i32, dim: u8) -> bool {
        // SAFETY: the out parameter may be null.
        unsafe { !tbuf::live::vka_tbuf_image_view(tid, dim, std::ptr::null_mut()).is_null() }
    }

    fn id_view(&mut self, tid: i32, cb: VkCommandBuffer, dim: u8) {
        // SAFETY: the layout out parameter may be null.
        unsafe { capi::vka_tex_id_view(tid, cb, dim, 0, std::ptr::null_mut()) };
    }
}
