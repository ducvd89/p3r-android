//! The graphics drivers.

use super::{optional, text};
use crate::drivers::{self, Driver};
use crate::wire;
use p3r_jni::Object;
use std::fs::File;
use std::os::fd::BorrowedFd;
use std::path::Path;

fn row(root: &Path, d: &Driver) -> String {
    wire::record(&[&d.dir, &d.name, &d.version, &root.join(&d.dir).to_string_lossy()])
}

/// `fd` stays the caller's; `file` is the zip's name, used when the driver does not name itself.
fn install(root: &str, fd: i32, file: &str) -> String {
    let done = (|| {
        if fd < 0 || !Path::new(root).is_absolute() {
            return Err("The file cannot be read.".to_string());
        }
        // SAFETY: the caller's descriptor stays open for the call; it is only duplicated here.
        let own = unsafe { BorrowedFd::borrow_raw(fd) }.try_clone_to_owned().map_err(|e| e.to_string())?;
        drivers::install(Path::new(root), &mut std::io::BufReader::new(File::from(own)), drivers::fallback_name(file)).map_err(|e| e.to_string())
    })();
    match done {
        Ok(d) => wire::record(&["ok", &d.dir, &d.name]),
        Err(why) => wire::record(&["error", &why]),
    }
}

fn list(root: &str) -> String {
    let root = Path::new(root);
    drivers::list(root).iter().map(|d| row(root, d)).collect::<Vec<_>>().join("\n")
}

/// None when it is gone, else why not.
fn remove(root: &str, dir: &str) -> Option<String> {
    drivers::remove(Path::new(root), dir).err().map(|e| e.to_string())
}

/// `name TAB size TAB address`, one line a zip; None when the answer is no list of releases.
fn releases(json: &str) -> Option<String> {
    let list = drivers::assets(json)?;
    let fits = list.iter().filter(|a| a.size <= drivers::MAX_ZIP);
    Some(fits.map(|a| wire::record(&[&a.name, &a.size.to_string(), &a.url])).collect::<Vec<_>>().join("\n"))
}

core!(Java_dev_p3r_Core_driverInstall(env, root: Object, fd: i32, file: Object) -> Object { env.new_string(&install(&text(env, root), fd, &text(env, file))) });
core!(Java_dev_p3r_Core_driverList(env, root: Object) -> Object { env.new_string(&list(&text(env, root))) });
core!(Java_dev_p3r_Core_driverRemove(env, root: Object, dir: Object) -> Object { optional(env, remove(&text(env, root), &text(env, dir))) });
core!(Java_dev_p3r_Core_driverReleases(env, json: Object) -> Object { optional(env, releases(&text(env, json))) });
