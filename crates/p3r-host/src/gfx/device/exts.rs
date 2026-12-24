//! What the device's extensions and features are chosen from, without a Vulkan call (`vka_dev.c`):
//! the names a driver reports, the instance and device extension lists the device is made with, and the
//! vendor's own extensions for the log.
//!
//! Each extension is optional and the draw path has a fallback when one is absent, so the whole choice is
//! made here in one place and read back field by field where the device is made.

use std::ffi::CStr;

use crate::gfx::vk::*;

/// The names a driver reports, as they were reported.
pub struct Has {
    names: Vec<Box<CStr>>,
}

/// One reported name: up to its first NUL, or to the array's end when the driver did not terminate it.
fn reported(p: &VkExtensionProperties) -> &[u8] {
    // SAFETY: extensionName is a fixed array of 256 bytes owned by the caller's slice.
    let all: &[u8] = unsafe { std::slice::from_raw_parts(p.extensionName.as_ptr().cast::<u8>(), p.extensionName.len()) };
    match all.iter().position(|&b| b == 0) {
        Some(i) => &all[..i],
        None => all,
    }
}

impl Has {
    /// The names of a driver's `vkEnumerate*ExtensionProperties` answer.
    pub fn from_props(props: &[VkExtensionProperties]) -> Has {
        let mut names = Vec::with_capacity(props.len());
        for p in props {
            let b = reported(p);
            let mut owned = b.to_vec();
            owned.push(0);
            // SAFETY: owned ends with the NUL just pushed and holds no other.
            if let Ok(c) = CStr::from_bytes_with_nul(&owned) {
                names.push(c.into());
            }
        }
        Has { names }
    }

    /// Whether the driver reports `name`.
    pub fn has(&self, name: &CStr) -> bool {
        self.names.iter().any(|n| n.to_bytes() == name.to_bytes())
    }

    /// The names holding `_QCOM_`, in the order reported.
    fn vendor(&self) -> impl Iterator<Item = &CStr> {
        self.names.iter().filter(|n| n.to_bytes().windows(6).any(|w| w == b"_QCOM_")).map(|n| &**n)
    }
}

/// The instance's extensions: the surface pair, and both together or neither.
pub fn instance(has: &Has) -> (Vec<&'static CStr>, bool) {
    let mut list = Vec::new();
    let mut surface = false;
    if has.has(VK_KHR_SURFACE_EXTENSION_NAME) && has.has(VK_KHR_ANDROID_SURFACE_EXTENSION_NAME) {
        list.push(VK_KHR_SURFACE_EXTENSION_NAME);
        list.push(VK_KHR_ANDROID_SURFACE_EXTENSION_NAME);
        surface = true;
    }
    (list, surface)
}

/// The device's extensions and the features they carry, in the order the device is made with them.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Chosen {
    pub list: Vec<&'static CStr>,
    /// VK_KHR_swapchain.
    pub swap: bool,
    /// VK_KHR_map_memory2.
    pub map2: bool,
    /// VK_EXT_map_memory_placed, which needs map2.
    pub placed: bool,
    /// VK_GOOGLE_display_timing, which needs swap.
    pub display_timing: bool,
    /// AHardwareBuffer images and sync file semaphores: frame generation's Bloodframe.
    pub bf: bool,
    /// VK_EXT_memory_budget: the image heap's budget.
    pub mem_budget: bool,
    /// Bounded draw ranges come from core 1.4 rather than VK_KHR_maintenance5.
    pub core_m5: bool,
    pub x_fd: bool,
    pub x_push: bool,
    pub x_vin: bool,
    pub x_m5: bool,
    /// Robustness2, KHR when the driver has it, else EXT.
    pub x_rob: Option<&'static CStr>,
    /// 8-bit indices, KHR when the driver has it, else EXT.
    pub x_i8: Option<&'static CStr>,
    /// Instance-rate divisors, KHR when the driver has it, else EXT.
    pub x_div: Option<&'static CStr>,
    /// Graphics pipeline libraries: the KHR and the EXT one, in pairs.
    pub x_gpl: bool,
    /// VK_QCOM_queue_perf_hint.
    pub x_ph: bool,
    /// VK_EXT_device_fault.
    pub x_fault: bool,
    /// Attachment feedback loops: the layout and the dynamic state, in pairs.
    pub x_fbl: bool,
    /// VK_EXT_image_compression_control.
    pub x_icc: bool,
}

