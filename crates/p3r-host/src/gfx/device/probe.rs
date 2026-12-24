//! The memory probes `init_once` runs when the device's own answers are not enough: whether the driver
//! makes a placed map at an address reserved for it even without advertising the extension, whether an
//! exported allocation can be aliased by a second mapping of its fd, and whether a guest pool's buffer
//! survives the map / placed remap / readback sequence it is used with.
//!
//! Each one ends in the cleanup that undoes what was made so far, in the C's order, from every early
//! exit; `phase` and `r` say where it stopped and are part of the text it leaves.

use std::ffi::{c_char, c_int, c_void};
use std::ptr::{addr_of, null, null_mut};

use super::auto;
use crate::gfx::vk::*;
use crate::gfx::vka::{fns::*, v, Fns};
use crate::vlog;

/// The size both probes map: a 64 KiB buffer, the size a guest pool's remap is tried at.
const N: usize = 65536;

/// Writes `s` into the caller's buffer, cut to `n - 1` bytes and ended, as snprintf does.
///
/// # Safety
/// `b` holds `n` bytes.
unsafe fn put(b: *mut c_char, n: usize, s: &str) {
    if n == 0 {
        return;
    }
    let bytes = s.as_bytes();
    let len = bytes.len().min(n - 1);
    // SAFETY: len + 1 <= n, and b has n bytes.
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), b.cast::<u8>(), len);
        *b.add(len) = 0;
    }
}

/// One placed map of a 64 KiB host-visible allocation at an address reserved for it: 1 when the driver
/// maps it exactly there and the memory reads back what was written through it. A driver that has the
/// placed map but does not advertise it (Qualcomm 512.863 on the Adreno 740) still works.
#[unsafe(no_mangle)]
pub extern "C" fn vka_placed_probe() -> c_int {
    // SAFETY: the device is being made; pd and dev are set, memp is filled.
    let v = unsafe { v() };
    let mut mp = VkPhysicalDeviceMemoryProperties::default();
    // SAFETY: mp outlives the call.
    unsafe { vkGetPhysicalDeviceMemoryProperties(v.pd, &mut mp) };
    let hv = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
    let mut ty = u32::MAX;
    for i in 0..mp.memoryTypeCount.min(32) {
        if mp.memoryTypes[i as usize].propertyFlags & hv == hv {
            ty = i;
            break;
        }
    }
    if ty == u32::MAX {
        return 0;
    }
    let n = (64 << 10) as u64;
    let mai = VkMemoryAllocateInfo { allocationSize: n, memoryTypeIndex: ty, ..Default::default() };
    let mut mem = VkDeviceMemory::default();
    // SAFETY: the structs outlive the calls that read them, and mem is this call's own.
    if unsafe { vkAllocateMemory(v.dev, &mai, null(), &mut mem) } != 0 {
        return 0;
    }
    // SAFETY: an anonymous reservation of n bytes, never touched before the map.
    let at = unsafe { libc::mmap(null_mut(), n as usize, libc::PROT_NONE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE, -1, 0) };
    let mut ok = 0;
    let mut q: *mut c_void = null_mut();
    let mut r = VK_ERROR_UNKNOWN;
    if at != libc::MAP_FAILED {
        let pi = VkMemoryMapPlacedInfoEXT { pPlacedAddress: at, ..Default::default() };
        let mi = VkMemoryMapInfo { pNext: addr_of!(pi).cast::<c_void>(), flags: VK_MEMORY_MAP_PLACED_BIT_EXT, memory: mem, offset: 0, size: VK_WHOLE_SIZE, ..Default::default() };
        // SAFETY: pi and mi outlive the call, and q is this call's own.
        r = unsafe { vkMapMemory2KHR(v.dev, &mi, &mut q) };
        if r == 0 && q == at {
            // SAFETY: the map is n bytes at q, and n is a multiple of 4.
            unsafe {
                let w = q.cast::<u32>();
                w.write_volatile(0x5eed1234);
                w.add((n / 4 - 1) as usize).write_volatile(0xc0ffee00);
                ok = (w.read_volatile() == 0x5eed1234 && w.add((n / 4 - 1) as usize).read_volatile() == 0xc0ffee00) as c_int;
            }
        }
        if r == 0 {
            let ui = VkMemoryUnmapInfo { memory: mem, ..Default::default() };
            // SAFETY: ui outlives the call and mem is mapped.
            unsafe { vkUnmapMemory2KHR(v.dev, &ui) };
        }
        // SAFETY: at is a map of this call's own.
        unsafe { libc::munmap(at, n as usize) };
    }
    // SAFETY: mem is this call's own allocation.
    unsafe { vkFreeMemory(v.dev, mem, null()) };
    vlog!(
        "placed maps: not advertised by the driver; a placed map {} (vkMapMemory2 {}, asked {:p}, got {:p}){}",
        if ok != 0 { "works" } else { "does not work" },
        r,
        at,
        q,
        if ok != 0 { ": used without the extension" } else { "" }
    );
    ok
}

