//! The preparing step's guard (`vka_psoguard.h`).
//!
//! One program's compile in the driver can take the process from 1 GB to 8 GB in seconds, and nothing
//! in the process can end a compile once it has started: the low-memory killer ends the game first,
//! and the next start resumes at the same program. So a thread writes the program's hash in its slot
//! of a small file before it compiles and clears it after; a slot still set at the next start is a
//! program the last run was in when it ended, and the step goes on without it. Before each program the
//! step also checks MemAvailable, and stops under a floor.

/// The step's threads at most.
pub const SLOTS: usize = 8;
/// Programs left out at most: more would hide a step that fails for another reason.
pub const SKIP_MAX: usize = 256;
/// The default floor of MemAvailable; 0: no check.
pub const MIN_AVAIL_MB: u64 = 1024;
/// The tag of both files.
pub const MAGIC: u64 = 0x3147_5050_5350_4e50;

/// The in-flight file: the magic, then one hash a slot.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct InFlight {
    pub magic: u64,
    pub slot: [u64; SLOTS],
}

/// Adds the slots still set in `f` to `list`, which holds at most [`SKIP_MAX`]. Returns how many were
/// new. A file with another magic holds nothing.
pub fn absorb(f: &InFlight, list: &mut Vec<u64>) -> usize {
    if f.magic != MAGIC {
        return 0;
    }
    let mut added = 0;
    for h in f.slot {
        if h != 0 && !list.contains(&h) && list.len() < SKIP_MAX {
            list.push(h);
            added += 1;
        }
    }
    added
}

/// 1 = stop the step: MemAvailable (MiB; 0: not known) is under the floor (0: no check).
pub fn low_mem(avail_mb: u64, floor_mb: u64) -> bool {
    floor_mb != 0 && avail_mb != 0 && avail_mb < floor_mb
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_files_are_the_c_sizes() {
        assert_eq!(std::mem::size_of::<InFlight>(), 72);
        assert_eq!(SLOTS, 8);
        assert_eq!(SKIP_MAX, 256);
    }

    #[test]
    fn absorb_takes_the_slots_left_set() {
        let mut f = InFlight { magic: MAGIC, slot: [0; SLOTS] };
        f.slot[2] = 11;
        f.slot[5] = 12;
        let mut list = vec![11u64];
        assert_eq!(absorb(&f, &mut list), 1);
        assert_eq!(list, vec![11, 12]);
        // A file of another magic holds nothing.
        let mut other = f;
        other.magic = 0;
        assert_eq!(absorb(&other, &mut list), 0);
        assert_eq!(list.len(), 2);
        // An empty slot is not a program.
        let empty = InFlight { magic: MAGIC, slot: [0; SLOTS] };
        assert_eq!(absorb(&empty, &mut list), 0);
        // The list is never longer than SKIP_MAX.
        let mut full = InFlight { magic: MAGIC, slot: [0; SLOTS] };
        for (i, s) in full.slot.iter_mut().enumerate() {
            *s = 1000 + i as u64;
        }
        let mut list = (0..SKIP_MAX as u64).collect::<Vec<_>>();
        assert_eq!(absorb(&full, &mut list), 0);
        assert_eq!(list.len(), SKIP_MAX);
        let mut list = vec![1000u64];
        assert_eq!(absorb(&full, &mut list), 7);
        assert_eq!(list.len(), 8);
    }

    #[test]
    fn low_mem_stops_under_the_floor() {
        assert!(low_mem(500, MIN_AVAIL_MB));
        assert!(!low_mem(MIN_AVAIL_MB, MIN_AVAIL_MB));
        assert!(!low_mem(4000, MIN_AVAIL_MB));
        // Not known, or no floor: no check.
        assert!(!low_mem(0, MIN_AVAIL_MB));
        assert!(!low_mem(1, 0));
    }
}
