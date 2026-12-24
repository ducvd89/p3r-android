//! The files the pace lines read, over a path prefix or over text a test gives: the CPU policies, the
//! GPU's two clock places, and a thread's schedstat, status, stat and comm.

use super::pace::{Thr, schedstat, status};

/// Where a reader takes its files from.
pub trait Source {
    /// The file's text, or `None` when it cannot be opened.
    fn text(&self, path: &str) -> Option<String>;
}

/// The real files, under an optional prefix so a test can point them elsewhere.
pub struct Disk {
    prefix: String,
}

impl Disk {
    pub fn new() -> Disk {
        Disk { prefix: String::new() }
    }

    pub fn under(prefix: &str) -> Disk {
        Disk { prefix: prefix.to_owned() }
    }

    fn path(&self, rel: &str) -> String {
        format!("{}{}", self.prefix, rel)
    }
}

impl Source for Disk {
    fn text(&self, path: &str) -> Option<String> {
        // a thread's name is cut at 15 bytes, which may be inside a character
        std::fs::read(self.path(path)).ok().map(|b| String::from_utf8_lossy(&b).into_owned())
    }
}

/// Text a test gives, by path.
#[derive(Default)]
pub struct Given(std::collections::HashMap<String, String>);

impl Given {
    pub fn new() -> Given {
        Given::default()
    }

    pub fn put(&mut self, path: &str, text: &str) -> &mut Self {
        self.0.insert(path.to_owned(), text.to_owned());
        self
    }
}

impl Source for Given {
    fn text(&self, path: &str) -> Option<String> {
        self.0.get(path).cloned()
    }
}

/// The first number of a file, as the C's `fscanf(f, "%lu")` reads it: leading spaces, then digits.
/// None when the file holds no number.
fn first_u64(t: &str) -> Option<u64> {
    let t = t.trim_start();
    let d: Vec<u8> = t.bytes().take_while(u8::is_ascii_digit).collect();
    (!d.is_empty()).then(|| d.iter().fold(0u64, |a, &b| a * 10 + u64::from(b - b'0')))
}

/// "now/cap" MHz of each cpufreq policy, 0..15. A policy whose `scaling_cur_freq` cannot be opened is
/// skipped; one whose `scaling_max_freq` cannot is read as a cap of 0. "not readable" with none.
pub fn cpu(src: &dyn Source) -> String {
    let mut out = String::new();
    for k in 0..16 {
        let Some(cur) = src.text(&format!("/sys/devices/system/cpu/cpufreq/policy{k}/scaling_cur_freq")) else { continue };
        let cur = first_u64(&cur).unwrap_or(0);
        let max = src
            .text(&format!("/sys/devices/system/cpu/cpufreq/policy{k}/scaling_max_freq"))
            .and_then(|t| first_u64(&t))
            .unwrap_or(0);
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&format!("{}/{}", cur / 1000, max / 1000));
    }
    if out.is_empty() {
        out.push_str("not readable");
    }
    out
}

/// "now/cap" MHz of the GPU: KGSL's gpuclk and max_gpuclk in Hz, or devfreq's cur_freq / max_freq.
/// The first place that opens and gives a non-zero current clock answers; "not readable" where neither.
pub fn gpu(src: &dyn Source) -> String {
    const PP: [(&str, &str); 2] = [
        ("/sys/class/kgsl/kgsl-3d0/gpuclk", "/sys/class/kgsl/kgsl-3d0/max_gpuclk"),
        ("/sys/class/kgsl/kgsl-3d0/devfreq/cur_freq", "/sys/class/kgsl/kgsl-3d0/devfreq/max_freq"),
    ];
    for (cur_path, max_path) in PP {
        let Some(t) = src.text(cur_path) else { continue };
        let Some(cur) = first_u64(&t) else { continue };
        if cur == 0 {
            continue;
        }
        let max = src.text(max_path).and_then(|t| first_u64(&t)).unwrap_or(0);
        return format!("{}/{}", cur / 1_000_000, max / 1_000_000);
    }
    "not readable".to_owned()
}

/// A thread's scheduling counters. False when its schedstat cannot be read; then its switches are not
/// read either.
pub fn thread(src: &dyn Source, tid: i32, o: &mut Thr) -> bool {
    if tid <= 0 {
        return false;
    }
    let Some(t) = src.text(&format!("/proc/self/task/{tid}/schedstat")) else { return false };
    if !schedstat(&t, o) {
        return false;
    }
    if let Some(t) = src.text(&format!("/proc/self/task/{tid}/status")) {
        if !status(&t, o) {
            o.vol = 0;
            o.invol = 0;
        }
    }
    true
}

/// A thread's run time in ns: schedstat's first number, else `stat`'s utime + stime in clock ticks.
/// `hz` is `_SC_CLK_TCK`. None when neither answers.
pub fn run_ns(src: &dyn Source, tid: i32, hz: u64) -> Option<u64> {
    if let Some(t) = src.text(&format!("/proc/self/task/{tid}/schedstat")) {
        if let Some(ns) = first_u64(&t) {
            return Some(ns);
        }
    }
    let t = src.text(&format!("/proc/self/task/{tid}/stat"))?;
    // utime and stime are fields 14 and 15, counted from after the command name's last ')'.
    let close = t.rfind(')')?;
    let mut it = t[close + 1..].split_ascii_whitespace().skip(11);
    let ut = first_u64(it.next()?)?;
    let st = first_u64(it.next()?)?;
    Some((ut + st) * (1_000_000_000 / hz))
}

