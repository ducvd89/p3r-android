//! The texture cache's door to the rest of the host: deferred destruction, the frame and fence
//! counters, the driver's destroy calls, the image memory and the sparse residency's, the dirty
//! tracker's page size and unprotect, and the guest's memory.
//!
//! On Android each is a thin call into the module that owns it. Elsewhere each pushes what it was
//! called with into a thread-local log and [`after`] keeps the callbacks, so a test can run them up to
//! a fence and read the order they went in.

pub use crate::gfx::shader::types::Span;
use crate::gfx::tex_layout::TexDesc;
use crate::gfx::vka::Imem;
use crate::gfx::vk::*;
use std::cell::{Cell, RefCell};
use std::ffi::{c_char, c_int, c_void};
use std::sync::Mutex;

/// What a stand-in was called with, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event {
    pub what: &'static str,
    pub a: u64,
    pub b: u64,
}

// The frame being recorded, the last fence, the zero-shared bytes and the dirty block size: what the
// stand-ins answer, and what a test sets.
thread_local! {
    static FRAME: Cell<u64> = const { Cell::new(0) };
    static FENCE: Cell<u64> = const { Cell::new(0) };
    static ZBYTES: Cell<u64> = const { Cell::new(0) };
    static BLOCK: Cell<usize> = const { Cell::new(4096) };
    /// The last fence whose CPU-side effects ran.
    static DONE: Cell<u64> = const { Cell::new(0) };
    static EVENTS: RefCell<Vec<Event>> = const { RefCell::new(Vec::new()) };
    static AFTER: RefCell<Vec<(u64, Option<unsafe extern "C" fn(*mut c_void)>, *mut c_void)>> = const { RefCell::new(Vec::new()) };
    /// The guest's memory, by address: what [`guest_read_mapped`] reads.
    static GUEST: RefCell<Vec<(usize, Vec<u8>)>> = const { RefCell::new(Vec::new()) };
}

// The frame and fence counters, `vka_after` and the dirty tracker are public Rust already
// (`gfx::vka::dev`, `gfx::dirty`); only these are not: the frame counter has no Rust home yet, and the
// image memory's and the sparse residency's live modules are private and Android only.
#[cfg(all(target_os = "android", not(test)))]
unsafe extern "C" {
    fn vka_imem_zbytes() -> u64; // gfx/imgmem
    fn vka_imem_zbytes_nolock() -> u64;
    fn vka_imem_free(m: *mut Imem);
    fn vka_done() -> u64; // gfx/fence
    fn vka_up_point(cb: VkCommandBuffer) -> VkCommandBuffer; // vka_upload.c
    #[link_name = "vka_scratch"]
    fn vka_scratch_raw(n: u64, align: u64, out: *mut Span) -> c_int;
    fn vka_fp_host(who: *const c_char) -> u64; // gfx/device
    #[link_name = "vks_tile"]
    fn vks_tile_raw(s: *mut c_void, lv: u32, ly: u32, tx: u32, ty: u32, want: c_int) -> c_int;
    #[link_name = "vks_tile_bound"]
    fn vks_tile_bound_raw(s: *mut c_void, lv: u32, ly: u32, tx: u32, ty: u32) -> c_int;
    #[link_name = "vks_img_bytes"]
    fn vks_img_bytes_raw(s: *mut c_void) -> u64;
    #[link_name = "vks_free"]
    fn vks_free_raw(s: *mut c_void);
    #[link_name = "vks_va_give"]
    fn vks_va_give_raw(n: u64);
    #[link_name = "vks_va_free"]
    fn vks_va_free_raw() -> u64;
    fn vka_up_here() -> c_int; // gfx/upload
    fn vka_up_begin() -> VkCommandBuffer;
    fn vka_up_end();
    fn vka_rp_cb() -> VkCommandBuffer; // vka_exec.c
    fn vka_imem_zowned(); // gfx/imgmem
    fn vka_up_cur(cb: VkCommandBuffer) -> VkCommandBuffer; // vka_upload.c
    fn vka_imem_fam_use(m: *const Imem, zb: *mut VkBuffer, zn: *mut u64) -> c_int; // gfx/imgmem
    fn vka_shader_lib_differs() -> u32;
    fn vka_mem_chunks(lo: *mut u64, hi: *mut u64, bda: *mut u64, max: c_int) -> c_int;
    fn vka_hang_ns() -> u64;
}

/// The frame being recorded.
pub fn frame() -> u64 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        crate::gfx::replay::submission::shared().frame()
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    FRAME.with(|f| f.get())
}

/// The last fence reserved: its submission may still be recording.
pub fn fence_last() -> u64 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the host is up.
        unsafe { crate::gfx::vka::dev::vka_fence_last() }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    FENCE.with(|f| f.get())
}

/// `f(arg)` once `fence` is done.
pub fn after(fence: u64, f: Option<unsafe extern "C" fn(*mut c_void)>, arg: *mut c_void) {
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: vka_after takes the callback and its argument.
    unsafe {
        crate::gfx::vka::dev::vka_after(fence, f, arg)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    AFTER.with(|a| a.borrow_mut().push((fence, f, arg)));
}

/// The bytes of the zero-shared and family allocations, each counted once.
pub fn zbytes() -> u64 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the host is up.
        unsafe { vka_imem_zbytes() }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    ZBYTES.with(|z| z.get())
}

/// The same, read without the image memory's lock.
pub fn zbytes_nolock() -> u64 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the host is up.
        unsafe { vka_imem_zbytes_nolock() }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    ZBYTES.with(|z| z.get())
}

/// An image's memory back, after its VkImage is destroyed and the GPU is done with it.
pub fn imem_free(m: *mut Imem) {
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: the caller's m.
    unsafe {
        vka_imem_free(m)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        // SAFETY: the caller's m.
        let m = unsafe { &*m };
        push("mem", m.dm.0 as u64, m.size);
    }
}

/// A sparse residency image goes: its pending binds dropped, its slots given back.
pub fn vks_free(s: *mut c_void) {
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: the caller's s.
    unsafe {
        vks_free_raw(s)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    push("rs", s as u64, 0);
}

/// Sparse address space given back.
pub fn vks_va_give(n: u64) {
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: the host is up.
    unsafe {
        vks_va_give_raw(n)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    push("va", n, 0);
}

/// The dirty tracker's block size (0: the page size).
pub fn dirty_block_bytes() -> usize {
    #[cfg(all(target_os = "android", not(test)))]
    {
        crate::gfx::dirty::nvn_dirty_block_bytes()
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    BLOCK.with(|b| b.get())
}

/// The page size.
pub fn page_size() -> usize {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let p = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        if p > 0 {
            p as usize
        } else {
            4096
        }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    4096
}

/// Strictly block-aligned interior pages of a range go back to the system.
pub fn unprotect_unused(a: usize, n: usize) {
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: a and a + n are the storage's interior pages.
    crate::gfx::dirty::nvn_dirty_unprotect_unused(a as *const c_void, n);
    #[cfg(not(all(target_os = "android", not(test))))]
    push("unprotect", a as u64, n as u64);
}

/// Copies `[a, a + n)` of the guest's memory to `dst`, pages it has not mapped as zeros.
pub fn guest_read_mapped(dst: *mut c_void, a: usize, n: usize) {
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: the caller's buffer of n bytes.
    crate::kernel::dm_guest_read_mapped(dst, a, n);
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        // SAFETY: the caller's buffer of n bytes.
        let dst = unsafe { std::slice::from_raw_parts_mut(dst.cast::<u8>(), n) };
        GUEST.with(|g| {
            let g = g.borrow();
            for (base, bytes) in g.iter() {
                if *base <= a && a + n <= *base + bytes.len() {
                    let off = a - *base;
                    dst.copy_from_slice(&bytes[off..off + n]);
                    return;
                }
            }
            dst.fill(0);
        });
    }
}

/// `vkCreateImageView`. `ci` and the structure it chains to must live until it returns.
pub fn create_view(ci: &VkImageViewCreateInfo) -> (VkResult, VkImageView) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let mut v = VkImageView::NULL;
        // SAFETY: the device is up and ci outlives the call.
        let r = unsafe { crate::gfx::vka::vkCreateImageView(crate::gfx::vka::v().dev, ci, std::ptr::null(), &mut v) };
        (r, v)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = ci;
        let m = take_first(|mm| &mut mm.views);
        let (r, v) = m.unwrap_or((VK_SUCCESS, VkImageView(1)));
        push("view", v.0, r as u64);
        (r, v)
    }
}

/// `vka_up_throttle`: wait while more than DM_VK_UPLOAD_INFLIGHT_MB of batch staging is in flight. No
/// lock is held: it waits.
pub fn up_throttle() {
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: the host is up.
    unsafe {
        vka_up_throttle()
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    push("upthrottle", 0, 0);
}

/// Destroy a view.
pub fn destroy_view(v: usize) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        use crate::gfx::vk::*;
        // SAFETY: the device is up and v is a view of it.
        unsafe { crate::gfx::vka::vkDestroyImageView(crate::gfx::vka::v().dev, VkImageView(v as u64), std::ptr::null()) };
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    push("view", v as u64, 0);
}

/// Destroy an image.
pub fn destroy_image(i: usize) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        use crate::gfx::vk::*;
        // SAFETY: the device is up and i is an image of it.
        unsafe { crate::gfx::vka::vkDestroyImage(crate::gfx::vka::v().dev, VkImage(i as u64), std::ptr::null()) };
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    push("image", i as u64, 0);
}

#[cfg(not(all(target_os = "android", not(test))))]
fn push(what: &'static str, a: u64, b: u64) {
    EVENTS.with(|e| e.borrow_mut().push(Event { what, a, b }));
}

/// Everything the stand-ins were called with, in order.
pub fn events() -> Vec<Event> {
    EVENTS.with(|e| e.borrow().clone())
}

/// The lock the texture cache's unit tests take one at a time: the cache, the stand-ins and the log are
/// process-wide, and a test that resets the live list would take another's images with it.
pub fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    static M: std::sync::Mutex<()> = std::sync::Mutex::new(());
    M.lock().unwrap_or_else(|e| e.into_inner())
}

/// The events so far, and the callbacks [`after`] was given.
pub fn take() -> (Vec<Event>, Vec<(u64, Option<unsafe extern "C" fn(*mut c_void)>, *mut c_void)>) {
    (
        EVENTS.with(|e| std::mem::take(&mut *e.borrow_mut())),
        AFTER.with(|a| std::mem::take(&mut *a.borrow_mut())),
    )
}

/// The callbacks [`after`] was given, without taking them.
pub fn pending_after() -> Vec<(u64, Option<unsafe extern "C" fn(*mut c_void)>, *mut c_void)> {
    AFTER.with(|a| a.borrow().clone())
}

/// Runs the callbacks [`after`] was given whose fence is at or under `up_to`, in the order they were
/// given. The rest stay for a later call.
pub fn run_after(up_to: u64) {
    let all = AFTER.with(|a| std::mem::take(&mut *a.borrow_mut()));
    let mut rest = Vec::new();
    for (f, cb, arg) in all {
        if f <= up_to {
            if let Some(cb) = cb {
                // SAFETY: the callback takes the argument it was given.
                unsafe { cb(arg) };
            }
        } else {
            rest.push((f, cb, arg));
        }
    }
    AFTER.with(|a| *a.borrow_mut() = rest);
}

/// The frame [`frame`] answers.
pub fn set_frame(f: u64) {
    FRAME.with(|x| x.set(f));
}

/// The fence [`fence_last`] answers.
pub fn set_fence(f: u64) {
    FENCE.with(|x| x.set(f));
}

/// The bytes [`zbytes`] answers.
pub fn set_zbytes(n: u64) {
    ZBYTES.with(|x| x.set(n));
}

