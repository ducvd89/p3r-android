//! The readiness check's text (`vka_readiness.c`): the buffer every line goes into, and the lines
//! themselves, from what the device answered.
//!
//! Free of Vulkan: [`readiness`] asks the driver and hands the answers here, so a test can make up two
//! phones and check the whole report word for word. A key the driver does not report is simply absent;
//! the profiles' readiness rows read it as missing.

/// The extensions a requirement or the report may name; each one present is "ext.<name>=1".
pub const EXTS: [&str; 20] = [
    "VK_KHR_swapchain",
    "VK_KHR_map_memory2",
    "VK_EXT_map_memory_placed",
    "VK_KHR_external_memory_fd",
    "VK_KHR_push_descriptor",
    "VK_EXT_vertex_input_dynamic_state",
    "VK_KHR_robustness2",
    "VK_EXT_robustness2",
    "VK_KHR_index_type_uint8",
    "VK_EXT_index_type_uint8",
    "VK_KHR_vertex_attribute_divisor",
    "VK_EXT_vertex_attribute_divisor",
    "VK_EXT_graphics_pipeline_library",
    "VK_EXT_mesh_shader",
    "VK_GOOGLE_display_timing",
    "VK_EXT_transform_feedback",
    "VK_EXT_custom_border_color",
    "VK_EXT_depth_clip_enable",
    "VK_EXT_provoking_vertex",
    "VK_QCOM_queue_perf_hint",
];

/// Where [`EXTS`] keeps VK_EXT_mesh_shader: its own limits and features are reported only when it is there.
pub const MESH: usize = 13;

/// Formats whose sparse residency decides how large sparse texture arrays are made: a format without it
/// gets a dense image.
pub const SPARSE_FMT: [(&str, crate::gfx::vk::VkFormat); 7] = [
    ("rgba8", crate::gfx::vk::VK_FORMAT_R8G8B8A8_UNORM),
    ("rgba16f", crate::gfx::vk::VK_FORMAT_R16G16B16A16_SFLOAT),
    ("bc1", crate::gfx::vk::VK_FORMAT_BC1_RGBA_UNORM_BLOCK),
    ("bc6h", crate::gfx::vk::VK_FORMAT_BC6H_UFLOAT_BLOCK),
    ("bc7", crate::gfx::vk::VK_FORMAT_BC7_UNORM_BLOCK),
    ("astc4x4", crate::gfx::vk::VK_FORMAT_ASTC_4x4_UNORM_BLOCK),
    ("astc8x8", crate::gfx::vk::VK_FORMAT_ASTC_8x8_UNORM_BLOCK),
];

/// The text a line goes into. A line that does not fit is cut at the end and what follows is dropped;
/// the buffer is always NUL-terminated.
pub struct Buf<'a> {
    p: &'a mut [u8],
    at: usize,
}

impl<'a> Buf<'a> {
    /// `buf` holds `n` bytes, at least 64.
    pub fn new(buf: *mut u8, n: usize) -> Buf<'a> {
        // SAFETY: the caller's buffer of n bytes.
        let p = unsafe { std::slice::from_raw_parts_mut(buf, n) };
        p[0] = 0;
        Buf { p, at: 0 }
    }

    /// Appends `s`, cut so the buffer stays NUL-terminated.
    pub fn put(&mut self, s: &str) {
        let cap = self.p.len();
        if cap == 0 || self.at >= cap - 1 {
            return;
        }
        let room = cap - self.at - 1;
        let k = s.len().min(room);
        // SAFETY: k bytes fit in what is left.
        unsafe {
            std::ptr::copy_nonoverlapping(s.as_ptr(), self.p.as_mut_ptr().add(self.at), k);
        }
        self.at += k;
        // SAFETY: at is at most cap - 1.
        unsafe { *self.p.get_unchecked_mut(self.at) = 0 };
    }

    /// A driver string on one line: its newlines become spaces, so the parser (which splits at the
    /// first '=') is not troubled, and it is cut at 511 bytes.
    pub fn put_str(&mut self, key: &str, s: &str) {
        let mut c = [0u8; 512];
        let mut i = 0;
        for &b in s.as_bytes() {
            if i + 1 >= c.len() {
                break;
            }
            c[i] = if b == b'\n' || b == b'\r' { b' ' } else { b };
            i += 1;
        }
        let text = String::from_utf8_lossy(&c[..i]).into_owned();
        self.put(&format!("{key}={text}\n"));
    }

    /// A Vulkan version as "MAJOR.MINOR.PATCH".
    pub fn put_ver(&mut self, key: &str, v: u32) {
        self.put(&format!("{key}={}.{}.{}\n", major(v), minor(v), patch(v)));
    }
}

