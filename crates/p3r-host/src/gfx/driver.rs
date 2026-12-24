//! The GPU driver the replay runs on: the system's, or one the launcher installed into the app's private
//! files (a Mesa Turnip build, another Qualcomm release), loaded through libadrenotools: a private copy
//! of the system libvulkan.so in a linker namespace of its own, whose hook answers the loader's request
//! for the vendor driver with the custom one.
//!
//! `DM_VK_DRIVER=<folder>` holds the driver and its meta.json ("libraryName": the .so to load);
//! `DM_VK_DRIVER=<path>.so` is that library, whatever else it loads being in its folder; unset, empty or
//! `system` is the system's. `DM_VK_HOOKDIR` overrides where the hook libraries are. A driver that does
//! not load falls back to the system's with a `[RED]` line.

/// The parts of the `.so` form of `DM_VK_DRIVER`: the folder (with its `/`) and the library's name.
/// `None` for a form that is not handled here (no `/`, or too long for a path or a file name).
pub fn split_library(path: &str) -> Option<(&str, &str)> {
    let slash = path.rfind('/')?;
    let (dir, name) = path.split_at(slash + 1);
    (dir.len() < 1024 && name.len() < 256).then_some((dir, name))
}

/// `path` with the `/` a folder name is joined with.
pub fn as_folder(path: &str) -> String {
    if path.ends_with('/') { path.into() } else { format!("{path}/") }
}

/// The one string the loader needs from a driver's meta.json, "libraryName"; a file name, never a path.
pub fn library_name(meta: &[u8]) -> Option<&str> {
    const KEY: &[u8] = b"\"libraryName\"";
    let text = &meta[..meta.len().min(8191)];
    let text = &text[..text.iter().position(|&c| c == 0).unwrap_or(text.len())];
    let after = |t: &[u8], c: u8| t.iter().position(|&x| x == c).map(|i| i + 1);
    let mut rest = &text[text.windows(KEY.len()).position(|w| w == KEY)? + KEY.len()..];
    rest = &rest[after(rest, b':')?..];
    rest = &rest[after(rest, b'"')?..];
    let value = &rest[..after(rest, b'"')? - 1];
    if value.is_empty() || value.len() >= 256 || value.contains(&b'/') {
        return None;
    }
    std::str::from_utf8(value).ok()
}

/// The custom driver's name in the pipeline cache's file name (`vk_pipelines-<tag>…`), so it must not
/// change for a driver: the folder's name, else the library's, with everything but ASCII letters,
/// digits, `-`, `_` and `.` turned into `_`. `dir` ends with `/`.
pub fn tag(dir: &str, name: &str) -> String {
    let parent = dir.strip_suffix('/').unwrap_or(dir);
    let folder = parent.rsplit('/').next().unwrap_or("");
    let base = if folder.is_empty() { name } else { folder };
    base.bytes()
        .take(95)
        .map(|c| if c.is_ascii_alphanumeric() || b"-_.".contains(&c) { c as char } else { '_' })
        .collect()
}

/// The system Adreno driver's version from its library ("V@0863": 863, for 512.863); 0 when not found.
pub fn adreno_version(library: &[u8]) -> i32 {
    library
        .windows(7)
        .filter(|w| w.starts_with(b"V@") && w[2].is_ascii_digit() && w[5].is_ascii_digit())
        .map(|w| crate::env::atoi(&String::from_utf8_lossy(&w[2..])))
        .find(|&v| v != 0)
        .unwrap_or(0)
}

#[cfg(target_os = "android")]
mod open {
    use super::*;
    use crate::env;
    use std::ffi::{CStr, CString, OsStr, c_char, c_int, c_void};
    use std::io::Read;
    use std::os::unix::ffi::OsStrExt;
    use std::ptr;
    use std::sync::{Mutex, OnceLock};

    /// adrenotools/priv.h
    const ADRENOTOOLS_DRIVER_CUSTOM: c_int = 1;
    type OpenLibvulkan = unsafe extern "C" fn(
        c_int,
        c_int,
        *const c_char,
        *const c_char,
        *const c_char,
        *const c_char,
        *const c_char,
        *mut *mut c_void,
    ) -> *mut c_void;

    static LIBRARY: OnceLock<usize> = OnceLock::new();
    static TAG: OnceLock<CString> = OnceLock::new();
    /// What the Turnip hint did. The driver is opened before the game's log is, so it is said at
    /// device creation.
    static NOTE: Mutex<String> = Mutex::new(String::new());

