//! The launcher's device check (`vka_readiness.c`): what the device and the driver the game would run on
//! report, for the launcher to compare with the host's own needs and the game profile's req rows.
//!
//! Its own instance and a temporary device, made and destroyed here: it must not touch the replay's `vk`
//! table or `V`. A key the driver does not report is simply absent, and the profiles read it as missing.

use std::ffi::{c_char, c_int, c_void};
use std::ptr::{addr_of, addr_of_mut, null, null_mut};

use super::facts::{self, Buf, Facts, Limits};
use super::probe;
use crate::gfx::vk::*;
use crate::gfx::vka::Fns;

unsafe extern "C" {
    // gfx/driver.rs: DM_VK_DRIVER through libadrenotools, null for the system's; and a file-name-safe
    // name of the custom driver, null for the system's.
    fn vka_driver_open() -> *mut c_void;
    fn vka_driver_tag() -> *const c_char;
}

/// The instance-level entry points, looked up through the loader's `vkGetInstanceProcAddr`.
struct Api {
    destroy_instance: Option<PFN_vkDestroyInstance>,
    enumerate_physical_devices: Option<PFN_vkEnumeratePhysicalDevices>,
    get_physical_device_properties: Option<PFN_vkGetPhysicalDeviceProperties>,
    get_physical_device_properties2: Option<PFN_vkGetPhysicalDeviceProperties2>,
    get_physical_device_features2: Option<PFN_vkGetPhysicalDeviceFeatures2>,
    get_physical_device_memory_properties: Option<PFN_vkGetPhysicalDeviceMemoryProperties>,
    get_physical_device_queue_family_properties: Option<PFN_vkGetPhysicalDeviceQueueFamilyProperties>,
    enumerate_device_extension_properties: Option<PFN_vkEnumerateDeviceExtensionProperties>,
    get_physical_device_image_format_properties: Option<PFN_vkGetPhysicalDeviceImageFormatProperties>,
    get_physical_device_sparse_image_format_properties: Option<PFN_vkGetPhysicalDeviceSparseImageFormatProperties>,
    get_physical_device_format_properties: Option<PFN_vkGetPhysicalDeviceFormatProperties>,
    get_physical_device_external_buffer_properties: Option<PFN_vkGetPhysicalDeviceExternalBufferProperties>,
}

/// What the placed probe answered, and the fd alias probe's.
struct Probe {
    /// The probe got as far as mapping: its `map2Available` line was written.
    ran: bool,
    map2_available: bool,
    ok: bool,
    why: String,
    fd_tried: bool,
    fd_alias: bool,
    fd_why: String,
}

/// The facts as `key=value` lines.
pub fn report() -> String {
    let mut text = vec![0u8; 16384];
    // SAFETY: a buffer of that many bytes.
    unsafe { write_report(text.as_mut_ptr().cast(), text.len() as c_int) };
    let n = text.iter().position(|&b| b == 0).unwrap_or(text.len());
    String::from_utf8_lossy(&text[..n]).into_owned()
}