/// The exported allocation the alias probe maps twice (`vka_fd_memory`).
pub(crate) struct FdMem {
    pub(crate) buf: VkBuffer,
    pub(crate) mem: VkDeviceMemory,
    pub(crate) mapped: *mut c_void,
    pub(crate) fd: c_int,
}

impl FdMem {
    pub(crate) const fn new() -> FdMem {
        FdMem { buf: VkBuffer::NULL, mem: VkDeviceMemory::NULL, mapped: null_mut(), fd: -1 }
    }
}

/// Undoes what [`fd_create`] made, in the order the C destroys them, and leaves `m` empty.
pub(crate) fn fd_destroy(t: &Fns, dev: VkDevice, m: &mut FdMem) {
    if m.fd >= 0 {
        // SAFETY: an fd this struct owns.
        unsafe { libc::close(m.fd) };
    }
    // SAFETY: each is what fd_create made on this device, and none is used again.
    unsafe {
        if !m.mapped.is_null() {
            t.vkUnmapMemory.unwrap()(dev, m.mem);
        }
        if !m.buf.is_null() {
            t.vkDestroyBuffer.unwrap()(dev, m.buf, null());
        }
        if !m.mem.is_null() {
            t.vkFreeMemory.unwrap()(dev, m.mem, null());
        }
    }
    *m = FdMem::new();
}

