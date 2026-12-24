//! Image memory: small images share 64 MiB blocks instead of a VkDeviceMemory each.

#[allow(dead_code)]
mod extents;
#[allow(dead_code)]
mod family;
#[allow(dead_code)]
mod zshare;
#[cfg(all(target_os = "android", not(test)))]
mod live;