/// A thread's name, `/proc`'s comm: the guest threads carry "<handle> <guest name>", the replay's
/// "vk-…". "?" where it cannot be read.
pub fn comm(src: &dyn Source, tid: i32) -> String {
    src.text(&format!("/proc/self/task/{tid}/comm"))
        .map(|t| t.trim_end_matches(['\n', '\r']).to_owned())
        .unwrap_or_else(|| "?".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cpu_policies() {
        let mut g = Given::new();
        g.put("/sys/devices/system/cpu/cpufreq/policy0/scaling_cur_freq", "2745000\n")
            .put("/sys/devices/system/cpu/cpufreq/policy0/scaling_max_freq", "3628800\n")
            .put("/sys/devices/system/cpu/cpufreq/policy4/scaling_cur_freq", "3129000\n")
            .put("/sys/devices/system/cpu/cpufreq/policy4/scaling_max_freq", "4608000\n");
        assert_eq!(cpu(&g), "2745/3628 3129/4608");
        // policy1 has no cur_freq at all: skipped, and policy6's cap is unreadable
        let mut g = Given::new();
        g.put("/sys/devices/system/cpu/cpufreq/policy6/scaling_cur_freq", "1800000\n");
        assert_eq!(cpu(&g), "1800/0");
        assert_eq!(cpu(&Given::new()), "not readable");
        // a cur_freq that holds no number reads as 0
        let mut g = Given::new();
        g.put("/sys/devices/system/cpu/cpufreq/policy0/scaling_cur_freq", "abc\n");
        assert_eq!(cpu(&g), "0/0");
    }

    #[test]
    fn the_gpu_clock() {
        let mut g = Given::new();
        g.put("/sys/class/kgsl/kgsl-3d0/gpuclk", "680000000\n")
            .put("/sys/class/kgsl/kgsl-3d0/max_gpuclk", "680000000\n");
        assert_eq!(gpu(&g), "680/680");
        // a zero current clock is not a reading: the devfreq place answers
        let mut g = Given::new();
        g.put("/sys/class/kgsl/kgsl-3d0/gpuclk", "0\n")
            .put("/sys/class/kgsl/kgsl-3d0/devfreq/cur_freq", "500000000\n")
            .put("/sys/class/kgsl/kgsl-3d0/devfreq/max_freq", "900000000\n");
        assert_eq!(gpu(&g), "500/900");
        let mut g = Given::new();
        g.put("/sys/class/kgsl/kgsl-3d0/devfreq/cur_freq", "500000000\n");
        assert_eq!(gpu(&g), "500/0");
        assert_eq!(gpu(&Given::new()), "not readable");
    }

    #[test]
    fn a_threads_counters() {
        let mut g = Given::new();
        g.put("/proc/self/task/7/schedstat", "1000 2000 3\n")
            .put(
                "/proc/self/task/7/status",
                "Name:\tvc-present\nvoluntary_ctxt_switches:\t5\nnonvoluntary_ctxt_switches:\t6\n",
            );
        let mut o = Thr::default();
        assert!(thread(&g, 7, &mut o));
        assert_eq!(o, Thr { run_ns: 1000, wait_ns: 2000, vol: 5, invol: 6 });
        // no status: the counters stay
        let mut g = Given::new();
        g.put("/proc/self/task/7/schedstat", "1000 2000 3\n");
        let mut o = Thr { vol: 5, invol: 6, ..Default::default() };
        assert!(thread(&g, 7, &mut o));
        assert_eq!((o.vol, o.invol), (5, 6));
        // a status that does not parse: the switches read as 0
        let mut g = Given::new();
        g.put("/proc/self/task/7/schedstat", "1000 2000 3\n").put("/proc/self/task/7/status", "Name:\tx\n");
        let mut o = Thr { vol: 5, invol: 6, ..Default::default() };
        assert!(thread(&g, 7, &mut o));
        assert_eq!((o.vol, o.invol), (0, 0));
        // no schedstat at all, and a tid of 0
        assert!(!thread(&Given::new(), 7, &mut Thr::default()));
        assert!(!thread(&g, 0, &mut Thr::default()));
    }

    #[test]
    fn a_threads_run_time() {
        let mut g = Given::new();
        g.put("/proc/self/task/7/schedstat", "1234 5678 9\n");
        assert_eq!(run_ns(&g, 7, 100), Some(1234));
        // no schedstat: stat's utime + stime, fields 14 and 15
        let mut g = Given::new();
        g.put("/proc/self/task/7/stat", "7 (vk-present) S 1 1 1 0 -1 0 0 0 0 0 10 20 0 0 20 0 8 0 5 0 0\n");
        assert_eq!(run_ns(&g, 7, 100), Some(30 * (1_000_000_000 / 100)));
        assert_eq!(run_ns(&Given::new(), 7, 100), None);
        // a short stat: no utime to read
        let mut g = Given::new();
        g.put("/proc/self/task/7/stat", "7 (x) S 1\n");
        assert_eq!(run_ns(&g, 7, 100), None);
    }

    #[test]
    fn a_threads_name() {
        let mut g = Given::new();
        g.put("/proc/self/task/7/comm", "vk-present\n");
        assert_eq!(comm(&g, 7), "vk-present");
        assert_eq!(comm(&Given::new(), 7), "?");
    }
}