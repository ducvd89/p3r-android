//! Buffer textures (`NVN_TEXTURE_TARGET_BUFFER`) on the Vulkan replay: a typed view of a pool's memory,
//! read through a texture handle.
//!
//! [`rules`]: how one bound to a texel buffer slot is read (its users, vka_draw.c and vka_tex.c, are still
//! C and take the same rules from vka_tbuf.h).
//! [`shape`]: the image shape a buffer texture is read as, its size and the regions that copy it: pure
//! arithmetic, tested off the device.
//! [`live`]: the views and the images themselves (`vka_tbuf.c`): the Vulkan calls, the tables and the
//! barriers around them.

#[cfg(all(target_os = "android", not(test)))]
pub mod live;
pub mod rules;
pub mod shape;