/// An exported, dedicated, host-visible buffer of `n` bytes, mapped and its fd taken. OPAQUE_FD does not
/// promise mmap support, so nothing uses the alias until [`fd_probe`] has proved it.
pub(crate) fn fd_create(t: &Fns, pd: VkPhysicalDevice, dev: VkDevice, mp: &VkPhysicalDeviceMemoryProperties, n: u64, bda: c_int, out: &mut FdMem) -> VkResult {
    *out = FdMem::new();
    let Some(get_fd) = t.vkGetMemoryFdKHR else { return VK_ERROR_EXTENSION_NOT_PRESENT };
    let Some(external) = t.vkGetPhysicalDeviceExternalBufferProperties else { return VK_ERROR_EXTENSION_NOT_PRESENT };
    let usage = auto::guest_usage(bda != 0);
    let qi = VkPhysicalDeviceExternalBufferInfo { usage, handleType: VK_EXTERNAL_MEMORY_HANDLE_TYPE_OPAQUE_FD_BIT, ..Default::default() };
    let mut ep = VkExternalBufferProperties::default();
    // SAFETY: qi and ep outlive the call.
    unsafe { external(pd, &qi, &mut ep) };
    if ep.externalMemoryProperties.externalMemoryFeatures & VK_EXTERNAL_MEMORY_FEATURE_EXPORTABLE_BIT == 0 {
        return VK_ERROR_FEATURE_NOT_PRESENT;
    }
    let ei = VkExternalMemoryBufferCreateInfo { handleTypes: qi.handleType, ..Default::default() };
    let bi = VkBufferCreateInfo { pNext: addr_of!(ei).cast::<c_void>(), size: n, usage, sharingMode: VK_SHARING_MODE_EXCLUSIVE, ..Default::default() };
    let mut buf = VkBuffer::default();
    // SAFETY: bi and ei outlive the call, and buf is this call's own.
    let Some(create) = t.vkCreateBuffer else { return VK_ERROR_EXTENSION_NOT_PRESENT };
    let r = unsafe { create(dev, &bi, null(), &mut buf) };
    if r != 0 {
        return r;
    }
    out.buf = buf;
    let mut mr = VkMemoryRequirements::default();
    // SAFETY: mr outlives the call.
    unsafe { t.vkGetBufferMemoryRequirements.unwrap()(dev, buf, &mut mr) };
    let hv = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
    let ty = auto::mem_type_cached(mr.memoryTypeBits, &mp.memoryTypes[..mp.memoryTypeCount.min(32) as usize], hv);
    if ty == u32::MAX {
        return fd_fail(t, dev, out, VK_ERROR_FEATURE_NOT_PRESENT);
    }
    let af = VkMemoryAllocateFlagsInfo { flags: VK_MEMORY_ALLOCATE_DEVICE_ADDRESS_BIT, ..Default::default() };
    let ded = VkMemoryDedicatedAllocateInfo { pNext: if bda != 0 { addr_of!(af).cast::<c_void>() } else { null() }, buffer: buf, ..Default::default() };
    let ex = VkExportMemoryAllocateInfo { pNext: addr_of!(ded).cast::<c_void>(), handleTypes: qi.handleType, ..Default::default() };
    let ai = VkMemoryAllocateInfo { pNext: addr_of!(ex).cast::<c_void>(), allocationSize: mr.size, memoryTypeIndex: ty, ..Default::default() };
    let mut mem = VkDeviceMemory::default();
    // SAFETY: ai, ex, ded and af outlive the call, and mem is this call's own.
    let r = unsafe { t.vkAllocateMemory.unwrap()(dev, &ai, null(), &mut mem) };
    if r != 0 {
        out.mem = mem;
        return fd_fail(t, dev, out, r);
    }
    out.mem = mem;
    // SAFETY: buf and mem are this call's own.
    let r = unsafe { t.vkBindBufferMemory.unwrap()(dev, buf, mem, 0) };
    if r != 0 {
        return fd_fail(t, dev, out, r);
    }
    let mut mapped: *mut c_void = null_mut();
    // SAFETY: mem is this call's own, and mapped is this call's own.
    let r = unsafe { t.vkMapMemory.unwrap()(dev, mem, 0, VK_WHOLE_SIZE, 0, &mut mapped) };
    if r != 0 {
        return fd_fail(t, dev, out, r);
    }
    out.mapped = mapped;
    let gi = VkMemoryGetFdInfoKHR { memory: mem, handleType: VK_EXTERNAL_MEMORY_HANDLE_TYPE_OPAQUE_FD_BIT, ..Default::default() };
    let mut fd: c_int = -1;
    // SAFETY: gi outlives the call and fd is this call's own.
    let r = unsafe { get_fd(dev, &gi, &mut fd) };
    if r != 0 {
        return fd_fail(t, dev, out, r);
    }
    out.fd = fd;
    VK_SUCCESS
}

/// The C's `fail:`: destroy what was made and hand its result back.
fn fd_fail(t: &Fns, dev: VkDevice, m: &mut FdMem, r: VkResult) -> VkResult {
    fd_destroy(t, dev, m);
    r
}

/// The two mappings of one exported allocation must show each other's bytes, and a page made read-only
/// must not change them.
fn alias_check(original: *mut c_void, alias: *mut c_void, n: usize) -> c_int {
    let words = n / 4;
    // SAFETY: both are maps of the same n bytes, and the driver's mapping stays writable.
    unsafe {
        let o = original.cast::<u32>();
        let a = alias.cast::<u32>();
        for i in 0..words {
            o.add(i).write_volatile((i as u32) ^ 0x5eed1234);
        }
        for i in 0..words {
            if a.add(i).read_volatile() != (i as u32) ^ 0x5eed1234 {
                return 0;
            }
        }
        for i in 0..words {
            a.add(i).write_volatile((i as u32) ^ 0xc0ffee00);
        }
        // (the second 4 KiB: where the kernel's page is 16 KiB this fails, and so does the alias)
        let page = alias.byte_add(4096);
        if libc::mprotect(page, 4096, libc::PROT_READ) != 0 || libc::mprotect(page, 4096, libc::PROT_READ | libc::PROT_WRITE) != 0 {
            return 0;
        }
        for i in 0..words {
            if o.add(i).read_volatile() != (i as u32) ^ 0xc0ffee00 || a.add(i).read_volatile() != o.add(i).read_volatile() {
                return 0;
            }
        }
    }
    1
}