/// The KHR name when the driver has it, else the EXT name, else none.
fn khr_or_ext(has: &Has, khr: &'static CStr, ext: &'static CStr) -> Option<&'static CStr> {
    if has.has(khr) {
        Some(khr)
    } else if has.has(ext) {
        Some(ext)
    } else {
        None
    }
}

/// The device's extensions, in the C's order: swapchain, map2, placed, the fd export, display timing,
/// Bloodframe's three, then each optional part of the draw path.
pub fn device(has: &Has, core_1_4: bool) -> Chosen {
    let swap = has.has(VK_KHR_SWAPCHAIN_EXTENSION_NAME);
    let map2 = has.has(VK_KHR_MAP_MEMORY_2_EXTENSION_NAME);
    let placed = map2 && has.has(VK_EXT_MAP_MEMORY_PLACED_EXTENSION_NAME);
    let display_timing = swap && has.has(VK_GOOGLE_DISPLAY_TIMING_EXTENSION_NAME);
    let ahb = has.has(VK_ANDROID_EXTERNAL_MEMORY_ANDROID_HARDWARE_BUFFER_EXTENSION_NAME) && has.has(VK_EXT_QUEUE_FAMILY_FOREIGN_EXTENSION_NAME);
    let bf = ahb && has.has(VK_KHR_EXTERNAL_SEMAPHORE_FD_EXTENSION_NAME);
    let x_gpl = has.has(VK_EXT_GRAPHICS_PIPELINE_LIBRARY_EXTENSION_NAME) && has.has(VK_KHR_PIPELINE_LIBRARY_EXTENSION_NAME);
    let x_fbl = has.has(VK_EXT_ATTACHMENT_FEEDBACK_LOOP_LAYOUT_EXTENSION_NAME) && has.has(VK_EXT_ATTACHMENT_FEEDBACK_LOOP_DYNAMIC_STATE_EXTENSION_NAME);
    let core_m5 = core_1_4;

    let mut list = Vec::new();
    if swap {
        list.push(VK_KHR_SWAPCHAIN_EXTENSION_NAME);
    }
    if map2 {
        list.push(VK_KHR_MAP_MEMORY_2_EXTENSION_NAME);
    }
    if placed {
        list.push(VK_EXT_MAP_MEMORY_PLACED_EXTENSION_NAME);
    }
    let x_fd = has.has(VK_KHR_EXTERNAL_MEMORY_FD_EXTENSION_NAME);
    if x_fd {
        list.push(VK_KHR_EXTERNAL_MEMORY_FD_EXTENSION_NAME);
    }
    if display_timing {
        list.push(VK_GOOGLE_DISPLAY_TIMING_EXTENSION_NAME);
    }
    if bf {
        list.push(VK_ANDROID_EXTERNAL_MEMORY_ANDROID_HARDWARE_BUFFER_EXTENSION_NAME);
        list.push(VK_EXT_QUEUE_FAMILY_FOREIGN_EXTENSION_NAME);
        list.push(VK_KHR_EXTERNAL_SEMAPHORE_FD_EXTENSION_NAME);
    }
    let x_push = has.has(VK_KHR_PUSH_DESCRIPTOR_EXTENSION_NAME);
    let x_vin = has.has(VK_EXT_VERTEX_INPUT_DYNAMIC_STATE_EXTENSION_NAME);
    let x_m5 = !core_m5 && has.has(VK_KHR_MAINTENANCE_5_EXTENSION_NAME);
    if x_m5 {
        list.push(VK_KHR_MAINTENANCE_5_EXTENSION_NAME);
    }
    let x_rob = khr_or_ext(has, VK_KHR_ROBUSTNESS_2_EXTENSION_NAME, VK_EXT_ROBUSTNESS_2_EXTENSION_NAME);
    let x_i8 = khr_or_ext(has, VK_KHR_INDEX_TYPE_UINT8_EXTENSION_NAME, VK_EXT_INDEX_TYPE_UINT8_EXTENSION_NAME);
    let x_div = khr_or_ext(has, VK_KHR_VERTEX_ATTRIBUTE_DIVISOR_EXTENSION_NAME, VK_EXT_VERTEX_ATTRIBUTE_DIVISOR_EXTENSION_NAME);
    if x_push {
        list.push(VK_KHR_PUSH_DESCRIPTOR_EXTENSION_NAME);
    }
    if x_vin {
        list.push(VK_EXT_VERTEX_INPUT_DYNAMIC_STATE_EXTENSION_NAME);
    }
    if let Some(x) = x_rob {
        list.push(x);
    }
    if let Some(x) = x_i8 {
        list.push(x);
    }
    if let Some(x) = x_div {
        list.push(x);
    }
    if x_gpl {
        list.push(VK_KHR_PIPELINE_LIBRARY_EXTENSION_NAME);
        list.push(VK_EXT_GRAPHICS_PIPELINE_LIBRARY_EXTENSION_NAME);
    }
    let x_ph = has.has(c"VK_QCOM_queue_perf_hint");
    if x_ph {
        list.push(c"VK_QCOM_queue_perf_hint");
    }
    let x_fault = has.has(VK_EXT_DEVICE_FAULT_EXTENSION_NAME);
    if x_fault {
        list.push(VK_EXT_DEVICE_FAULT_EXTENSION_NAME);
    }
    if x_fbl {
        list.push(VK_EXT_ATTACHMENT_FEEDBACK_LOOP_LAYOUT_EXTENSION_NAME);
        list.push(VK_EXT_ATTACHMENT_FEEDBACK_LOOP_DYNAMIC_STATE_EXTENSION_NAME);
    }
    let x_icc = has.has(VK_EXT_IMAGE_COMPRESSION_CONTROL_EXTENSION_NAME);
    if x_icc {
        list.push(VK_EXT_IMAGE_COMPRESSION_CONTROL_EXTENSION_NAME);
    }
    let mem_budget = has.has(VK_EXT_MEMORY_BUDGET_EXTENSION_NAME);
    if mem_budget {
        list.push(VK_EXT_MEMORY_BUDGET_EXTENSION_NAME);
    }

    Chosen {
        list,
        swap,
        map2,
        placed,
        display_timing,
        bf,
        mem_budget,
        core_m5,
        x_fd,
        x_push,
        x_vin,
        x_m5,
        x_rob,
        x_i8,
        x_div,
        x_gpl,
        x_ph,
        x_fault,
        x_fbl,
        x_icc,
    }
}

