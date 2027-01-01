//! Bloodframe (libbloodframe.so in the APK, `vka_bloodframe.c`), frame generation's engine.
//! `DM_FG_ENGINE=lsfg` runs its LSFG 3.1 backend (the player's Lossless.dll, `DM_LSFG_DLL`), `lsfg4` its
//! LSFG 4.0 backend (the same dll, of Lossless Scaling 3.3 or newer; LSFG 3.1 takes over for the run when
//! it does not start), `mako` its experimental MAKO-FG backend (the model the APK carries,
//! `DM_BF_MODEL`); unset: LSFG 3.1 when there is a Lossless.dll, else MAKO-FG. The library is opened only when frame generation is on, and makes its own
//! instance and device on the game's physical device through the loaded driver's
//! vkGetInstanceProcAddr, so it runs on the driver the game runs on.
//!
//! The frames go through AHardwareBuffers, imported here as images of the game's device: two inputs
//! (the library takes them in turn, one per present) and one output per generated frame. Ownership moves
//! with VK_QUEUE_FAMILY_EXTERNAL in GENERAL layout, the library's convention; the order is kept on the
//! GPU by sync files:
//! * the copy of the game frame into an input waits for the frame's timeline value and for the library's
//!   `batch_complete` of that input, and signals the sync file the library's batch waits for;
//! * a second batch waits for each output's `out_ready` and takes the outputs back, so the presents
//!   after it in queue order may read them.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::mem::{offset_of, size_of};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};

use super::asked::{Asked, Engine, Run};
use super::pace::MAX_GENERATIONS;
use crate::gfx::tex_layout::TARGET_2D;
use crate::gfx::vk::*;
use crate::gfx::vka::{self, Dev, Fmt, Img};
use crate::{vka_env, vlog, vred};

unsafe extern "C" {
    // ctl/live.rs: moves whenever a switch changes
    static vka_env_gen: AtomicU32;
}

// ---- the library's C API (its android/bb_lsfg.h; checked by tools/bb_abi_check.c) ----

#[repr(C)]
#[derive(Clone, Copy)]
struct Config {
    gipa: *mut c_void,
    dll_path: *const c_char,
    device_uuid: [u8; 16],
    driver_uuid: [u8; 16],
    flow_scale: f32,
    performance: i32,
    generation_count: i32,
    shared_format: i32,
    hdr: i32,
    fp16: i32,
}