/// Whether an exported allocation of the device can be aliased by a second mapping of its fd. The
/// driver's own map stays alive; replacing the guest alias never moves it.
fn fd_probe(t: &Fns, pd: VkPhysicalDevice, dev: VkDevice, mp: &VkPhysicalDeviceMemoryProperties, bda: c_int, why: *mut c_char, whyn: usize) -> c_int {
    let mut m = FdMem::new();
    let r = fd_create(t, pd, dev, mp, N as u64, bda, &mut m);
    if r != 0 {
        // SAFETY: the caller's buffer of whyn bytes.
        unsafe { put(why, whyn, &format!("export allocation failed ({r})")) };
        return 0;
    }
    // SAFETY: an anonymous reservation of N bytes.
    let at = unsafe { libc::mmap(null_mut(), N, libc::PROT_NONE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0) };
    let mut ok = 0;
    if at != libc::MAP_FAILED {
        // SAFETY: the fd is the exported allocation's, and at is this call's own reservation.
        let a = unsafe { libc::mmap(at, N, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED | libc::MAP_FIXED, m.fd, 0) };
        if a != libc::MAP_FAILED {
            ok = alias_check(m.mapped, a, N);
            // SAFETY: the caller's buffer of whyn bytes.
            unsafe { put(why, whyn, &format!("{} bidirectional fixed alias and mprotect", if ok != 0 { "passed" } else { "failed" })) };
        } else {
            // SAFETY: errno is this thread's, read before anything else runs.
            let e = unsafe { *libc::__errno() };
            // SAFETY: the caller's buffer of whyn bytes.
            unsafe { put(why, whyn, &format!("exported fd mmap failed (errno {e})")) };
        }
        // SAFETY: at is a map of this call's own.
        unsafe { libc::munmap(at, N) };
    } else {
        // SAFETY: errno is this thread's, read before anything else runs.
        let e = unsafe { *libc::__errno() };
        // SAFETY: the caller's buffer of whyn bytes.
        unsafe { put(why, whyn, &format!("alias reservation failed (errno {e})")) };
    }
    fd_destroy(t, dev, &mut m);
    ok
}

/// The device's own exported-alias probe (`vka_fd_probe` of vka_fd_alias.h), on a table of its own.
///
/// # Safety
/// `t` is the table of entry points to call, `dev` a device made from it, and `why` holds `whyn` bytes.
pub(crate) unsafe fn fd_probe_dev(t: &Fns, pd: VkPhysicalDevice, dev: VkDevice, mp: &VkPhysicalDeviceMemoryProperties, bda: c_int, why: *mut c_char, whyn: usize) -> c_int {
    fd_probe(t, pd, dev, mp, bda, why, whyn)
}

/// The device's own exported-alias probe.
#[unsafe(no_mangle)]
pub extern "C" fn vka_fd_probe_dev(why: *mut c_char, n: usize) -> c_int {
    // SAFETY: the device is being made; pd, dev, memp and bda are set.
    let v = unsafe { v() };
    // SAFETY: the table is filled before the device is made and nothing writes it after.
    let t = unsafe { &*addr_of!(crate::gfx::vka::vk) };
    fd_probe(t, v.pd, v.dev, &v.memp, v.bda, why, n)
}

/// What the guest placed probe has made so far.
struct GuestProbe {
    buf: VkBuffer,
    mem: VkDeviceMemory,
    mapped: *mut c_void,
    /// The map now live is a placed one, so it ends with vkUnmapMemory2KHR.
    placed: bool,
    reservation: *mut c_void,
    reserved: usize,
}

