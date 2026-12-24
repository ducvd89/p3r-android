//! Thread placement, asked for every few seconds while the game runs. The replay thread (`vk-replay`,
//! the most work a frame) gets the fastest cores to itself; the command encoder (`vk-enc`, which spins
//! between calls and only heats its core) and the game's own threads (`0x<id> ...`) go to the cores at
//! 75 % of the top clock or more. Android resets threads to all cores when the app changes between
//! foreground and background, so every call looks at every thread again.

/// The cores of each group, by their top clocks in kHz.
#[derive(Debug, PartialEq, Eq)]
pub struct Cores {
    pub fast: Vec<usize>,
    /// Never the small cores; the same as `fast` without a cluster between.
    pub middle: Vec<usize>,
    pub top_khz: u64,
}

/// None when the phone reports no clocks.
pub fn cores(khz: &[u64]) -> Option<Cores> {
    let top = khz.iter().copied().max().filter(|&k| k > 0)?;
    let pick = |keep: &dyn Fn(u64) -> bool| (0..khz.len()).filter(|&c| keep(khz[c])).collect::<Vec<_>>();
    let fast = pick(&|k| k == top);
    let mut middle = pick(&|k| k != top && k * 4 >= top * 3);
    if middle.is_empty() {
        middle = fast.clone();
    }
    Some(Cores { fast, middle, top_khz: top })
}