/// The block size [`dirty_block_bytes`] answers.
pub fn set_block(n: usize) {
    BLOCK.with(|x| x.set(n));
}

/// Guest memory at `a`, what [`guest_read_mapped`] reads from it.
pub fn guest_write(a: usize, bytes: &[u8]) {
    GUEST.with(|g| g.borrow_mut().push((a, bytes.to_vec())));
}

// ---------- making an image ----------

/// What the stand-ins of [`img_create`](super::make::img_create) answer, and what a test sets.
#[derive(Clone)]
pub struct Make {
    /// `feats` of a format, then the default for one not listed.
    pub feats: Vec<(VkFormat, u32)>,
    pub feat_default: u32,
    /// `dm_codec_is_video_mem`, and the stride it writes.
    pub video: bool,
    pub vstride: u32,
    /// `nvn_pool_live`: its generation, flags and whether the pool is sparse.
    pub pool: u64,
    pub pool_flags: u32,
    pub pool_sparse: bool,
    /// `nvn_pool_fin`.
    pub pool_fin: u64,
    /// `vka_mem_type`, popped in order; u32::MAX when the list runs out.
    pub mem_types: Vec<u32>,
    /// `vka_mem_grew`, in order.
    pub grew: Vec<u64>,
    /// `vka_addr`: whether the storage lies in a buffer, and the buffer and offset it found.
    pub addr_ok: bool,
    pub addr_buf: usize,
    pub addr_off: u64,
    /// `vka_imem_allocations`.
    pub imem_allocations: u64,
    /// `vka_imem_bind`.
    pub bind: VkResult,
    /// `vka_imem_bind_zero`: the result, whether the memory is zero-shared, and whether it was made.
    pub bind_zero: (VkResult, bool, bool),
    /// `vka_imem_bind_fam`: the result, whether the memory is a family's, whether it was made, and the
    /// bytes it allocated.
    pub bind_fam: (VkResult, bool, bool, u64),
    /// `vks_on`, `vks_va_take` (popped in order, 1 when the list runs out), `vks_new` and `vks_tiled`.
    pub vks_on: c_int,
    pub vks_take: Vec<c_int>,
    pub vks_new: usize,
    pub vks_tiled: u32,
    /// `vkGetPhysicalDeviceImageFormatProperties`, popped in order.
    pub fmt_props: Vec<(VkResult, VkImageFormatProperties)>,
    /// `vkGetPhysicalDeviceSparseImageFormatProperties`: the property count it writes.
    pub sparse_props: u32,
    /// `vkCreateImage`, popped in order.
    pub created: Vec<(VkResult, VkImage)>,
    /// `vkGetImageMemoryRequirements`.
    pub reqs: VkMemoryRequirements,
    /// The device is up, and its descriptor and sampler answers.
    pub dev: bool,
    /// `V.uab`: update-after-bind descriptor indexing.
    pub uab: bool,
    /// `V.fstores` / `V.vstores`.
    pub fstores: bool,
    pub vstores: bool,
    /// `V.sb_align`.
    pub sb_align: u64,
    /// The two update-after-bind storage-buffer limits, a stage and a layout.
    pub uab_sb: (u32, u32),
    /// `V.props.limits.maxBoundDescriptorSets`.
    pub max_sets: u32,
    /// `vka_static` succeeds.
    pub static_ok: bool,
    /// `vkCreateSampler`, popped in order.
    pub samplers: Vec<(VkResult, VkSampler)>,
    /// `vka_done`.
    pub done: u64,
    /// The descriptor set layout, pool and set the three create calls make.
    pub desc_layout: VkDescriptorSetLayout,
    pub desc_pool: VkDescriptorPool,
    pub desc_set: VkDescriptorSet,
    /// The result each of the three descriptor calls gives, in order.
    pub desc_r: Vec<VkResult>,
    /// The block-linear pipeline's layout, shader module and pipeline the three create calls make.
    pub pipe_layout: VkPipelineLayout,
    pub shader_mod: VkShaderModule,
    pub pipe: VkPipeline,
    /// The result each of the pipeline layout, shader module and compute pipeline creates gives, in order.
    pub create_r: Vec<VkResult>,
    /// `V.props.limits.minStorageBufferOffsetAlignment`, read raw (not [`Make::sb_align`]).
    pub sb_lim: u64,
    /// `V.props.limits.maxStorageBufferRange`.
    pub sb_range_lim: u32,
    /// `V.props.limits.maxComputeWorkGroupCount[0]`.
    pub wg_x: u32,
    /// `V.push_desc`.
    pub push_desc: bool,
    /// `vka_up_here`, the replay's command buffer and whether a pass is open in it.
    pub up_here: bool,
    /// `DM_VK_BAR_SCOPE=0`.
    pub bar_full: bool,
    pub rp_cb: usize,
    pub rp_open: bool,
    /// `vka_up_begin` answers null: no batch can be begun.
    pub up_begin_null: bool,
    /// `vks_va_free`: the sparse address space free now.
    pub va_free: u64,
    /// `vka_imem_fam_use`: the family's answer, the buffer to zero through and the bytes to zero.
    pub fam_use: (i32, VkBuffer, u64),
    /// `nvn_flushed`.
    pub flushed: bool,
    /// `vka_up_cur` answers null: no batch could be begun after a GPU hang.
    pub up_cur_null: bool,
    /// `nvn_dirty_span` finds a tracked range.
    pub span: bool,
    /// /proc/meminfo and /proc/pressure/memory as text.
    pub meminfo: String,
    pub psi: String,
    /// The image heap's size, budget and usage, and whether VK_EXT_memory_budget is there.
    pub heap: (u64, u64, u64),
    pub budget: bool,
    /// `dm_movie_playing`.
    pub movie: bool,
    /// `dm_codec_video_epoch`.
    pub vepoch: u64,
    /// `vkCreateImageView`, popped in order.
    pub views: Vec<(VkResult, VkImageView)>,
    /// `dm_codec_video_gen` of a storage, `dm_codec_video_writes` and `vka_shader_lib_differs`.
    pub vgen_mem: u64,
    pub vwrites: u64,
    pub differs: u32,
    /// `vka_mem_chunks`, popped in order: one segment each.
    pub chunks: Vec<(u64, u64, u64)>,
    /// `vka_hang_ns`.
    pub hang_ns: u64,
}

impl Default for Make {
    fn default() -> Make {
        Make {
            feats: Vec::new(),
            feat_default: 0,
            video: false,
            vstride: 0,
            pool: 0,
            pool_flags: 0,
            pool_sparse: false,
            pool_fin: 0,
            mem_types: Vec::new(),
            grew: Vec::new(),
            addr_ok: false,
            addr_buf: 0,
            addr_off: 0,
            imem_allocations: 0,
            bind: VK_SUCCESS,
            bind_zero: (VK_SUCCESS, true, false),
            bind_fam: (VK_SUCCESS, true, false, 0),
            vks_on: 1,
            vks_take: Vec::new(),
            vks_new: 0,
            vks_tiled: 0,
            fmt_props: Vec::new(),
            sparse_props: 0,
            created: Vec::new(),
            reqs: VkMemoryRequirements::default(),
            dev: false,
            uab: false,
            fstores: false,
            vstores: false,
            sb_align: 256,
            uab_sb: (0, 0),
            max_sets: 0,
            static_ok: true,
            samplers: Vec::new(),
            done: 0,
            desc_layout: VkDescriptorSetLayout(1),
            desc_pool: VkDescriptorPool(1),
            desc_set: VkDescriptorSet(1),
            desc_r: Vec::new(),
            pipe_layout: VkPipelineLayout(2),
            shader_mod: VkShaderModule(3),
            pipe: VkPipeline(4),
            create_r: Vec::new(),
            sb_lim: 256,
            sb_range_lim: u32::MAX,
            wg_x: 1 << 16,
            push_desc: true,
            up_here: false,
            bar_full: false,
            rp_cb: 0,
            rp_open: false,
            up_begin_null: false,
            va_free: 0,
            fam_use: (0, VkBuffer::NULL, 0),
            flushed: false,
            up_cur_null: false,
            span: false,
            meminfo: String::new(),
            psi: String::new(),
            heap: (0, 0, 0),
            budget: false,
            movie: false,
            vepoch: 0,
            views: Vec::new(),
            vgen_mem: 0,
            vwrites: 0,
            differs: 0,
            chunks: Vec::new(),
            hang_ns: 2_000_000_000,
        }
    }
}

thread_local! {
    static MAKE: std::cell::RefCell<Make> = std::cell::RefCell::new(Make::default());
    /// Whether [`pool_use`] is on.
    static POOLUSE: Cell<bool> = const { Cell::new(false) };
}

/// What the stand-ins answer now.
pub fn make() -> Make {
    MAKE.with(|m| m.borrow().clone())
}


/// Take the first of a queue of what the stand-ins answer, in call order. Off the device only, where the
/// C's vka_* answers come from here.
#[cfg(not(all(target_os = "android", not(test))))]
fn take_first<T>(f: impl FnOnce(&mut Make) -> &mut Vec<T>) -> Option<T> {
    MAKE.with(|m| {
        let mut m = m.borrow_mut();
        let q = f(&mut m);
        if q.is_empty() {
            None
        } else {
            Some(q.remove(0))
        }
    })
}

/// Set what the stand-ins answer.
pub fn set_make(f: impl FnOnce(&mut Make)) {
    MAKE.with(|m| f(&mut m.borrow_mut()));
}

// The render scale has no Rust home yet. The sparse residency's and the image memory's live modules are
// private, so theirs are declared here under a `_raw` name.
#[cfg(all(target_os = "android", not(test)))]
unsafe extern "C" {
    fn vka_up_throttle();
    fn vka_mem_grew(bytes: u64);
    #[link_name = "vks_on"]
    fn vks_on_raw() -> c_int;
    #[link_name = "vks_va_take"]
    fn vks_va_take_raw(n: u64) -> c_int;
    #[link_name = "vks_new"]
    fn vks_new_raw(img: VkImage, mtype: u32, w: u32, h: u32, levels: u32, layers: u32, tw: u32, th: u32, tiled: u32) -> *mut c_void;
    #[link_name = "vks_tiled"]
    fn vks_tiled_raw(s: *const c_void) -> u32;
    #[link_name = "vks_stats"]
    fn vks_stats_raw(o: *mut c_char, n: usize);
    #[link_name = "vka_imem_bind"]
    fn vka_imem_bind_raw(img: VkImage, mtype: u32, mr: *const VkMemoryRequirements, m: *mut Imem) -> VkResult;
    #[link_name = "vka_imem_bind_zero"]
    fn vka_imem_bind_zero_raw(img: VkImage, mtype: u32, mr: *const VkMemoryRequirements, key: *const c_void, klen: u32, m: *mut Imem, fresh: *mut c_int) -> VkResult;
    #[link_name = "vka_imem_bind_fam"]
    fn vka_imem_bind_fam_raw(img: VkImage, mtype: u32, mr: *const VkMemoryRequirements, cap: u64, key: *const c_void, klen: u32, m: *mut Imem, fresh: *mut c_int, grew: *mut u64) -> VkResult;
    #[link_name = "vka_imem_allocations"]
    fn vka_imem_allocations_raw() -> u64;
}

/// `feats`: the device's optimal-tiling features of a Vulkan format.
pub fn feats(f: VkFormat) -> u32 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        crate::gfx::tex::fmt::feats(f)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let m = make();
        m.feats.iter().find(|&&(cf, _)| cf == f).map_or(m.feat_default, |&(_, ff)| ff)
    }
}