/// # Safety
/// `buf` holds `n` bytes.
unsafe fn write_report(buf: *mut c_char, n: c_int) -> c_int {
    if buf.is_null() || n < 64 {
        return -1;
    }
    let mut o = Buf::new(buf.cast::<u8>(), n as usize);
    // The custom driver when DM_VK_DRIVER names one, else the system's libvulkan.so. Opened once per
    // process: the replay gets the same library.
    let mut lib = unsafe { vka_driver_open() };
    if lib.is_null() {
        // SAFETY: a library name; the handle is kept for the process's life by the symbol taken from it.
        lib = unsafe { libc::dlopen(c"libvulkan.so".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    }
    // SAFETY: a symbol of an open library, or null.
    // (never with a null library: that is RTLD_DEFAULT, every library of the process)
    let gipa = if lib.is_null() { null_mut() } else { unsafe { libc::dlsym(lib, c"vkGetInstanceProcAddr".as_ptr().cast()) } };
    if gipa.is_null() {
        o.put("error=no Vulkan library (libvulkan.so)\n");
        return 1;
    }
    // SAFETY: dlsym answered the loader's own entry.
    let gipa: PFN_vkGetInstanceProcAddr = unsafe { std::mem::transmute(gipa) };
    o.put_str("driver.custom", &cstr_of(unsafe { vka_driver_tag() }));
    // The two instance-level entries the C takes before it has an instance.
    let create_instance = sym::<PFN_vkCreateInstance>(gipa, VkInstance::NULL, c"vkCreateInstance");
    let mut api_version = VK_API_VERSION_1_0;
    if let Some(f) = sym::<PFN_vkEnumerateInstanceVersion>(gipa, VkInstance::NULL, c"vkEnumerateInstanceVersion") {
        // SAFETY: an out parameter.
        unsafe { f(&mut api_version) };
    }
    o.put_ver("vk.instance", api_version);
    let Some(create_instance) = create_instance else {
        o.put("error=no vkCreateInstance\n");
        return 1;
    };
    let app = VkApplicationInfo {
        pApplicationName: c"nxnative readiness".as_ptr(),
        pEngineName: c"nxnative".as_ptr(),
        apiVersion: if api_version >= VK_API_VERSION_1_3 {
            VK_API_VERSION_1_3
        } else if api_version >= VK_API_VERSION_1_1 {
            VK_API_VERSION_1_1
        } else {
            VK_API_VERSION_1_0
        },
        ..Default::default()
    };
    let ici = VkInstanceCreateInfo { pApplicationInfo: addr_of!(app), ..Default::default() };
    let mut inst = VkInstance::NULL;
    // SAFETY: ici and app outlive the call.
    let r = unsafe { create_instance(&ici, null(), &mut inst) };
    if r != 0 {
        o.put(&format!("error=vkCreateInstance returned {r}\n"));
        return 1;
    }
    // SAFETY: gipa is the loader's, and inst is this call's own.
    let api = Api {
        destroy_instance: sym(gipa, inst, c"vkDestroyInstance"),
        enumerate_physical_devices: sym(gipa, inst, c"vkEnumeratePhysicalDevices"),
        get_physical_device_properties: sym(gipa, inst, c"vkGetPhysicalDeviceProperties"),
        get_physical_device_properties2: sym(gipa, inst, c"vkGetPhysicalDeviceProperties2"),
        get_physical_device_features2: sym(gipa, inst, c"vkGetPhysicalDeviceFeatures2"),
        get_physical_device_memory_properties: sym(gipa, inst, c"vkGetPhysicalDeviceMemoryProperties"),
        get_physical_device_queue_family_properties: sym(gipa, inst, c"vkGetPhysicalDeviceQueueFamilyProperties"),
        enumerate_device_extension_properties: sym(gipa, inst, c"vkEnumerateDeviceExtensionProperties"),
        get_physical_device_image_format_properties: sym(gipa, inst, c"vkGetPhysicalDeviceImageFormatProperties"),
        get_physical_device_sparse_image_format_properties: sym(gipa, inst, c"vkGetPhysicalDeviceSparseImageFormatProperties"),
        get_physical_device_format_properties: sym(gipa, inst, c"vkGetPhysicalDeviceFormatProperties"),
        get_physical_device_external_buffer_properties: sym(gipa, inst, c"vkGetPhysicalDeviceExternalBufferProperties"),
    };
    let mut npd = 1;
    let mut pd = VkPhysicalDevice::NULL;
    // The C takes the first physical device, as vka_dev.c does.
    let no_device = match api.enumerate_physical_devices {
        None => true,
        Some(f) => {
            let r = unsafe { f(inst, &mut npd, &mut pd) };
            r < 0 || npd == 0 || pd.is_null()
        }
    };
    if no_device {
        o.put("error=no Vulkan physical device\n");
        destroy(&api, inst);
        return 1;
    }
    // The C calls this without a test: a null one is the same as no device.
    let Some(props) = api.get_physical_device_properties else {
        o.put("error=no Vulkan physical device\n");
        destroy(&api, inst);
        return 1;
    };
    let mut p = VkPhysicalDeviceProperties::default();
    // SAFETY: p outlives the call.
    unsafe { props(pd, &mut p) };

    // Extensions
    let mut nde = 0;
    let mut de: Vec<VkExtensionProperties> = Vec::new();
    if let Some(e) = api.enumerate_device_extension_properties {
        // SAFETY: nde is this call's own.
        unsafe { e(pd, null(), &mut nde, null_mut()) };
        de.resize(nde as usize, VkExtensionProperties::default());
        // SAFETY: de holds nde entries.
        unsafe { e(pd, null(), &mut nde, de.as_mut_ptr()) };
    }
    let mut exts = Vec::new();
    let mut placed = false;
    let mut map2_ext = false;
    let mut fd_ext = false;
    let mut mesh = false;
    for (k, name) in facts::EXTS.iter().enumerate() {
        if !de.iter().take(nde as usize).any(|e| cstr(&e.extensionName) == *name) {
            continue;
        }
        exts.push(k);
        match k {
            1 => map2_ext = true,
            2 => placed = true,
            3 => fd_ext = true,
            facts::MESH => mesh = true,
            _ => {}
        }
    }

    // Placed maps the driver has but does not advertise count as present.
    let pr = placed_memory_probe(gipa, &api, inst, pd, map2_ext, fd_ext, placed);
    let hidden = !placed && pr.ok;

    // Driver identity (1.2 core) and the 1.1 / 1.3 properties the requirements may name
    let mut id = Id { driver_id: 0, driver_name: String::new(), driver_info: String::new(), conformance: [0; 4], subgroup_size: 0, subgroup_stages: 0, min_subgroup: 0, max_subgroup: 0, mesh_shared: 0, mesh_task_shared: 0 };
    if p.apiVersion >= VK_API_VERSION_1_2 {
        if let Some(p2) = api.get_physical_device_properties2 {
            let v13 = p.apiVersion >= VK_API_VERSION_1_3;
            let mut p13 = VkPhysicalDeviceVulkan13Properties::default();
            let mut p11 = VkPhysicalDeviceVulkan11Properties { pNext: if v13 { addr_of_mut!(p13).cast() } else { null_mut() }, ..Default::default() };
            let mut pms = VkPhysicalDeviceMeshShaderPropertiesEXT { pNext: addr_of_mut!(p11).cast(), ..Default::default() };
            let mut pdr = VkPhysicalDeviceDriverProperties { pNext: if mesh { addr_of_mut!(pms).cast() } else { addr_of_mut!(p11).cast() }, ..Default::default() };
            let mut q = VkPhysicalDeviceProperties2 { pNext: addr_of_mut!(pdr).cast(), ..Default::default() };
            // SAFETY: the chain outlives the call.
            unsafe { p2(pd, &mut q) };
            id = Id {
                driver_id: pdr.driverID as i32,
                driver_name: cstr(&pdr.driverName),
                driver_info: cstr(&pdr.driverInfo),
                conformance: [pdr.conformanceVersion.major, pdr.conformanceVersion.minor, pdr.conformanceVersion.subminor, pdr.conformanceVersion.patch],
                subgroup_size: p11.subgroupSize,
                subgroup_stages: p11.subgroupSupportedStages,
                min_subgroup: p13.minSubgroupSize,
                max_subgroup: p13.maxSubgroupSize,
                mesh_shared: pms.maxMeshSharedMemorySize,
                mesh_task_shared: pms.maxTaskSharedMemorySize,
            };
        }
    }

    // Limits
    let l = &p.limits;
    let limits = Limits {
        max_compute_shared: l.maxComputeSharedMemorySize,
        max_image_dimension_2d: l.maxImageDimension2D,
        max_image_array_layers: l.maxImageArrayLayers,
        max_storage_buffer_range: l.maxStorageBufferRange,
        max_per_stage_sampled_images: l.maxPerStageDescriptorSampledImages,
        max_per_stage_storage_images: l.maxPerStageDescriptorStorageImages,
        max_bound_descriptor_sets: l.maxBoundDescriptorSets,
        max_memory_allocation_count: l.maxMemoryAllocationCount,
        sparse_address_space_mib: l.sparseAddressSpaceSize >> 20,
    };

    // Features: core 1.0 by name, then the 1.2 / 1.3 ones the replay requires or uses, and the
    // extension's own. Only the structures this device's version and extensions define are in the chain.
    let mut fms = VkPhysicalDeviceMeshShaderFeaturesEXT::default();
    let mut fmp = VkPhysicalDeviceMapMemoryPlacedFeaturesEXT::default();
    let mut f13 = VkPhysicalDeviceVulkan13Features::default();
    let mut f12 = VkPhysicalDeviceVulkan12Features::default();
    let mut f11 = VkPhysicalDeviceVulkan11Features::default();
    let mut f2 = VkPhysicalDeviceFeatures2::default();
    let v12 = p.apiVersion >= VK_API_VERSION_1_2;
    let v13 = p.apiVersion >= VK_API_VERSION_1_3;
    if mesh {
        fms.pNext = f2.pNext;
        f2.pNext = addr_of_mut!(fms).cast();
    }
    if placed {
        fmp.pNext = f2.pNext;
        f2.pNext = addr_of_mut!(fmp).cast();
    }
    if v13 {
        f13.pNext = f2.pNext;
        f2.pNext = addr_of_mut!(f13).cast();
    }
    if v12 {
        f12.pNext = f2.pNext;
        f2.pNext = addr_of_mut!(f12).cast();
        f11.pNext = f2.pNext;
        f2.pNext = addr_of_mut!(f11).cast();
    }
    if let Some(f2f) = api.get_physical_device_features2 {
        // SAFETY: the chain outlives the call.
        unsafe { f2f(pd, &mut f2) };
    }
    let mut features: Vec<(&'static str, bool)> = Vec::new();
    macro_rules! b {
        ($name:literal, $v:expr) => {
            features.push(($name, $v != 0))
        };
    }
    b!("geometryShader", f2.features.geometryShader);
    b!("tessellationShader", f2.features.tessellationShader);
    b!("textureCompressionBC", f2.features.textureCompressionBC);
    b!("textureCompressionASTC_LDR", f2.features.textureCompressionASTC_LDR);
    b!("textureCompressionETC2", f2.features.textureCompressionETC2);
    b!("shaderInt64", f2.features.shaderInt64);
    b!("shaderInt16", f2.features.shaderInt16);
    b!("shaderFloat64", f2.features.shaderFloat64);
    b!("shaderStorageImageReadWithoutFormat", f2.features.shaderStorageImageReadWithoutFormat);
    b!("shaderStorageImageWriteWithoutFormat", f2.features.shaderStorageImageWriteWithoutFormat);
    b!("shaderStorageImageExtendedFormats", f2.features.shaderStorageImageExtendedFormats);
    b!("shaderImageGatherExtended", f2.features.shaderImageGatherExtended);
    b!("dualSrcBlend", f2.features.dualSrcBlend);
    b!("logicOp", f2.features.logicOp);
    b!("depthClamp", f2.features.depthClamp);
    b!("fillModeNonSolid", f2.features.fillModeNonSolid);
    b!("multiViewport", f2.features.multiViewport);
    b!("imageCubeArray", f2.features.imageCubeArray);
    b!("independentBlend", f2.features.independentBlend);
    b!("sparseBinding", f2.features.sparseBinding);
    b!("sparseResidencyBuffer", f2.features.sparseResidencyBuffer);
    b!("sparseResidencyImage2D", f2.features.sparseResidencyImage2D);
    b!("sparseResidencyImage3D", f2.features.sparseResidencyImage3D);
    b!("sparseResidencyAliased", f2.features.sparseResidencyAliased);
    if v12 {
        b!("shaderDrawParameters", f11.shaderDrawParameters);
        b!("storageBuffer16BitAccess", f11.storageBuffer16BitAccess);
        b!("timelineSemaphore", f12.timelineSemaphore);
        b!("bufferDeviceAddress", f12.bufferDeviceAddress);
        b!("runtimeDescriptorArray", f12.runtimeDescriptorArray);
        b!("descriptorBindingPartiallyBound", f12.descriptorBindingPartiallyBound);
        b!("descriptorBindingSampledImageUpdateAfterBind", f12.descriptorBindingSampledImageUpdateAfterBind);
        b!("shaderFloat16", f12.shaderFloat16);
        b!("storageBuffer8BitAccess", f12.storageBuffer8BitAccess);
        b!("scalarBlockLayout", f12.scalarBlockLayout);
        b!("drawIndirectCount", f12.drawIndirectCount);
    }
    if v13 {
        b!("dynamicRendering", f13.dynamicRendering);
        b!("synchronization2", f13.synchronization2);
        b!("subgroupSizeControl", f13.subgroupSizeControl);
    }
    if placed {
        b!("memoryMapPlaced", fmp.memoryMapPlaced);
    }
    if hidden {
        b!("memoryMapPlaced", 1);
    }
    if mesh {
        b!("meshShader", fms.meshShader);
        b!("taskShader", fms.taskShader);
    }

    // Queues: the replay's one queue is the first family with graphics and compute
    let mut nq = 0;
    let mut qp: Vec<VkQueueFamilyProperties> = Vec::new();
    if let Some(q) = api.get_physical_device_queue_family_properties {
        // SAFETY: nq is this call's own.
        unsafe { q(pd, &mut nq, null_mut()) };
        qp.resize(nq as usize, VkQueueFamilyProperties::default());
        // SAFETY: qp holds nq entries.
        unsafe { q(pd, &mut nq, qp.as_mut_ptr()) };
    }
    let both = VK_QUEUE_GRAPHICS_BIT | VK_QUEUE_COMPUTE_BIT;
    let qf = qp.iter().take(nq as usize).position(|q| q.queueFlags & both == both).map_or(u32::MAX, |i| i as u32);
    let qsparse = qf < nq && qp[qf as usize].queueFlags & VK_QUEUE_SPARSE_BINDING_BIT != 0;

    // Sparse residency images as the replay takes them
    let sp = &p.sparseProperties;
    let sres = f2.features.sparseBinding != 0
        && f2.features.sparseResidencyImage2D != 0
        && sp.residencyStandard2DBlockShape != 0
        && sp.residencyNonResidentStrict != 0
        && qsparse;

    // Per format: can a sparse residency 2D array image be made, as vka_tex.c asks before it makes one
    let mut formats = Vec::new();
    for &(_, f) in &facts::SPARSE_FMT {
        let mut fp = VkFormatProperties::default();
        if let Some(g) = api.get_physical_device_format_properties {
            // SAFETY: fp outlives the call.
            unsafe { g(pd, f, &mut fp) };
        }
        let ok = fp.optimalTilingFeatures & VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT != 0 && fp.optimalTilingFeatures & VK_FORMAT_FEATURE_TRANSFER_DST_BIT != 0;
        let mut ns = 0;
        if sres {
            if let (Some(ip), Some(spf)) = (api.get_physical_device_image_format_properties, api.get_physical_device_sparse_image_format_properties) {
                let u = VK_IMAGE_USAGE_SAMPLED_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT;
                let mut props = VkImageFormatProperties::default();
                // SAFETY: props outlives the call.
                if unsafe { ip(pd, f, VK_IMAGE_TYPE_2D, VK_IMAGE_TILING_OPTIMAL, u, VK_IMAGE_CREATE_SPARSE_BINDING_BIT | VK_IMAGE_CREATE_SPARSE_RESIDENCY_BIT, &mut props) } == 0 {
                    // SAFETY: ns is this call's own.
                    unsafe { spf(pd, f, VK_IMAGE_TYPE_2D, VK_SAMPLE_COUNT_1_BIT, u, VK_IMAGE_TILING_OPTIMAL, &mut ns, null_mut()) };
                }
            }
        }
        formats.push((ok, ns != 0));
    }

    // Memory: the device-local heaps (on a phone, the system's RAM the GPU shares)
    let mut mp = VkPhysicalDeviceMemoryProperties::default();
    if let Some(m) = api.get_physical_device_memory_properties {
        // SAFETY: mp outlives the call.
        unsafe { m(pd, &mut mp) };
    }
    let local: u64 = mp.memoryHeaps[..mp.memoryHeapCount.min(VK_MAX_MEMORY_HEAPS) as usize]
        .iter()
        .filter(|h| h.flags & VK_MEMORY_HEAP_DEVICE_LOCAL_BIT != 0)
        .map(|h| h.size)
        .sum();

    destroy(&api, inst);
    facts::write(
        &Facts {
            driver_custom: cstr_of(unsafe { vka_driver_tag() }),
            instance_api: api_version,
            name: cstr(&p.deviceName),
            vendor: p.vendorID,
            device: p.deviceID,
            driver_version: p.driverVersion,
            api: p.apiVersion,
            exts,
            ext_count: nde,
            ran: pr.ran,
            map2_available: pr.map2_available,
            placed_ok: pr.ok,
            placed_why: pr.why,
            fd_tried: pr.fd_tried,
            fd_alias: pr.fd_alias,
            fd_why: pr.fd_why,
            placed_ext: placed,
            driver_id: id.driver_id,
            driver_name: id.driver_name,
            driver_info: id.driver_info,
            conformance: id.conformance,
            subgroup_size: id.subgroup_size,
            subgroup_stages: id.subgroup_stages,
            min_subgroup: id.min_subgroup,
            max_subgroup: id.max_subgroup,
            mesh_shared: id.mesh_shared,
            mesh_task_shared: id.mesh_task_shared,
            limits,
            features,
            graphics_compute: qf != u32::MAX,
            sparse_binding: qsparse,
            sparse_2d: sp.residencyStandard2DBlockShape != 0,
            non_resident_strict: sp.residencyNonResidentStrict != 0,
            sres,
            formats,
            device_local_mib: local >> 20,
        },
        &mut o,
    );
    0
}

/// The driver's identity and the subgroup and mesh limits of the 1.1 / 1.3 / mesh properties.
struct Id {
    driver_id: i32,
    driver_name: String,
    driver_info: String,
    conformance: [u8; 4],
    subgroup_size: u32,
    subgroup_stages: u32,
    min_subgroup: u32,
    max_subgroup: u32,
    mesh_shared: u32,
    mesh_task_shared: u32,
}

fn destroy(api: &Api, inst: VkInstance) {
    if let Some(d) = api.destroy_instance {
        // SAFETY: inst is this call's own.
        unsafe { d(inst, null()) };
    }
}

fn sym<T>(gipa: PFN_vkGetInstanceProcAddr, instance: VkInstance, name: &std::ffi::CStr) -> Option<T> {
    // SAFETY: gipa is the loader's and the name is one of its own, NUL-terminated.
    cast(unsafe { gipa(instance, name.as_ptr().cast()) })
}

fn cast<T>(p: Option<PFN_vkVoidFunction>) -> Option<T> {
    p.map(|p| {
        const { assert!(size_of::<T>() == size_of::<PFN_vkVoidFunction>()) };
        // SAFETY: p is the entry point the name asked for, and T is its type: the pointer itself is copied.
        unsafe { std::mem::transmute_copy::<PFN_vkVoidFunction, T>(&p) }
    })
}

fn cstr(a: &[c_char]) -> String {
    let n = a.iter().position(|&c| c == 0).unwrap_or(a.len());
    // SAFETY: n bytes of the array.
    String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(a.as_ptr().cast::<u8>(), n) }).into_owned()
}

fn cstr_of(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: a NUL-terminated string the driver gave.
    unsafe { std::ffi::CStr::from_ptr(p) }.to_string_lossy().into_owned()
}

/// A temporary device of the first queue family, and the two memory probes on it. Every way out destroys
/// what was made.
fn placed_memory_probe(gipa: PFN_vkGetInstanceProcAddr, api: &Api, inst: VkInstance, pd: VkPhysicalDevice, map2_ext: bool, fd_ext: bool, advertised: bool) -> Probe {
    let mut out = Probe { ran: false, map2_available: false, ok: false, why: String::new(), fd_tried: false, fd_alias: false, fd_why: String::new() };
    let (Some(create_device), Some(gdpa), Some(mem_props)) = (
        sym::<PFN_vkCreateDevice>(gipa, inst, c"vkCreateDevice"),
        sym::<PFN_vkGetDeviceProcAddr>(gipa, inst, c"vkGetDeviceProcAddr"),
        api.get_physical_device_memory_properties,
    ) else {
        out.why = "missing device entry points".into();
        return out;
    };
    let prio = 1.0f32;
    let q = VkDeviceQueueCreateInfo { queueFamilyIndex: 0, queueCount: 1, pQueuePriorities: addr_of!(prio), ..Default::default() };
    // Placed maps are enabled when advertised.
    let mut exts: Vec<*const c_char> = Vec::new();
    if map2_ext {
        exts.push(VK_KHR_MAP_MEMORY_2_EXTENSION_NAME.as_ptr());
    }
    if fd_ext {
        exts.push(VK_KHR_EXTERNAL_MEMORY_FD_EXTENSION_NAME.as_ptr());
    }
    if advertised {
        exts.push(VK_EXT_MAP_MEMORY_PLACED_EXTENSION_NAME.as_ptr());
    }
    let mut placed = VkPhysicalDeviceMapMemoryPlacedFeaturesEXT::default();
    let mut bda = VkPhysicalDeviceBufferDeviceAddressFeatures::default();
    // The advertised placed-map features are queried and enabled together with the buffer device address.
    bda.pNext = if advertised { addr_of_mut!(placed).cast() } else { null_mut() };
    let mut features = VkPhysicalDeviceFeatures2 { pNext: addr_of_mut!(bda).cast(), ..Default::default() };
    if let Some(f2) = api.get_physical_device_features2 {
        // SAFETY: the chain outlives the call.
        unsafe { f2(pd, &mut features) };
    }
    let dci = VkDeviceCreateInfo {
        pNext: addr_of_mut!(bda).cast(),
        queueCreateInfoCount: 1,
        pQueueCreateInfos: addr_of!(q),
        enabledExtensionCount: exts.len() as u32,
        ppEnabledExtensionNames: exts.as_ptr(),
        ..Default::default()
    };
    let mut dev = VkDevice::NULL;
    // An untested advertised feature is not passed: a device that refuses it is made plainly.
    if unsafe { create_device(pd, &dci, null(), &mut dev) } != 0 {
        out.why = "device creation failed".into();
        return out;
    }
    // SAFETY: the device's own table, from its vkGetDeviceProcAddr.
    let (mut f, destroy_device) = dev_table(gdpa, dev);
    // The C takes the external-buffer entry from the instance, not the device.
    f.vkGetPhysicalDeviceExternalBufferProperties = api.get_physical_device_external_buffer_properties;
    let map2 = f.vkMapMemory2KHR;
    let unmap2 = f.vkUnmapMemory2KHR;
    out.ran = true;
    out.map2_available = map2.is_some() && unmap2.is_some();
    let mut mp = VkPhysicalDeviceMemoryProperties::default();
    // SAFETY: mp outlives the call.
    unsafe { mem_props(pd, &mut mp) };
    let ty = facts::guest_type(&mp.memoryTypes[..mp.memoryTypeCount.min(VK_MAX_MEMORY_TYPES) as usize]);
    // The driver's placed-map alignment, when it advertises the extension.
    let mut align = 0usize;
    if advertised {
        if let Some(p2) = api.get_physical_device_properties2 {
            let mut pp = VkPhysicalDeviceMapMemoryPlacedPropertiesEXT::default();
            let mut q = VkPhysicalDeviceProperties2 { pNext: addr_of_mut!(pp).cast(), ..Default::default() };
            // SAFETY: the chain outlives the call.
            unsafe { p2(pd, &mut q) };
            align = pp.minPlacedMemoryMapAlignment as usize;
        }
    }
    if !advertised || placed.memoryMapPlaced != 0 {
        let mut why = [0 as c_char; 160];
        // SAFETY: the caller's buffer.
        out.ok = unsafe { probe::guest_placed_probe(&f, dev, ty, bda.bufferDeviceAddress as c_int, align, why.as_mut_ptr(), why.len()) } != 0;
        out.why = cstr_of(why.as_ptr());
    } else {
        out.why = "placed probe disabled".into();
    }
    if !out.ok && fd_ext {
        out.fd_tried = true;
        let mut why = [0 as c_char; 160];
        // SAFETY: the caller's buffer.
        out.fd_alias = unsafe { probe::fd_probe_dev(&f, pd, dev, &mp, bda.bufferDeviceAddress as c_int, why.as_mut_ptr(), why.len()) } != 0;
        out.fd_why = cstr_of(why.as_ptr());
    }
    if let Some(d) = destroy_device {
        // SAFETY: dev is this call's own.
        unsafe { d(dev, null()) };
    }
    out
}

/// The device's own table of entry points, from its `vkGetDeviceProcAddr`, and `vkDestroyDevice`, which
/// `Fns` has no field for. Every field is an `Option` of a function pointer, so a zeroed table is a valid
/// one with none of them.
fn dev_table(gdpa: PFN_vkGetDeviceProcAddr, dev: VkDevice) -> (Fns, Option<PFN_vkDestroyDevice>) {
    // SAFETY: Fns is all Option<fn>, and null is None.
    let mut f: Fns = unsafe { std::mem::zeroed() };
    f.vkCreateBuffer = dload(gdpa, dev, c"vkCreateBuffer");
    f.vkDestroyBuffer = dload(gdpa, dev, c"vkDestroyBuffer");
    f.vkGetBufferMemoryRequirements = dload(gdpa, dev, c"vkGetBufferMemoryRequirements");
    f.vkBindBufferMemory = dload(gdpa, dev, c"vkBindBufferMemory");
    f.vkAllocateMemory = dload(gdpa, dev, c"vkAllocateMemory");
    f.vkFreeMemory = dload(gdpa, dev, c"vkFreeMemory");
    f.vkMapMemory = dload(gdpa, dev, c"vkMapMemory");
    f.vkUnmapMemory = dload(gdpa, dev, c"vkUnmapMemory");
    f.vkMapMemory2KHR = dload::<PFN_vkMapMemory2KHR>(gdpa, dev, c"vkMapMemory2KHR").or_else(|| dload(gdpa, dev, c"vkMapMemory2"));
    f.vkUnmapMemory2KHR = dload::<PFN_vkUnmapMemory2KHR>(gdpa, dev, c"vkUnmapMemory2KHR").or_else(|| dload(gdpa, dev, c"vkUnmapMemory2"));
    f.vkGetMemoryFdKHR = dload(gdpa, dev, c"vkGetMemoryFdKHR");
    f.vkGetPhysicalDeviceExternalBufferProperties = dload(gdpa, dev, c"vkGetPhysicalDeviceExternalBufferProperties");
    // The C loads vkDestroyDevice here too; Fns has no such field, so it is kept apart.
    let destroy_device = dload(gdpa, dev, c"vkDestroyDevice");
    (f, destroy_device)
}

/// One entry point of the device, by name.
fn dload<T>(gdpa: PFN_vkGetDeviceProcAddr, dev: VkDevice, name: &std::ffi::CStr) -> Option<T> {
    // SAFETY: gdpa is the device's and the name is one of its own, NUL-terminated.
    cast(unsafe { gdpa(dev, name.as_ptr().cast()) })
}