#[repr(C)]
struct Config2 {
    struct_size: u32,
    version: u32,
    backend: i32,
    reserved: i32,
    config: Config,
    model_path: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Info {
    input_ahb_usage: u64,
    output_ahb_usage: u64,
    sync_fd_ok: i32,
    input_copy: i32,
    output_copy: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct PresentOut {
    out_ready_fd: [i32; MAX_GENERATIONS],
    batch_complete_fd: i32,
    gpu_synced: i32,
}

const CONFIG_VERSION: u32 = 2;
const BACKEND_MAKO: i32 = 1;
const BACKEND_LSFG4: i32 = 2;

const _: () = {
    assert!(size_of::<Config>() == 72);
    assert!(offset_of!(Config, device_uuid) == 16);
    assert!(offset_of!(Config, flow_scale) == 48);
    assert!(offset_of!(Config, fp16) == 68);
    assert!(size_of::<Config2>() == 96);
    assert!(offset_of!(Config2, config) == 16);
    assert!(offset_of!(Config2, model_path) == 88);
    assert!(size_of::<Info>() == 32);
    assert!(offset_of!(Info, sync_fd_ok) == 16);
    assert!(size_of::<PresentOut>() == 20);
    assert!(offset_of!(PresentOut, batch_complete_fd) == 12);
};

type Err_ = (*mut c_char, usize);

#[derive(Clone, Copy)]
struct Api {
    init: unsafe extern "C" fn(*const Config, *mut Info, *mut c_char, usize) -> c_int,
    init2: Option<unsafe extern "C" fn(*const Config2, *mut Info, *mut c_char, usize) -> c_int>,
    create: unsafe extern "C" fn(
        *mut AHardwareBuffer,
        *mut AHardwareBuffer,
        *const *mut AHardwareBuffer,
        u32,
        u32,
        u32,
        i32,
        *mut c_char,
        usize,
    ) -> c_int,
    present: unsafe extern "C" fn(c_int, c_int, u32, *mut PresentOut, *mut c_char, usize) -> c_int,
    wait: unsafe extern "C" fn(c_int, u64) -> c_int,
    destroy: unsafe extern "C" fn(c_int),
    shutdown: unsafe extern "C" fn(),
    diag: Option<unsafe extern "C" fn(*mut c_char, usize) -> c_int>,
    shader_set: Option<unsafe extern "C" fn(*mut c_char, usize) -> c_int>,
    get_fd: PFN_vkGetSemaphoreFdKHR,
    import_fd: PFN_vkImportSemaphoreFdKHR,
    ahb_props: PFN_vkGetAndroidHardwareBufferPropertiesANDROID,
}

#[repr(C)]
struct AhbDesc {
    width: u32,
    height: u32,
    layers: u32,
    format: u32,
    usage: u64,
    stride: u32,
    rfu0: u32,
    rfu1: u64,
}

const AHB_R8G8B8A8_UNORM: u32 = 1;
const AHB_GPU_SAMPLED_IMAGE: u64 = 1 << 8;
const AHB_GPU_COLOR_OUTPUT: u64 = 1 << 9;

#[link(name = "android")]
unsafe extern "C" {
    fn AHardwareBuffer_allocate(desc: *const AhbDesc, out: *mut *mut AHardwareBuffer) -> c_int;
    fn AHardwareBuffer_release(buffer: *mut AHardwareBuffer);
}

const RING: usize = 3;
const NO_FD: c_int = -1;

/// One frame's recording: the input copy (`cb`, `fence`, signals `sig`) and the outputs' take-back
/// (`acb`, `afence`).
#[derive(Clone, Copy)]
struct Slot {
    cb: VkCommandBuffer,
    acb: VkCommandBuffer,
    fence: VkFence,
    afence: VkFence,
    sig: VkSemaphore,
    in_wait: VkSemaphore,
    out_wait: [VkSemaphore; MAX_GENERATIONS],
    /// The window texture, kept until the copy is done.
    held: *mut Img,
}

const EMPTY_SLOT: Slot = Slot {
    cb: VkCommandBuffer::NULL,
    acb: VkCommandBuffer::NULL,
    fence: VkFence::NULL,
    afence: VkFence::NULL,
    sig: VkSemaphore::NULL,
    in_wait: VkSemaphore::NULL,
    out_wait: [VkSemaphore::NULL; MAX_GENERATIONS],
    held: null_mut(),
};

pub struct Bloodframe {
    /// The library once it was opened; `Err` once that failed (not tried again).
    api: Option<Result<Api, ()>>,
    /// The library runs, started with these.
    running: Option<Run>,
    /// What the player asked for, and the switches' generation it was read at.
    asked: Option<(u32, Asked)>,
    /// The dll's path, which the library may keep a pointer to.
    dll: CString,
    /// Why LSFG 4.0 was given up until the player asks for something else: LSFG 3.1 runs instead.
    no_lsfg4: Option<String>,
    info: Info,
    ctx: c_int,
    extent: VkExtent2D,
    inputs: [*mut AHardwareBuffer; 2],
    in_img: [VkImage; 2],
    in_mem: [VkDeviceMemory; 2],
    outputs: [*mut AHardwareBuffer; MAX_GENERATIONS],
    out_im: [*mut Img; MAX_GENERATIONS],
    /// The input was used (so it is in GENERAL, owned by the library).
    in_used: [bool; 2],
    /// The library's `batch_complete` sync file of each input, not yet waited for.
    in_done_fd: [c_int; 2],
    /// The output is owned by our queue family (the presents showed it).
    out_host: [bool; MAX_GENERATIONS],
    presents: u32,
    pool: VkCommandPool,
    slots: [Slot; RING],
    next: u32,
    errors: [u32; 3],
}

// SAFETY: the pointers are only used by the present thread, which the owner's mutex serializes.
unsafe impl Send for Bloodframe {}

impl Default for Bloodframe {
    fn default() -> Self {
        Bloodframe {
            api: None,
            running: None,
            asked: None,
            dll: CString::default(),
            no_lsfg4: None,
            info: Info::default(),
            ctx: -1,
            extent: VkExtent2D::default(),
            inputs: [null_mut(); 2],
            in_img: [VkImage::NULL; 2],
            in_mem: [VkDeviceMemory::NULL; 2],
            outputs: [null_mut(); MAX_GENERATIONS],
            out_im: [null_mut(); MAX_GENERATIONS],
            in_used: [false; 2],
            in_done_fd: [NO_FD; 2],
            out_host: [false; MAX_GENERATIONS],
            presents: 0,
            pool: VkCommandPool::NULL,
            slots: [EMPTY_SLOT; RING],
            next: 0,
            errors: [0; 3],
        }
    }
}

fn close(fd: c_int) {
    // SAFETY: a descriptor this module owns.
    unsafe { libc::close(fd) };
}

fn text(buf: &[u8]) -> String {
    let n = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..n]).into_owned()
}

fn err_buf(b: &mut [u8]) -> Err_ {
    (b.as_mut_ptr().cast(), b.len())
}