/// `dm_codec_is_video_mem`: the storage holds a video frame, and its stride. The video codec is not in
/// this host, so no storage ever is, as the C's weak answer said.
pub fn video(mem: *const u8, size: u64, stride: *mut u32) -> bool {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let _ = (mem, size, stride);
        false
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (mem, size);
        let m = make();
        if !stride.is_null() {
            // SAFETY: the caller's stride.
            unsafe { *stride = m.vstride };
        }
        m.video
    }
}

/// `vkGetPhysicalDeviceFormatProperties`'s `bufferFeatures`: the texel buffer use of a format.
pub fn format_buffer_features(f: VkFormat) -> VkFormatFeatureFlags {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let mut p = VkFormatProperties::default();
        // SAFETY: p is a valid out parameter; v() is the started device.
        unsafe { crate::gfx::vka::vkGetPhysicalDeviceFormatProperties(crate::gfx::vka::v().pd, f, &mut p) };
        p.bufferFeatures
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = f;
        VK_FORMAT_FEATURE_UNIFORM_TEXEL_BUFFER_BIT | VK_FORMAT_FEATURE_STORAGE_TEXEL_BUFFER_BIT
    }
}

/// `nvn_pool_live` of a pool: its generation, and its flags and whether it is sparse. 0: not live.
pub fn pool_live(pool: *const c_void, flags: *mut u32, sparse: *mut c_int) -> u64 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the caller's flags and sparse.
        unsafe { crate::gfx::nvn::pools::nvn_pool_live(pool, flags, sparse) }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = pool;
        let m = make();
        if !flags.is_null() {
            // SAFETY: the caller's flags.
            unsafe { *flags = m.pool_flags };
        }
        if !sparse.is_null() {
            // SAFETY: the caller's sparse.
            unsafe { *sparse = c_int::from(m.pool_sparse) };
        }
        m.pool
    }
}

/// `dm_codec_video_epoch`: the video pool registrations so far. An image is asked again about its storage
/// only after this changes.
pub fn video_epoch() -> u64 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        1 // the codec makes no video pool, so none ever came or went
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    make().vepoch
}

/// `nvn_pool_fin`: the pools finalized so far.
pub fn pool_fin() -> u64 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the host is up.
        unsafe { crate::gfx::nvn::pools::nvn_pool_fin() }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    make().pool_fin
}

/// `vka_mem_type`: a memory type of `bits` with `want` and without `avoid`; u32::MAX for none.
pub fn mem_type(bits: u32, want: VkMemoryPropertyFlags, avoid: VkMemoryPropertyFlags) -> u32 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the device is up.
        unsafe { crate::gfx::vka::vka_mem_type(bits, want, avoid) }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (bits, want, avoid);
        // the queues are taken in call order
        take_first(|m| &mut m.mem_types).unwrap_or(u32::MAX)
    }
}

/// `vka_mem_grew`: the memory line, once DM_VK_MEMLOG MiB was taken more.
pub fn mem_grew(bytes: u64) {
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: the host is up.
    unsafe {
        vka_mem_grew(bytes)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    MAKE.with(|m| m.borrow_mut().grew.push(bytes));
}

/// `vka_addr`: the buffer and offset the storage lies in, 0 when it does not.
pub fn addr(a: usize, len: u64, buf: *mut VkBuffer, off: *mut VkDeviceSize, bda: *mut VkDeviceAddress) -> c_int {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the caller's out parameters.
        unsafe { crate::gfx::mem::capi::vka_addr(a as u64, len, buf, off, bda) }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (a, len, bda);
        let m = make();
        if !buf.is_null() {
            // SAFETY: the caller's buf.
            unsafe { *buf = VkBuffer(m.addr_buf as u64) };
        }
        if !off.is_null() {
            // SAFETY: the caller's off.
            unsafe { *off = m.addr_off };
        }
        c_int::from(m.addr_ok)
    }
}

/// `vka_imem_allocations`.
pub fn imem_allocations() -> u64 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the host is up.
        unsafe { vka_imem_allocations_raw() }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    make().imem_allocations
}

/// `vka_imem_bind`: the image's memory, a run of a shared block or a dedicated allocation.
pub fn imem_bind(img: VkImage, mtype: u32, mr: &VkMemoryRequirements, m: *mut Imem) -> VkResult {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the caller's m and mr.
        unsafe { vka_imem_bind_raw(img, mtype, mr, m) }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = mtype;
        push("bind", img.0, make().bind as u64);
        let r = make().bind;
        if r == VK_SUCCESS {
            // SAFETY: the caller's m.
            unsafe {
                (*m).dm = VkDeviceMemory(1);
                (*m).size = mr.size;
            }
        }
        r
    }
}

/// `vka_imem_bind_zero`: the image bound at offset 0 of the allocation its key names.
pub fn imem_bind_zero(img: VkImage, mtype: u32, mr: &VkMemoryRequirements, key: *const c_void, klen: u32, m: *mut Imem, fresh: *mut c_int) -> VkResult {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the caller's m, mr, key and fresh.
        unsafe { vka_imem_bind_zero_raw(img, mtype, mr, key, klen, m, fresh) }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (mtype, mr, key, klen);
        let (r, z, made) = make().bind_zero;
        // SAFETY: the caller's fresh.
        unsafe { *fresh = c_int::from(made) };
        if z {
            // SAFETY: the caller's m.
            unsafe { (*m).mark_z() };
        }
        push("bind0", img.0, r as u64);
        r
    }
}

/// `vka_imem_bind_fam`: the image bound at offset 0 of its family's allocation.
pub fn imem_bind_fam(img: VkImage, mtype: u32, mr: &VkMemoryRequirements, cap: u64, key: *const c_void, klen: u32, m: *mut Imem, fresh: *mut c_int, grew: *mut u64) -> VkResult {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the caller's m, mr, key, fresh and grew.
        unsafe { vka_imem_bind_fam_raw(img, mtype, mr, cap, key, klen, m, fresh, grew) }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (mtype, mr, cap, key, klen);
        let (r, fam, made, g) = make().bind_fam;
        // SAFETY: the caller's fresh and grew.
        unsafe {
            *fresh = c_int::from(made);
            *grew = g;
        }
        if fam {
            // SAFETY: the caller's m.
            unsafe { (*m).mark_fam() };
        }
        push("bindf", img.0, r as u64);
        r
    }
}

/// `vks_on`: the device can, and the switch is not off.
pub fn vks_on() -> c_int {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the device is up.
        unsafe { vks_on_raw() }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    make().vks_on
}

/// `vks_va_take`: 1 = the address space was taken.
pub fn vks_va_take(n: u64) -> c_int {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the device is up.
        unsafe { vks_va_take_raw(n) }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        push("va_take", n, 0);
        take_first(|m| &mut m.vks_take).unwrap_or(1)
    }
}

/// `vks_new`: the residency of a new sparse image, or null.
pub fn vks_new(img: VkImage, mtype: u32, w: u32, h: u32, levels: u32, layers: u32, tw: u32, th: u32, tiled: u32) -> *mut c_void {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the device is up and img is its image.
        unsafe { vks_new_raw(img, mtype, w, h, levels, layers, tw, th, tiled) }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (mtype, w, h, levels, layers, tw, th, tiled);
        let s = make().vks_new;
        push("vks_new", img.0, s as u64);
        s as *mut c_void
    }
}

/// `vks_tiled`: the image's levels bound tile by tile.
pub fn vks_tiled(s: *const c_void) -> u32 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the caller's image.
        unsafe { vks_tiled_raw(s) }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = s;
        make().vks_tiled
    }
}

/// `vks_stats`: the sparse line, into the caller's buffer.
pub fn vks_stats(o: *mut c_char, n: usize) {
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: the caller's buffer of n bytes.
    unsafe {
        vks_stats_raw(o, n)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        // SAFETY: the caller's buffer of n bytes.
        let out = unsafe { std::slice::from_raw_parts_mut(o.cast::<u8>(), n) };
        out.fill(0);
    }
}

/// `vkGetPhysicalDeviceImageFormatProperties`.
pub fn image_format_props(fmt: VkFormat, ty: VkImageType, usage: VkImageUsageFlags, flags: VkImageCreateFlags, out: &mut VkImageFormatProperties) -> VkResult {
    #[cfg(all(target_os = "android", not(test)))]
    {
        use crate::gfx::vk::*;
        // SAFETY: the device is up and out is this call's own.
        unsafe {
            crate::gfx::vka::vkGetPhysicalDeviceImageFormatProperties(
                crate::gfx::vka::v().pd,
                fmt,
                ty,
                VK_IMAGE_TILING_OPTIMAL,
                usage,
                flags,
                out,
            )
        }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (fmt, ty, usage, flags);
        let m = take_first(|mm| &mut mm.fmt_props);
        match m {
            Some((r, p)) => {
                *out = p;
                r
            }
            None => {
                *out = VkImageFormatProperties::default();
                VK_SUCCESS
            }
        }
    }
}

/// `vkGetPhysicalDeviceSparseImageFormatProperties`: the property count it writes.
pub fn sparse_format_props(fmt: VkFormat, ty: VkImageType, usage: VkImageUsageFlags) -> u32 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        use crate::gfx::vk::*;
        let mut n = 0u32;
        // SAFETY: the device is up and the count is this call's own, the array null as the C passes.
        unsafe {
            crate::gfx::vka::vkGetPhysicalDeviceSparseImageFormatProperties(
                crate::gfx::vka::v().pd,
                fmt,
                ty,
                VK_SAMPLE_COUNT_1_BIT,
                usage,
                VK_IMAGE_TILING_OPTIMAL,
                &mut n,
                std::ptr::null_mut(),
            )
        };
        n
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (ty, usage);
        let n = make().sparse_props;
        push("sparse_props", fmt as u64, n as u64);
        n
    }
}

/// `vkCreateImage`.
pub fn create_image(ci: &VkImageCreateInfo) -> (VkResult, VkImage) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let mut img = VkImage::NULL;
        // SAFETY: the device is up and ci outlives the call.
        let r = unsafe { crate::gfx::vka::vkCreateImage(crate::gfx::vka::v().dev, ci, std::ptr::null(), &mut img) };
        (r, img)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = ci;
        let m = take_first(|mm| &mut mm.created);
        let (r, img) = m.unwrap_or((VK_SUCCESS, VkImage(1)));
        push("create", img.0, r as u64);
        (r, img)
    }
}

/// `vkGetImageMemoryRequirements`.
pub fn image_memory_requirements(img: VkImage) -> VkMemoryRequirements {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let mut mr = VkMemoryRequirements::default();
        // SAFETY: the device is up and mr is this call's own.
        unsafe { crate::gfx::vka::vkGetImageMemoryRequirements(crate::gfx::vka::v().dev, img, &mut mr) };
        mr
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let mr = make().reqs;
        push("reqs", img.0, mr.size);
        mr
    }
}

// ---------- the device's answers and the log ----------

#[cfg(all(target_os = "android", not(test)))]
fn dev<T>(f: impl FnOnce(&crate::gfx::vka::Dev) -> T) -> T {
    // SAFETY: the device is up.
    f(unsafe { crate::gfx::vka::v() })
}

/// `V.props.limits.maxImageDimension2D`.
pub fn max_image_dimension2d() -> u32 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        dev(|d| d.props.limits.maxImageDimension2D)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        8192
    }
}

/// `V.props.limits`: what `sampler_of` clamps its bias and anisotropy to.
pub fn limits() -> VkPhysicalDeviceLimits {
    #[cfg(all(target_os = "android", not(test)))]
    {
        dev(|d| d.props.limits)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        VkPhysicalDeviceLimits { maxSamplerAllocationCount: 4000, maxSamplerLodBias: 2.0, maxSamplerAnisotropy: 16.0, ..Default::default() }
    }
}