    /// The libvulkan handle of the custom driver, null for the system's. Opened once per process: the
    /// readiness check may ask before the replay does, and both must get the same library (adrenotools
    /// would load the driver a second time into another namespace).
    #[unsafe(no_mangle)]
    pub extern "C" fn vka_driver_open() -> *mut c_void {
        *LIBRARY.get_or_init(|| load().map_or(0, |l| l as usize)) as *mut c_void
    }

    /// A file-name-safe name of the custom driver in use, null for the system's.
    #[unsafe(no_mangle)]
    pub extern "C" fn vka_driver_tag() -> *const c_char {
        TAG.get().map_or(ptr::null(), |t| t.as_ptr())
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn vka_driver_notes() {
        let note = std::mem::take(&mut *NOTE.lock().unwrap_or_else(|e| e.into_inner()));
        if !note.is_empty() {
            log!("[vk] {note}");
        }
    }

    /// Adreno 740: the texture unit's UBWC flag hint is one register for every driver on the GPU and
    /// has to match the system driver's (v6xx drivers leave it off, v7xx ones set it). Mesa's default
    /// for the 740 is off, so Turnip next to a v7xx system driver flips it under SurfaceFlinger and
    /// what the system composites from compressed buffers flickers. So set it from the system
    /// driver's version; the environment's own `FD_DEV_FEATURES` wins.
    fn ubwc_hint() {
        let note = |n: String| *NOTE.lock().unwrap_or_else(|e| e.into_inner()) = n;
        if env::is_set("FD_DEV_FEATURES") {
            return note("Turnip: FD_DEV_FEATURES set by the environment, kept".into());
        }
        let mut model = [0u8; 63];
        let n = std::fs::File::open("/sys/class/kgsl/kgsl-3d0/gpu_model").and_then(|mut f| f.read(&mut model)).unwrap_or(0);
        let model = String::from_utf8_lossy(&model[..n]);
        if !model.starts_with("Adreno740") {
            return note(format!("Turnip: not an Adreno 740 (gpu_model \"{model}\"): FD_DEV_FEATURES left alone"));
        }
        let version = std::fs::read("/vendor/lib64/libGLESv2_adreno.so").map_or(0, |l| adreno_version(&l));
        if version == 0 {
            return note("Turnip on an Adreno 740: the system driver's version was not found, FD_DEV_FEATURES left alone".into());
        }
        let value = if version >= 700 { c"enable_tp_ubwc_flag_hint=1" } else { c"enable_tp_ubwc_flag_hint=0" };
        // SAFETY: NUL-terminated strings; before the driver that reads the variable is loaded.
        unsafe { libc::setenv(c"FD_DEV_FEATURES".as_ptr(), value.as_ptr(), 0) };
        note(format!(
            "Turnip on an Adreno 740 ({model}), system driver V@{version:04}: FD_DEV_FEATURES={}",
            env::get("FD_DEV_FEATURES").unwrap_or_default()
        ));
    }

    /// Where the hook libraries are: `DM_VK_HOOKDIR`, else the folder libnxhost.so came from. Inside
    /// the APK that is "…/base.apk!/lib/arm64-v8a", where the hooks are beside it; the linker
    /// searches zip paths too.
    fn hook_dir() -> Option<String> {
        if let Some(d) = env::non_empty("DM_VK_HOOKDIR") {
            return Some(as_folder(&d));
        }
        // SAFETY: a plain struct of pointers that dladdr fills for an address in this library; its
        // strings live as long as the library.
        let file = unsafe {
            let mut di: libc::Dl_info = std::mem::zeroed();
            if libc::dladdr(vka_driver_open as *const c_void, &mut di) == 0 || di.dli_fname.is_null() {
                return None;
            }
            CStr::from_ptr(di.dli_fname).to_string_lossy()
        };
        Some(file[..file.rfind('/')? + 1].into())
    }

    fn load() -> Option<*mut c_void> {
        let driver = env::non_empty("DM_VK_DRIVER").filter(|d| d != "system")?;
        let (dir, name) = if driver.len() > 3 && driver.ends_with(".so") {
            let Some((dir, name)) = split_library(&driver) else {
                log!("[RED] vk: DM_VK_DRIVER={driver}: not a full path: the system driver is used");
                return None;
            };
            (dir.to_owned(), name.to_owned())
        } else {
            let meta = std::fs::read(OsStr::from_bytes(format!("{driver}/meta.json").as_bytes())).unwrap_or_default();
            let Some(name) = library_name(&meta) else {
                log!("[RED] vk: DM_VK_DRIVER={driver}: no meta.json with a libraryName there: the system driver is used");
                return None;
            };
            (as_folder(&driver), name.to_owned())
        };
        // shared storage is mounted without exec: dlopen fails there
        if dir.starts_with("/sdcard/") || dir.starts_with("/storage/") {
            log!(
                "[RED] vk: DM_VK_DRIVER={driver} is on shared storage, where libraries cannot be loaded: install the driver from the launcher (it goes into the app's private files)"
            );
        }
        let Some(hook) = hook_dir() else {
            log!("[RED] vk: DM_VK_DRIVER: cannot tell where libnxhost.so is: the system driver is used");
            return None;
        };
        // Turnip (Mesa's Adreno driver): before it reads FD_DEV_FEATURES at its first device
        if name.starts_with("vulkan.ad0") {
            ubwc_hint();
        }
        let (c_hook, c_dir, c_name) = (CString::new(hook.as_str()).ok()?, CString::new(dir.as_str()).ok()?, CString::new(name.as_str()).ok()?);
        // libadrenotools is a library of its own, opened only when a driver is named: its constructor
        // changes dlopen's page protection, which the system driver's path must not see.
        // SAFETY: NUL-terminated strings; the symbol has adrenotools' signature (adrenotools/driver.h).
        let lib = unsafe {
            let tools = libc::dlopen(c"libnxadreno.so".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
            let symbol = if tools.is_null() { ptr::null_mut() } else { libc::dlsym(tools, c"adrenotools_open_libvulkan".as_ptr()) };
            if symbol.is_null() {
                let e = libc::dlerror();
                let why = if e.is_null() { "(null)".into() } else { CStr::from_ptr(e).to_string_lossy() };
                log!("[RED] vk: DM_VK_DRIVER: libnxadreno.so not loaded ({why}): the system driver is used");
                return None;
            }
            let open: OpenLibvulkan = std::mem::transmute(symbol);
            open(
                libc::RTLD_NOW,
                ADRENOTOOLS_DRIVER_CUSTOM,
                ptr::null(),
                c_hook.as_ptr(),
                c_dir.as_ptr(),
                c_name.as_ptr(),
                ptr::null(),
                ptr::null_mut(),
            )
        };
        if lib.is_null() {
            log!(
                "[RED] vk: DM_VK_DRIVER: adrenotools could not load {dir}{name} (hooks in {hook}; logcat tags adrenotools / hook_impl say why): the system driver is used"
            );
            return None;
        }
        let tag = TAG.get_or_init(|| CString::new(tag(&dir, &name)).unwrap_or_default());
        // VKA_PCACHE_GEN (vka_fpenv.h) is "-fp0"
        log!("[vk] custom GPU driver: {dir}{name} (hooks in {hook}), pipeline cache vk_pipelines-{}-fp0.bin", tag.to_string_lossy());
        Some(lib)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meta_json_library_name() {
        assert_eq!(library_name(br#"{"name":"T","libraryName" : "vulkan.ad07xx.so"}"#), Some("vulkan.ad07xx.so"));
        for bad in [&b"{}"[..], br#"{"libraryName":""}"#, br#"{"libraryName":"../x.so"}"#, br#"{"libraryName":"x"#, b"\0\"libraryName\":\"a\""] {
            assert_eq!(library_name(bad), None);
        }
    }

    #[test]
    fn the_tag_is_the_folder_or_the_library() {
        assert_eq!(tag("/data/x/gpu_drivers/Turnip_v27.0.0-R4/", "vulkan.ad07xx.so"), "Turnip_v27.0.0-R4");
        assert_eq!(tag("/a/My driver (2)/", "v.so"), "My_driver__2_");
        assert_eq!(tag("/", "vulkan.adreno.so"), "vulkan.adreno.so");
        assert_eq!(tag("/a//", "v.so"), "v.so");
        assert_eq!(tag(&format!("/{}/", "x".repeat(200)), "v.so").len(), 95);
    }

    #[test]
    fn library_form_and_folders() {
        assert_eq!(split_library("/a/b/v.so"), Some(("/a/b/", "v.so")));
        assert_eq!(split_library("v.so"), None);
        assert_eq!(as_folder("/a"), "/a/");
        assert_eq!(as_folder("/a/"), "/a/");
    }

    #[test]
    fn system_driver_version() {
        assert_eq!(adreno_version(b"...V@0000.0 x V@0863.0 (GIT@..)"), 863);
        assert_eq!(adreno_version(b"V@08"), 0);
    }
}
