//! The step log the app reads, line by line (`PackService`'s tail): progress, stage and `[RED]` lines,
//! and the two ways it stops a step: the hold file (the phone is too hot) and the cancel flag.

use std::fs::File;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;

/// The exit code of an interrupted tool.
pub const INTERRUPTED: i32 = 130;

static CANCEL: AtomicBool = AtomicBool::new(false);

/// Where the lines go when the app runs a command in its own process: a pipe's end. Standard output otherwise.
static SINK: Mutex<Option<File>> = Mutex::new(None);

/// Sends every later line to `to` (`None`: standard output again) and forgets an earlier cancel.
pub fn begin(to: Option<File>) {
    *SINK.lock().unwrap_or_else(|e| e.into_inner()) = to;
    CANCEL.store(false, Relaxed);
}

/// One whole line at once, flushed: the app reads the log as it grows.
pub fn line(text: &str) {
    if let Some(out) = SINK.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        let _ = out.write_all(format!("{text}\n").as_bytes());
        return;
    }
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{text}");
    let _ = out.flush();
}

fn progress_line(done: u64, total: u64, stage: Option<&str>) -> String {
    match stage {
        Some(s) => format!("progress {done} {total} {s}"),
        None => format!("progress {done} {total}"),
    }
}

/// `stage` is one word.
pub fn progress(done: u64, total: u64, stage: Option<&str>) {
    line(&progress_line(done, total, stage));
}

pub fn stage(text: &str) {
    line(&format!("stage: {text}"));
}

/// The reason a step failed: the app shows the last one.
pub fn red(reason: &str) {
    line(&format!("[RED] {}", reason.replace('\n', " ")));
}

pub fn cancel() {
    CANCEL.store(true, Relaxed);
}

fn hold_file() -> Option<PathBuf> {
    std::env::var_os("PN_HOLD_FILE").filter(|p| !p.is_empty()).map(PathBuf::from)
}

/// Waits while the hold file is there, and says so in the words the app looks for. A cancel ends the wait.
fn wait_while(held: impl Fn() -> bool, pause: Duration, say: impl Fn(&str)) {
    if !held() {
        return;
    }
    say("  held where it is (the phone is too hot): it goes on from here");
    while held() && !CANCEL.load(Relaxed) {
        std::thread::sleep(pause);
    }
    say("  going on from where it was held");
}

/// Call between two pieces of work. `Err` when the step is to end.
pub fn checkpoint() -> crate::Result<()> {
    if let Some(file) = hold_file() {
        wait_while(|| file.exists(), Duration::from_millis(500), line);
    }
    if CANCEL.load(Relaxed) { Err("interrupted".into()) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    #[test]
    fn progress_lines_have_the_apps_two_shapes() {
        assert_eq!(progress_line(3, 7, None), "progress 3 7");
        assert_eq!(progress_line(3, 7, Some("code")), "progress 3 7 code");
    }

    #[test]
    fn a_hold_is_waited_out_and_said() {
        let left = Cell::new(3);
        let said = RefCell::new(Vec::new());
        let held = || {
            left.set(left.get() - 1);
            left.get() > 0
        };
        wait_while(held, Duration::ZERO, |s| said.borrow_mut().push(s.trim().to_string()));
        assert_eq!(said.borrow().len(), 2);
        assert!(said.borrow()[0].starts_with("held where it is"));
        said.borrow_mut().clear();
        wait_while(|| false, Duration::ZERO, |s| said.borrow_mut().push(s.to_string()));
        assert!(said.borrow().is_empty());
    }
}