/// `V.minmax`: VK_EXT_sampler_filter_minmax, which decides whether a reduction mode is chained.
pub fn minmax() -> bool {
    #[cfg(all(target_os = "android", not(test)))]
    {
        dev(|d| d.minmax != 0)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        false
    }
}

/// `V.props.limits.maxMemoryAllocationCount`.
pub fn max_memory_allocation_count() -> u32 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        dev(|d| d.props.limits.maxMemoryAllocationCount)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        4096
    }
}

/// `V.driver_id`.
pub fn driver_id() -> i32 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        dev(|d| d.driver_id)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        0
    }
}

/// `V.comp_ctl`: VK_EXT_image_compression_control.
pub fn comp_ctl() -> i32 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        dev(|d| d.comp_ctl)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        1
    }
}

/// `V.guest_type`: the memory type the guest's storage lies in.
pub fn guest_type() -> u32 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        dev(|d| d.guest_type)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        0
    }
}

// The log's counters: VRED_ONCE is once per call site, the others are counted per call site too.
static LOGGED: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
static COUNTS: Mutex<Vec<(&'static str, u64)>> = Mutex::new(Vec::new());

thread_local! {
    static LOGS: RefCell<Vec<(&'static str, String)>> = const { RefCell::new(Vec::new()) };
}

/// `VLOG`: a line of the log.
pub fn log(s: &str) {
    #[cfg(all(target_os = "android", not(test)))]
    crate::log!("[vk] {}", s);
    #[cfg(not(all(target_os = "android", not(test))))]
    LOGS.with(|l| l.borrow_mut().push(("log", s.to_string())));
}

/// `VRED`: a fault the log digest looks for.
pub fn red(s: &str) {
    #[cfg(all(target_os = "android", not(test)))]
    crate::log!("[RED] vk: {}", s);
    #[cfg(not(all(target_os = "android", not(test))))]
    LOGS.with(|l| l.borrow_mut().push(("red", s.to_string())));
}

/// `VRED_ONCE`: once per call site, named by `key`.
pub fn red_once(key: &'static str, s: &str) {
    let mut g = LOGGED.lock().unwrap_or_else(|e| e.into_inner());
    if g.contains(&key) {
        return;
    }
    g.push(key);
    red(s);
}

/// `VLOG` of a line that is written once per call site, named by `key`.
pub fn log_once(key: &'static str, s: &str) {
    let mut g = LOGGED.lock().unwrap_or_else(|e| e.into_inner());
    if g.contains(&key) {
        return;
    }
    g.push(key);
    log(s);
}

/// A counter of a call site: true while its count is at or under `limit`.
pub fn counted(key: &'static str, limit: u64) -> bool {
    let mut g = COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    match g.iter_mut().find(|e| e.0 == key) {
        Some(e) => {
            e.1 += 1;
            e.1 <= limit
        }
        None => {
            g.push((key, 1));
            true
        }
    }
}

/// The UBWC_RAWVIEW line's counter: Some(the count) at the first eight and then at each power of two.
pub fn counted_pow2(key: &'static str) -> Option<u64> {
    let mut g = COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let n;
    match g.iter_mut().find(|e| e.0 == key) {
        Some(e) => {
            e.1 += 1;
            n = e.1;
        }
        None => {
            g.push((key, 1));
            n = 1;
        }
    }
    if n <= 8 || n & (n - 1) == 0 {
        Some(n)
    } else {
        None
    }
}

/// The log so far, and empty.
pub fn take_logs() -> Vec<(&'static str, String)> {
    LOGS.with(|l| std::mem::take(&mut *l.borrow_mut()))
}

/// Everything the log was given, in order.
pub fn logs() -> Vec<(&'static str, String)> {
    LOGS.with(|l| l.borrow().clone())
}

// The Img boxes: the C's calloc of one and free of it.
thread_local! {
    static IMGS: Cell<i64> = const { Cell::new(0) };
}

/// An `Img` was made (the C's `calloc`).
pub fn img_made() {
    IMGS.with(|x| x.set(x.get() + 1));
}

/// An `Img` was freed (the C's `free`).
pub fn img_freed() {
    IMGS.with(|x| x.set(x.get() - 1));
}

/// The `Img` boxes live now.
pub fn imgs_live() -> i64 {
    IMGS.with(|x| x.get())
}

// ---------- the descriptor tables, the samplers and the pool reads ----------

/// The device is up.
pub fn has_dev() -> bool {
    #[cfg(all(target_os = "android", not(test)))]
    {
        !dev(|d| d.dev).is_null()
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    make().dev
}

/// `V.uab`: update-after-bind descriptor indexing.
pub fn uab() -> bool {
    #[cfg(all(target_os = "android", not(test)))]
    {
        dev(|d| d.uab) != 0
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    make().uab
}

/// `V.fstores`.
pub fn fstores() -> bool {
    #[cfg(all(target_os = "android", not(test)))]
    {
        dev(|d| d.fstores) != 0
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    make().fstores
}

/// `V.vstores`.
pub fn vstores() -> bool {
    #[cfg(all(target_os = "android", not(test)))]
    {
        dev(|d| d.vstores) != 0
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    make().vstores
}

/// `V.sb_align`.
pub fn sb_align() -> u64 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        dev(|d| d.sb_align)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    make().sb_align
}

/// `V.props.limits.maxBoundDescriptorSets`.
pub fn max_bound_descriptor_sets() -> u32 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        dev(|d| d.props.limits.maxBoundDescriptorSets)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    make().max_sets
}

/// The two update-after-bind storage-buffer limits, a stage and a layout.
pub fn props12() -> VkPhysicalDeviceVulkan12Properties {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let mut p12 = VkPhysicalDeviceVulkan12Properties::default();
        let mut p2 = VkPhysicalDeviceProperties2 { pNext: std::ptr::from_mut(&mut p12).cast(), ..Default::default() };
        // SAFETY: the device is up and p2 outlives the call.
        unsafe { crate::gfx::vka::vkGetPhysicalDeviceProperties2(crate::gfx::vka::v().pd, &mut p2) };
        p12
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let m = make();
        VkPhysicalDeviceVulkan12Properties {
            maxPerStageDescriptorUpdateAfterBindStorageBuffers: m.uab_sb.0,
            maxDescriptorSetUpdateAfterBindStorageBuffers: m.uab_sb.1,
            ..Default::default()
        }
    }
}

/// `vka_static`: a host-visible block of `n` bytes, aligned to `align`.
pub fn vka_static(n: u64, align: u64) -> (VkResult, Span) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let mut s = Span { buf: VkBuffer::NULL, ptr: std::ptr::null_mut(), off: 0 };
        let r = unsafe { crate::gfx::shader::capi::vka_static(n, align, &mut s) };
        (if r != 0 { VK_SUCCESS } else { VK_ERROR_OUT_OF_HOST_MEMORY }, s)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = align;
        if !make().static_ok {
            return (VK_ERROR_OUT_OF_HOST_MEMORY, Span { buf: VkBuffer::NULL, ptr: std::ptr::null_mut(), off: 0 });
        }
        // SAFETY: the block is of n bytes and is never freed here.
        let ptr = unsafe { libc::calloc(n as usize, 1) } as *mut u8;
        if ptr.is_null() {
            return (VK_ERROR_OUT_OF_HOST_MEMORY, Span { buf: VkBuffer::NULL, ptr: std::ptr::null_mut(), off: 0 });
        }
        (VK_SUCCESS, Span { buf: VkBuffer(n), ptr, off: 0 })
    }
}

/// `vkCreateSampler`.
pub fn create_sampler(ci: &VkSamplerCreateInfo) -> VkSampler {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let mut s = VkSampler::NULL;
        // SAFETY: the device is up and ci outlives the call.
        let r = unsafe { crate::gfx::vka::vkCreateSampler(crate::gfx::vka::v().dev, ci, std::ptr::null(), &mut s) };
        if r == VK_SUCCESS { s } else { VkSampler::NULL }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = ci;
        take_first(|m| &mut m.samplers).map_or(VkSampler::NULL, |(_, s)| s)
    }
}

/// `vka_done`: the last fence's CPU-side effects ran.
pub fn done() -> u64 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the host is up.
        unsafe { vka_done() }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    DONE.with(|x| x.get())
}

/// The fence [`done`] answers.
pub fn set_done(d: u64) {
    DONE.with(|x| x.set(d));
}

/// `vkCreateDescriptorSetLayout`.
pub fn desc_layout(li: &VkDescriptorSetLayoutCreateInfo) -> (VkResult, VkDescriptorSetLayout) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let mut l = VkDescriptorSetLayout::NULL;
        let r = unsafe { crate::gfx::vka::vkCreateDescriptorSetLayout(crate::gfx::vka::v().dev, li, std::ptr::null(), &mut l) };
        (r, l)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = li;
        let r = take_first(|m| &mut m.desc_r).unwrap_or(VK_SUCCESS);
        let l = make().desc_layout;
        push("dsl", l.0, r as u64);
        (r, l)
    }
}

/// `vkCreateDescriptorPool`.
pub fn desc_pool(pi: &VkDescriptorPoolCreateInfo) -> (VkResult, VkDescriptorPool) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let mut p = VkDescriptorPool::NULL;
        let r = unsafe { crate::gfx::vka::vkCreateDescriptorPool(crate::gfx::vka::v().dev, pi, std::ptr::null(), &mut p) };
        (r, p)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = pi;
        let r = take_first(|m| &mut m.desc_r).unwrap_or(VK_SUCCESS);
        let p = make().desc_pool;
        push("dpool", p.0, r as u64);
        (r, p)
    }
}

/// `vkAllocateDescriptorSets`.
pub fn desc_alloc(ai: &VkDescriptorSetAllocateInfo) -> (VkResult, VkDescriptorSet) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let mut s = VkDescriptorSet::NULL;
        let r = unsafe { crate::gfx::vka::vkAllocateDescriptorSets(crate::gfx::vka::v().dev, ai, &mut s) };
        (r, s)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = ai;
        let r = take_first(|m| &mut m.desc_r).unwrap_or(VK_SUCCESS);
        let s = make().desc_set;
        push("dset", s.0, r as u64);
        (r, s)
    }
}

/// `vkUpdateDescriptorSets`.
pub fn desc_write(set: VkDescriptorSet, writes: &[VkWriteDescriptorSet]) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let _ = set;
        // SAFETY: the device is up and the array outlives the call.
        unsafe { crate::gfx::vka::vkUpdateDescriptorSets(crate::gfx::vka::v().dev, writes.len() as u32, writes.as_ptr(), 0, std::ptr::null()) };
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    push("dwrite", set.0, writes.len() as u64);
}

// ---------- the block-linear write-back pipeline ----------

/// `vkDestroyDescriptorSetLayout`.
pub fn destroy_set_layout(l: VkDescriptorSetLayout) {
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: the device is up and l is a layout of it.
    unsafe { crate::gfx::vka::vkDestroyDescriptorSetLayout(crate::gfx::vka::v().dev, l, std::ptr::null()) };
    #[cfg(not(all(target_os = "android", not(test))))]
    push("dslfree", l.0, 0);
}

/// `vkCreatePipelineLayout`.
pub fn pipe_layout(li: &VkPipelineLayoutCreateInfo) -> (VkResult, VkPipelineLayout) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let mut l = VkPipelineLayout::NULL;
        let r = unsafe { crate::gfx::vka::vkCreatePipelineLayout(crate::gfx::vka::v().dev, li, std::ptr::null(), &mut l) };
        (r, l)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = li;
        let r = take_first(|m| &mut m.create_r).unwrap_or(VK_SUCCESS);
        let l = make().pipe_layout;
        push("play", l.0, r as u64);
        (r, l)
    }
}

