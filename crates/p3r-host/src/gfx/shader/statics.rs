//! Host-visible memory for the process's life (`vka_shader.c`'s `vka_static`): the c1 bytes of a shader
//! and the support and zero buffers. Blocks are 4 MiB, or the size rounded up to 64 KiB when larger; an
//! old block stays forever, because the buffers of shaders still bound to it are.
//!
//! The offset arithmetic is [`Block`], pure and tested; the driver calls are thin.

#[cfg(any(test, target_os = "android"))]
use crate::gfx::vk::{VkBuffer, VkDeviceMemory};
#[cfg(all(target_os = "android", not(test)))]
use crate::gfx::vk::{VkBufferCreateInfo, VkMemoryAllocateInfo, VkMemoryRequirements, VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, VK_BUFFER_USAGE_TRANSFER_SRC_BIT, VK_BUFFER_USAGE_TRANSFER_DST_BIT, VK_BUFFER_USAGE_UNIFORM_BUFFER_BIT, VK_BUFFER_USAGE_STORAGE_BUFFER_BIT, VK_BUFFER_USAGE_VERTEX_BUFFER_BIT, VK_BUFFER_USAGE_INDEX_BUFFER_BIT, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT, VK_MEMORY_PROPERTY_HOST_COHERENT_BIT, VK_WHOLE_SIZE};
#[cfg(all(target_os = "android", not(test)))]
use crate::gfx::vka::*;
#[cfg(all(target_os = "android", not(test)))]
use crate::vred;
#[cfg(all(target_os = "android", not(test)))]
use std::ffi::c_void;
#[cfg(all(target_os = "android", not(test)))]
use std::sync::Mutex;

/// A block's size when a request fits in it.
#[cfg(any(test, target_os = "android"))]
const BLOCK: u64 = 4 << 20;
/// The rounding of a larger request.
#[cfg(any(test, target_os = "android"))]
const ROUND: u64 = 0xffff;

/// The C's `stblk`: the block's buffer, its memory, the mapped pointer, its size and how much is used.
#[cfg(any(test, target_os = "android"))]
#[derive(Default, Clone, Copy)]
struct Block {
    buf: VkBuffer,
    mem: VkDeviceMemory,
    ptr: *mut u8,
    size: u64,
    used: u64,
}

#[cfg(any(test, target_os = "android"))]
impl Block {
    /// The block before any memory is made for it.
    const fn zero() -> Self {
        Self { buf: VkBuffer::NULL, mem: VkDeviceMemory::NULL, ptr: std::ptr::null_mut(), size: 0, used: 0 }
    }

    /// The offset `n` bytes go at, and whether a new block must be made for them.
    fn take(&self, n: u64, align: u64) -> (u64, bool) {
        let o = (self.used + align - 1) / align * align;
        (o, self.buf.is_null() || o + n > self.size)
    }

    /// The size a block of a request of `n` bytes is. The C's `n + 0xFFFF` wraps.
    fn size_for(n: u64) -> u64 {
        if n > BLOCK {
            n.wrapping_add(ROUND) & !ROUND
        } else {
            BLOCK
        }
    }
}

/// The block, under its own lock. The mapped pointer is a raw one, so the mutex is made `Sync` by hand:
/// nothing else touches the block while the lock is held.
#[cfg(all(target_os = "android", not(test)))]
struct Blocks(Mutex<Block>);
// SAFETY: the lock is held over every read and write of the block.
#[cfg(all(target_os = "android", not(test)))]
unsafe impl Sync for Blocks {}

#[cfg(all(target_os = "android", not(test)))]
static LOCK: Blocks = Blocks(Mutex::new(Block::zero()));

#[cfg(all(target_os = "android", not(test)))]
fn lock() -> std::sync::MutexGuard<'static, Block> {
    LOCK.0.lock().unwrap_or_else(|e| e.into_inner())
}

/// Host-visible memory for `n` bytes at `align` (0: 16), into `out`.
#[cfg(all(target_os = "android", not(test)))]
pub fn give(n: u64, align: u64, out: *mut Span) -> bool {
    let align = if align == 0 { 16 } else { align };
    let mut g = lock();
    let (o, fresh) = g.take(n, align);
    // The old block stays: the buffers of shaders still bound to it are.
    let mut b = if fresh {
        match make(Block::size_for(n)) {
            Some(b) => b,
            None => {
                vred!("static block of {} bytes not allocated", Block::size_for(n));
                return false;
            }
        }
    } else {
        *g
    };
    let o = if fresh { 0 } else { o };
    b.used = o + n;
    // SAFETY: the caller's Span.
    unsafe { *out = Span { buf: b.buf, ptr: b.ptr.add(o as usize), off: o } };
    *g = b;
    true
}

