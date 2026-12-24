//! One line into the system log (stderr off the phone).

#[cfg(target_os = "android")]
pub fn line(text: &str) {
    use std::ffi::{CString, c_char, c_int};
    const INFO: c_int = 4;
    #[link(name = "log")]
    unsafe extern "C" {
        fn __android_log_write(priority: c_int, tag: *const c_char, text: *const c_char) -> c_int;
    }
    let text = CString::new(text.replace('\0', " ")).unwrap_or_default();
    // SAFETY: two NUL-terminated strings.
    unsafe { __android_log_write(INFO, c"p3rapp".as_ptr(), text.as_ptr()) };
}

#[cfg(not(target_os = "android"))]
pub fn line(text: &str) {
    eprintln!("{text}");
}