fn open() -> Result<Api, String> {
    // SAFETY: the device is up (a window texture was acquired before this).
    let dev = unsafe { vka::v() };
    if dev.bf == 0 {
        return Err("the GPU driver lacks VK_ANDROID_external_memory_android_hardware_buffer or VK_KHR_external_semaphore_fd".into());
    }
    // SAFETY: a library name; the handle is kept for the process's life.
    let lib = unsafe { libc::dlopen(c"libbloodframe.so".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    if lib.is_null() {
        // SAFETY: dlerror's message is valid until the next dl call on this thread.
        let e = unsafe {
            let p = libc::dlerror();
            if p.is_null() { String::new() } else { CStr::from_ptr(p).to_string_lossy().into_owned() }
        };
        return Err(format!("libbloodframe.so is not in this build ({e})"));
    }
    // SAFETY: the symbol has the type of the field it goes to (bb_lsfg.h).
    let sym = |name: &CStr| {
        let p = unsafe { libc::dlsym(lib, name.as_ptr()) };
        (!p.is_null()).then_some(p)
    };
    macro_rules! get {
        ($name:expr) => {
            // SAFETY: a non-null function address, transmuted to the field's signature.
            sym($name).map(|p| unsafe { std::mem::transmute::<*mut c_void, _>(p) })
        };
    }
    macro_rules! device_fn {
        ($name:expr) => {
            // SAFETY: the loader's entry for that name has that signature.
            unsafe { vka::vkGetDeviceProcAddr(dev.dev, $name.as_ptr()) }
                .map(|f| unsafe { std::mem::transmute::<unsafe extern "C" fn(), _>(f) })
        };
    }
    let (Some(init), Some(create), Some(present), Some(wait), Some(destroy), Some(shutdown)) = (
        get!(c"bb_lsfg_init"),
        get!(c"bb_lsfg_create_context"),
        get!(c"bb_lsfg_present"),
        get!(c"bb_lsfg_wait"),
        get!(c"bb_lsfg_destroy_context"),
        get!(c"bb_lsfg_shutdown"),
    ) else {
        return Err("libbloodframe.so lacks the bb_lsfg_* API".into());
    };
    let (init2, diag, shader_set) = (get!(c"bb_lsfg_init_v2"), get!(c"bb_lsfg_diagnostics"), get!(c"bb_lsfg_shader_set"));
    let (Some(get_fd), Some(import_fd), Some(ahb_props)) = (
        device_fn!(c"vkGetSemaphoreFdKHR"),
        device_fn!(c"vkImportSemaphoreFdKHR"),
        device_fn!(c"vkGetAndroidHardwareBufferPropertiesANDROID"),
    ) else {
        return Err("the driver gives no sync file or AHardwareBuffer entry points".into());
    };
    Ok(Api { init, init2, create, present, wait, destroy, shutdown, diag, shader_set, get_fd, import_fd, ahb_props })
}

fn ahb_new(e: VkExtent2D, usage: u64) -> Option<*mut AHardwareBuffer> {
    let d = AhbDesc {
        width: e.width,
        height: e.height,
        layers: 1,
        format: AHB_R8G8B8A8_UNORM,
        usage: usage | AHB_GPU_SAMPLED_IMAGE | AHB_GPU_COLOR_OUTPUT,
        stride: 0,
        rfu0: 0,
        rfu1: 0,
    };
    let mut b = null_mut();
    // SAFETY: a filled description and an out parameter.
    (unsafe { AHardwareBuffer_allocate(&d, &mut b) } == 0).then_some(b)
}

const COLOR: VkImageSubresourceRange =
    VkImageSubresourceRange { aspectMask: VK_IMAGE_ASPECT_COLOR_BIT, baseMipLevel: 0, levelCount: 1, baseArrayLayer: 0, layerCount: 1 };
const LAYER: VkImageSubresourceLayers =
    VkImageSubresourceLayers { aspectMask: VK_IMAGE_ASPECT_COLOR_BIT, mipLevel: 0, baseArrayLayer: 0, layerCount: 1 };
const OUTPUT_USAGE: u32 =
    VK_IMAGE_USAGE_SAMPLED_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT;

/// An AHardwareBuffer as an image of the game's device. `img` and `mem` receive what was made even when
/// a later step fails, for the caller to free.
///
/// # Safety
/// The device is up and `b` is a live buffer of that size.
unsafe fn ahb_image(
    api: &Api,
    dev: &Dev,
    b: *mut AHardwareBuffer,
    e: VkExtent2D,
    img: &mut VkImage,
    mem: &mut VkDeviceMemory,
) -> Result<(), VkResult> {
    let ok = |r: VkResult| if r == VK_SUCCESS { Ok(()) } else { Err(r) };
    let mut hp = VkAndroidHardwareBufferPropertiesANDROID::default();
    // SAFETY (this body): valid structs that outlive the calls that read them.
    unsafe {
        ok((api.ahb_props)(dev.dev, b, &mut hp))?;
        let mut mt = vka::vka_mem_type(hp.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, 0);
        if mt == u32::MAX {
            mt = vka::vka_mem_type(hp.memoryTypeBits, 0, 0);
        }
        if mt == u32::MAX {
            return Err(VK_ERROR_FORMAT_NOT_SUPPORTED);
        }
        let ei = VkExternalMemoryImageCreateInfo {
            handleTypes: VK_EXTERNAL_MEMORY_HANDLE_TYPE_ANDROID_HARDWARE_BUFFER_BIT_ANDROID,
            ..Default::default()
        };
        let ci = VkImageCreateInfo {
            pNext: (&raw const ei).cast(),
            imageType: VK_IMAGE_TYPE_2D,
            format: VK_FORMAT_R8G8B8A8_UNORM,
            extent: VkExtent3D { width: e.width, height: e.height, depth: 1 },
            mipLevels: 1,
            arrayLayers: 1,
            samples: VK_SAMPLE_COUNT_1_BIT,
            tiling: VK_IMAGE_TILING_OPTIMAL,
            usage: OUTPUT_USAGE,
            initialLayout: VK_IMAGE_LAYOUT_UNDEFINED,
            ..Default::default()
        };
        ok(vka::vkCreateImage(dev.dev, &ci, null(), img))?;
        let ii = VkImportAndroidHardwareBufferInfoANDROID { buffer: b, ..Default::default() };
        let di = VkMemoryDedicatedAllocateInfo { pNext: (&raw const ii).cast(), image: *img, ..Default::default() };
        let ai = VkMemoryAllocateInfo {
            pNext: (&raw const di).cast(),
            allocationSize: hp.allocationSize,
            memoryTypeIndex: mt,
            ..Default::default()
        };
        ok(vka::vkAllocateMemory(dev.dev, &ai, null(), mem))?;
        ok(vka::vkBindImageMemory(dev.dev, *img, *mem, 0))
    }
}

/// An output as a `vka_img`, so the present shows it as it shows any image. vka_tex.c destroys and
/// frees it at its last drop (no block and size 0: the memory is freed uncounted).
///
/// # Safety
/// As [`ahb_image`].
unsafe fn out_image(api: &Api, dev: &Dev, b: *mut AHardwareBuffer, e: VkExtent2D, i: usize) -> Option<*mut Img> {
    // SAFETY: zeroed is a valid Img, as the C's calloc makes it.
    unsafe {
        let im = libc::calloc(1, size_of::<Img>()).cast::<Img>();
        if im.is_null() {
            return None;
        }
        (*im).serial = 0xF700_0000 + i as u64;
        (*im).refs = 1;
        (*im).inited = 1;
        (*im).gpu_owned = 1;
        (*im).f = Fmt { vk: VK_FORMAT_R8G8B8A8_UNORM, view: VK_FORMAT_R8G8B8A8_UNORM, kind: 0, srgb: 0, bpb: 4, bw: 1, bh: 1 };
        (*im).d.target = TARGET_2D;
        (*im).d.width = e.width;
        (*im).d.height = e.height;
        (*im).usage = OUTPUT_USAGE;
        (*im).aspect = VK_IMAGE_ASPECT_COLOR_BIT;
        (*im).w = e.width;
        (*im).h = e.height;
        (*im).depth = 1;
        (*im).layers = 1;
        (*im).levels = 1;
        (*im).samples = 1;
        let mut img = VkImage::NULL;
        let mut mem = VkDeviceMemory::NULL;
        let r = ahb_image(api, dev, b, e, &mut img, &mut mem);
        (*im).img = img;
        (*im).m.dm = mem;
        if let Err(r) = r {
            vred!("Bloodframe: output image {}x{}: {r}", e.width, e.height);
            vka::vka_tex_drop(im);
            return None;
        }
        Some(im)
    }
}

/// A full barrier, as the replay records its own.
unsafe fn barrier(cb: VkCommandBuffer) {
    unsafe { vka::vka_barrier_at(cb, c"bloodframe.rs".as_ptr(), line!() as c_int) };
}

/// The ownership move of the library's convention (VK_QUEUE_FAMILY_EXTERNAL, GENERAL). `first`: the
/// image was never used, so there is nothing to take over yet.
unsafe fn own(dev: &Dev, cb: VkCommandBuffer, img: VkImage, to_external: bool, first: bool) {
    let both = VK_ACCESS_MEMORY_WRITE_BIT | VK_ACCESS_MEMORY_READ_BIT;
    let (src, dst) = if first {
        (VK_QUEUE_FAMILY_IGNORED, VK_QUEUE_FAMILY_IGNORED)
    } else if to_external {
        (dev.qf, VK_QUEUE_FAMILY_EXTERNAL)
    } else {
        (VK_QUEUE_FAMILY_EXTERNAL, dev.qf)
    };
    let b = VkImageMemoryBarrier {
        srcAccessMask: if to_external { both } else { 0 },
        dstAccessMask: if to_external { 0 } else { both },
        oldLayout: if first { VK_IMAGE_LAYOUT_UNDEFINED } else { VK_IMAGE_LAYOUT_GENERAL },
        newLayout: VK_IMAGE_LAYOUT_GENERAL,
        srcQueueFamilyIndex: src,
        dstQueueFamilyIndex: dst,
        image: img,
        subresourceRange: COLOR,
        ..Default::default()
    };
    unsafe {
        vka::vkCmdPipelineBarrier(
            cb,
            VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
            VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
            0,
            0,
            null(),
            0,
            null(),
            1,
            &b,
        )
    };
}

unsafe fn semaphore(dev: &Dev, exportable: bool) -> VkSemaphore {
    let ex = VkExportSemaphoreCreateInfo { handleTypes: VK_EXTERNAL_SEMAPHORE_HANDLE_TYPE_SYNC_FD_BIT, ..Default::default() };
    let ci = VkSemaphoreCreateInfo { pNext: if exportable { (&raw const ex).cast() } else { null() }, ..Default::default() };
    let mut s = VkSemaphore::NULL;
    unsafe { vka::vkCreateSemaphore(dev.dev, &ci, null(), &mut s) };
    s
}

/// A sync file as the semaphore's temporary payload. The descriptor is the driver's on success and
/// closed on failure.
unsafe fn sem_import(api: &Api, dev: &Dev, s: VkSemaphore, fd: c_int) -> bool {
    let ii = VkImportSemaphoreFdInfoKHR {
        semaphore: s,
        flags: VK_SEMAPHORE_IMPORT_TEMPORARY_BIT,
        handleType: VK_EXTERNAL_SEMAPHORE_HANDLE_TYPE_SYNC_FD_BIT,
        fd,
        ..Default::default()
    };
    if unsafe { (api.import_fd)(dev.dev, &ii) } != VK_SUCCESS {
        close(fd);
        return false;
    }
    true
}

impl Bloodframe {
    /// Ends the context and the library.
    ///
    /// # Safety
    /// Present thread.
    pub unsafe fn teardown(&mut self) {
        unsafe { self.context_free() };
        if self.running.take().is_some()
            && let Some(Ok(api)) = self.api
        {
            // SAFETY: after the last context.
            unsafe { (api.shutdown)() };
        }
    }

    unsafe fn context_free(&mut self) {
        let Some(Ok(api)) = self.api else { return };
        // SAFETY: the device is up (the library was opened). The queue must be idle first: our batches
        // use the images and the slots' window textures.
        unsafe {
            let dev = vka::v();
            vka::vka_queue_idle();
            for s in &mut self.slots {
                if !s.held.is_null() {
                    vka::vka_tex_drop(s.held);
                    s.held = null_mut();
                }
            }
            if self.ctx >= 0 {
                // the library's own device may still be on the buffers
                (api.wait)(self.ctx, 2_000_000_000);
                (api.destroy)(self.ctx);
                self.ctx = -1;
            }
            for i in 0..2 {
                if !self.in_img[i].is_null() {
                    vka::vkDestroyImage(dev.dev, self.in_img[i], null());
                }
                if !self.in_mem[i].is_null() {
                    vka::vkFreeMemory(dev.dev, self.in_mem[i], null());
                }
                if !self.inputs[i].is_null() {
                    AHardwareBuffer_release(self.inputs[i]);
                }
                if self.in_done_fd[i] >= 0 {
                    close(self.in_done_fd[i]);
                }
            }
            for i in 0..MAX_GENERATIONS {
                if !self.out_im[i].is_null() {
                    // the last reference unless the present still has one: destroyed by vka_tex.c, with
                    // the views the present made of it
                    vka::vka_tex_drop(self.out_im[i]);
                }
                if !self.outputs[i].is_null() {
                    AHardwareBuffer_release(self.outputs[i]);
                }
            }
        }
        self.in_img = [VkImage::NULL; 2];
        self.in_mem = [VkDeviceMemory::NULL; 2];
        self.inputs = [null_mut(); 2];
        self.in_done_fd = [NO_FD; 2];
        self.in_used = [false; 2];
        self.out_im = [null_mut(); MAX_GENERATIONS];
        self.outputs = [null_mut(); MAX_GENERATIONS];
        self.out_host = [false; MAX_GENERATIONS];
        self.extent = VkExtent2D::default();
        self.presents = 0;
    }

    /// The library started for `gens` outputs and `flow`, and a context of this size. `Err`: why frame
    /// generation is unavailable for the run.
    ///
    /// # Safety
    /// Present thread, device up.
    pub unsafe fn ready(&mut self, e: VkExtent2D, gens: c_int, flow: c_int) -> Result<(), String> {
        let api = match self.api {
            Some(api) => api.map_err(|()| String::new())?,
            None => {
                let api = open();
                self.api = Some(api.as_ref().map(|a| *a).map_err(|_| ()));
                api?
            }
        };
        let gens = gens.clamp(1, MAX_GENERATIONS as c_int);
        let light = vka_env!("DM_BF_PERF", 0) != 0;
        loop {
            let engine = self.engine();
            // SAFETY: the caller's.
            let r = unsafe { self.start(&api, engine, gens, flow, light).and_then(|()| self.context(&api, e)) };
            match r {
                Err(why) if engine == Engine::Lsfg4 => {
                    vred!("LSFG 4.0 is unavailable, LSFG 3.1 runs instead: {why}");
                    // SAFETY: the caller's.
                    unsafe { self.teardown() };
                    self.no_lsfg4 = Some(why);
                }
                r => return r,
            }
        }
    }

    /// The engine that runs: the one asked for, or LSFG 3.1 once LSFG 4.0 did not start.
    pub fn engine(&self) -> Engine {
        match self.asked.as_ref().map_or(Engine::Mako, |a| a.1.engine) {
            Engine::Lsfg4 if self.no_lsfg4.is_some() => Engine::Lsfg3,
            e => e,
        }
    }

    /// Reads the switches again when one changed. `true`: the player asks for something else than before, so
    /// what failed may be tried again.
    pub fn follow(&mut self) -> bool {
        // SAFETY: an atomic that lives as long as the process.
        let now = unsafe { vka_env_gen.load(SeqCst) };
        if self.asked.as_ref().is_some_and(|a| a.0 == now) {
            return false;
        }
        let asked = Asked::read();
        let other = self.asked.as_ref().is_some_and(|a| a.1 != asked);
        if other {
            self.no_lsfg4 = None;
        }
        self.asked = Some((now, asked));
        other
    }

    /// Why LSFG 3.1 runs in place of LSFG 4.0.
    pub fn instead(&self) -> Option<&str> {
        self.no_lsfg4.as_deref()
    }

    unsafe fn start(&mut self, api: &Api, engine: Engine, gens: c_int, flow: c_int, light: bool) -> Result<(), String> {
        let Some((_, asked)) = &self.asked else { return Err("the settings were not read".into()) };
        let run = asked.run(engine, gens, flow, light);
        if self.running.as_ref() == Some(&run) {
            return Ok(());
        }
        let perf = c_int::from(run.perf);
        // all of it is fixed at the library's start
        unsafe { self.teardown() };
        // SAFETY: the device is up.
        let dev = unsafe { vka::v() };
        let mut idp = VkPhysicalDeviceIDProperties::default();
        let mut p2 = VkPhysicalDeviceProperties2 { pNext: (&raw mut idp).cast(), ..Default::default() };
        // SAFETY: a chain of two out structs.
        unsafe { vka::vkGetPhysicalDeviceProperties2(dev.pd, &mut p2) };
        // SAFETY: the table entry is the driver's loader; the library takes it as a void pointer.
        let gipa = unsafe { (*(&raw const vka::vk)).vkGetInstanceProcAddr };
        let flow_pct = if flow > 0 { flow } else { 100 };
        // after the last use of the one before
        self.dll = run.dll.as_ref().and_then(|d| CString::new(d.path.as_str()).ok()).unwrap_or_default();
        let config = Config {
            gipa: gipa.map_or(null_mut(), |f| f as *mut c_void),
            dll_path: if run.dll.is_some() { self.dll.as_ptr() } else { null() },
            device_uuid: idp.deviceUUID,
            driver_uuid: idp.driverUUID,
            flow_scale: flow_pct as f32 / 100.0,
            performance: perf,
            generation_count: gens,
            shared_format: VK_FORMAT_R8G8B8A8_UNORM,
            hdr: 0,
            fp16: c_int::from(run.fp16),
        };
        let mut err = [0u8; 256];
        let (ep, en) = err_buf(&mut err);
        // SAFETY: null or a string.
        let no_dll = config.dll_path.is_null() || unsafe { *config.dll_path } == 0;
        if engine != Engine::Mako && no_dll {
            return Err("no Lossless.dll (the launcher looks in Documents/Emulation/bios, Switch2 and the app's files; or pick it in the launcher)".into());
        }
        let v2 = |backend, model_path| Config2 { struct_size: size_of::<Config2>() as u32, version: CONFIG_VERSION, backend, reserved: 0, config, model_path };
        let rc = if engine == Engine::Mako {
            let Some(init2) = api.init2 else {
                return Err("this libbloodframe.so has no MAKO-FG backend (bb_lsfg_init_v2)".into());
            };
            // SAFETY: as above.
            let model = unsafe { libc::getenv(c"DM_BF_MODEL".as_ptr()) };
            // SAFETY: getenv's result is null or a string.
            if model.is_null() || unsafe { *model } == 0 {
                return Err("no MAKO-FG model folder (DM_BF_MODEL: the model/ folder scripts/fetch_mako_model.py fetched and checked)".into());
            }
            // SAFETY: the structs match bb_lsfg.h.
            unsafe { init2(&v2(BACKEND_MAKO, model), &mut self.info, ep, en) }
        } else if engine == Engine::Lsfg4 {
            let Some(init2) = api.init2 else {
                return Err("this libbloodframe.so has no LSFG 4.0 backend (bb_lsfg_init_v2)".into());
            };
            // SAFETY: as above.
            unsafe { init2(&v2(BACKEND_LSFG4, null()), &mut self.info, ep, en) }
        } else {
            // SAFETY: as above.
            unsafe { (api.init)(&config, &mut self.info, ep, en) }
        };
        if rc != 0 {
            return Err(format!("Bloodframe did not start: {}", text(&err)));
        }
        self.running = Some(run);
        let (mut d, mut s) = ([0u8; 300], [0u8; 200]);
        if let Some(diag) = api.diag {
            let (p, n) = err_buf(&mut d);
            // SAFETY: a buffer and its length.
            unsafe { diag(p, n) };
        }
        if let Some(shader_set) = api.shader_set {
            let (p, n) = err_buf(&mut s);
            // SAFETY: as above.
            unsafe { shader_set(p, n) };
        }
        vlog!(
            "Bloodframe: {} backend, {gens} generated per real frame, flow {flow_pct}%{}; sync files {}; {}; {}",
            engine.name(),
            if perf != 0 { ", light model" } else { "" },
            if self.info.sync_fd_ok != 0 { "on" } else { "off (the library waits)" },
            text(&d),
            text(&s)
        );
        Ok(())
    }

    unsafe fn context(&mut self, api: &Api, e: VkExtent2D) -> Result<(), String> {
        if self.ctx >= 0 && self.extent.width == e.width && self.extent.height == e.height {
            return Ok(());
        }
        unsafe {
            self.context_free();
            let made = self.make_context(api, e);
            if made.is_err() {
                self.context_free();
            }
            made
        }
    }

    unsafe fn make_context(&mut self, api: &Api, e: VkExtent2D) -> Result<(), String> {
        // SAFETY (this body): the device is up; every handle goes into self at once, so context_free
        // releases a half-made context.
        unsafe {
            let dev = vka::v();
            let gens = self.running.as_ref().map_or(0, |r| r.gens) as usize;
            for i in 0..2 {
                self.inputs[i] = ahb_new(e, self.info.input_ahb_usage)
                    .ok_or_else(|| format!("input AHardwareBuffer {}x{} not allocated", e.width, e.height))?;
                ahb_image(api, dev, self.inputs[i], e, &mut self.in_img[i], &mut self.in_mem[i])
                    .map_err(|r| format!("input image import {r}"))?;
            }
            for i in 0..gens {
                let not_made = || format!("output {i} of {}x{} not made", e.width, e.height);
                self.outputs[i] = ahb_new(e, self.info.output_ahb_usage).ok_or_else(not_made)?;
                self.out_im[i] = out_image(api, dev, self.outputs[i], e, i).ok_or_else(not_made)?;
            }
            let mut err = [0u8; 256];
            let (ep, en) = err_buf(&mut err);
            self.ctx = (api.create)(
                self.inputs[0],
                self.inputs[1],
                self.outputs.as_ptr(),
                gens as u32,
                e.width,
                e.height,
                VK_FORMAT_R8G8B8A8_UNORM,
                ep,
                en,
            );
            if self.ctx < 0 {
                return Err(format!("Bloodframe context {}x{}: {}", e.width, e.height, text(&err)));
            }
            self.extent = e;
            vlog!("Bloodframe: context for {}x{}, {gens} outputs", e.width, e.height);
        }
        Ok(())
    }

    /// Counts a fault; true while it should still be logged (8 times per kind).
    fn say(&mut self, kind: usize) -> bool {
        self.errors[kind] = self.errors[kind].saturating_add(1);
        self.errors[kind] <= 8
    }

    unsafe fn make_slot(&mut self, dev: &Dev, k: usize) {
        // SAFETY: the device is up; the objects live as long as the process.
        unsafe {
            if self.pool.is_null() {
                let pi = VkCommandPoolCreateInfo {
                    flags: VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT,
                    queueFamilyIndex: dev.qf,
                    ..Default::default()
                };
                vka::vkCreateCommandPool(dev.dev, &pi, null(), &mut self.pool);
            }
            let ai = VkCommandBufferAllocateInfo {
                commandPool: self.pool,
                level: VK_COMMAND_BUFFER_LEVEL_PRIMARY,
                commandBufferCount: 1,
                ..Default::default()
            };
            let fi = VkFenceCreateInfo { flags: VK_FENCE_CREATE_SIGNALED_BIT, ..Default::default() };
            let s = &mut self.slots[k];
            vka::vkAllocateCommandBuffers(dev.dev, &ai, &mut s.cb);
            vka::vkAllocateCommandBuffers(dev.dev, &ai, &mut s.acb);
            vka::vkCreateFence(dev.dev, &fi, null(), &mut s.fence);
            vka::vkCreateFence(dev.dev, &fi, null(), &mut s.afence);
            s.sig = semaphore(dev, true);
            s.in_wait = semaphore(dev, false);
            for w in &mut s.out_wait {
                *w = semaphore(dev, false);
            }
        }
    }

    /// One game frame: the crop (x, y, w, h) of `src` (copied as it is when `copy`, else blitted) into
    /// the next input, then `ng` frames out of the library into `generated`. `fence`: the frame's
    /// timeline value. Takes over the caller's reference to `src`. Returns the frames generated; 0 on a
    /// failure (the game frame alone is shown).
    ///
    /// # Safety
    /// Present thread; `ready` succeeded; `src` is held; `generated` holds `ng` pointers.
    pub unsafe fn frame(
        &mut self,
        src: *mut Img,
        copy: bool,
        crop: [i32; 4],
        fence: u64,
        ng: usize,
        generated: *mut *mut Img,
    ) -> usize {
        let Some(Ok(api)) = self.api.filter(|_| self.ctx >= 0) else {
            // SAFETY: the caller's reference.
            unsafe { vka::vka_tex_drop(src) };
            return 0;
        };
        let [cx, cy, cw, ch] = crop;
        let gens = self.running.as_ref().map_or(0, |r| r.gens) as usize;
        let ng = ng.min(gens);
        let k = self.next as usize % RING;
        self.next = self.next.wrapping_add(1);
        // SAFETY (the rest): the device is up, the slot's objects are idle after the fence wait, and
        // every struct passed outlives its call.
        unsafe {
            let dev = vka::v();
            if self.slots[k].cb.is_null() {
                self.make_slot(dev, k);
            }
            let slot = self.slots[k];
            let fences = [slot.fence, slot.afence];
            vka::vkWaitForFences(dev.dev, 2, fences.as_ptr(), VK_TRUE, u64::MAX);
            if !slot.held.is_null() {
                vka::vka_tex_drop(slot.held);
                self.slots[k].held = null_mut();
            }
            vka::vkResetFences(dev.dev, 1, &slot.fence);
            let s = (self.presents & 1) as usize; // the input the library takes at this present
            let mut waits = [VkSemaphore::NULL; 2];
            let values = [fence, 0];
            let stages = [VK_PIPELINE_STAGE_ALL_COMMANDS_BIT; 2];
            let mut nw = 0;
            if fence != 0 {
                waits[nw] = dev.tl;
                nw += 1;
            }
            if self.in_done_fd[s] >= 0 {
                let fd = std::mem::replace(&mut self.in_done_fd[s], NO_FD);
                if sem_import(&api, dev, slot.in_wait, fd) {
                    waits[nw] = slot.in_wait;
                    nw += 1;
                }
            }
            let cb = slot.cb;
            vka::vkResetCommandBuffer(cb, 0);
            let bi = VkCommandBufferBeginInfo { flags: VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT, ..Default::default() };
            vka::vkBeginCommandBuffer(cb, &bi);
            // the replay's writes to the window texture, and earlier presents still reading the outputs
            barrier(cb);
            // the outputs the presents showed go back to the library
            for g in 0..gens {
                if self.out_host[g] {
                    own(dev, cb, (*self.out_im[g]).img, true, false);
                    self.out_host[g] = false;
                }
            }
            own(dev, cb, self.in_img[s], false, !self.in_used[s]);
            let from = (*src).img;
            if copy {
                let c = VkImageCopy {
                    srcSubresource: LAYER,
                    srcOffset: VkOffset3D { x: cx, y: cy, z: 0 },
                    dstSubresource: LAYER,
                    dstOffset: VkOffset3D::default(),
                    extent: VkExtent3D { width: cw as u32, height: ch as u32, depth: 1 },
                };
                vka::vkCmdCopyImage(cb, from, VK_IMAGE_LAYOUT_GENERAL, self.in_img[s], VK_IMAGE_LAYOUT_GENERAL, 1, &c);
            } else {
                let b = VkImageBlit {
                    srcSubresource: LAYER,
                    srcOffsets: [VkOffset3D { x: cx, y: cy, z: 0 }, VkOffset3D { x: cx + cw, y: cy + ch, z: 1 }],
                    dstSubresource: LAYER,
                    dstOffsets: [VkOffset3D::default(), VkOffset3D { x: cw, y: ch, z: 1 }],
                };
                vka::vkCmdBlitImage(cb, from, VK_IMAGE_LAYOUT_GENERAL, self.in_img[s], VK_IMAGE_LAYOUT_GENERAL, 1, &b, VK_FILTER_NEAREST);
            }
            own(dev, cb, self.in_img[s], true, false);
            vka::vkEndCommandBuffer(cb);
            let ti = VkTimelineSemaphoreSubmitInfo {
                waitSemaphoreValueCount: nw as u32,
                pWaitSemaphoreValues: values.as_ptr(),
                ..Default::default()
            };
            let si = VkSubmitInfo {
                pNext: (&raw const ti).cast(),
                waitSemaphoreCount: nw as u32,
                pWaitSemaphores: waits.as_ptr(),
                pWaitDstStageMask: stages.as_ptr(),
                commandBufferCount: 1,
                pCommandBuffers: &cb,
                signalSemaphoreCount: 1,
                pSignalSemaphores: &slot.sig,
                ..Default::default()
            };
            let r = dev.queue(|q| vka::vkQueueSubmit(q, 1, &si, slot.fence));
            self.slots[k].held = src;
            if r != VK_SUCCESS {
                if self.say(0) {
                    vred!("Bloodframe: input copy submission {r}");
                }
                return 0;
            }
            self.in_used[s] = true;
            let mut in_fd = NO_FD;
            let gi = VkSemaphoreGetFdInfoKHR {
                semaphore: slot.sig,
                handleType: VK_EXTERNAL_SEMAPHORE_HANDLE_TYPE_SYNC_FD_BIT,
                ..Default::default()
            };
            if (api.get_fd)(dev.dev, &gi, &mut in_fd) != VK_SUCCESS {
                // no sync file: wait for the copy here (-1 tells the library it is complete)
                vka::vkWaitForFences(dev.dev, 1, &slot.fence, VK_TRUE, u64::MAX);
                in_fd = NO_FD;
            }
            let mut po = PresentOut::default();
            let mut err = [0u8; 256];
            let (ep, en) = err_buf(&mut err);
            // the library owns in_fd from here
            if (api.present)(self.ctx, in_fd, ng as u32, &mut po, ep, en) != 0 {
                if self.say(1) {
                    vred!("Bloodframe: present: {}", text(&err));
                }
                return 0;
            }
            self.presents = self.presents.wrapping_add(1);
            self.in_done_fd[s] = po.batch_complete_fd;
            if ng == 0 {
                po.out_ready_fd.into_iter().filter(|&fd| fd >= 0).for_each(close);
                return 0;
            }
            // The outputs back on the game's queue before the presents after this one read them: their
            // ready sync files waited for on the GPU, their ownership taken back.
            let mut ow = [VkSemaphore::NULL; MAX_GENERATIONS];
            let ost = [VK_PIPELINE_STAGE_ALL_COMMANDS_BIT; MAX_GENERATIONS];
            let mut no = 0;
            for (g, fd) in po.out_ready_fd.into_iter().enumerate() {
                if fd < 0 {
                    continue;
                }
                if g >= ng {
                    close(fd);
                } else if sem_import(&api, dev, slot.out_wait[g], fd) {
                    ow[no] = slot.out_wait[g];
                    no += 1;
                }
            }
            vka::vkResetFences(dev.dev, 1, &slot.afence);
            let acb = slot.acb;
            vka::vkResetCommandBuffer(acb, 0);
            vka::vkBeginCommandBuffer(acb, &bi);
            for g in 0..ng {
                own(dev, acb, (*self.out_im[g]).img, false, false);
                self.out_host[g] = true;
            }
            barrier(acb);
            vka::vkEndCommandBuffer(acb);
            let ai = VkSubmitInfo {
                waitSemaphoreCount: no as u32,
                pWaitSemaphores: ow.as_ptr(),
                pWaitDstStageMask: ost.as_ptr(),
                commandBufferCount: 1,
                pCommandBuffers: &acb,
                ..Default::default()
            };
            let r = dev.queue(|q| vka::vkQueueSubmit(q, 1, &ai, slot.afence));
            if r != VK_SUCCESS {
                if self.say(2) {
                    vred!("Bloodframe: output acquire submission {r}");
                }
                return 0;
            }
            for g in 0..ng {
                generated.add(g).write(self.out_im[g]);
            }
        }
        ng
    }
}

const _: () = assert!(size_of::<AhbDesc>() == 40 && offset_of!(AhbDesc, usage) == 16);
