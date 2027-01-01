//! Starting the device (`vka_dev.c`): the driver, the instance, the one queue, the timeline that fences
//! submissions, and everything the rest of the replay reads about the device before it runs.
//!
//! [`init_once`] runs once, under [`INIT_MU`], on whichever thread asks first. It writes [`V`] and the
//! [`vk`] table and no thread reads either until it is done, so the whole of it is one straight line:
//! open the driver, make the instance, take the first physical device, choose the extensions and the
//! features, make the device, load its entries, then the hooks, the probes and the threads.
//!
//! Feature and extension choices follow the probe of android/spike: placed memory maps, buffer device
//! addresses, update-after-bind arrays, display timing.

use std::cell::UnsafeCell;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::mem::{transmute, zeroed};
use std::ptr::{addr_of, addr_of_mut, null, null_mut};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use super::auto::PLACED_ALIGN_MIN;
use super::exts::{self, Has};
use super::{hooks, probe};
use crate::gfx::enc::live::vka_enc_install;
use crate::gfx::fence::live::{vka_completion_start, vka_fault_enable};
use crate::gfx::floor::live::{vka_floor_adpf, vka_floor_kgsl, vka_kgsl_after, vka_kgsl_before};
use crate::gfx::gbar::live::vka_gbar_install;
use crate::gfx::submit::live::vka_tl_host_init;
use crate::gfx::vk::*;
use crate::gfx::vka::{self, dev::Dev, fns::{self, Fns}};
use crate::{vlog, vred};

unsafe extern "C" {
    fn vka_driver_open() -> *mut c_void; // gfx/driver.rs: DM_VK_DRIVER through libadrenotools, null for the system's
    fn vka_driver_tag() -> *const c_char; // gfx/driver.rs: a file-name-safe name of the custom driver, null for the system's
    fn vka_driver_notes(); // gfx/driver.rs: what driver_open did before the log was open
    fn vka_shader_pfb_hook(); // vka_shader.c: modules made from now on report their pool reads
    fn vka_tex_pfb_flags(); // vka_tex.c: the texture pool reads decided, and their buffers made
}

/// `vka_fns vk`: the entry points, zeroed as a C static is.
#[unsafe(no_mangle)]
pub static mut vk: Fns = const { unsafe { zeroed::<Fns>() } };

/// `vka_dev V`, with its queue lock made as a C mutex is.
#[unsafe(no_mangle)]
pub static mut V: Dev = Dev { qmu: UnsafeCell::new(libc::PTHREAD_MUTEX_INITIALIZER), ..const { unsafe { zeroed::<Dev>() } } };

/// 0 not tried, 1 up, -1 failed.
static STATE: AtomicI32 = AtomicI32::new(0);
/// One thread runs [`init_once`]; the others wait for it.
static INIT_MU: Mutex<()> = Mutex::new(());

fn lock(m: &Mutex<()>) -> MutexGuard<'_, ()> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `VK_API_VERSION_MAJOR` and its friends.
fn ver_major(v: u32) -> u32 {
    v >> 22 & 0x7f
}
fn ver_minor(v: u32) -> u32 {
    v >> 12 & 0x3ff
}
fn ver_patch(v: u32) -> u32 {
    v & 0xfff
}

/// C's `%#x`: `0` for zero, where Rust's `{:#x}` would print `0x0`.
fn hex(x: u64) -> String {
    if x == 0 {
        "0".to_owned()
    } else {
        format!("{x:#x}")
    }
}

/// C's `%s` of a yes / no.
fn yes(on: c_int) -> &'static str {
    if on != 0 {
        "yes"
    } else {
        "no"
    }
}

/// The exported alias in the log.
fn on(alias: c_int) -> &'static str {
    if alias != 0 { "on" } else { "unavailable" }
}

/// A Vulkan name field as text.
fn txt(a: &[c_char]) -> String {
    // SAFETY: a NUL-terminated array the driver filled, or all zero.
    unsafe { CStr::from_ptr(a.as_ptr()) }.to_string_lossy().into_owned()
}

/// `vka_fd_enabled` of vka_fd_alias.h: the exported alias is always tried when the extension is there.
fn fd_enabled() -> bool {
    true
}