/// With exactly two fast cores apart from the middle ones: (the replay's, the guest main thread's).
pub fn separated(c: &Cores) -> Option<(usize, usize)> {
    (c.fast.len() == 2 && c.fast != c.middle).then(|| (c.fast[0], c.fast[1]))
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Role {
    Replay,
    /// The guest's main thread.
    Main,
    Other,
}

/// None for a thread that is not placed.
pub fn role(name: &str) -> Option<Role> {
    match name {
        "vk-replay" => Some(Role::Replay),
        "vk-enc" => Some(Role::Other),
        _ if name.starts_with("0x1001 ") => Some(Role::Main),
        _ if name.starts_with("0x") => Some(Role::Other),
        _ => None,
    }
}

#[cfg(all(target_os = "android", not(test)))]
pub use device::{pin, unpin};

#[cfg(all(target_os = "android", not(test)))]
mod device {
    use super::{Cores, Role, cores, role, separated};
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

    fn configured() -> usize {
        // SAFETY: a plain query.
        let n = unsafe { libc::sysconf(libc::_SC_NPROCESSORS_CONF) };
        usize::try_from(n).unwrap_or(0).min(libc::CPU_SETSIZE as usize)
    }

    fn max_khz(core: usize) -> u64 {
        let path = format!("/sys/devices/system/cpu/cpu{core}/cpufreq/cpuinfo_max_freq");
        std::fs::read_to_string(path).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0)
    }

    fn set_of(cores: &[usize]) -> libc::cpu_set_t {
        // SAFETY: an all-zero set is empty, and every core is below CPU_SETSIZE.
        unsafe {
            let mut set: libc::cpu_set_t = std::mem::zeroed();
            for &c in cores {
                libc::CPU_SET(c, &mut set);
            }
            set
        }
    }

    /// (thread, name) of every thread of the process.
    fn threads() -> impl Iterator<Item = (libc::pid_t, String)> {
        std::fs::read_dir("/proc/self/task").into_iter().flatten().flatten().filter_map(|e| {
            let tid: libc::pid_t = e.file_name().to_str()?.parse().ok()?;
            let name = std::fs::read(format!("/proc/self/task/{tid}/comm")).ok()?;
            Some((tid, String::from_utf8_lossy(&name).trim_end_matches('\n').to_string()))
        })
    }

    fn move_thread(tid: libc::pid_t, to: &libc::cpu_set_t) -> bool {
        // SAFETY: a set of the right size. Fails while a core is parked; the next call places it.
        unsafe { libc::sched_setaffinity(tid, size_of::<libc::cpu_set_t>(), to) == 0 }
    }

    fn is_on(tid: libc::pid_t, set: &libc::cpu_set_t) -> bool {
        // SAFETY: fills a set of the right size.
        unsafe {
            let mut now: libc::cpu_set_t = std::mem::zeroed();
            libc::sched_getaffinity(tid, size_of::<libc::cpu_set_t>(), &mut now) == 0 && libc::CPU_EQUAL(&now, set)
        }
    }

    fn known() -> Option<&'static Cores> {
        static CORES: OnceLock<Cores> = OnceLock::new();
        if let Some(c) = CORES.get() {
            return Some(c);
        }
        // no cpufreq: leave the scheduler alone
        let found = cores(&(0..configured()).map(max_khz).collect::<Vec<_>>())?;
        let same = if found.fast == found.middle { " (the same: no middle cluster)" } else { "" };
        say!(
            "thread placement: the replay thread on {} core(s) at {} MHz, the encoder and the game on {}{same}",
            found.fast.len(),
            found.top_khz / 1000,
            found.middle.len()
        );
        Some(CORES.get_or_init(|| found))
    }

    /// Places the threads that are not where they belong; returns how many, -1 without clocks.
    pub fn pin(separate_main: bool) -> i32 {
        let Some(c) = known() else { return -1 };
        let apart = separated(c).filter(|_| separate_main);
        if apart.is_some() {
            static TOLD: AtomicBool = AtomicBool::new(false);
            if !TOLD.swap(true, Relaxed) {
                say!("thread placement: separate fast cores for Vulkan replay and guest main");
            }
        }
        let replay = set_of(apart.as_ref().map_or(&c.fast[..], |(r, _)| std::slice::from_ref(r)));
        let main = apart.as_ref().map(|(_, m)| set_of(std::slice::from_ref(m)));
        let middle = set_of(&c.middle);
        let mut placed = 0;
        for (tid, name) in threads() {
            // looked at again next time: a thread may be renamed after it starts
            let Some(role) = role(&name) else { continue };
            let to = match role {
                Role::Replay => &replay,
                Role::Main => main.as_ref().unwrap_or(&middle),
                Role::Other => &middle,
            };
            if !is_on(tid, to) && move_thread(tid, to) {
                placed += 1;
            }
        }
        placed
    }

    /// Gives the placed threads every core again: Android's move between cpusets does not reset them.
    pub fn unpin() -> i32 {
        let all = set_of(&(0..configured()).collect::<Vec<_>>());
        // the kernel keeps them to the cpuset's cores
        threads().filter(|(tid, name)| role(name).is_some() && move_thread(*tid, &all)).count() as i32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cores_by_clock() {
        // a Snapdragon 8 Gen 2: three small, four middle, one fast
        let khz = [2016, 2016, 2016, 2803, 2803, 2803, 2803, 3187].map(|m| m * 1000);
        let c = cores(&khz).unwrap();
        assert_eq!((c.fast.clone(), c.middle.clone()), (vec![7], vec![3, 4, 5, 6]));
        assert_eq!(separated(&c), None);
        // two fast, six middle
        let c = cores(&[3530, 3530, 3530, 3530, 3530, 3530, 4320, 4320]).unwrap();
        assert_eq!((c.fast.clone(), separated(&c)), (vec![6, 7], Some((6, 7))));
        // no middle cluster: the fast cores are shared, never the small ones
        let c = cores(&[1800, 1800, 2800, 2800]).unwrap();
        assert_eq!((c.middle.clone(), separated(&c)), (vec![2, 3], None));
        assert_eq!(cores(&[0, 0]), None);
        assert_eq!(cores(&[]), None);
    }

    #[test]
    fn roles_by_name() {
        assert_eq!(role("vk-replay"), Some(Role::Replay));
        assert_eq!(role("vk-enc"), Some(Role::Other));
        assert_eq!(role("0x1001 Main"), Some(Role::Main));
        assert_eq!(role("0x1002 Worker"), Some(Role::Other));
        assert_eq!(role("nxlog"), None);
    }
}