/// `vkDestroyPipelineLayout`.
pub fn destroy_pipe_layout(l: VkPipelineLayout) {
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: the device is up and l is a layout of it.
    unsafe { crate::gfx::vka::vkDestroyPipelineLayout(crate::gfx::vka::v().dev, l, std::ptr::null()) };
    #[cfg(not(all(target_os = "android", not(test))))]
    push("playfree", l.0, 0);
}

/// `vkCreateShaderModule`.
pub fn shader_module(si: &VkShaderModuleCreateInfo) -> (VkResult, VkShaderModule) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let mut m = VkShaderModule::NULL;
        let r = unsafe { crate::gfx::vka::vkCreateShaderModule(crate::gfx::vka::v().dev, si, std::ptr::null(), &mut m) };
        (r, m)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = si;
        let r = take_first(|m| &mut m.create_r).unwrap_or(VK_SUCCESS);
        let m = make().shader_mod;
        push("smod", m.0, r as u64);
        (r, m)
    }
}

/// `vkDestroyShaderModule`.
pub fn destroy_shader_module(m: VkShaderModule) {
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: the device is up and m is a module of it.
    unsafe { crate::gfx::vka::vkDestroyShaderModule(crate::gfx::vka::v().dev, m, std::ptr::null()) };
    #[cfg(not(all(target_os = "android", not(test))))]
    push("smodfree", m.0, 0);
}

/// `vkCreateComputePipelines` of one pipeline.
pub fn compute_pipelines(ci: &VkComputePipelineCreateInfo) -> (VkResult, VkPipeline) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let mut p = VkPipeline::NULL;
        let r = unsafe { crate::gfx::vka::vkCreateComputePipelines(crate::gfx::vka::v().dev, VkPipelineCache::NULL, 1, ci, std::ptr::null(), &mut p) };
        (r, p)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = ci;
        let r = take_first(|m| &mut m.create_r).unwrap_or(VK_SUCCESS);
        let p = make().pipe;
        push("cpipe", p.0, r as u64);
        (r, p)
    }
}

/// `vkCmdBindPipeline`.
pub fn bind_pipeline(cb: VkCommandBuffer, point: VkPipelineBindPoint, p: VkPipeline) {
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: the command buffer is being recorded.
    unsafe { crate::gfx::vka::vkCmdBindPipeline(cb, point, p) };
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (cb, point);
        push("bind", p.0, 0);
    }
}

/// `vkCmdPushDescriptorSetKHR`.
pub fn push_descriptor_set(cb: VkCommandBuffer, point: VkPipelineBindPoint, layout: VkPipelineLayout, set: u32, writes: &[VkWriteDescriptorSet]) {
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: the command buffer is being recorded and the array outlives the call.
    unsafe { crate::gfx::vka::vkCmdPushDescriptorSetKHR(cb, point, layout, set, writes.len() as u32, writes.as_ptr()) };
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (cb, point, set);
        push("pushdesc", layout.0, writes.len() as u64);
    }
}

/// `vkCmdPushConstants`.
pub fn push_constants(cb: VkCommandBuffer, layout: VkPipelineLayout, offset: u32, vals: &[u32]) {
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: the command buffer is being recorded and the array outlives the call.
    unsafe {
        crate::gfx::vka::vkCmdPushConstants(
            cb,
            layout,
            VK_SHADER_STAGE_COMPUTE_BIT,
            offset,
            (vals.len() * std::mem::size_of::<u32>()) as u32,
            vals.as_ptr().cast(),
        )
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (cb, vals);
        push("pushconst", layout.0, offset as u64);
    }
}

/// `vkCmdDispatch`.
pub fn dispatch(cb: VkCommandBuffer, x: u32, y: u32, z: u32) {
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: the command buffer is being recorded.
    unsafe { crate::gfx::vka::vkCmdDispatch(cb, x, y, z) };
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (cb, y, z);
        push("dispatch", x as u64, 0);
    }
}

/// `vkCmdCopyImageToBuffer`, the layout always GENERAL.
pub fn cmd_copy_to_buffer(cb: VkCommandBuffer, img: VkImage, buf: VkBuffer, regions: &[VkBufferImageCopy]) {
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: the command buffer is being recorded and the array outlives the call.
    unsafe { crate::gfx::vka::vkCmdCopyImageToBuffer(cb, img, VK_IMAGE_LAYOUT_GENERAL, buf, regions.len() as u32, regions.as_ptr()) };
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (cb, buf);
        for r in regions {
            push("copy2buf", img.0, r.bufferOffset);
        }
    }
}

/// `vka_dyn_invalidate`: the draws' dynamic state is set again in full at the next draw.
pub fn dyn_invalidate() {
    #[cfg(all(target_os = "android", not(test)))]
    crate::gfx::draw::invalidate();
    #[cfg(not(all(target_os = "android", not(test))))]
    push("dyninv", 0, 0);
}

/// `vka_tbuf_wrote`: GPU work that writes guest memory was recorded.
pub fn tbuf_wrote(addr: u64, n: u64) {
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: the host is up.
    unsafe { crate::gfx::tbuf::live::vka_tbuf_wrote(addr, n) };
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (addr, n);
    }
}

/// `nvn_ft_stats`: textures registered now, and flushes that marked one so far.
pub fn ft_stats() -> (u64, u64) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let mut r = 0;
        let mut m = 0;
        // SAFETY: the caller's out parameters.
        unsafe { crate::gfx::nvn::flush::nvn_ft_stats(&mut r, &mut m) };
        (r, m)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    (0, 0)
}

/// `V.props.limits.minStorageBufferOffsetAlignment`, read raw.
pub fn sb_offset_align() -> u64 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        dev(|d| d.props.limits.minStorageBufferOffsetAlignment)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    make().sb_lim
}

/// `V.props.limits.maxStorageBufferRange`.
pub fn sb_range() -> u32 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        dev(|d| d.props.limits.maxStorageBufferRange)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    make().sb_range_lim
}

/// `V.props.limits.maxComputeWorkGroupCount[0]`.
pub fn max_workgroups_x() -> u32 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        dev(|d| d.props.limits.maxComputeWorkGroupCount[0])
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    make().wg_x
}

/// `V.push_desc`: push descriptors are there.
pub fn push_desc() -> bool {
    #[cfg(all(target_os = "android", not(test)))]
    {
        dev(|d| d.push_desc) != 0
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    make().push_desc
}

/// `vkCmdPipelineBarrier` of one memory barrier.
pub fn cmd_barrier(cb: VkCommandBuffer, src: VkPipelineStageFlags, dst: VkPipelineStageFlags, b: &VkMemoryBarrier) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let _ = b;
        // SAFETY: the command buffer is being recorded and b outlives the call.
        unsafe { crate::gfx::vka::vkCmdPipelineBarrier(cb, src, dst, 0, 1, b, 0, std::ptr::null(), 0, std::ptr::null()) };
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = b;
        push("barrier", cb.0 as u64, src as u64 ^ dst as u64);
    }
}

/// `vkCmdCopyBuffer` of one region.
pub fn cmd_copy_buffer(cb: VkCommandBuffer, src: VkBuffer, dst: VkBuffer, r: &VkBufferCopy) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let _ = (src, dst);
        // SAFETY: the command buffer is being recorded and r outlives the call.
        unsafe { crate::gfx::vka::vkCmdCopyBuffer(cb, src, dst, 1, r) };
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (cb, src);
        push("copy", dst.0, r.size);
    }
}

/// `vkCmdFillBuffer`.
pub fn cmd_fill_buffer(cb: VkCommandBuffer, buf: VkBuffer, off: u64, size: u64, data: u32) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let _ = (off, data);
        // SAFETY: the command buffer is being recorded.
        unsafe { crate::gfx::vka::vkCmdFillBuffer(cb, buf, off, size, data) };
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (cb, off, data);
        push("fill", buf.0, size);
    }
}

// ---------- the uploads ----------

/// `vkCmdCopyBufferToImage`, the layout always GENERAL.
pub fn cmd_copy_to_image(cb: VkCommandBuffer, buf: VkBuffer, img: VkImage, regions: &[VkBufferImageCopy]) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the command buffer is being recorded and the array outlives the call.
        unsafe { crate::gfx::vka::vkCmdCopyBufferToImage(cb, buf, img, VK_IMAGE_LAYOUT_GENERAL, regions.len() as u32, regions.as_ptr()) };
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (cb, buf);
        for r in regions {
            push("copyimg", img.0, r.bufferOffset);
        }
    }
}

/// `vka_scratch`: a block of staging memory, or none.
pub fn scratch(n: u64, align: u64) -> Option<Span> {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let mut s = Span { buf: VkBuffer::NULL, ptr: std::ptr::null_mut(), off: 0 };
        // SAFETY: the caller's out parameter.
        if unsafe { vka_scratch_raw(n, align, &mut s) } != 0 { Some(s) } else { None }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = align;
        SCRATCH.with(|s| {
            let mut s = s.borrow_mut();
            s.calls += 1;
            if s.fail_at == Some(s.calls) {
                return None;
            }
            // SAFETY: the block is of n bytes and is never freed here.
            let ptr = unsafe { libc::calloc(n as usize, 1) } as *mut u8;
            if ptr.is_null() {
                return None;
            }
            Some(Span { buf: VkBuffer(s.next), ptr, off: 0 })
        })
    }
}

/// `vka_up_point`: the command buffer the next copy goes into, or null when the batch could not go.
pub fn up_point(cb: VkCommandBuffer) -> VkCommandBuffer {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the host is up.
        unsafe { vka_up_point(cb) }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    UPPOINT.with(|u| {
        let mut u = u.borrow_mut();
        u.calls += 1;
        if u.null_at == Some(u.calls) {
            VkCommandBuffer(0)
        } else {
            cb
        }
    })
}

/// `now_ns`.
pub fn now_ns() -> u64 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        crate::clock::now_ns()
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    NOW.with(|n| n.get())
}

/// The clock [`now_ns`] answers.
pub fn set_now(n: u64) {
    NOW.with(|x| x.set(n));
}

/// `nvn_dirty_now`.
pub fn dirty_now() -> u64 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        crate::gfx::dirty::nvn_dirty_now()
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    STAMP.with(|s| s.get())
}

/// The stamp [`dirty_now`] answers.
pub fn set_stamp(s: u64) {
    STAMP.with(|x| x.set(s));
}

/// `nvn_dirty_protect`.
pub fn dirty_protect(addr: *const c_void, len: usize) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        crate::gfx::dirty::nvn_dirty_protect(addr, len)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = len;
        push("protect", addr as u64, len as u64);
    }
}

/// `nvn_dirty_since_span`: the storage changed since `stamp`.
pub fn dirty_since_span(span: *const c_void, addr: *const c_void, len: usize, stamp: u64) -> bool {
    #[cfg(all(target_os = "android", not(test)))]
    {
        crate::gfx::dirty::nvn_dirty_since_span(span, addr, len, stamp) != 0
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (span, stamp, len);
        DIRTY.with(|d| d.borrow().contains(&(addr as usize)))
    }
}

/// `nvn_dirty_bounds_since`: the written part of `[addr, addr + len)`, or none.
pub fn dirty_bounds_since(span: *const c_void, addr: *const c_void, len: usize, stamp: u64) -> Option<(usize, usize)> {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let mut lo = 0usize;
        let mut hi = 0usize;
        // SAFETY: the host is up, addr is the storage's and lo and hi are this call's own.
        unsafe {
            if crate::gfx::dirty::nvn_dirty_bounds_since(span, addr, len, stamp, &mut lo, &mut hi) == 0 {
                return None;
            }
        }
        Some((lo, hi))
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (span, stamp, len);
        BOUNDS.with(|b| b.borrow().get(&(addr as usize)).copied())
    }
}

/// `nvn_sparse_gen`.
pub fn sparse_gen() -> u64 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the host is up.
        unsafe { crate::gfx::nvn::vpool::nvn_sparse_gen() }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    VGEN.with(|g| g.get())
}