/// A new block of `size` bytes, mapped; `None` when any step failed.
#[cfg(all(target_os = "android", not(test)))]
fn make(size: u64) -> Option<Block> {
    // SAFETY: the device is up.
    let v = unsafe { crate::gfx::vka::v() };
    let bi = VkBufferCreateInfo {
        sType: VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
        size,
        usage: VK_BUFFER_USAGE_TRANSFER_SRC_BIT
            | VK_BUFFER_USAGE_TRANSFER_DST_BIT
            | VK_BUFFER_USAGE_UNIFORM_BUFFER_BIT
            | VK_BUFFER_USAGE_STORAGE_BUFFER_BIT
            | VK_BUFFER_USAGE_VERTEX_BUFFER_BIT
            | VK_BUFFER_USAGE_INDEX_BUFFER_BIT,
        ..Default::default()
    };
    let mut b = Block::zero();
    // SAFETY: the driver writes the buffer.
    if unsafe { vkCreateBuffer(v.dev, &bi, std::ptr::null(), &mut b.buf) } != 0 {
        return None;
    }
    let mut mr = VkMemoryRequirements::default();
    // SAFETY: the driver writes the requirements.
    unsafe { vkGetBufferMemoryRequirements(v.dev, b.buf, &mut mr) };
    let t = unsafe { crate::gfx::vka::vka_mem_type(mr.memoryTypeBits, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT, 0) };
    if t == u32::MAX {
        return None;
    }
    let ai = VkMemoryAllocateInfo { sType: VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, allocationSize: mr.size, memoryTypeIndex: t, ..Default::default() };
    // SAFETY: the driver writes the memory and the pointer.
    if unsafe { vkAllocateMemory(v.dev, &ai, std::ptr::null(), &mut b.mem) } != 0 || unsafe { vkBindBufferMemory(v.dev, b.buf, b.mem, 0) } != 0 {
        return None;
    }
    let mut p: *mut c_void = std::ptr::null_mut();
    // SAFETY: the driver writes the pointer.
    if unsafe { vkMapMemory(v.dev, b.mem, 0, VK_WHOLE_SIZE, 0, &mut p) } != 0 {
        return None;
    }
    b.ptr = p.cast();
    b.size = size;
    Some(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::shader::types::Span;
    use crate::gfx::vk::*;

    #[test]
    fn a_block_is_four_megabytes_or_the_request_rounded_up() {
        assert_eq!(Block::size_for(1), BLOCK);
        assert_eq!(Block::size_for(BLOCK), BLOCK);
        assert_eq!(Block::size_for(BLOCK + 1), BLOCK + ROUND + 1);
        assert_eq!(Block::size_for(u64::MAX), u64::MAX.wrapping_add(ROUND) & !ROUND);
    }

    #[test]
    fn the_offset_is_the_used_end_rounded_up_to_the_alignment() {
        // a block with memory in it: a null buffer is "no block yet"
        let b = Block { buf: VkBuffer(1), size: BLOCK, used: 100, ..Block::zero() };
        assert_eq!(b.take(10, 16), (112, false));
        assert_eq!(b.take(10, 1), (100, false));
        // no block yet, or the request does not fit: a new one
        assert_eq!(Block::zero().take(1, 16), (0, true));
        assert_eq!(b.take(BLOCK, 16), (112, true));
        assert_eq!(b.take(BLOCK - 112, 16), (112, false));
    }

    #[test]
    fn a_taken_range_never_overlaps_the_one_before() {
        let mut b = Block { buf: VkBuffer(1), size: BLOCK, ..Block::zero() };
        // each starts where the last ended, rounded up to 16
        for (n, o) in [(1u64, 0u64), (3, 16), (17, 32), (4096, 64)] {
            let (at, fresh) = b.take(n, 16);
            assert!(!fresh);
            assert_eq!(at, o);
            b.used = o + n;
        }
        // and the next one starts past all of them
        assert_eq!(b.take(1, 16).0, 64 + 4096);
    }

    #[test]
    fn the_span_is_the_layout_the_c_reads() {
        assert_eq!(std::mem::size_of::<Span>(), 24);
    }

    #[test]
    fn a_block_keeps_its_buffer_its_memory_and_its_mapped_pointer() {
        let b = Block { buf: VkBuffer(1), mem: VkDeviceMemory(2), ptr: std::ptr::null_mut(), size: BLOCK, used: 0 };
        assert_eq!(b.buf, VkBuffer(1));
        assert_eq!(b.mem, VkDeviceMemory(2));
        assert!(b.ptr.is_null());
        assert_eq!(b.size, BLOCK);
    }
}