pub const fn major(v: u32) -> u32 {
    (v >> 22) & 0x7f
}

pub const fn minor(v: u32) -> u32 {
    (v >> 12) & 0x3ff
}

pub const fn patch(v: u32) -> u32 {
    v & 0xfff
}

/// The guest memory type: the three preferences in order, each over all types, the first match.
/// `u32::MAX` when there is none.
pub fn guest_type(types: &[crate::gfx::vk::VkMemoryType]) -> u32 {
    use crate::gfx::vk::*;
    let hv = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
    let want = [
        hv | VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT | VK_MEMORY_PROPERTY_HOST_CACHED_BIT,
        hv | VK_MEMORY_PROPERTY_HOST_CACHED_BIT,
        hv,
    ];
    for w in want {
        for (i, t) in types.iter().enumerate() {
            if t.propertyFlags & w == w {
                return i as u32;
            }
        }
    }
    u32::MAX
}

/// The device's answers, as the report reads them.
pub struct Facts {
    pub driver_custom: String,
    pub instance_api: u32,
    pub name: String,
    pub vendor: u32,
    pub device: u32,
    pub driver_version: u32,
    pub api: u32,
    /// The extensions of [`EXTS`] the device has, in that order.
    pub exts: Vec<usize>,
    pub ext_count: u32,
    /// The placed probe got as far as mapping, so its `map2Available` line was written.
    pub ran: bool,
    pub map2_available: bool,
    pub placed_ok: bool,
    pub placed_why: String,
    pub fd_alias: bool,
    pub fd_why: String,
    /// The fd alias was tried: the placed test failed and the extension is there.
    pub fd_tried: bool,
    /// VK_EXT_map_memory_placed is advertised.
    pub placed_ext: bool,
    pub driver_id: i32,
    pub driver_name: String,
    pub driver_info: String,
    pub conformance: [u8; 4],
    pub subgroup_size: u32,
    pub subgroup_stages: u32,
    pub min_subgroup: u32,
    pub max_subgroup: u32,
    /// VK_EXT_mesh_shader's shared memory sizes, read only when the extension is advertised.
    pub mesh_shared: u32,
    pub mesh_task_shared: u32,
    pub limits: Limits,
    /// "feature.<name>", in the order the C prints them.
    pub features: Vec<(&'static str, bool)>,
    pub graphics_compute: bool,
    pub sparse_binding: bool,
    pub sparse_2d: bool,
    pub non_resident_strict: bool,
    pub sres: bool,
    /// Per [`SPARSE_FMT`]: whether the format can be sampled and uploaded to, and whether a sparse
    /// residency 2D array can be made of it.
    pub formats: Vec<(bool, bool)>,
    pub device_local_mib: u64,
}

/// The limits the report names.
pub struct Limits {
    pub max_compute_shared: u32,
    pub max_image_dimension_2d: u32,
    pub max_image_array_layers: u32,
    pub max_storage_buffer_range: u32,
    pub max_per_stage_sampled_images: u32,
    pub max_per_stage_storage_images: u32,
    pub max_bound_descriptor_sets: u32,
    pub max_memory_allocation_count: u32,
    pub sparse_address_space_mib: u64,
}

/// The whole report from `gpu.name` on, in the order the C writes it. The two lines before it
/// (`driver.custom`, `vk.instance`) and the error lines are written by [`readiness`] where the C writes
/// them, before anything that can fail.
pub fn write(f: &Facts, o: &mut Buf) {
    o.put_str("gpu.name", &f.name);
    o.put(&format!("gpu.vendor={}\ngpu.device={}\ndriver.version={}\n", hex(f.vendor), hex(f.device), hex(f.driver_version)));
    o.put_ver("vk.api", f.api);
    for &k in &f.exts {
        o.put(&format!("ext.{}=1\n", EXTS[k]));
    }
    o.put(&format!("ext.count={}\n", f.ext_count));
    if f.ran {
        o.put(&format!("placed.probe.map2Available={}\n", i(f.map2_available)));
    }
    o.put(&format!("memory.placedUsable={}\nmemory.placedProbe={}\n", i(f.placed_ok), f.placed_why));
    if f.fd_tried {
        o.put(&format!("memory.fdAlias={}\nmemory.fdAliasProbe={}\n", i(f.fd_alias), f.fd_why));
    }
    // Placed maps the driver has but does not advertise count as present.
    let hidden = !f.placed_ext && f.placed_ok;
    if hidden {
        o.put("ext.VK_KHR_map_memory2=1\next.VK_EXT_map_memory_placed=1\nplaced.unadvertised=1\n");
    }
    let v12 = f.api >= crate::gfx::vk::VK_API_VERSION_1_2;
    let v13 = f.api >= crate::gfx::vk::VK_API_VERSION_1_3;
    if v12 {
        o.put(&format!("driver.id={}\n", f.driver_id));
        o.put_str("driver.name", &f.driver_name);
        o.put_str("driver.info", &f.driver_info);
        let c = f.conformance;
        o.put(&format!("driver.conformance={}.{}.{}.{}\n", c[0], c[1], c[2], c[3]));
        o.put(&format!("limit.subgroupSize={}\nlimit.subgroupStages={}\n", f.subgroup_size, hex(f.subgroup_stages)));
        if v13 {
            o.put(&format!("limit.minSubgroupSize={}\nlimit.maxSubgroupSize={}\n", f.min_subgroup, f.max_subgroup));
        }
        if f.exts.contains(&MESH) {
            o.put(&format!("limit.maxMeshSharedMemorySize={}\nlimit.maxTaskSharedMemorySize={}\n", f.mesh_shared, f.mesh_task_shared));
        }
    }
    let l = &f.limits;
    o.put(&format!(
        "limit.maxComputeSharedMemorySize={}\nlimit.maxImageDimension2D={}\nlimit.maxImageArrayLayers={}\nlimit.maxStorageBufferRange={}\nlimit.maxPerStageDescriptorSampledImages={}\nlimit.maxPerStageDescriptorStorageImages={}\nlimit.maxBoundDescriptorSets={}\nlimit.maxMemoryAllocationCount={}\nlimit.sparseAddressSpaceMiB={}\n",
        l.max_compute_shared,
        l.max_image_dimension_2d,
        l.max_image_array_layers,
        l.max_storage_buffer_range,
        l.max_per_stage_sampled_images,
        l.max_per_stage_storage_images,
        l.max_bound_descriptor_sets,
        l.max_memory_allocation_count,
        l.sparse_address_space_mib
    ));
    for &(name, on) in &f.features {
        o.put(&format!("feature.{name}={}\n", i(on)));
    }
    o.put(&format!("queue.graphicsCompute={}\nqueue.sparseBinding={}\n", i(f.graphics_compute), i(f.sparse_binding)));
    o.put(&format!("sparse.standard2DBlockShape={}\nsparse.nonResidentStrict={}\n", i(f.sparse_2d), i(f.non_resident_strict)));
    o.put(&format!("sparse.residencyImages={}\n", i(f.sres)));
    for (k, &(fmt, sparse)) in SPARSE_FMT.iter().zip(&f.formats) {
        o.put(&format!("format.{}={}\n", k.0, i(fmt)));
        o.put(&format!("sparse.format.{}={}\n", k.0, i(sparse)));
    }
    o.put(&format!("memory.deviceLocalMiB={}\n", f.device_local_mib));
}

/// C's `%d` of a bool: 0 or 1.
fn i(b: bool) -> i32 {
    i32::from(b)
}

/// C's `%#x`: 0 prints as "0", not "0x0".
fn hex(v: u32) -> String {
    if v == 0 {
        "0".to_owned()
    } else {
        format!("{v:#x}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(f: &Facts, cap: usize) -> String {
        let mut b = vec![0u8; cap];
        let mut o = Buf::new(b.as_mut_ptr(), cap);
        // the two lines the C writes before anything that can fail
        o.put_str("driver.custom", &f.driver_custom);
        o.put_ver("vk.instance", f.instance_api);
        write(f, &mut o);
        let n = b.iter().position(|&c| c == 0).unwrap_or(cap);
        String::from_utf8_lossy(&b[..n]).into_owned()
    }

    /// A phone with everything: 1.3, every extension, the 1.1 / 1.3 properties and the mesh ones.
    fn full() -> Facts {
        Facts {
            driver_custom: String::new(),
            instance_api: crate::gfx::vk::VK_API_VERSION_1_3,
            name: "Adreno (TM) 740".into(),
            vendor: 0x5143,
            device: 0x10010,
            driver_version: 0x4051_2c00,
            api: crate::gfx::vk::VK_API_VERSION_1_3,
            exts: (0..EXTS.len()).collect(),
            ext_count: 41,
            map2_available: true,
            ran: true,
            placed_ok: true,
            placed_why: "passed guest-buffer map/remap (readback bytes, 0)".into(),
            fd_alias: false,
            fd_why: String::new(),
            fd_tried: false,
            placed_ext: true,
            driver_id: 0,
            driver_name: "Qualcomm Technologies, Inc Turnip".into(),
            driver_info: "Mesa 24.0".into(),
            conformance: [1, 4, 1, 0],
            subgroup_size: 128,
            subgroup_stages: 0x0000_001f,
            min_subgroup: 4,
            max_subgroup: 128,
            mesh_shared: 32768,
            mesh_task_shared: 1024,
            limits: Limits {
                max_compute_shared: 32768,
                max_image_dimension_2d: 16384,
                max_image_array_layers: 2048,
                max_storage_buffer_range: 1_073_741_824,
                max_per_stage_sampled_images: 32,
                max_per_stage_storage_images: 8,
                max_bound_descriptor_sets: 4,
                max_memory_allocation_count: 4000,
                sparse_address_space_mib: 512,
            },
            features: vec![
                ("geometryShader", true),
                ("tessellationShader", true),
                ("textureCompressionBC", true),
                ("textureCompressionASTC_LDR", true),
                ("textureCompressionETC2", true),
                ("shaderInt64", true),
                ("shaderInt16", true),
                ("shaderFloat64", false),
                ("shaderStorageImageReadWithoutFormat", true),
                ("shaderStorageImageWriteWithoutFormat", true),
                ("shaderStorageImageExtendedFormats", true),
                ("shaderImageGatherExtended", true),
                ("dualSrcBlend", true),
                ("logicOp", true),
                ("depthClamp", true),
                ("fillModeNonSolid", true),
                ("multiViewport", true),
                ("imageCubeArray", true),
                ("independentBlend", true),
                ("sparseBinding", true),
                ("sparseResidencyBuffer", true),
                ("sparseResidencyImage2D", true),
                ("sparseResidencyImage3D", true),
                ("sparseResidencyAliased", true),
                ("shaderDrawParameters", true),
                ("storageBuffer16BitAccess", true),
                ("timelineSemaphore", true),
                ("bufferDeviceAddress", true),
                ("runtimeDescriptorArray", true),
                ("descriptorBindingPartiallyBound", true),
                ("descriptorBindingSampledImageUpdateAfterBind", true),
                ("shaderFloat16", true),
                ("storageBuffer8BitAccess", true),
                ("scalarBlockLayout", true),
                ("drawIndirectCount", true),
                ("dynamicRendering", true),
                ("synchronization2", true),
                ("subgroupSizeControl", true),
                ("memoryMapPlaced", true),
                ("meshShader", true),
                ("taskShader", true),
            ],
            graphics_compute: true,
            sparse_binding: true,
            sparse_2d: true,
            non_resident_strict: true,
            sres: true,
            formats: vec![(true, true); 7],
            device_local_mib: 7680,
        }
    }

    #[test]
    fn the_buffer_is_cut_and_terminated() {
        let mut b = vec![0u8; 8];
        let mut o = Buf::new(b.as_mut_ptr(), 8);
        o.put("abcdef");
        assert_eq!(&b[..7], b"abcdef\0");
        // what is left takes one byte and ends the buffer
        o.put("gh");
        assert_eq!(&b[..8], b"abcdefg\0");
        o.put("ij"); // no room left: dropped
        assert_eq!(&b[..8], b"abcdefg\0");
        // a line that does not fit is cut at the end
        let mut b = vec![0u8; 6];
        let mut o = Buf::new(b.as_mut_ptr(), 6);
        o.put("abcde");
        assert_eq!(&b[..6], b"abcde\0");
        o.put("f");
        assert_eq!(&b[..6], b"abcde\0");
    }

    #[test]
    fn a_driver_string_loses_its_newlines() {
        let mut b = vec![0u8; 600];
        let mut o = Buf::new(b.as_mut_ptr(), 600);
        o.put_str("gpu.name", "one\ntwo\rthree");
        assert_eq!(&b[..24], b"gpu.name=one two three\n\0");
        // cut at 511 bytes of the string
        let mut b = vec![0u8; 600];
        let mut o = Buf::new(b.as_mut_ptr(), 600);
        o.put_str("k", &"x".repeat(600));
        assert_eq!(&b[2..513], &b"x".repeat(511));
        assert_eq!(b[513], b'\n');
        assert_eq!(b[514], 0);
    }

    #[test]
    fn a_version_is_three_numbers() {
        let mut b = vec![0u8; 32];
        let mut o = Buf::new(b.as_mut_ptr(), 32);
        o.put_ver("vk.api", crate::gfx::vk::VK_API_VERSION_1_2);
        assert_eq!(&b[..14], b"vk.api=1.2.0\n\0");
        o.put_ver("vk.instance", crate::gfx::vk::VK_API_VERSION_1_3);
        assert_eq!(&b[..32], b"vk.api=1.2.0\nvk.instance=1.3.0\n\0");
        assert_eq!(major(crate::gfx::vk::VK_API_VERSION_1_2), 1);
        assert_eq!(minor(crate::gfx::vk::VK_API_VERSION_1_2), 2);
        assert_eq!(patch(crate::gfx::vk::VK_API_VERSION_1_1 | 1), 1);
        assert_eq!(patch(crate::gfx::vk::VK_API_VERSION_1_1 | 0xabc), 0xabc);
        assert_eq!(major(0xffff_ffff), 0x7f);
    }

    #[test]
    fn the_guest_memory_type_is_the_first_preference() {
        use crate::gfx::vk::*;
        let hv = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
        let t = |f| VkMemoryType { propertyFlags: f, heapIndex: 0 };
        // the first host visible type wins when no cached device-local one is there
        assert_eq!(guest_type(&[t(hv), t(hv | VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT)]), 0);
        // a cached device-local one is preferred over a plain one
        assert_eq!(
            guest_type(&[t(hv), t(hv | VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT | VK_MEMORY_PROPERTY_HOST_CACHED_BIT)]),
            1
        );
        // without a cached one, the second preference takes it
        assert_eq!(guest_type(&[t(hv), t(hv | VK_MEMORY_PROPERTY_HOST_CACHED_BIT)]), 1);
        assert_eq!(guest_type(&[]), u32::MAX);
        assert_eq!(guest_type(&[t(VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT)]), u32::MAX);
    }

    #[test]
    fn a_phone_with_everything() {
        let f = full();
        let s = text(&f, 8192);
        assert!(s.starts_with("driver.custom=\nvk.instance=1.3.0\ngpu.name=Adreno (TM) 740\ngpu.vendor=0x5143\ngpu.device=0x10010\ndriver.version=0x40512c00\nvk.api=1.3.0\n"), "{s}");
        assert!(s.contains("ext.VK_KHR_swapchain=1\n"), "{s}");
        assert!(s.contains("ext.VK_QCOM_queue_perf_hint=1\n"), "{s}");
        assert!(s.contains("ext.count=41\n"), "{s}");
        assert!(s.contains("placed.probe.map2Available=1\nmemory.placedUsable=1\nmemory.placedProbe=passed guest-buffer map/remap (readback bytes, 0)\n"), "{s}");
        // advertised, so nothing unadvertised is said
        assert!(!s.contains("placed.unadvertised"), "{s}");
        assert!(s.contains("driver.id=0\ndriver.name=Qualcomm Technologies, Inc Turnip\ndriver.info=Mesa 24.0\ndriver.conformance=1.4.1.0\n"), "{s}");
        assert!(s.contains("limit.subgroupSize=128\nlimit.subgroupStages=0x1f\nlimit.minSubgroupSize=4\nlimit.maxSubgroupSize=128\nlimit.maxMeshSharedMemorySize=32768\nlimit.maxTaskSharedMemorySize=1024\n"), "{s}");
        assert!(s.contains("limit.sparseAddressSpaceMiB=512\n"), "{s}");
        assert!(s.contains("feature.geometryShader=1\n"), "{s}");
        assert!(s.contains("feature.shaderFloat64=0\n"), "{s}");
        assert!(s.contains("feature.memoryMapPlaced=1\n"), "{s}");
        assert!(s.contains("queue.graphicsCompute=1\nqueue.sparseBinding=1\n"), "{s}");
        assert!(s.contains("sparse.standard2DBlockShape=1\nsparse.nonResidentStrict=1\nsparse.residencyImages=1\n"), "{s}");
        assert!(s.contains("format.rgba8=1\nsparse.format.rgba8=1\n"), "{s}");
        assert!(s.contains("format.astc8x8=1\nsparse.format.astc8x8=1\n"), "{s}");
        assert!(s.ends_with("memory.deviceLocalMiB=7680\n"), "{s}");
        // the mesh features come last, after the placed one
        assert!(s.contains("feature.memoryMapPlaced=1\nfeature.meshShader=1\nfeature.taskShader=1\n"), "{s}");
    }

    #[test]
    fn a_phone_with_vulkan_1_1_and_nothing() {
        let mut f = full();
        f.api = crate::gfx::vk::VK_API_VERSION_1_1;
        f.instance_api = crate::gfx::vk::VK_API_VERSION_1_1;
        f.exts = vec![0]; // swapchain only
        f.ext_count = 3;
        f.map2_available = false;
        f.placed_ok = false;
        f.placed_why = "failed guest-buffer map/remap (entry points, -9)".into();
        f.features.truncate(24);
        f.graphics_compute = false;
        f.sparse_binding = false;
        f.sparse_2d = false;
        f.non_resident_strict = false;
        f.sres = false;
        f.formats = vec![(false, false); 7];
        f.device_local_mib = 0;
        let s = text(&f, 8192);
        assert!(s.contains("vk.api=1.1.0\n"), "{s}");
        assert!(s.contains("ext.VK_KHR_swapchain=1\next.count=3\n"), "{s}");
        assert!(s.contains("placed.probe.map2Available=0\nmemory.placedUsable=0\n"), "{s}");
        // 1.1: no driver identity, no 1.3 subgroup limits
        assert!(!s.contains("driver.id="), "{s}");
        assert!(!s.contains("limit.subgroupSize="), "{s}");
        assert!(!s.contains("limit.minSubgroupSize="), "{s}");
        assert!(s.contains("queue.graphicsCompute=0\nqueue.sparseBinding=0\n"), "{s}");
        assert!(s.contains("sparse.residencyImages=0\n"), "{s}");
        assert!(s.contains("format.rgba8=0\nsparse.format.rgba8=0\n"), "{s}");
        assert!(s.ends_with("memory.deviceLocalMiB=0\n"), "{s}");
        // a zero id prints as 0, not 0x0
        let mut f = full();
        f.vendor = 0;
        f.device = 0;
        f.driver_version = 0;
        let s = text(&f, 8192);
        assert!(s.contains("gpu.vendor=0\ngpu.device=0\ndriver.version=0\n"), "{s}");
    }

    #[test]
    fn placed_maps_the_driver_does_not_advertise() {
        let mut f = full();
        f.exts = f.exts.iter().copied().filter(|&k| k != 2).collect();
        f.placed_ext = false;
        f.placed_ok = true;
        let s = text(&f, 8192);
        assert!(s.contains("memory.placedUsable=1\n"), "{s}");
        assert!(s.contains("ext.VK_KHR_map_memory2=1\next.VK_EXT_map_memory_placed=1\nplaced.unadvertised=1\n"), "{s}");
        // and the feature reads as present
        assert!(s.contains("feature.memoryMapPlaced=1\n"), "{s}");
    }
}