/// The generation [`sparse_gen`] answers.
pub fn set_vgen(g: u64) {
    VGEN.with(|x| x.set(g));
}

/// `nvn_sparse_since`: a mapping or a write in `[a, a + n)` changed since `(gen, stamp)`.
pub fn sparse_since(pool: *const c_void, a: u64, n: u64, sgen: u64, stamp: u64) -> bool {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the host is up.
        unsafe { crate::gfx::nvn::vpool::nvn_sparse_since(pool, a, n, sgen, stamp) != 0 }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (pool, n, sgen, stamp);
        SPARSE.with(|s| s.borrow().contains(&a))
    }
}

/// `nvn_sparse_any`: some page of `[a, a + n)` has memory behind it.
pub fn sparse_any(pool: *const c_void, a: u64, n: u64) -> bool {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the host is up.
        unsafe { crate::gfx::nvn::vpool::nvn_sparse_any(pool, a, n) != 0 }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (pool, n, a);
        MAPPED.with(|s| s.borrow().contains(&a))
    }
}

/// `nvn_sparse_mapped`: every page of `[a, a + n)` has memory behind it.
pub fn sparse_mapped(pool: *const c_void, a: u64, n: u64) -> bool {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the host is up.
        unsafe { crate::gfx::nvn::vpool::nvn_sparse_mapped(pool, a, n) != 0 }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (pool, n, a);
        FULL.with(|s| s.borrow().contains(&a))
    }
}

/// `nvn_sparse_copy`: the storage gathered from the page table; the bytes it could not map are zeros.
pub fn sparse_copy(pool: *const c_void, dst: *mut c_void, a: u64, n: u64) -> u64 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the caller's dst of n bytes.
        unsafe { crate::gfx::nvn::vpool::nvn_sparse_copy(pool, dst, a, n) }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = pool;
        // SAFETY: the caller's dst of n bytes.
        let dst = unsafe { std::slice::from_raw_parts_mut(dst.cast::<u8>(), n as usize) };
        dst.fill(0);
        push("sparse_copy", a, n);
        n
    }
}

/// `nvn_sparse_protect`.
pub fn sparse_protect(pool: *const c_void, a: u64, n: u64) {
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: the host is up.
    unsafe {
        crate::gfx::nvn::vpool::nvn_sparse_protect(pool, a, n)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = pool;
        push("sparse_protect", a, n);
    }
}

/// `vks_tile`: bind or unbind a tile; 1 = bound now.
pub fn vks_tile(s: *mut c_void, lv: u32, ly: u32, tx: u32, ty: u32, want: bool) -> i32 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the caller's residency image.
        unsafe { vks_tile_raw(s.cast(), lv, ly, tx, ty, c_int::from(want)) }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (s, lv, ly, tx, ty);
        c_int::from(want)
    }
}

/// `vks_tile_bound`.
pub fn vks_tile_bound(s: *mut c_void, lv: u32, ly: u32, tx: u32, ty: u32) -> bool {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the caller's residency image.
        unsafe { vks_tile_bound_raw(s.cast(), lv, ly, tx, ty) != 0 }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (s, lv, ly, tx, ty);
        true
    }
}

/// `vks_img_bytes`.
pub fn vks_img_bytes(s: *mut c_void) -> u64 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the caller's residency image.
        unsafe { vks_img_bytes_raw(s.cast()) }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = s;
        0
    }
}

/// `nvn_deswizzle`: a level and layer into `dst`, one row of blocks each `pitch` bytes.
pub fn deswizzle(d: *const TexDesc, lv: u32, ly: u32, src: *const c_void, dst: *mut c_void, pitch: usize) -> bool {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the caller's buffers.
        unsafe { crate::gfx::deswizzle::nvn_deswizzle(d, lv, ly, src, dst, pitch) != 0 }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        // SAFETY: the caller's buffers hold the texture and the level; the source is only read.
        if unsafe { crate::gfx::deswizzle::nvn_deswizzle(d, lv, ly, src, dst, pitch) } == 0 {
            return false;
        }
        // A texture [`crate::gfx::deswizzle`] refuses: one row of the source's bytes, as it did before.
        // SAFETY: the caller's dst of pitch bytes.
        unsafe {
            std::ptr::copy_nonoverlapping(src.cast::<u8>(), dst.cast::<u8>(), pitch);
        }
        false
    }
}

/// `nvn_deswizzle_rows`: block rows `[y0, y1)` of every slice.
pub fn deswizzle_rows(d: *const TexDesc, lv: u32, ly: u32, src: *const c_void, dst: *mut c_void, pitch: usize, y0: u32, y1: u32) -> bool {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the caller's buffers.
        unsafe { crate::gfx::deswizzle::nvn_deswizzle_rows(d, lv, ly, src, dst, pitch, y0, y1) != 0 }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (d, lv, ly, src, y0, y1);
        // SAFETY: the caller's dst of pitch * (y1 - y0) bytes.
        unsafe {
            std::ptr::write_bytes(dst.cast::<u8>(), 0, pitch * (y1 - y0) as usize);
        }
        false
    }
}

/// `nvn_deswizzle_block_rows`: block rows of a level's slice, or -1.
pub fn deswizzle_block_rows(d: *const TexDesc, lv: u32) -> i32 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the caller's description.
        unsafe { crate::gfx::deswizzle::nvn_deswizzle_block_rows(d, lv) }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (d, lv);
        1
    }
}

/// `nvn_deswizzle_bands`: a level's bands, or none.
pub fn deswizzle_bands(d: *const TexDesc, lv: u32) -> Option<(u32, u64)> {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let mut rows = 0u32;
        let mut bytes = 0u64;
        // SAFETY: the caller's description and the two out parameters.
        unsafe {
            if crate::gfx::deswizzle::nvn_deswizzle_bands(d, lv, &mut rows, &mut bytes) != 0 {
                return None;
            }
        }
        Some((rows, bytes))
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (d, lv);
        None
    }
}

/// `dm_guest_unmapped`: the bytes of `[a, a + n)` the guest has not mapped.
pub fn guest_unmapped(a: usize, n: usize) -> u64 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        crate::kernel::dm_guest_unmapped(a, n)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (a, n);
        0
    }
}

/// `vka_fp_host`: the host's floating-point environment, for a helper thread.
pub fn fp_host() {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the host is up and the name outlives the call.
        unsafe { vka_fp_host(c"vk-upload".as_ptr()) };
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {}
}

/// `vkCreateBuffer`.
pub fn create_buffer(size: u64, usage: VkBufferUsageFlags) -> (VkResult, VkBuffer) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let ci = VkBufferCreateInfo { size, usage, ..Default::default() };
        let mut b = VkBuffer::NULL;
        // SAFETY: the device is up and ci outlives the call.
        let r = unsafe { crate::gfx::vka::vkCreateBuffer(crate::gfx::vka::v().dev, &ci, std::ptr::null(), &mut b) };
        (r, b)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = usage;
        let b = VkBuffer(size);
        push("createbuf", b.0, size);
        (VK_SUCCESS, b)
    }
}

/// `vkGetBufferMemoryRequirements`.
pub fn buffer_memory_requirements(b: VkBuffer) -> VkMemoryRequirements {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let mut mr = VkMemoryRequirements::default();
        // SAFETY: the device is up and mr is this call's own.
        unsafe { crate::gfx::vka::vkGetBufferMemoryRequirements(crate::gfx::vka::v().dev, b, &mut mr) };
        mr
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        VkMemoryRequirements { size: b.0, alignment: 1, memoryTypeBits: !0 }
    }
}

/// `vkAllocateMemory`.
pub fn allocate_memory(size: u64, ty: u32) -> (VkResult, VkDeviceMemory) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let ai = VkMemoryAllocateInfo { allocationSize: size, memoryTypeIndex: ty, ..Default::default() };
        let mut m = VkDeviceMemory::NULL;
        // SAFETY: the device is up and ai outlives the call.
        let r = unsafe { crate::gfx::vka::vkAllocateMemory(crate::gfx::vka::v().dev, &ai, std::ptr::null(), &mut m) };
        (r, m)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = ty;
        let m = VkDeviceMemory(size);
        push("allocmem", m.0, size);
        (VK_SUCCESS, m)
    }
}

/// `vkBindBufferMemory`.
pub fn bind_buffer_memory(b: VkBuffer, m: VkDeviceMemory, off: u64) -> VkResult {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the device is up.
        unsafe { crate::gfx::vka::vkBindBufferMemory(crate::gfx::vka::v().dev, b, m, off) }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (b, off);
        push("bindbuf", m.0, 0);
        VK_SUCCESS
    }
}

/// `vkMapMemory` of the whole memory.
pub fn map_memory(m: VkDeviceMemory) -> (VkResult, *mut c_void) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let mut p: *mut c_void = std::ptr::null_mut();
        // SAFETY: the device is up and p is this call's own.
        let r = unsafe { crate::gfx::vka::vkMapMemory(crate::gfx::vka::v().dev, m, 0, !0u64, 0, &mut p) };
        (r, p)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        // SAFETY: the block is of the memory's size and is never freed here.
        let p = unsafe { libc::calloc(m.0 as usize, 1) } as *mut c_void;
        if p.is_null() {
            return (VK_ERROR_OUT_OF_HOST_MEMORY, std::ptr::null_mut());
        }
        push("mapmem", m.0, m.0);
        (VK_SUCCESS, p)
    }
}

/// `vkUnmapMemory`.
pub fn unmap_memory(m: VkDeviceMemory) {
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: the device is up and m is mapped.
    unsafe {
        crate::gfx::vka::vkUnmapMemory(crate::gfx::vka::v().dev, m)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    push("unmapmem", m.0, 0);
}

/// `vkFreeMemory`.
pub fn free_memory(m: VkDeviceMemory) {
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: the device is up and m is not mapped.
    unsafe {
        crate::gfx::vka::vkFreeMemory(crate::gfx::vka::v().dev, m, std::ptr::null())
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    push("freemem", m.0, 0);
}

/// `vkDestroyBuffer`.
pub fn destroy_buffer(b: VkBuffer) {
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: the device is up and b is not in use.
    unsafe {
        crate::gfx::vka::vkDestroyBuffer(crate::gfx::vka::v().dev, b, std::ptr::null())
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    push("destroybuf", b.0, 0);
}

// ---------- the raw global memory write log, the video codec and the texel read's command buffer ----------

/// `dm_codec_video_gen`: the generation of the video frame at `mem`.
pub fn video_gen(mem: *const u8) -> u64 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let _ = mem;
        0
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = mem;
        make().vgen_mem
    }
}

/// `dm_codec_video_writes`: the pictures written into a video pool so far.
pub fn video_writes() -> u64 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        0
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    make().vwrites
}

/// `vka_shader_lib_differs`: the differences of the playing library's ABI from this host's.
pub fn shader_lib_differs() -> u32 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the host is up.
        unsafe { vka_shader_lib_differs() }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    make().differs
}

/// `vka_mem_chunks`: the placed segments by address, up to `max` of them; the count.
pub fn mem_chunks(lo: *mut u64, hi: *mut u64, bda: *mut u64, max: c_int) -> c_int {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the three arrays hold max entries each.
        unsafe { vka_mem_chunks(lo, hi, bda, max) }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let mut n = 0usize;
        let cap = if max < 0 { 0 } else { max as usize };
        while n < cap {
            let Some((a, b, d)) = take_first(|m| &mut m.chunks) else { break };
            // SAFETY: the caller's arrays hold max entries each and n is below it.
            unsafe {
                *lo.add(n) = a;
                *hi.add(n) = b;
                *bda.add(n) = d;
            }
            n += 1;
        }
        n as c_int
    }
}