impl GuestProbe {
    const fn new() -> GuestProbe {
        GuestProbe { buf: VkBuffer::NULL, mem: VkDeviceMemory::NULL, mapped: null_mut(), placed: false, reservation: libc::MAP_FAILED, reserved: 0 }
    }
}

/// The sequence a guest pool's buffer goes through, stopping at the first step that fails. Returns
/// whether it passed, the phase it stopped in and the result the last call gave.
fn guest_steps(t: &Fns, dev: VkDevice, ty: u32, bda: c_int, align: usize, p: &mut GuestProbe) -> (c_int, &'static str, VkResult) {
    let (Some(map2), Some(unmap2)) = (t.vkMapMemory2KHR, t.vkUnmapMemory2KHR) else {
        return (0, "entry points", VK_ERROR_FEATURE_NOT_PRESENT);
    };
    if ty == u32::MAX {
        return (0, "entry points", VK_ERROR_FEATURE_NOT_PRESENT);
    }
    let bi = VkBufferCreateInfo { size: N as u64, usage: auto::guest_usage(bda != 0), sharingMode: VK_SHARING_MODE_EXCLUSIVE, ..Default::default() };
    // SAFETY: bi outlives the call and p.buf is this probe's own.
    let r = unsafe { t.vkCreateBuffer.unwrap()(dev, &bi, null(), &mut p.buf) };
    if r != 0 {
        return (0, "create buffer", r);
    }
    let mut mr = VkMemoryRequirements::default();
    // SAFETY: mr outlives the call.
    unsafe { t.vkGetBufferMemoryRequirements.unwrap()(dev, p.buf, &mut mr) };
    if mr.memoryTypeBits & (1u32.checked_shl(ty).unwrap_or(0)) == 0 {
        return (0, "memory type", VK_ERROR_FEATURE_NOT_PRESENT);
    }
    let af = VkMemoryAllocateFlagsInfo { flags: VK_MEMORY_ALLOCATE_DEVICE_ADDRESS_BIT, ..Default::default() };
    let ai = VkMemoryAllocateInfo { pNext: if bda != 0 { addr_of!(af).cast::<c_void>() } else { null() }, allocationSize: mr.size, memoryTypeIndex: ty, ..Default::default() };
    // SAFETY: ai and af outlive the call and p.mem is this probe's own.
    let r = unsafe { t.vkAllocateMemory.unwrap()(dev, &ai, null(), &mut p.mem) };
    if r != 0 {
        return (0, "allocate", r);
    }
    // SAFETY: p.buf and p.mem are this probe's own.
    let r = unsafe { t.vkBindBufferMemory.unwrap()(dev, p.buf, p.mem, 0) };
    if r != 0 {
        return (0, "bind buffer", r);
    }
    // SAFETY: p.mem is bound and not mapped, and p.mapped is this probe's own.
    let r = unsafe { t.vkMapMemory.unwrap()(dev, p.mem, 0, VK_WHOLE_SIZE, 0, &mut p.mapped) };
    if r != 0 || p.mapped.is_null() {
        return (0, "initial map", r);
    }
    let last = (mr.size / 4 - 1) as usize;
    // SAFETY: the map is mr.size bytes at p.mapped.
    unsafe {
        let w = p.mapped.cast::<u32>();
        w.write_volatile(0x5eed1234);
        w.add(last).write_volatile(0xc0ffee00);
        t.vkUnmapMemory.unwrap()(dev, p.mem);
    }
    p.mapped = null_mut();
    p.reserved = mr.size as usize + align.max(auto::PLACED_ALIGN_MIN);
    // SAFETY: a reservation of p.reserved bytes.
    p.reservation = unsafe { libc::mmap(null_mut(), p.reserved, libc::PROT_NONE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0) };
    if p.reservation == libc::MAP_FAILED {
        return (0, "reserve address", VK_ERROR_MEMORY_MAP_FAILED);
    }
    let at = auto::place_at(p.reservation as usize, align) as *mut c_void;
    let pi = VkMemoryMapPlacedInfoEXT { pPlacedAddress: at, ..Default::default() };
    let mi = VkMemoryMapInfo { pNext: addr_of!(pi).cast::<c_void>(), flags: VK_MEMORY_MAP_PLACED_BIT_EXT, memory: p.mem, size: VK_WHOLE_SIZE, ..Default::default() };
    // SAFETY: pi and mi outlive the call and p.mapped is this probe's own.
    let r = unsafe { map2(dev, &mi, &mut p.mapped) };
    if r != 0 {
        return (0, "placed remap", r);
    }
    p.placed = true;
    if p.mapped != at {
        return (0, "exact address", 0);
    }
    // SAFETY: the map is mr.size bytes at p.mapped, the same bytes the first map wrote.
    unsafe {
        let w = p.mapped.cast::<u32>();
        if w.read_volatile() != 0x5eed1234 || w.add(last).read_volatile() != 0xc0ffee00 {
            return (0, "preserved bytes", 0);
        }
        w.write_volatile(0xc0ffee00);
        w.add(last).write_volatile(0x5eed1234);
    }
    let ui = VkMemoryUnmapInfo { memory: p.mem, ..Default::default() };
    // SAFETY: ui outlives the call and p.mem is mapped placed.
    let r = unsafe { unmap2(dev, &ui) };
    if r != 0 {
        return (0, "placed unmap", r);
    }
    p.mapped = null_mut();
    p.placed = false;
    // SAFETY: p.mem is bound and not mapped, and p.mapped is this probe's own.
    let r = unsafe { t.vkMapMemory.unwrap()(dev, p.mem, 0, VK_WHOLE_SIZE, 0, &mut p.mapped) };
    if r != 0 || p.mapped.is_null() {
        return (0, "readback map", r);
    }
    // SAFETY: the map is mr.size bytes at p.mapped.
    let ok = unsafe {
        let w = p.mapped.cast::<u32>();
        (w.read_volatile() == 0xc0ffee00 && w.add(last).read_volatile() == 0x5eed1234) as c_int
    };
    (ok, "readback bytes", 0)
}