/// `dlerror()` as text, or "(no message)".
fn dlerr() -> String {
    // SAFETY: dlerror's message is valid until the next dl call on this thread.
    let p = unsafe { libc::dlerror() };
    if p.is_null() {
        "(no message)".to_owned()
    } else {
        // SAFETY: a NUL-terminated C string dlerror made.
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

/// One entry point of the device by name, as `vkGetDeviceProcAddr` gives it.
fn dev_sym(name: &CStr) -> Option<PFN_vkVoidFunction> {
    // SAFETY: the device is made and outlives the lookup, and the table is filled before.
    let (v, f) = unsafe { (vka::v(), (*addr_of!(vk)).vkGetDeviceProcAddr) };
    // SAFETY: the device is made, and the entry follows the Vulkan rules of vkGetDeviceProcAddr.
    unsafe { f.and_then(|f| f(v.dev, name.as_ptr())) }
}

/// The device's queue family that is both graphics and compute, or [`u32::MAX`].
fn queue_family(qp: &[VkQueueFamilyProperties]) -> u32 {
    let both = VK_QUEUE_GRAPHICS_BIT | VK_QUEUE_COMPUTE_BIT;
    qp.iter().position(|q| q.queueFlags & both == both).map_or(u32::MAX, |i| i as u32)
}

/// The six scaled vertex formats the driver may or may not make as a vertex buffer.
const SCALED: [VkFormat; 6] = [
    VK_FORMAT_R8G8_USCALED,
    VK_FORMAT_R8G8B8A8_USCALED,
    VK_FORMAT_R16G16_SSCALED,
    VK_FORMAT_R16G16_USCALED,
    VK_FORMAT_R16G16B16A16_SSCALED,
    VK_FORMAT_R16G16B16A16_USCALED,
];

/// The device record while it is being filled. A borrow per use, never held over a call that reads V
/// itself: the probes, the hooks and the threads made here do.
fn dv() -> &'static mut Dev {
    // SAFETY: only init_once calls this, under INIT_MU, and each borrow ends with its statement.
    unsafe { &mut *addr_of_mut!(V) }
}

/// The whole of it: 1 when the device is up, 0 when no Vulkan is.
fn init_once() -> c_int {
    // DM_VK_DRIVER: a custom driver through libadrenotools (gfx/driver.rs); NULL = the system's
    // SAFETY: the driver is opened once per process and the handle stays valid.
    let mut lib = unsafe { vka_driver_open() };
    if lib.is_null() {
        lib = unsafe { libc::dlopen(c"libvulkan.so".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    }
    // SAFETY: lib is an open library, and a pointer dlsym gave is the function of that name.
    let gipa = if lib.is_null() {
        None
    } else {
        unsafe { transmute::<*mut c_void, Option<PFN_vkGetInstanceProcAddr>>(libc::dlsym(lib, c"vkGetInstanceProcAddr".as_ptr())) }
    };
    let Some(gipa) = gipa else {
        vred!("no libvulkan.so: {}", dlerr());
        return 0;
    };
    // SAFETY: gipa is vkGetInstanceProcAddr of this library, and the table is written here alone.
    unsafe {
        (*addr_of_mut!(vk)).vkGetInstanceProcAddr = Some(gipa);
        // through the driver's own lookup, not dlsym: a custom driver answers there
        fns::load_global(&mut *addr_of_mut!(vk), |name| gipa(VkInstance::NULL, name.as_ptr()));
    }

    let mut api = VK_API_VERSION_1_0;
    if unsafe { (*addr_of!(vk)).vkEnumerateInstanceVersion }.is_some() {
        // SAFETY: api outlives the call.
        unsafe { vka::vkEnumerateInstanceVersion(&mut api) };
    }
    if api < VK_API_VERSION_1_3 {
        vred!("Vulkan instance {}.{}: the replay needs 1.3", ver_major(api), ver_minor(api));
        return 0;
    }

    let mut ne = 0u32;
    // SAFETY: the first call only counts, the second fills ie.
    unsafe {
        vka::vkEnumerateInstanceExtensionProperties(null(), &mut ne, null_mut());
    }
    let mut ie = vec![VkExtensionProperties::default(); ne.max(1) as usize];
    // SAFETY: ne is at most ie's length, and ie outlives the call.
    unsafe {
        vka::vkEnumerateInstanceExtensionProperties(null(), &mut ne, ie.as_mut_ptr());
    }
    ie.truncate(ne as usize);
    let ihas = Has::from_props(&ie);
    let (iext, surface) = exts::instance(&ihas);
    dv().has_android_surface = surface as c_int;
    let inames: Vec<*const c_char> = iext.iter().map(|s| s.as_ptr()).collect();

    let ai = VkApplicationInfo {
        pApplicationName: c"nxnative".as_ptr(),
        pEngineName: c"nxnative".as_ptr(),
        apiVersion: if api >= VK_API_VERSION_1_4 { VK_API_VERSION_1_4 } else { VK_API_VERSION_1_3 },
        ..Default::default()
    };
    let ici = VkInstanceCreateInfo {
        pApplicationInfo: &ai,
        enabledExtensionCount: inames.len() as u32,
        ppEnabledExtensionNames: inames.as_ptr(),
        ..Default::default()
    };
    // SAFETY: ici, ai and inames outlive the call, and dv().inst is this thread's.
    let r = unsafe { vka::vkCreateInstance(&ici, null(), &mut dv().inst) };
    if r != 0 {
        vred!("vkCreateInstance {r}");
        return 0;
    }
    // SAFETY: the instance is made and outlives the lookups.
    unsafe { fns::load_instance(&mut *addr_of_mut!(vk), |name| vka::vkGetInstanceProcAddr(dv().inst, name.as_ptr())) };

    let mut npd = 1u32;
    let mut pd = [VkPhysicalDevice::NULL; 1];
    // SAFETY: pd holds one device and outlives the call.
    let n = unsafe { vka::vkEnumeratePhysicalDevices(dv().inst, &mut npd, pd.as_mut_ptr()) };
    if n < 0 || npd == 0 {
        vred!("no Vulkan physical device");
        return 0;
    }
    dv().pd = pd[0];
    // SAFETY: dv().props and dv().memp are this thread's.
    unsafe {
        vka::vkGetPhysicalDeviceProperties(dv().pd, &mut dv().props);
        vka::vkGetPhysicalDeviceMemoryProperties(dv().pd, &mut dv().memp);
    }
    if dv().props.apiVersion < VK_API_VERSION_1_3 {
        vred!(
            "device {} is Vulkan {}.{}: the replay needs 1.3",
            txt(&dv().props.deviceName),
            ver_major(dv().props.apiVersion),
            ver_minor(dv().props.apiVersion)
        );
        return 0;
    }

    let mut nq = 0u32;
    // SAFETY: the first call only counts, the second fills qp.
    unsafe {
        vka::vkGetPhysicalDeviceQueueFamilyProperties(dv().pd, &mut nq, null_mut());
    }
    let mut qp = vec![VkQueueFamilyProperties::default(); nq.max(1) as usize];
    // SAFETY: nq is at most qp's length, and qp outlives the call.
    unsafe {
        vka::vkGetPhysicalDeviceQueueFamilyProperties(dv().pd, &mut nq, qp.as_mut_ptr());
    }
    qp.truncate(nq as usize);
    dv().qf = queue_family(&qp);

    let mut pf = VkPhysicalDeviceFeatures::default();
    // SAFETY: pf outlives the call.
    unsafe { vka::vkGetPhysicalDeviceFeatures(dv().pd, &mut pf) };
    let sp = &dv().props.sparseProperties;
    let sparse_queue = dv().qf < nq && qp[dv().qf as usize].queueFlags & VK_QUEUE_SPARSE_BINDING_BIT != 0;
    vlog!(
        "sparse: binding {}, residency buffer {} image2D {} image3D {} aliased {}, standard 2D block shape {}, non-resident strict {}, address space {} MiB, sparse binding on queue family {}: {}; buffer / image granularity {}",
        pf.sparseBinding,
        pf.sparseResidencyBuffer,
        pf.sparseResidencyImage2D,
        pf.sparseResidencyImage3D,
        pf.sparseResidencyAliased,
        sp.residencyStandard2DBlockShape,
        sp.residencyNonResidentStrict,
        dv().props.limits.sparseAddressSpaceSize >> 20,
        dv().qf,
        if sparse_queue { "yes" } else { "no" },
        dv().props.limits.bufferImageGranularity,
    );
    // Sparse residency images need it all: binding on the replay's queue, 2D residency, the standard
    // block shape (NVN's 64 KB tiles) and strict non-resident reads (an unbound tile reads 0, as an
    // unmapped NVN page). The features are enabled with every other supported one below.
    dv().sparse_buf = (pf.sparseBinding != 0 && pf.sparseResidencyBuffer != 0 && sparse_queue) as c_int;
    dv().sparse_res = (pf.sparseBinding != 0 && pf.sparseResidencyImage2D != 0 && sp.residencyStandard2DBlockShape != 0 && sp.residencyNonResidentStrict != 0 && sparse_queue) as c_int;

    if dv().qf == u32::MAX {
        vred!("no graphics + compute queue family");
        return 0;
    }

    let mut nde = 0u32;
    // SAFETY: the first call only counts, the second fills de.
    unsafe {
        vka::vkEnumerateDeviceExtensionProperties(dv().pd, null(), &mut nde, null_mut());
    }
    let mut de = vec![VkExtensionProperties::default(); nde.max(1) as usize];
    // SAFETY: nde is at most de's length, and de outlives the call.
    unsafe {
        vka::vkEnumerateDeviceExtensionProperties(dv().pd, null(), &mut nde, de.as_mut_ptr());
    }
    de.truncate(nde as usize);
    let dhas = Has::from_props(&de);
    // The vendor's own extensions (tile properties, render pass transforms ...): what a tiler-specific
    // path could use.
    if let Some(q) = exts::vendor_line(&dhas) {
        vlog!("device extensions of the vendor:{q}");
    }
    // Bounded draw ranges come from the core when both sides are 1.4, else from VK_KHR_maintenance5.
    let c = exts::device(&dhas, api >= VK_API_VERSION_1_4 && dv().props.apiVersion >= VK_API_VERSION_1_4);
    dv().display_timing = c.display_timing as c_int;
    dv().bf = c.bf as c_int;
    dv().mem_budget = c.mem_budget as c_int;
    let dnames: Vec<*const c_char> = c.list.iter().map(|s| s.as_ptr()).collect();

    // Every feature the device has, but robustness and capture-replay (they cost and nothing needs
    // them); the shader side takes what it needs from the same device.
    //
    // The structures are linked by raw pointer: each one's pNext points at the next, so all are declared
    // before the first link and none is moved afterwards. A structure is linked only when its extension
    // is there, and each new one goes in front.
    let mut fmp = VkPhysicalDeviceMapMemoryPlacedFeaturesEXT::default();
    let mut fm5 = VkPhysicalDeviceMaintenance5Features::default();
    let mut fvin = VkPhysicalDeviceVertexInputDynamicStateFeaturesEXT::default();
    let mut frob = VkPhysicalDeviceRobustness2FeaturesKHR::default();
    let mut fi8 = VkPhysicalDeviceIndexTypeUint8Features::default();
    let mut fdiv = VkPhysicalDeviceVertexAttributeDivisorFeatures::default();
    let mut fgpl = VkPhysicalDeviceGraphicsPipelineLibraryFeaturesEXT::default();
    let mut ffault = VkPhysicalDeviceFaultFeaturesEXT::default();
    let mut ffbl = VkPhysicalDeviceAttachmentFeedbackLoopLayoutFeaturesEXT::default();
    let mut ffbd = VkPhysicalDeviceAttachmentFeedbackLoopDynamicStateFeaturesEXT::default();
    let mut ficc = VkPhysicalDeviceImageCompressionControlFeaturesEXT::default();
    let mut fph = VkPhysicalDeviceQueuePerfHintFeaturesQCOM::default();
    let mut chain: *mut c_void = if c.placed { addr_of_mut!(fmp).cast() } else { null_mut() };
    macro_rules! link {
        ($on:expr, $st:expr) => {
            if $on {
                // SAFETY: $st is a local that outlives the call, and chain points at an earlier one.
                unsafe {
                    (*addr_of_mut!($st)).pNext = chain;
                    chain = addr_of_mut!($st).cast();
                }
            }
        };
    }
    link!(c.x_vin, fvin);
    link!(c.x_rob.is_some(), frob);
    link!(c.x_i8.is_some(), fi8);
    link!(c.x_div.is_some(), fdiv);
    link!(c.x_ph, fph);
    link!(c.x_gpl, fgpl);
    link!(c.x_fault, ffault);
    link!(c.core_m5 || c.x_m5, fm5);
    link!(c.x_fbl, ffbl);
    link!(c.x_fbl, ffbd);
    link!(c.x_icc, ficc);
    let mut f13 = VkPhysicalDeviceVulkan13Features { pNext: chain, ..Default::default() };
    let mut f12 = VkPhysicalDeviceVulkan12Features { pNext: addr_of_mut!(f13).cast(), ..Default::default() };
    let mut f11 = VkPhysicalDeviceVulkan11Features { pNext: addr_of_mut!(f12).cast(), ..Default::default() };
    let mut f2 = VkPhysicalDeviceFeatures2 { pNext: addr_of_mut!(f11).cast(), ..Default::default() };
    // SAFETY: f2 and the whole chain outlive the call, and the driver writes through their addresses.
    unsafe { vka::vkGetPhysicalDeviceFeatures2(dv().pd, &mut f2) };

    f2.features.robustBufferAccess = 0;
    f13.robustImageAccess = 0;
    f12.bufferDeviceAddressCaptureReplay = 0;
    f12.bufferDeviceAddressMultiDevice = 0;
    frob.robustBufferAccess2 = 0;
    frob.robustImageAccess2 = 0; // only nullDescriptor: unbound slots read a null descriptor
    ffault.deviceFaultVendorBinary = 0;
    vka_fault_enable((c.x_fault && ffault.deviceFault != 0) as c_int); // (the vendor's binary dump: not read)

    dv().push_desc = c.x_push as c_int;
    dv().vin_dyn = (c.x_vin && fvin.vertexInputDynamicState != 0) as c_int;
    dv().null_desc = (c.x_rob.is_some() && frob.nullDescriptor != 0) as c_int;
    dv().idx8 = (c.x_i8.is_some() && fi8.indexTypeUint8 != 0) as c_int;
    dv().divisor = (c.x_div.is_some() && fdiv.vertexAttributeInstanceRateDivisor != 0) as c_int;
    dv().logic_op = f2.features.logicOp as c_int;
    dv().dual_src = f2.features.dualSrcBlend as c_int;
    dv().geom = f2.features.geometryShader as c_int;
    dv().depth_clamp = f2.features.depthClamp as c_int;
    dv().fill_lines = f2.features.fillModeNonSolid as c_int;
    dv().depth_bias_clamp = f2.features.depthBiasClamp as c_int;
    dv().multi_vp = f2.features.multiViewport as c_int;
    dv().a2c = 1;
    dv().vstores = f2.features.vertexPipelineStoresAndAtomics as c_int;
    dv().fstores = f2.features.fragmentStoresAndAtomics as c_int;
    if f12.timelineSemaphore == 0 || f13.dynamicRendering == 0 {
        vred!("the device lacks timeline semaphores ({}) or dynamic rendering ({})", f12.timelineSemaphore, f13.dynamicRendering);
        return 0;
    }
    dv().fb_loop = (c.x_fbl && ffbl.attachmentFeedbackLoopLayout != 0 && ffbd.attachmentFeedbackLoopDynamicState != 0) as c_int;
    dv().comp_ctl = (c.x_icc && ficc.imageCompressionControl != 0) as c_int;
    dv().imageless = f12.imagelessFramebuffer as c_int; // (enabled with the rest of f12)
    dv().draw_count = f12.drawIndirectCount as c_int;
    dv().minmax = f12.samplerFilterMinmax as c_int; // (enabled with the rest of f12)
    dv().bda = f12.bufferDeviceAddress as c_int;
    dv().uab = (f12.descriptorBindingSampledImageUpdateAfterBind != 0 && f12.descriptorBindingPartiallyBound != 0 && f12.runtimeDescriptorArray != 0) as c_int;
    dv().placed = (c.placed && fmp.memoryMapPlaced != 0) as c_int;
    dv().placed_range = (c.placed && fmp.memoryMapRangePlaced != 0) as c_int;
    dv().unmap_reserve = (c.placed && fmp.memoryUnmapReserve != 0) as c_int;

    let prio = 1f32;
    let qci = VkDeviceQueueCreateInfo { queueFamilyIndex: dv().qf, queueCount: 1, pQueuePriorities: &prio, ..Default::default() };
    let dci = VkDeviceCreateInfo {
        pNext: addr_of_mut!(f2).cast(),
        queueCreateInfoCount: 1,
        pQueueCreateInfos: &qci,
        enabledExtensionCount: dnames.len() as u32,
        ppEnabledExtensionNames: dnames.as_ptr(),
        ..Default::default()
    };
    // The kernel contexts the device's queue gets (the KGSL floor below).
    vka_kgsl_before(c.x_ph as c_int);
    // SAFETY: dci, qci, prio and dnames outlive the call, and dv().dev is this thread's.
    let r = unsafe { vka::vkCreateDevice(dv().pd, &dci, null(), &mut dv().dev) };
    if r != 0 {
        vred!("vkCreateDevice {r}");
        return 0;
    }
    // SAFETY: the device is made and outlives the lookups.
    unsafe { fns::load_device(&mut *addr_of_mut!(vk), |name| vka::vkGetDeviceProcAddr(dv().dev, name.as_ptr())) };

    // Bounded draw ranges: the KHR entry, or the core one when maintenance5 is in the core.
    if fm5.maintenance5 == 0 {
        unsafe { (*addr_of_mut!(vk)).vkCmdBindIndexBuffer2KHR = None };
    } else if c.core_m5 {
        // SAFETY: vkCmdBindIndexBuffer2 is that entry's own type.
        let p = dev_sym(c"vkCmdBindIndexBuffer2").map(|p| unsafe { transmute::<PFN_vkVoidFunction, PFN_vkCmdBindIndexBuffer2KHR>(p) });
        unsafe { (*addr_of_mut!(vk)).vkCmdBindIndexBuffer2KHR = p };
    }
    vlog!(
        "bounded index buffer bindings: {}",
        if unsafe { (*addr_of!(vk)).vkCmdBindIndexBuffer2KHR }.is_some() {
            if c.core_m5 { "core 1.4" } else { "KHR_maintenance5" }
        } else {
            "unavailable"
        }
    );
    if dv().fb_loop != 0 && unsafe { (*addr_of!(vk)).vkCmdSetAttachmentFeedbackLoopEnableEXT }.is_none() {
        dv().fb_loop = 0;
    }
    vlog!(
        "attachment feedback loops (VK_EXT_attachment_feedback_loop_layout + _dynamic_state): {}",
        if dv().fb_loop != 0 {
            "on: a draw sampling its own attachment says so"
        } else if c.x_fbl {
            "extensions without the features"
        } else {
            "not on this device"
        }
    );

    hooks::vka_fp_wrap();
    // SAFETY: the device's entries are loaded, and the hook only replaces one of them.
    unsafe { vka_shader_pfb_hook() }; // (over the FPCR wrapper: the module it makes is the rewritten one)

    // vkMapMemory2 and vkUnmapMemory2 are core in 1.4, under another name.
    if unsafe { (*addr_of!(vk)).vkMapMemory2KHR }.is_none() {
        // SAFETY: vkMapMemory2 is that entry's own type.
        let p = dev_sym(c"vkMapMemory2").map(|p| unsafe { transmute::<PFN_vkVoidFunction, PFN_vkMapMemory2KHR>(p) });
        unsafe { (*addr_of_mut!(vk)).vkMapMemory2KHR = p };
    }
    if unsafe { (*addr_of!(vk)).vkUnmapMemory2KHR }.is_none() {
        // SAFETY: vkUnmapMemory2 is that entry's own type.
        let p = dev_sym(c"vkUnmapMemory2").map(|p| unsafe { transmute::<PFN_vkVoidFunction, PFN_vkUnmapMemory2KHR>(p) });
        unsafe { (*addr_of_mut!(vk)).vkUnmapMemory2KHR = p };
    }
    if unsafe { (*addr_of!(vk)).vkMapMemory2KHR }.is_none() || unsafe { (*addr_of!(vk)).vkUnmapMemory2KHR }.is_none() {
        dv().placed = 0;
        dv().placed_range = 0;
    }
    // A driver that has the placed map but does not advertise it (Qualcomm 512.863 on the Adreno 740:
    // the strings and vkMapMemory2 are in the driver, the extension is not reported and cannot be
    // enabled): try one placed map of a small allocation at a reserved address; when it lands there, use
    // placed maps without enabling the extension (whole allocations only, no unmap-reserve).
    if dv().placed == 0 && unsafe { (*addr_of!(vk)).vkMapMemory2KHR }.is_some() && unsafe { (*addr_of!(vk)).vkUnmapMemory2KHR }.is_some() {
        dv().placed = probe::vka_placed_probe();
    }
    if dv().placed == 0 && c.x_fd && fd_enabled() {
        let mut why = [0 as c_char; 160];
        dv().fd_alias = probe::vka_fd_probe_dev(why.as_mut_ptr(), why.len());
        vlog!("exported guest memory alias: {} ({}; DM_VK_FD_ALIAS=0: off)", on(dv().fd_alias), txt(&why));
    }
    // SAFETY: dv().q is this thread's.
    unsafe { vka::vkGetDeviceQueue(dv().dev, dv().qf, 0, &mut dv().q) };
    if c.x_ph && fph.queuePerfHint != 0 {
        dv().perf_hint = dev_sym(c"vkQueueSetPerfHintQCOM").map_or(null_mut(), |p| unsafe { transmute::<PFN_vkVoidFunction, *mut c_void>(p) });
    }
    vlog!(
        "GPU clock floor (VK_QCOM_queue_perf_hint): {}",
        if !dv().perf_hint.is_null() { "available" } else if c.x_ph { "extension without the feature" } else { "not on this device" }
    );
    vka_kgsl_after((!dv().perf_hint.is_null()) as c_int);
    if dv().perf_hint.is_null() && vka_floor_kgsl() == 0 {
        vlog!(
            "GPU clock floor through ADPF: {}",
            if vka_floor_adpf() != 0 { "each frame's span and GPU time reported against the game's shortest period" } else { "off" }
        );
    }

    // The property chain: the same rule as the features, each structure linked only when its extension
    // is there. V.props was filled before; only timestampPeriod changes below.
    let mut pmp = VkPhysicalDeviceMapMemoryPlacedPropertiesEXT::default();
    let mut p13 = VkPhysicalDeviceVulkan13Properties { pNext: if c.placed { addr_of_mut!(pmp).cast() } else { null_mut() }, ..Default::default() };
    let mut p11 = VkPhysicalDeviceVulkan11Properties { pNext: addr_of_mut!(p13).cast(), ..Default::default() };
    let mut ppd = VkPhysicalDevicePushDescriptorPropertiesKHR { pNext: addr_of_mut!(p11).cast(), ..Default::default() };
    let mut pm3 = VkPhysicalDeviceMaintenance3Properties { pNext: if dv().push_desc != 0 { addr_of_mut!(ppd).cast() } else { addr_of_mut!(p11).cast() }, ..Default::default() };
    let mut pgpl = VkPhysicalDeviceGraphicsPipelineLibraryPropertiesEXT { pNext: addr_of_mut!(pm3).cast(), ..Default::default() };
    let mut pdr = VkPhysicalDeviceDriverProperties { pNext: if c.x_gpl { addr_of_mut!(pgpl).cast() } else { addr_of_mut!(pm3).cast() }, ..Default::default() };
    let mut p2 = VkPhysicalDeviceProperties2 { pNext: addr_of_mut!(pdr).cast(), ..Default::default() };
    // SAFETY: p2 and the whole chain outlive the call.
    unsafe { vka::vkGetPhysicalDeviceProperties2(dv().pd, &mut p2) };
    vlog!(
        "driver: {} ({}), driver ID {}, conformance {}.{}.{}.{}, driver version {}; {}",
        txt(&pdr.driverName),
        txt(&pdr.driverInfo),
        pdr.driverID as i32,
        pdr.conformanceVersion.major,
        pdr.conformanceVersion.minor,
        pdr.conformanceVersion.subminor,
        pdr.conformanceVersion.patch,
        hex(dv().props.driverVersion as u64),
        // SAFETY: the tag is a static string of the driver that was opened.
        if unsafe { vka_driver_tag() }.is_null() { "the system's" } else { "custom (DM_VK_DRIVER)" },
    );
    dv().driver_id = pdr.driverID as c_int;
    // DM_VK_TU_FLUSHALL=1 (a game option) has the launcher put TU_DEBUG=flushall in the environment
    // (GameActivity.settingsEnv): say what Turnip got.
    if std::env::var_os("DM_VK_TU_FLUSHALL").is_some() && dv().driver_id == VK_DRIVER_ID_MESA_TURNIP as c_int {
        vlog!("DM_VK_TU_FLUSHALL: TU_DEBUG={}", std::env::var("TU_DEBUG").unwrap_or_else(|_| "(unset)".to_owned()));
    }
    // PurpleVK T30 reports 30.2 MHz on this A650, but its timestamp queries read the 19.2 MHz
    // always-on counter (measured against CLOCK_MONOTONIC).
    if dv().driver_id == VK_DRIVER_ID_MESA_TURNIP as c_int
        && dv().props.driverVersion == 0x06802063
        && txt(&pdr.driverInfo).contains("git-62ac221a33")
        && txt(&dv().props.deviceName).contains("Adreno (TM) 650")
        && dv().props.limits.timestampPeriod == 33.112583160
    {
        dv().props.limits.timestampPeriod = 1000000000.0f32 / 19200000.0f32;
        vlog!("GPU timestamps: corrected PurpleVK T30 Adreno 650 period to {:.2} ns", dv().props.limits.timestampPeriod);
    }
    dv().gpl = (c.x_gpl && fgpl.graphicsPipelineLibrary != 0 && pgpl.graphicsPipelineLibraryFastLinking != 0) as c_int;
    vlog!(
        "graphics pipeline libraries: {}",
        if dv().gpl != 0 {
            "on (a pipeline the cache lacks is linked from stage libraries, the optimized one is made in the background)"
        } else if !c.x_gpl {
            "not on this device"
        } else if fgpl.graphicsPipelineLibrary == 0 {
            "extension without the feature"
        } else {
            "no fast linking"
        }
    );
    dv().placed_align = if pmp.minPlacedMemoryMapAlignment != 0 { pmp.minPlacedMemoryMapAlignment } else { PLACED_ALIGN_MIN as u64 };
    dv().max_alloc = pm3.maxMemoryAllocationSize;
    dv().max_push = if dv().push_desc != 0 { ppd.maxPushDescriptors } else { 0 };
    let stage = |bit| if p11.subgroupSupportedStages & bit != 0 { "yes" } else { "NO" };
    vlog!(
        "subgroups: size {}, stages {} (geometry {}, fragment {}, vertex {}), operations {}, quad operations in all stages {}, required size stages {}",
        p11.subgroupSize,
        hex(p11.subgroupSupportedStages as u64),
        stage(VK_SHADER_STAGE_GEOMETRY_BIT),
        stage(VK_SHADER_STAGE_FRAGMENT_BIT),
        stage(VK_SHADER_STAGE_VERTEX_BIT),
        hex(p11.subgroupSupportedOperations as u64),
        if p11.subgroupQuadOperationsInAllStages != 0 { "yes" } else { "no" },
        hex(p13.requiredSubgroupSizeStages as u64),
    );
    dv().subgroup_stages = p11.subgroupSupportedStages;
    dv().subgroup_quad = (p11.subgroupSupportedOperations & VK_SUBGROUP_FEATURE_QUAD_BIT != 0) as c_int;
    dv().cache_ctl = f13.pipelineCreationCacheControl as c_int;
    dv().subgroup_req_stages = if f13.subgroupSizeControl != 0 { p13.requiredSubgroupSizeStages } else { 0 };
    dv().subgroup_size = p11.subgroupSize;
    dv().subgroup_min = if p13.minSubgroupSize != 0 { p13.minSubgroupSize } else { p11.subgroupSize };
    dv().subgroup_max = if p13.maxSubgroupSize != 0 { p13.maxSubgroupSize } else { p11.subgroupSize };

    // vkCmdPushDescriptorSet is core in 1.4, under another name.
    if unsafe { (*addr_of!(vk)).vkCmdPushDescriptorSetKHR }.is_none() {
        // SAFETY: vkCmdPushDescriptorSet is that entry's own type.
        let p = dev_sym(c"vkCmdPushDescriptorSet").map(|p| unsafe { transmute::<PFN_vkVoidFunction, PFN_vkCmdPushDescriptorSetKHR>(p) });
        unsafe { (*addr_of_mut!(vk)).vkCmdPushDescriptorSetKHR = p };
    }
    if unsafe { (*addr_of!(vk)).vkCmdPushDescriptorSetKHR }.is_none() {
        dv().push_desc = 0;
        dv().max_push = 0;
    }
    if unsafe { (*addr_of!(vk)).vkCmdSetVertexInputEXT }.is_none() {
        dv().vin_dyn = 0;
    }
    dv().qcom_old = hooks::vka_qcom_is_old(dv().driver_id, dv().props.driverVersion);
    // VK_EXT_vertex_input_dynamic_state on Qualcomm's own driver before 512.800: the Adreno 740's
    // 512.676.53 (AYN Thor) draws skinned characters as long spikes with the vertex input set per draw;
    // 512.800 (Adreno 830), 512.863 and Turnip draw them correctly, and so does 512.676 with the vertex
    // input in the pipeline (the path of a device without the extension), which it gets here.
    if dv().vin_dyn != 0 {
        if dv().qcom_old != 0 {
            dv().vin_dyn = 0;
        }
        if dv().vin_dyn == 0 {
            vlog!("vertex input dynamic state: off (Qualcomm driver before 512.800), the vertex input goes into the pipeline");
        }
    }
    // USCALED / SSCALED vertex formats on Qualcomm's own driver: they fetch the integer format and
    // convert in the shader. The line below records what the driver reports.
    dv().vin_scaled_cvt = (dv().driver_id == VK_DRIVER_ID_QUALCOMM_PROPRIETARY as c_int) as c_int;
    let mut no = 0;
    for f in SCALED {
        let mut fp = VkFormatProperties::default();
        // SAFETY: fp outlives the call.
        unsafe { vka::vkGetPhysicalDeviceFormatProperties(dv().pd, f, &mut fp) };
        no += (fp.bufferFeatures & VK_FORMAT_FEATURE_VERTEX_BUFFER_BIT == 0) as i32;
    }
    vlog!(
        "scaled vertex formats: the driver lists {no} of {} without VERTEX_BUFFER; {}",
        SCALED.len() as u32,
        if dv().vin_scaled_cvt != 0 { "fetched as integers and converted in the vertex shader" } else { "used as they are" },
    );

    // The order of the installs matters: the descriptor lock before the encoder takes the push entry,
    // then the encoder, then gbar on top of it.
    // SAFETY: a NUL-terminated C string the driver filled.
    hooks::vka_desc_lock_install(pdr.driverName.as_ptr());
    crate::gfx::perf::passes::install(); // under the encoder: where the driver is called
    vka_enc_install();
    vka_gbar_install(); // on top of the encoder: sees every work command the replay records
    let lim = &dv().props.limits;
    dv().ub_align = if lim.minUniformBufferOffsetAlignment != 0 { lim.minUniformBufferOffsetAlignment } else { 256 };
    dv().sb_align = if lim.minStorageBufferOffsetAlignment != 0 { lim.minStorageBufferOffsetAlignment } else { 256 };
    // Texture pool reads decided (and their buffers made) here, before any module is made, so no
    // module's hook makes them under a caller's lock.
    // SAFETY: the device's entries are loaded.
    unsafe { vka_tex_pfb_flags() };
    dv().ub_range = lim.maxUniformBufferRange as u64;
    dv().sb_range = lim.maxStorageBufferRange as u64;
    dv().max_vin_bindings = lim.maxVertexInputBindings;

    let hv = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
    let dev_local = VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT;
    // SAFETY: dv().memp is filled and nothing writes it after.
    dv().guest_type = unsafe { hooks::vka_mem_type(!0, hv | dev_local | VK_MEMORY_PROPERTY_HOST_CACHED_BIT, 0) };
    if dv().guest_type == u32::MAX {
        dv().guest_type = unsafe { hooks::vka_mem_type(!0, hv | VK_MEMORY_PROPERTY_HOST_CACHED_BIT, 0) };
    }
    if dv().guest_type == u32::MAX {
        dv().guest_type = unsafe { hooks::vka_mem_type(!0, hv, 0) };
    }
    // An advertised placed-map feature can still reject guest pool remaps (PanVK).
    if c.placed && dv().placed != 0 {
        let mut why = [0 as c_char; 160];
        dv().placed = probe::vka_guest_placed_probe(why.as_mut_ptr(), why.len());
        vlog!("guest placed memory: {}", txt(&why));
        if dv().placed == 0 {
            dv().placed_range = 0;
            dv().unmap_reserve = 0;
            if c.x_fd && fd_enabled() {
                dv().fd_alias = probe::vka_fd_probe_dev(why.as_mut_ptr(), why.len());
                vlog!("exported guest memory alias: {} ({})", on(dv().fd_alias), txt(&why));
            }
        }
    }
    dv().upload_type = dv().guest_type;
    dv().local_type = unsafe { hooks::vka_mem_type(!0, dev_local, 0) };

    let mut st = VkSemaphoreTypeCreateInfo { semaphoreType: VK_SEMAPHORE_TYPE_TIMELINE, ..Default::default() };
    let sci = VkSemaphoreCreateInfo { pNext: addr_of_mut!(st).cast(), ..Default::default() };
    // SAFETY: sci and st outlive the call, and dv().tl is this thread's.
    let r = unsafe { vka::vkCreateSemaphore(dv().dev, &sci, null(), &mut dv().tl) };
    if r != 0 {
        vred!("timeline semaphore {r}");
        return 0;
    }
    // SAFETY: the timeline semaphore is made, and the thread it makes reads V after this.
    unsafe { vka_tl_host_init() };
    if vka_completion_start() == 0 {
        return 0;
    }
    vlog!(
        "device {}, Vulkan {}.{}.{}, driver {}; placed maps {} (range {}, alignment {}), buffer device address {}, update-after-bind {}, display timing {}; guest memory type {} ({}), max allocation {} MiB, at most {} allocations",
        txt(&dv().props.deviceName),
        ver_major(dv().props.apiVersion),
        ver_minor(dv().props.apiVersion),
        ver_patch(dv().props.apiVersion),
        hex(dv().props.driverVersion as u64),
        yes(dv().placed),
        yes(dv().placed_range),
        dv().placed_align,
        yes(dv().bda),
        yes(dv().uab),
        yes(dv().display_timing),
        dv().guest_type,
        hex(if dv().guest_type < 32 { dv().memp.memoryTypes[dv().guest_type as usize].propertyFlags as u64 } else { 0 }),
        dv().max_alloc >> 20,
        dv().props.limits.maxMemoryAllocationCount,
    ); // (images take one allocation each: the game ran out of them)
    vlog!(
        "draw path: push descriptors {} ({}), vertex input dynamic state {}, null descriptors {}, 8-bit indices {}, instance divisors {}, logic op {}, dual source {}, geometry {}; uniform alignment {} (range {}), storage alignment {}, subgroups {} ({}-{})",
        yes(dv().push_desc),
        dv().max_push,
        yes(dv().vin_dyn),
        yes(dv().null_desc),
        yes(dv().idx8),
        yes(dv().divisor),
        yes(dv().logic_op),
        yes(dv().dual_src),
        yes(dv().geom),
        dv().ub_align,
        dv().ub_range,
        dv().sb_align,
        dv().subgroup_size,
        dv().subgroup_min,
        dv().subgroup_max,
    );
    // What driver_open did before the log was open (the Turnip UBWC hint).
    // SAFETY: the driver was opened by this call.
    unsafe { vka_driver_notes() };
    if dv().placed == 0 && dv().fd_alias == 0 {
        vred!("no placed maps or exported guest memory alias: guest memory stays anonymous and the GPU sees no memory pool");
    }
    if !c.swap {
        vred!("no VK_KHR_swapchain: nothing is presented");
    }
    crate::gfx::tex::init();
    // SAFETY: the device is up and its entries are loaded.
    crate::gfx::present::live::vka_present_init();
    1
}

/// 1 when the device is up (idempotent, any thread); 0 when there is no Vulkan.
#[unsafe(no_mangle)]
pub extern "C" fn vka_init() -> c_int {
    if STATE.load(Ordering::Acquire) != 0 {
        return (STATE.load(Ordering::Acquire) > 0) as c_int;
    }
    let _g = lock(&INIT_MU);
    // With the host's FPCR: the driver compiles at device creation, and the threads it makes here
    // inherit this thread's FPCR (often a game thread's).
    if STATE.load(Ordering::Relaxed) == 0 {
        let f = hooks::vka_fp_host(null());
        STATE.store(if init_once() != 0 { 1 } else { -1 }, Ordering::Release);
        hooks::vka_fp_back(f);
    }
    (STATE.load(Ordering::Acquire) > 0) as c_int
}

/// Whether the device is up.
#[unsafe(no_mangle)]
pub extern "C" fn vka_ok() -> c_int {
    (STATE.load(Ordering::Acquire) > 0) as c_int
}