/// `vkCreateCommandPool`.
pub fn create_command_pool(ci: &VkCommandPoolCreateInfo) -> (VkResult, VkCommandPool) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let mut p = VkCommandPool::NULL;
        // SAFETY: the device is up and ci outlives the call.
        let r = unsafe { crate::gfx::vka::vkCreateCommandPool(crate::gfx::vka::v().dev, ci, std::ptr::null(), &mut p) };
        (r, p)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = ci;
        let p = VkCommandPool(1);
        push("cmdpool", p.0, 0);
        (VK_SUCCESS, p)
    }
}

/// `vkAllocateCommandBuffers` of one primary command buffer.
pub fn allocate_command_buffer(pool: VkCommandPool) -> (VkResult, VkCommandBuffer) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let ai = VkCommandBufferAllocateInfo { commandPool: pool, level: VK_COMMAND_BUFFER_LEVEL_PRIMARY, commandBufferCount: 1, ..Default::default() };
        let mut cb = VkCommandBuffer::NULL;
        // SAFETY: the device is up and ai outlives the call.
        let r = unsafe { crate::gfx::vka::vkAllocateCommandBuffers(crate::gfx::vka::v().dev, &ai, &mut cb) };
        (r, cb)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let cb = VkCommandBuffer(2);
        push("cmdbuf", pool.0 as u64, 0);
        (VK_SUCCESS, cb)
    }
}

/// `vkCreateFence`.
pub fn create_fence() -> (VkResult, VkFence) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let fi = VkFenceCreateInfo::default();
        let mut f = VkFence::NULL;
        // SAFETY: the device is up.
        let r = unsafe { crate::gfx::vka::vkCreateFence(crate::gfx::vka::v().dev, &fi, std::ptr::null(), &mut f) };
        (r, f)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let f = VkFence(3);
        push("fence", f.0, 0);
        (VK_SUCCESS, f)
    }
}

/// `vkResetFences` of one fence.
pub fn reset_fence(f: VkFence) -> VkResult {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the device is up and f is a fence of it.
        unsafe { crate::gfx::vka::vkResetFences(crate::gfx::vka::v().dev, 1, std::ptr::from_ref(&f)) }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        push("resetfence", f.0, 0);
        VK_SUCCESS
    }
}

/// `vkWaitForFences` of one fence, `ns` nanoseconds.
pub fn wait_fence(f: VkFence, ns: u64) -> VkResult {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the device is up and f is a fence of it.
        unsafe { crate::gfx::vka::vkWaitForFences(crate::gfx::vka::v().dev, 1, std::ptr::from_ref(&f), 1, ns) }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        push("waitfence", f.0, ns);
        VK_SUCCESS
    }
}

/// `vkResetCommandBuffer`.
pub fn reset_command_buffer(cb: VkCommandBuffer) -> VkResult {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the command buffer belongs to the pool it was allocated from.
        unsafe { crate::gfx::vka::vkResetCommandBuffer(cb, 0) }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        push("resetcb", cb.0 as u64, 0);
        VK_SUCCESS
    }
}

/// `vkBeginCommandBuffer`, one-time submit.
pub fn begin_command_buffer(cb: VkCommandBuffer) -> VkResult {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let bi = VkCommandBufferBeginInfo { flags: VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT, ..Default::default() };
        // SAFETY: the command buffer is reset and bi outlives the call.
        unsafe { crate::gfx::vka::vkBeginCommandBuffer(cb, &bi) }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        push("begincb", cb.0 as u64, 0);
        VK_SUCCESS
    }
}

/// `vkEndCommandBuffer`.
pub fn end_command_buffer(cb: VkCommandBuffer) -> VkResult {
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: the command buffer was begun.
    unsafe { crate::gfx::vka::vkEndCommandBuffer(cb) }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        push("endcb", cb.0 as u64, 0);
        VK_SUCCESS
    }
}

/// `vkQueueSubmit` of one command buffer with `fence`, under the queue's lock.
pub fn queue_submit(cb: VkCommandBuffer, fence: VkFence) -> VkResult {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let si = VkSubmitInfo { commandBufferCount: 1, pCommandBuffers: std::ptr::from_ref(&cb), ..Default::default() };
        // SAFETY: the device is up and si outlives the call.
        unsafe { crate::gfx::vka::v().queue(|q| crate::gfx::vka::vkQueueSubmit(q, 1, &si, fence)) }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        push("submit", cb.0 as u64, fence.0 as u64);
        VK_SUCCESS
    }
}

/// `vkCmdBlitImage`, the layout always GENERAL.
pub fn cmd_blit(cb: VkCommandBuffer, src: VkImage, dst: VkImage, r: &VkImageBlit, filter: VkFilter) {
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: the command buffer is being recorded and r outlives the call.
    unsafe { crate::gfx::vka::vkCmdBlitImage(cb, src, VK_IMAGE_LAYOUT_GENERAL, dst, VK_IMAGE_LAYOUT_GENERAL, 1, r, filter) };
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (cb, r, filter);
        push("blit", src.0 as u64, dst.0 as u64);
    }
}

/// `vka_queue_idle`: the queue has run everything handed to it.
pub fn queue_idle() -> bool {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the device is up.
        unsafe { crate::gfx::vka::vka_queue_idle() != 0 }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        push("idle", 0, 0);
        true
    }
}

/// `vka_hang_ns`: how long a fence may make no progress before it is a hang.
pub fn hang_ns() -> u64 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the host is up.
        unsafe { vka_hang_ns() }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    make().hang_ns
}

// The uploads' stand-ins: what they answer, and what a test sets. They exist off the device only, where
// the C's vka_scratch and vka_up_point are answered here.
thread_local! {
    /// `vka_scratch`: the calls made, the call that fails, and the next block's buffer.
    #[cfg(not(all(target_os = "android", not(test))))]
    static SCRATCH: std::cell::RefCell<Scratch> = const { std::cell::RefCell::new(Scratch { calls: 0, fail_at: None, next: 1 }) };
    /// `vka_up_point`: the calls made and the call that answers null.
    #[cfg(not(all(target_os = "android", not(test))))]
    static UPPOINT: std::cell::RefCell<Point> = const { std::cell::RefCell::new(Point { calls: 0, null_at: None }) };
    static NOW: Cell<u64> = const { Cell::new(0) };
    static STAMP: Cell<u64> = const { Cell::new(0) };
    static VGEN: Cell<u64> = const { Cell::new(0) };
    /// The storage addresses the dirty tracker says changed.
    static DIRTY: std::cell::RefCell<std::collections::HashSet<usize>> = std::cell::RefCell::new(std::collections::HashSet::new());
    /// The written part of a storage range, by its address.
    static BOUNDS: std::cell::RefCell<std::collections::HashMap<usize, (usize, usize)>> = std::cell::RefCell::new(std::collections::HashMap::new());
    /// The sparse ranges that changed.
    static SPARSE: std::cell::RefCell<std::collections::HashSet<u64>> = std::cell::RefCell::new(std::collections::HashSet::new());
    /// The sparse ranges with memory behind them.
    static MAPPED: std::cell::RefCell<std::collections::HashSet<u64>> = std::cell::RefCell::new(std::collections::HashSet::new());
    /// The sparse ranges every page of which has memory behind it.
    static FULL: std::cell::RefCell<std::collections::HashSet<u64>> = std::cell::RefCell::new(std::collections::HashSet::new());
    /// The zero-shared images that got memory of their own.
    static ZOWNED: Cell<u64> = const { Cell::new(0) };
    /// The wall clock the two trace lines print.
    static WALL: Cell<u64> = const { Cell::new(0) };
}

#[cfg(not(all(target_os = "android", not(test))))]
#[derive(Clone)]
struct Scratch {
    calls: usize,
    fail_at: Option<usize>,
    next: u64,
}

#[cfg(not(all(target_os = "android", not(test))))]
#[derive(Clone, Copy)]
struct Point {
    calls: usize,
    null_at: Option<usize>,
}

/// The call [`scratch`] refuses, 1-based; None never refuses.
#[cfg(not(all(target_os = "android", not(test))))]
pub fn set_scratch_fail_at(n: Option<usize>) {
    SCRATCH.with(|s| s.borrow_mut().fail_at = n);
}

/// The call [`up_point`] answers null at, 1-based; None never answers null.
#[cfg(not(all(target_os = "android", not(test))))]
pub fn set_up_point_null_at(n: Option<usize>) {
    UPPOINT.with(|u| u.borrow_mut().null_at = n);
}

/// The storage addresses [`dirty_since_span`] says changed.
pub fn set_dirty(addrs: &[usize]) {
    DIRTY.with(|d| *d.borrow_mut() = addrs.iter().copied().collect());
}

/// The written part of a storage range, by its address.
pub fn set_bounds(range: (usize, (usize, usize))) {
    BOUNDS.with(|b| b.borrow_mut().insert(range.0, range.1));
}

/// The sparse ranges [`sparse_since`] says changed.
pub fn set_sparse(addrs: &[u64]) {
    SPARSE.with(|s| *s.borrow_mut() = addrs.iter().copied().collect());
}

/// The sparse ranges [`sparse_any`] says have memory behind them.
pub fn set_mapped(addrs: &[u64]) {
    MAPPED.with(|s| *s.borrow_mut() = addrs.iter().copied().collect());
}

/// The sparse ranges [`sparse_mapped`] says are wholly mapped.
pub fn set_full(addrs: &[u64]) {
    FULL.with(|s| *s.borrow_mut() = addrs.iter().copied().collect());
}

// ---------- the upload batch, the replay's command buffer and the clears ----------

/// `vka_up_here`: this thread is recording into an upload batch.
pub fn up_here() -> bool {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the host is up.
        unsafe { vka_up_here() != 0 }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    make().up_here
}

/// `vka_up_begin`: the open batch, or null when none can be begun.
pub fn up_begin() -> VkCommandBuffer {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the host is up.
        unsafe { vka_up_begin() }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let m = make();
        if m.up_begin_null {
            push("upbegin", 0, 0);
            VkCommandBuffer::NULL
        } else {
            let cb = VkCommandBuffer(m.rp_cb.wrapping_add(1000));
            push("upbegin", cb.0 as u64, 0);
            cb
        }
    }
}

/// `vka_up_end`: the batch's staging retires on its own completion.
pub fn up_end() {
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: the host is up.
    unsafe {
        vka_up_end()
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    push("upend", 0, 0);
}

/// `vka_rp_cb`: the replay's command buffer being recorded, or null.
pub fn rp_cb() -> VkCommandBuffer {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the host is up.
        unsafe { vka_rp_cb() }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    VkCommandBuffer(make().rp_cb)
}

/// `vka_rp_is_open`: a render pass is open in the replay's command buffer.
pub fn rp_is_open() -> bool {
    #[cfg(all(target_os = "android", not(test)))]
    {
        crate::gfx::draw::pass::is_open_now()
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    make().rp_open
}

/// `vkCmdClearColorImage` of one all-zeros colour over the whole range.
pub fn cmd_clear_color(cb: VkCommandBuffer, img: VkImage, layout: VkImageLayout, rg: &VkImageSubresourceRange) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let z = VkClearColorValue::default();
        // SAFETY: the command buffer is being recorded and z and rg outlive the call.
        unsafe { crate::gfx::vka::vkCmdClearColorImage(cb, img, layout, &z, 1, rg) };
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (cb, layout, rg);
        push("clear", img.0, 0);
    }
}

/// `vkCmdClearDepthStencilImage` of one all-zeros depth and stencil over the whole range.
pub fn cmd_clear_depth(cb: VkCommandBuffer, img: VkImage, layout: VkImageLayout, rg: &VkImageSubresourceRange) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let z = VkClearDepthStencilValue { depth: 0.0, stencil: 0 };
        // SAFETY: the command buffer is being recorded and z and rg outlive the call.
        unsafe { crate::gfx::vka::vkCmdClearDepthStencilImage(cb, img, layout, &z, 1, rg) };
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (cb, layout, rg);
        push("clearz", img.0, 0);
    }
}

