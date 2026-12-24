//! Guest paths on host folders.
//!
//! Horizon's names are case-sensitive; a host folder may not be. A component is matched exactly against the
//! entries' guest names. When a new name collides with another only by case, the entry gets a name of its
//! own, `.dm-case-<n>`, and its guest name in an extended attribute, which a save's commit copies along.

use crate::save::{Errno, errno_of};
use std::borrow::Cow;
use std::ffi::{CStr, CString, OsStr, OsString};
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

const ALIAS: &[u8] = b".dm-case-";
/// The attribute's name in existing saves. Linux keeps an application's attributes under `user.`.
const ATTRIBUTE: &CStr = c"user.org.d2rmobile.guest-name";
#[cfg(target_os = "android")]
const NO_ATTRIBUTE: Errno = libc::ENODATA;
#[cfg(not(target_os = "android"))]
const NO_ATTRIBUTE: Errno = libc::ENOATTR;

/// Horizon turns each backslash into a slash before it reads a path.
pub fn forward_slashes(p: &[u8]) -> Cow<'_, [u8]> {
    if p.contains(&b'\\') { p.iter().map(|&c| if c == b'\\' { b'/' } else { c }).collect::<Vec<_>>().into() } else { p.into() }
}

/// A path after its mount name, without "." and "..". Going above the root is an error.
pub fn normalize(rest: &[u8]) -> Result<Vec<u8>, Errno> {
    let mut parts: Vec<&[u8]> = Vec::new();
    for part in rest.split(|&c| c == b'/') {
        match part {
            b"" | b"." => {}
            b".." => {
                parts.pop().ok_or(libc::ENOENT)?;
            }
            _ => parts.push(part),
        }
    }
    Ok(parts.join(&b'/'))
}

fn c_path(p: &Path) -> Result<CString, Errno> {
    CString::new(p.as_os_str().as_bytes()).map_err(|_| libc::ENOENT)
}

/// Shared storage keeps no `user.` attributes and says "not supported": none can be there.
fn attribute_error() -> Errno {
    match errno_of(&io::Error::last_os_error()) {
        libc::EOPNOTSUPP => NO_ATTRIBUTE,
        e => e,
    }
}

fn read_attribute(p: &Path, out: &mut [u8]) -> Result<usize, Errno> {
    let p = c_path(p)?;
    #[cfg(target_os = "android")]
    // SAFETY: NUL-terminated strings, and `out`'s own length.
    let n = unsafe { libc::lgetxattr(p.as_ptr(), ATTRIBUTE.as_ptr(), out.as_mut_ptr().cast(), out.len()) };
    #[cfg(not(target_os = "android"))]
    // SAFETY: as above.
    let n = unsafe { libc::getxattr(p.as_ptr(), ATTRIBUTE.as_ptr(), out.as_mut_ptr().cast(), out.len(), 0, libc::XATTR_NOFOLLOW) };
    usize::try_from(n).map_err(|_| attribute_error())
}

fn write_attribute(p: &Path, value: Option<&[u8]>) -> Result<(), Errno> {
    let p = c_path(p)?;
    // SAFETY: NUL-terminated strings and the value's own length.
    let r = unsafe {
        #[cfg(target_os = "android")]
        match value {
            Some(v) => libc::lsetxattr(p.as_ptr(), ATTRIBUTE.as_ptr(), v.as_ptr().cast(), v.len(), 0),
            None => libc::lremovexattr(p.as_ptr(), ATTRIBUTE.as_ptr()),
        }
        #[cfg(not(target_os = "android"))]
        match value {
            Some(v) => libc::setxattr(p.as_ptr(), ATTRIBUTE.as_ptr(), v.as_ptr().cast(), v.len(), 0, libc::XATTR_NOFOLLOW),
            None => libc::removexattr(p.as_ptr(), ATTRIBUTE.as_ptr(), libc::XATTR_NOFOLLOW),
        }
    };
    match r {
        0 => Ok(()),
        _ => match attribute_error() {
            e if value.is_none() && e == NO_ATTRIBUTE => Ok(()),
            e => Err(e),
        },
    }
}

/// The name the game knows an entry by. Only aliases carry the attribute, so no other entry is asked.
pub fn guest_name(parent: &Path, physical: &OsStr) -> Result<Vec<u8>, Errno> {
    if !physical.as_bytes().starts_with(ALIAS) {
        return Ok(physical.as_bytes().to_vec());
    }
    let mut out = vec![0; 0x301];
    match read_attribute(&parent.join(physical), &mut out) {
        Ok(n) => {
            out.truncate(n);
            Ok(out)
        }
        Err(e) if e == NO_ATTRIBUTE => Ok(physical.as_bytes().to_vec()),
        Err(e) => Err(e),
    }
}

/// The host name of `name` in `parent`; with `create`, one for an entry that is not there yet.
fn component(parent: &Path, name: &[u8], create: bool) -> Result<OsString, Errno> {
    for e in std::fs::read_dir(parent).map_err(|e| errno_of(&e))? {
        let physical = e.map_err(|e| errno_of(&e))?.file_name();
        if guest_name(parent, &physical)? == name {
            return Ok(physical);
        }
    }
    if !create {
        return Err(libc::ENOENT);
    }
    let free = |p: &OsStr| match std::fs::symlink_metadata(parent.join(p)) {
        Ok(_) => Ok(false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(errno_of(&e)),
    };
    let mut physical = OsString::from_vec(name.to_vec());
    // no entry has the guest name, but one has the host name: the folder ignores case
    let mut i = 0;
    while !free(&physical)? {
        i += 1;
        physical = format!(".dm-case-{i}").into();
    }
    Ok(physical)
}

/// The host path of a normalized guest path under `root`. With `create` the last part may be missing.
pub fn host_path(root: &Path, rest: &[u8], create: bool) -> Result<PathBuf, Errno> {
    let mut path = root.to_path_buf();
    let mut parts = rest.split(|&c| c == b'/').filter(|p| !p.is_empty()).peekable();
    while let Some(part) = parts.next() {
        if part.len() > crate::nup::NAME_MAX {
            return Err(libc::ENAMETOOLONG);
        }
        let physical = component(&path, part, create && parts.peek().is_none())?;
        path.push(physical);
    }
    Ok(path)
}

/// Records the guest name of the entry just made at `host` for the guest path `path`.
pub fn set_guest_name(host: &Path, path: &[u8]) -> Result<(), Errno> {
    let path = forward_slashes(path);
    let guest = path.rsplit(|&c| c == b'/' || c == b':').find(|p| !p.is_empty()).unwrap_or_default();
    let physical = host.file_name().map(OsStr::as_bytes).unwrap_or_default();
    if physical != guest { write_attribute(host, Some(guest)) } else { write_attribute(host, None) }
}