/// Whether a guest pool's buffer survives the map / placed remap / readback sequence it is used with
/// (`peanuts_placed_probe`): an advertised placed-map feature can still reject the remap.
///
/// # Safety
/// `t` is the table of entry points to call, `dev` a device made from it, and `why` holds `n` bytes.
pub(crate) unsafe fn guest_placed_probe(t: &Fns, dev: VkDevice, ty: u32, bda: c_int, align: usize, why: *mut c_char, n: usize) -> c_int {
    let mut p = GuestProbe::new();
    let (ok, phase, r) = guest_steps(t, dev, ty, bda, align, &mut p);
    // SAFETY: each is what guest_steps made on this device, and none is used again.
    unsafe {
        if !p.mapped.is_null() {
            if p.placed {
                let ui = VkMemoryUnmapInfo { memory: p.mem, ..Default::default() };
                t.vkUnmapMemory2KHR.unwrap()(dev, &ui);
            } else {
                t.vkUnmapMemory.unwrap()(dev, p.mem);
            }
        }
        if !p.buf.is_null() {
            t.vkDestroyBuffer.unwrap()(dev, p.buf, null());
        }
        if !p.mem.is_null() {
            t.vkFreeMemory.unwrap()(dev, p.mem, null());
        }
    }
    if p.reservation != libc::MAP_FAILED {
        // SAFETY: a reservation of this probe's own.
        unsafe { libc::munmap(p.reservation, p.reserved) };
    }
    // SAFETY: the caller's buffer of n bytes.
    unsafe { put(why, n, &format!("{} guest-buffer map/remap ({phase}, {r})", if ok != 0 { "passed" } else { "failed" })) };
    ok
}

/// The device's own guest placed probe.
#[unsafe(no_mangle)]
pub extern "C" fn vka_guest_placed_probe(why: *mut c_char, n: usize) -> c_int {
    // SAFETY: the device is being made; dev, guest_type, bda and placed_align are set.
    let v = unsafe { v() };
    // SAFETY: the table is filled before the device is made and nothing writes it after.
    let t = unsafe { &*addr_of!(crate::gfx::vka::vk) };
    // SAFETY: the caller's buffer.
    unsafe { guest_placed_probe(t, v.dev, v.guest_type, v.bda, v.placed_align as usize, why, n) }
}