//! Runs one of `p3r-pack`'s commands (`prepare`, `live`, `enemies`) inside the app's process.

use p3r_pack::{cli, pack, report};
use std::fs::File;
use std::path::Path;
use std::sync::Mutex;

/// The code a second command gets while one runs.
pub const BUSY: i32 = -2;

static RUNNING: Mutex<()> = Mutex::new(());

/// Runs the command in `args`; its lines go to `out`, which is closed at the end. Returns the exit code: 0,
/// 1 (the last `[RED]` line says why), [`report::INTERRUPTED`] or [`BUSY`].
pub fn run(args: &[String], out: File) -> i32 {
    let Ok(_one) = RUNNING.try_lock() else { return BUSY };
    report::begin(Some(out));
    let code = cli::run(args, &cli::full());
    report::begin(None);
    code
}

/// Asks the running command to stop at its next piece of work.
pub fn cancel() {
    report::cancel();
}

/// What `<module>.android.key` holds in a pack this app version made, as `module<TAB>key` lines, from the
/// folder of rewrite plans. `None` when it cannot be read.
pub fn pack_keys(plans: &Path) -> Option<String> {
    let mut rows = Vec::new();
    for entry in std::fs::read_dir(plans).ok()? {
        let path = entry.ok()?.path();
        if path.extension().is_some_and(|e| e == "plan") {
            let name = path.file_stem()?.to_str()?;
            rows.push(format!("{name}\t{}", pack::module_key(name, &std::fs::read(&path).ok()?)));
        }
    }
    rows.sort();
    (!rows.is_empty()).then(|| rows.join("\n"))
}