/// The size of the buffer the vendor's extensions are written into.
const VENDOR_BUF: usize = 700;

/// The vendor's own extensions (tile properties, render pass transforms ...), each as " name" with its
/// `VK_` prefix cut, what a tiler-specific path could use. `None` when the driver reports none.
///
/// The text is cut at [`VENDOR_BUF`] bytes as `snprintf` cuts it: each step asks for as many bytes as it
/// needs and the loop stops once what was written has reached the size, so a name that does not fit is
/// still counted and ends the list.
pub fn vendor_line(has: &Has) -> Option<String> {
    let mut q = String::new();
    let mut qn = 0usize;
    for name in has.vendor() {
        if qn >= VENDOR_BUF {
            break;
        }
        // SAFETY: an extension name is ASCII; the prefix was cut above.
        let s = format!(" {}", std::str::from_utf8(&name.to_bytes()[3..]).unwrap_or("?"));
        q.push_str(&s[..s.len().min(VENDOR_BUF - qn - 1)]);
        qn += s.len();
    }
    if qn == 0 {
        None
    } else {
        Some(q)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ext(name: &str) -> VkExtensionProperties {
        let mut p = VkExtensionProperties::default();
        let b = name.as_bytes();
        let n = b.len().min(p.extensionName.len());
        for i in 0..n {
            p.extensionName[i] = b[i] as i8;
        }
        if n < p.extensionName.len() {
            p.extensionName[n] = 0;
        }
        p
    }

    fn has(names: &[&str]) -> Has {
        Has::from_props(&names.iter().map(|n| ext(n)).collect::<Vec<_>>())
    }

    fn all() -> Vec<&'static str> {
        vec![
            VK_KHR_SURFACE_EXTENSION_NAME.to_str().unwrap(),
            VK_KHR_ANDROID_SURFACE_EXTENSION_NAME.to_str().unwrap(),
            VK_KHR_SWAPCHAIN_EXTENSION_NAME.to_str().unwrap(),
            VK_KHR_MAP_MEMORY_2_EXTENSION_NAME.to_str().unwrap(),
            VK_EXT_MAP_MEMORY_PLACED_EXTENSION_NAME.to_str().unwrap(),
            VK_GOOGLE_DISPLAY_TIMING_EXTENSION_NAME.to_str().unwrap(),
            VK_ANDROID_EXTERNAL_MEMORY_ANDROID_HARDWARE_BUFFER_EXTENSION_NAME.to_str().unwrap(),
            VK_EXT_QUEUE_FAMILY_FOREIGN_EXTENSION_NAME.to_str().unwrap(),
            VK_KHR_EXTERNAL_SEMAPHORE_FD_EXTENSION_NAME.to_str().unwrap(),
            VK_KHR_EXTERNAL_MEMORY_FD_EXTENSION_NAME.to_str().unwrap(),
            VK_KHR_PUSH_DESCRIPTOR_EXTENSION_NAME.to_str().unwrap(),
            VK_EXT_VERTEX_INPUT_DYNAMIC_STATE_EXTENSION_NAME.to_str().unwrap(),
            VK_KHR_MAINTENANCE_5_EXTENSION_NAME.to_str().unwrap(),
            VK_KHR_ROBUSTNESS_2_EXTENSION_NAME.to_str().unwrap(),
            VK_KHR_INDEX_TYPE_UINT8_EXTENSION_NAME.to_str().unwrap(),
            VK_KHR_VERTEX_ATTRIBUTE_DIVISOR_EXTENSION_NAME.to_str().unwrap(),
            VK_KHR_PIPELINE_LIBRARY_EXTENSION_NAME.to_str().unwrap(),
            VK_EXT_GRAPHICS_PIPELINE_LIBRARY_EXTENSION_NAME.to_str().unwrap(),
            "VK_QCOM_queue_perf_hint",
            VK_EXT_DEVICE_FAULT_EXTENSION_NAME.to_str().unwrap(),
            VK_EXT_ATTACHMENT_FEEDBACK_LOOP_LAYOUT_EXTENSION_NAME.to_str().unwrap(),
            VK_EXT_ATTACHMENT_FEEDBACK_LOOP_DYNAMIC_STATE_EXTENSION_NAME.to_str().unwrap(),
            VK_EXT_IMAGE_COMPRESSION_CONTROL_EXTENSION_NAME.to_str().unwrap(),
            VK_EXT_MEMORY_BUDGET_EXTENSION_NAME.to_str().unwrap(),
            "VK_QCOM_tile_properties",
            "VK_QCOM_render_pass_transform",
        ]
    }

    #[test]
    fn a_name_is_read_to_its_nul() {
        let h = has(&["VK_KHR_swapchain", "VK_GOOGLE_display_timing"]);
        assert!(h.has(VK_KHR_SWAPCHAIN_EXTENSION_NAME));
        assert!(h.has(VK_GOOGLE_DISPLAY_TIMING_EXTENSION_NAME));
        assert!(!h.has(VK_KHR_SURFACE_EXTENSION_NAME));
        // a name that fills the array has no NUL: it is read to its end
        let mut p = ext("VK_KHR_swapchain");
        p.extensionName = [b'x' as i8; 256];
        let h = Has::from_props(std::slice::from_ref(&p));
        assert_eq!(h.names[0].to_bytes().len(), 256);
    }

    #[test]
    fn the_instance_needs_both_surface_extensions() {
        let (l, s) = instance(&has(&[VK_KHR_SURFACE_EXTENSION_NAME.to_str().unwrap()]));
        assert!(l.is_empty() && !s);
        let (l, s) = instance(&has(&[VK_KHR_ANDROID_SURFACE_EXTENSION_NAME.to_str().unwrap()]));
        assert!(l.is_empty() && !s);
        let (l, s) = instance(&has(&all()));
        assert!(s);
        assert_eq!(l, vec![VK_KHR_SURFACE_EXTENSION_NAME, VK_KHR_ANDROID_SURFACE_EXTENSION_NAME]);
    }

    #[test]
    fn nothing_is_chosen_when_nothing_is_there() {
        let c = device(&has(&[]), false);
        assert!(c.list.is_empty());
        assert!(!c.swap && !c.map2 && !c.placed && !c.display_timing && !c.bf && !c.mem_budget);
        assert!(!c.core_m5 && !c.x_m5 && !c.x_fd && !c.x_push && !c.x_vin);
        assert!(c.x_rob.is_none() && c.x_i8.is_none() && c.x_div.is_none());
        assert!(!c.x_gpl && !c.x_ph && !c.x_fault && !c.x_fbl && !c.x_icc);
    }

    #[test]
    fn the_whole_list_in_the_c_s_order() {
        let c = device(&has(&all()), false);
        assert_eq!(
            c.list,
            vec![
                VK_KHR_SWAPCHAIN_EXTENSION_NAME,
                VK_KHR_MAP_MEMORY_2_EXTENSION_NAME,
                VK_EXT_MAP_MEMORY_PLACED_EXTENSION_NAME,
                VK_KHR_EXTERNAL_MEMORY_FD_EXTENSION_NAME,
                VK_GOOGLE_DISPLAY_TIMING_EXTENSION_NAME,
                VK_ANDROID_EXTERNAL_MEMORY_ANDROID_HARDWARE_BUFFER_EXTENSION_NAME,
                VK_EXT_QUEUE_FAMILY_FOREIGN_EXTENSION_NAME,
                VK_KHR_EXTERNAL_SEMAPHORE_FD_EXTENSION_NAME,
                VK_KHR_MAINTENANCE_5_EXTENSION_NAME,
                VK_KHR_PUSH_DESCRIPTOR_EXTENSION_NAME,
                VK_EXT_VERTEX_INPUT_DYNAMIC_STATE_EXTENSION_NAME,
                VK_KHR_ROBUSTNESS_2_EXTENSION_NAME,
                VK_KHR_INDEX_TYPE_UINT8_EXTENSION_NAME,
                VK_KHR_VERTEX_ATTRIBUTE_DIVISOR_EXTENSION_NAME,
                VK_KHR_PIPELINE_LIBRARY_EXTENSION_NAME,
                VK_EXT_GRAPHICS_PIPELINE_LIBRARY_EXTENSION_NAME,
                c"VK_QCOM_queue_perf_hint",
                VK_EXT_DEVICE_FAULT_EXTENSION_NAME,
                VK_EXT_ATTACHMENT_FEEDBACK_LOOP_LAYOUT_EXTENSION_NAME,
                VK_EXT_ATTACHMENT_FEEDBACK_LOOP_DYNAMIC_STATE_EXTENSION_NAME,
                VK_EXT_IMAGE_COMPRESSION_CONTROL_EXTENSION_NAME,
                VK_EXT_MEMORY_BUDGET_EXTENSION_NAME,
            ]
        );
        assert!(c.swap && c.map2 && c.placed && c.display_timing && c.bf && c.mem_budget);
        assert!(c.x_ph && c.x_fault && c.x_fbl && c.x_icc && c.x_gpl);
    }

    #[test]
    fn a_pair_needs_both_halves() {
        // placed needs map2
        let c = device(&has(&[VK_EXT_MAP_MEMORY_PLACED_EXTENSION_NAME.to_str().unwrap()]), false);
        assert!(!c.placed && !c.list.contains(&VK_EXT_MAP_MEMORY_PLACED_EXTENSION_NAME));
        let c = device(&has(&[VK_EXT_MAP_MEMORY_PLACED_EXTENSION_NAME.to_str().unwrap(), VK_KHR_MAP_MEMORY_2_EXTENSION_NAME.to_str().unwrap()]), false);
        assert!(c.placed);
        // display timing needs swap
        let c = device(&has(&[VK_GOOGLE_DISPLAY_TIMING_EXTENSION_NAME.to_str().unwrap()]), false);
        assert!(!c.display_timing && !c.list.contains(&VK_GOOGLE_DISPLAY_TIMING_EXTENSION_NAME));
        // Bloodframe needs all three
        let c = device(&has(&[VK_ANDROID_EXTERNAL_MEMORY_ANDROID_HARDWARE_BUFFER_EXTENSION_NAME.to_str().unwrap()]), false);
        assert!(!c.bf);
        let c = device(
            &has(&[
                VK_ANDROID_EXTERNAL_MEMORY_ANDROID_HARDWARE_BUFFER_EXTENSION_NAME.to_str().unwrap(),
                VK_EXT_QUEUE_FAMILY_FOREIGN_EXTENSION_NAME.to_str().unwrap(),
            ]),
            false,
        );
        assert!(!c.bf && !c.list.contains(&VK_ANDROID_EXTERNAL_MEMORY_ANDROID_HARDWARE_BUFFER_EXTENSION_NAME));
        let c = device(&has(&all()), false);
        assert!(c.bf);
        // the two pipeline library extensions and the two feedback loop extensions come in pairs
        let c = device(&has(&[VK_EXT_GRAPHICS_PIPELINE_LIBRARY_EXTENSION_NAME.to_str().unwrap()]), false);
        assert!(!c.x_gpl && !c.list.contains(&VK_EXT_GRAPHICS_PIPELINE_LIBRARY_EXTENSION_NAME));
        let c = device(&has(&[VK_EXT_ATTACHMENT_FEEDBACK_LOOP_DYNAMIC_STATE_EXTENSION_NAME.to_str().unwrap()]), false);
        assert!(!c.x_fbl && !c.list.contains(&VK_EXT_ATTACHMENT_FEEDBACK_LOOP_DYNAMIC_STATE_EXTENSION_NAME));
    }

    #[test]
    fn the_khr_name_wins_over_the_ext_one() {
        let c = device(&has(&[VK_EXT_ROBUSTNESS_2_EXTENSION_NAME.to_str().unwrap(), VK_EXT_INDEX_TYPE_UINT8_EXTENSION_NAME.to_str().unwrap(), VK_EXT_VERTEX_ATTRIBUTE_DIVISOR_EXTENSION_NAME.to_str().unwrap()]), false);
        assert_eq!(c.x_rob, Some(VK_EXT_ROBUSTNESS_2_EXTENSION_NAME));
        assert_eq!(c.x_i8, Some(VK_EXT_INDEX_TYPE_UINT8_EXTENSION_NAME));
        assert_eq!(c.x_div, Some(VK_EXT_VERTEX_ATTRIBUTE_DIVISOR_EXTENSION_NAME));
        let c = device(&has(&[VK_KHR_ROBUSTNESS_2_EXTENSION_NAME.to_str().unwrap(), VK_EXT_INDEX_TYPE_UINT8_EXTENSION_NAME.to_str().unwrap(), VK_KHR_VERTEX_ATTRIBUTE_DIVISOR_EXTENSION_NAME.to_str().unwrap()]), false);
        assert_eq!(c.x_rob, Some(VK_KHR_ROBUSTNESS_2_EXTENSION_NAME));
        assert_eq!(c.x_i8, Some(VK_EXT_INDEX_TYPE_UINT8_EXTENSION_NAME));
        assert_eq!(c.x_div, Some(VK_KHR_VERTEX_ATTRIBUTE_DIVISOR_EXTENSION_NAME));
        // neither: none, and nothing in the list
        let c = device(&has(&[]), false);
        assert!(c.x_rob.is_none() && c.x_i8.is_none() && c.x_div.is_none());
    }

    #[test]
    fn core_1_4_takes_maintenance_5_from_the_core() {
        let c = device(&has(&[VK_KHR_MAINTENANCE_5_EXTENSION_NAME.to_str().unwrap()]), true);
        assert!(c.core_m5 && !c.x_m5 && !c.list.contains(&VK_KHR_MAINTENANCE_5_EXTENSION_NAME));
        let c = device(&has(&[VK_KHR_MAINTENANCE_5_EXTENSION_NAME.to_str().unwrap()]), false);
        assert!(!c.core_m5 && c.x_m5 && c.list.contains(&VK_KHR_MAINTENANCE_5_EXTENSION_NAME));
    }

    #[test]
    fn the_vendor_line_is_cut_at_700_bytes() {
        assert_eq!(vendor_line(&has(&[])), None);
        // the VK_ prefix is cut, as the C's name + 3 does
        assert_eq!(vendor_line(&has(&["VK_QCOM_tile_properties"])), Some(" QCOM_tile_properties".to_owned()));
        // a name without _QCOM_ is not the vendor's
        assert_eq!(vendor_line(&has(&["VK_KHR_swapchain", "VK_QCOM_x_QCOM"])), Some(" QCOM_x_QCOM".to_owned()));
        // the cut: each name asks for what it needs, and the loop stops once the size is reached. Four
        // names of 200 bytes each want 804; the fourth writes only the 96 bytes left and ends the list.
        let long: Vec<String> = (0..4).map(|i| format!("VK_QCOM_{}{}", "a".repeat(192), i)).collect();
        let refs: Vec<&str> = long.iter().map(|s| s.as_str()).collect();
        let c = vendor_line(&has(&refs)).unwrap();
        assert_eq!(c.len(), VENDOR_BUF - 1);
        assert!(c.starts_with(' '));
        assert!(c.ends_with('a'));
        // a name longer than the room left is written as far as it fits and still counts in full
        let one = format!("VK_QCOM_{}", "a".repeat(700));
        let c = vendor_line(&has(&[&one, "VK_QCOM_short"])).unwrap();
        assert_eq!(c.len(), 265);
        assert!(c.contains("short"));
    }
}