/// `vka_img_barrier`: an image layout barrier over the whole mip and layer range.
pub fn img_barrier(cb: VkCommandBuffer, img: VkImage, aspect: u32, from: VkImageLayout, to: VkImageLayout) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        super::barrier::image(cb, img, aspect, from, to);
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (cb, aspect);
        push("imgbar", img.0, (from as u64) << 32 | (to as u64));
    }
}

/// `vka_gpu_addr_run`: how many of the `n` bytes at `addr` lie in one segment's buffer, the buffer, the offset.
pub fn gpu_addr_run(addr: u64, n: u64) -> (u64, VkBuffer, u64) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let (mut b, mut o) = (VkBuffer::NULL, 0);
        // SAFETY: both out parameters are locals.
        let k = unsafe { crate::gfx::mem::capi::vka_gpu_addr_run(addr, n, &mut b, &mut o) };
        (k, b, o)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    (n, VkBuffer(0x5e6), addr & 0xffff)
}

/// The layout of a new image nothing used yet, before the copies that fill it.
pub fn img_new_barrier(cb: VkCommandBuffer, img: VkImage, aspect: u32, to: VkImageLayout) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        super::barrier::image_new(cb, img, aspect, to);
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (cb, aspect);
        push("imgnew", img.0, to as u64);
    }
}

/// `DM_VK_BAR_SCOPE`.
pub fn bar_scope() -> bool {
    #[cfg(not(test))]
    {
        super::barrier::scope()
    }
    #[cfg(test)]
    {
        !make().bar_full
    }
}

/// A barrier scoped to what is known, where a full one was.
pub fn scoped_barrier(cb: VkCommandBuffer, s: super::barrier::Scope) {
    super::barrier::CAUSES.scoped();
    #[cfg(all(target_os = "android", not(test)))]
    {
        super::barrier::stages(cb, s.0, s.1, s.2, s.3);
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = cb;
        push("scopebar", u64::from(s.0), u64::from(s.1));
    }
}

/// `vka_barrier`: a full barrier over everything.
pub fn full_barrier(cb: VkCommandBuffer) {
    full_barrier_for(cb, super::barrier::Why::Texture);
}

/// The same, counted for `why`.
pub fn full_barrier_for(cb: VkCommandBuffer, why: super::barrier::Why) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        super::barrier::full(cb, why);
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    let _ = why;
    #[cfg(not(all(target_os = "android", not(test))))]
    push("fullbar", cb.0 as u64, 0);
}

/// `vks_va_free`: the sparse address space free now.
pub fn vks_va_free() -> u64 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the host is up.
        unsafe { vks_va_free_raw() }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    make().va_free
}

/// `vka_imem_zowned`: a zero-shared image got memory of its own.
pub fn zowned() {
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: the host is up.
    unsafe {
        vka_imem_zowned()
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    ZOWNED.with(|z| z.set(z.get() + 1));
}

/// The zero-shared images that got memory of their own, for the tests.
pub fn zowned_n() -> u64 {
    ZOWNED.with(|z| z.get())
}

/// The wall clock in nanoseconds, what the two trace lines print.
pub fn wall_ns() -> u64 {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let mut ts = unsafe { std::mem::zeroed::<libc::timespec>() };
        // SAFETY: ts is this call's own.
        unsafe { libc::clock_gettime(libc::CLOCK_REALTIME, &mut ts) };
        (ts.tv_sec as u64).wrapping_mul(1_000_000_000).wrapping_add(ts.tv_nsec as u64)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    WALL.with(|w| w.get())
}

/// The wall clock [`wall_ns`] answers.
pub fn set_wall(n: u64) {
    WALL.with(|w| w.set(n));
}

// ---------- the pool's lock, the upload batch's end, the family's allocation and the copies ----------

/// `nvn_pool_use`: the replay reads a texture's pool only through it, so no pool is finalized under it.
pub fn pool_use(on: bool) {
    #[cfg(all(target_os = "android", not(test)))]
    // SAFETY: the host is up.
    unsafe {
        crate::gfx::nvn::pools::nvn_pool_use(c_int::from(on))
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    POOLUSE.with(|p| p.set(on));
}

/// Whether [`pool_use`] is on, for the tests.
pub fn pool_use_on() -> bool {
    POOLUSE.with(|p| p.get())
}

/// `vka_up_cur`: the open batch when `cb` was one, else `cb`. Null: none could be begun after a GPU hang.
pub fn up_cur(cb: VkCommandBuffer) -> VkCommandBuffer {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the host is up.
        unsafe { vka_up_cur(cb) }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        push("upcur", cb.0 as u64, 0);
        if make().up_cur_null {
            VkCommandBuffer::NULL
        } else {
            cb
        }
    }
}

/// `vka_imem_fam_use`: what the family's allocation takes at an image's first use, and the buffer to
/// zero it through.
pub fn fam_use(m: &Imem) -> (i32, VkBuffer, u64) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let mut zb = VkBuffer::NULL;
        let mut zn = 0u64;
        // SAFETY: m is the image's memory and zb and zn are this call's own.
        let r = unsafe { vka_imem_fam_use(std::ptr::from_ref(m), &mut zb, &mut zn) };
        (r, zb, zn)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = m;
        let (r, zb, zn) = make().fam_use;
        push("famuse", zb.0, zn);
        (r, zb, zn)
    }
}

/// `vkCmdCopyImage`, both layouts GENERAL.
pub fn cmd_copy_image(cb: VkCommandBuffer, src: VkImage, dst: VkImage, regions: &[VkImageCopy]) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the command buffer is being recorded and the array outlives the call.
        unsafe {
            crate::gfx::vka::vkCmdCopyImage(
                cb,
                src,
                VK_IMAGE_LAYOUT_GENERAL,
                dst,
                VK_IMAGE_LAYOUT_GENERAL,
                regions.len() as u32,
                regions.as_ptr(),
            )
        }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (cb, src);
        for r in regions {
            push("copyimg2", dst.0, r.extent.width as u64);
        }
    }
}

/// `nvn_dirty_span`: the tracked range the storage lies in, or null.
pub fn dirty_span(mem: *const u8, size: usize) -> *const c_void {
    #[cfg(all(target_os = "android", not(test)))]
    {
        crate::gfx::dirty::nvn_dirty_span(mem.cast(), size)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (mem, size);
        if make().span {
            mem.cast()
        } else {
            std::ptr::null()
        }
    }
}

/// `nvn_flushed`: the CPU flushed any of the storage.
pub fn flushed(mem: *const u8, size: usize) -> bool {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the host is up.
        unsafe { crate::gfx::nvn::flush::nvn_flushed(mem.cast(), size as u64) != 0 }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let _ = (mem, size);
        make().flushed
    }
}

/// `nvn_tex_follow`: the follow rule is on for every game.
pub fn tex_follow() -> bool {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the host is up.
        unsafe { crate::gfx::tex::capi::nvn_tex_follow() != 0 }
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    true
}

// ---------- the memory figures the cache's limit is measured from ----------

/// `open("/proc/meminfo")` and `read`: at most 2047 bytes, as the C's buffer.
pub fn meminfo() -> String {
    #[cfg(all(target_os = "android", not(test)))]
    {
        read_text("/proc/meminfo", 2047)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    make().meminfo.clone()
}

/// `/proc/pressure/memory`: at most 255 bytes, as the C's buffer.
pub fn psi_text() -> String {
    #[cfg(all(target_os = "android", not(test)))]
    {
        read_text("/proc/pressure/memory", 255)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    make().psi.clone()
}

/// The image heap's size, its budget and its usage, and whether VK_EXT_memory_budget is there. The heap
/// is the one `V.local_type` names, or 0 when it names no memory type.
pub fn mem_heap() -> (u64, u64, u64, bool) {
    #[cfg(all(target_os = "android", not(test)))]
    {
        let d = unsafe { crate::gfx::vka::dev::v() };
        let heap = if d.local_type < d.memp.memoryTypeCount { u32::from(d.memp.memoryTypes[d.local_type as usize].heapIndex) } else { 0 };
        let size = if heap < d.memp.memoryHeapCount { d.memp.memoryHeaps[heap as usize].size } else { 0 };
        let mut budget = 0u64;
        let mut usage = 0u64;
        let known = d.mem_budget != 0;
        if d.mem_budget != 0 && heap < VK_MAX_MEMORY_HEAPS {
            if let Some(f) = gmp2(d.inst) {
                let mut bp = VkPhysicalDeviceMemoryBudgetPropertiesEXT::default();
                let mut mp = VkPhysicalDeviceMemoryProperties2 { sType: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MEMORY_PROPERTIES_2, pNext: std::ptr::from_mut(&mut bp).cast(), ..Default::default() };
                // SAFETY: the device is up and mp and bp outlive the call.
                unsafe { f(d.pd, &mut mp) };
                budget = bp.heapBudget[heap as usize];
                usage = bp.heapUsage[heap as usize];
            }
        }
        (size, budget, usage, known)
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    {
        let (size, budget, usage) = make().heap;
        (size, budget, usage, make().budget)
    }
}

/// `dm_movie_playing`: a video is playing, so its images are not evicted.
pub fn movie_playing() -> bool {
    #[cfg(all(target_os = "android", not(test)))]
    {
        // SAFETY: the host is up.
        crate::movie::dm_movie_playing() != 0
    }
    #[cfg(not(all(target_os = "android", not(test))))]
    make().movie
}

#[cfg(all(target_os = "android", not(test)))]
fn gmp2(inst: VkInstance) -> Option<PFN_vkGetPhysicalDeviceMemoryProperties2> {
    use std::sync::OnceLock;
    static F: OnceLock<Option<PFN_vkGetPhysicalDeviceMemoryProperties2>> = OnceLock::new();
    *F.get_or_init(|| {
        let name = b"vkGetPhysicalDeviceMemoryProperties2\0";
        // SAFETY: the instance is up and name outlives the call.
        let f = unsafe { crate::gfx::vka::vkGetInstanceProcAddr(inst, name.as_ptr().cast()) };
        f.map(|v| unsafe { std::mem::transmute::<PFN_vkVoidFunction, PFN_vkGetPhysicalDeviceMemoryProperties2>(v) })
    })
}

/// A small file's text, at most `cap` bytes; empty when it cannot be read.
#[cfg_attr(all(not(target_os = "android"), not(test)), allow(dead_code))]
fn read_text(path: &str, cap: usize) -> String {
    use std::io::Read;
    let mut b = Vec::new();
    match std::fs::File::open(path).and_then(|f| f.take(cap as u64).read_to_end(&mut b)) {
        Ok(_) => String::from_utf8_lossy(&b).into_owned(),
        Err(_) => String::new(),
    }
}

#[cfg(test)]
mod read_tests {
    /// The path went to `open` without its NUL: MemAvailable and the memory pressure were 0 on every phone.
    #[test]
    fn a_file_is_read_up_to_its_cap() {
        let p = std::env::temp_dir().join(format!("p3r-read-text-{}", std::process::id()));
        std::fs::write(&p, "MemTotal: 15621184 kB\nMemAvailable: 6045612 kB\n").unwrap();
        let path = p.to_str().unwrap();
        let t = super::read_text(path, 2047);
        assert_eq!(super::super::evict::meminfo(&t, "MemAvailable:"), 6045612);
        assert_eq!(super::read_text(path, 9), "MemTotal:");
        std::fs::remove_file(&p).unwrap();
        assert_eq!(super::read_text(path, 9), "");
    }
}
