//! The live switches' tables and the caches' rule (`vka_ctl.c`, "Switches").
//!
//! A control line `env KEY=VALUE` is queued by the control thread and applied at the next frame boundary.
//! Applying it puts the switch in a table of at most 64 keys, in the order they were first set, and sets
//! or clears the environment. A key whose value is empty reads as unset. A switch read once, at start or
//! when a device object is made, is logged as taking effect at the next start; one the replay reads again
//! is live; the rest are said to be set in the environment.
//!
//! Every call site caches a value against a generation. A change bumps the generation, and a cache is
//! refreshed only to a newer generation, one thread at a time; [`may_store`] is that rule.

/// The most switches held live.
pub const MAX: usize = 64;
/// A key's most bytes, without the C's NUL (`char key[64]` and snprintf).
pub const KEY_MAX: usize = 63;
/// A value's most bytes, without the C's NUL (`char val[256]` and snprintf).
pub const VAL_MAX: usize = 255;

/// The switches set live, in the order they were first set.
#[derive(Default)]
pub struct Table {
    entries: Vec<Entry>,
}

struct Entry {
    key: Vec<u8>,
    val: Vec<u8>,
    /// False once cleared: it reads as unset.
    set: bool,
}

impl Table {
    pub const fn new() -> Table {
        Table { entries: Vec::new() }
    }

    /// None: no override, the environment decides. Some(None): cleared, reads as unset.
    /// Some(Some(v)): the value.
    pub fn find(&self, key: &[u8]) -> Option<Option<&[u8]>> {
        self.entries
            .iter()
            .find(|e| e.key == key)
            .map(|e| e.set.then_some(e.val.as_slice()))
    }

    /// Sets or, with an empty value, clears. False when the table is full and the key is new: the switch
    /// is then dropped, as the C returns without a word. Key and value are cut to KEY_MAX / VAL_MAX as
    /// snprintf does.
    pub fn set(&mut self, key: &[u8], val: &[u8]) -> bool {
        let key = &key[..key.len().min(KEY_MAX)];
        let val = &val[..val.len().min(VAL_MAX)];
        if let Some(e) = self.entries.iter_mut().find(|e| e.key == key) {
            e.val.clear();
            e.val.extend_from_slice(val);
            e.set = !val.is_empty();
            return true;
        }
        if self.entries.len() == MAX {
            return false;
        }
        self.entries.push(Entry { key: key.to_vec(), val: val.to_vec(), set: !val.is_empty() });
        true
    }

    pub fn iter(&self) -> impl Iterator<Item = (&[u8], Option<&[u8]>)> {
        self.entries.iter().map(|e| (e.key.as_slice(), e.set.then_some(e.val.as_slice())))
    }
}

/// What the control thread asked for, until the frame boundary.
#[derive(Default)]
pub struct Queue {
    pending: Vec<(Vec<u8>, Vec<u8>)>,
}

impl Queue {
    pub const fn new() -> Queue {
        Queue { pending: Vec::new() }
    }

    /// The first test of `dm_gfx_ctl_env`: a key or a value too long is refused before it is queued.
    pub fn fits(key: &[u8], val: &[u8]) -> bool {
        !key.is_empty() && key.len() <= KEY_MAX && val.len() <= VAL_MAX
    }

    /// A key already queued gets the new value in its place. The 65th key is dropped without a word.
    pub fn push(&mut self, key: &[u8], val: &[u8]) {
        if let Some((_, v)) = self.pending.iter_mut().find(|(k, _)| k == key) {
            v.clear();
            v.extend_from_slice(val);
            return;
        }
        if self.pending.len() < MAX {
            self.pending.push((key.to_vec(), val.to_vec()));
        }
    }

    /// All of them, in order; empty after.
    pub fn take(&mut self) -> Vec<(Vec<u8>, Vec<u8>)> {
        std::mem::take(&mut self.pending)
    }
}

/// What a switch is, as `apply` logs it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Read once: it takes effect at the next start.
    Restart,
    /// In the live table.
    Live,
    /// A `DM_VK_` switch outside the live table.
    Unknown,
    /// Anything else.
    Host,
}

impl Kind {
    pub fn text(self) -> &'static str {
        match self {
            Kind::Restart => "restart only: takes effect at the next start",
            Kind::Live => "live",
            Kind::Unknown => "not in the live table: live where its reader uses VKA_ENV",
            Kind::Host => "set in the environment (live where the host reads it at use)",
        }
    }
}

/// Switches read once, at start or when a device object is made.
const RESTART: [&[u8]; 7] = [
    b"DM_RES_SCALE",
    b"DM_VK_DRIVER",
    b"DM_VK_HOOKDIR",
    b"DM_VK_PCACHE",
    b"DM_VK_SHLIB",
    b"DM_CTL",
    b"DM_VK_PREWARM",
];

/// Switches the replay reads again after a change.
const LIVE: [&[u8]; 19] = [
    b"DM_VK_OWN_MIPS",
    b"DM_LSFG_DLL",
    b"DM_FG_ENGINE",
    b"DM_BF_PERF",
    b"DM_BF_FP16",
    b"DM_VK_PSO_ASYNC",
    b"DM_VK_STATS",
    b"DM_VK_FSR",
    b"DM_VK_FSR_SHARP",
    b"DM_VK_RT_LOG",
    b"DM_LSFG",
    b"DM_LSFG_MULT",
    b"DM_LSFG_TARGET",
    b"DM_LSFG_FLOW",
    b"DM_VK_NDSR",
    b"DM_VK_NDSR_SHARP",
    b"DM_VK_PRESENT_NEAREST",
    b"DM_VK_CRT",
    b"DM_VK_PRESENT_SGSR",
];

pub fn kind(key: &[u8]) -> Kind {
    if RESTART.contains(&key) {
        Kind::Restart
    } else if LIVE.contains(&key) {
        Kind::Live
    } else if key.starts_with(b"DM_VK_") {
        Kind::Unknown
    } else {
        Kind::Host
    }
}

/// The keys that make `apply` call `framegen::set`: the frame generation's own, not its DLL's.
pub fn is_framegen(key: &[u8]) -> bool {
    key.starts_with(b"DM_LSFG") && key != b"DM_LSFG_DLL"
}

/// `vka_opt_find` of vka.h: what follows "<opt>=" in a list "a=1,b=2", at a token start (the start or
/// after a comma), or None. The rest of the string from there, so it may hold further tokens.
pub fn opt_find<'a>(s: &'a [u8], opt: &[u8]) -> Option<&'a [u8]> {
    let mut start = 0;
    loop {
        let tok = &s[start..];
        if tok.starts_with(opt) && tok.get(opt.len()) == Some(&b'=') {
            return Some(&s[start + opt.len() + 1..]);
        }
        match tok.iter().position(|&b| b == b',') {
            Some(i) => start += i + 1,
            None => return None,
        }
    }
}

/// May a thread that read its value at generation `mine` write a cache that is at `cur`? u32::MAX means
/// another thread writes it now; otherwise only a newer generation, counted as a signed difference so the
/// wrap round 0 still counts as newer.
pub fn may_store(mine: u32, cur: u32) -> bool {
    cur != u32::MAX && (mine.wrapping_sub(cur) as i32) > 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tables_hold_the_c_names() {
        assert_eq!(RESTART.len(), 7);
        assert_eq!(LIVE.len(), 19);
        for k in RESTART.iter().chain(LIVE.iter()) {
            assert!(k.len() <= KEY_MAX, "{:?}", std::str::from_utf8(k));
        }
        assert_eq!(kind(b"DM_CTL"), Kind::Restart);
        assert_eq!(kind(b"DM_VK_FSR"), Kind::Live);
        assert_eq!(kind(b"DM_VK_WHATEVER"), Kind::Unknown);
        assert_eq!(kind(b"DM_HOME"), Kind::Host);
        assert_eq!(Kind::Live.text(), "live");
        assert_eq!(Kind::Restart.text(), "restart only: takes effect at the next start");
        assert_eq!(Kind::Unknown.text(), "not in the live table: live where its reader uses VKA_ENV");
        assert_eq!(Kind::Host.text(), "set in the environment (live where the host reads it at use)");
    }

    #[test]
    fn framegen_keys() {
        assert!(is_framegen(b"DM_LSFG"));
        assert!(is_framegen(b"DM_LSFG_MULT"));
        assert!(!is_framegen(b"DM_LSFG_DLL"));
        // a prefix match, as the C's strncmp of 7 bytes is
        assert!(is_framegen(b"DM_LSFGG"));
        assert!(is_framegen(b"DM_LSFG"));
    }

    #[test]
    fn a_key_is_cut_to_63_bytes_and_a_value_to_255() {
        let mut t = Table::new();
        let mut k64 = vec![b'a'; 64];
        k64[63] = 0;
        assert!(t.set(&k64, b"1"));
        assert_eq!(t.find(&k64[..63]), Some(Some(b"1".as_slice())));
        let mut v256 = vec![b'b'; 256];
        v256[255] = 0;
        assert!(t.set(b"k", &v256));
        assert_eq!(t.find(b"k"), Some(Some(&v256[..255])));
    }

    #[test]
    fn the_64th_key_is_taken_and_the_65th_dropped() {
        let mut t = Table::new();
        for i in 0..MAX {
            assert!(t.set(format!("K{i}").as_bytes(), b"1"), "{i}");
        }
        assert!(!t.set(b"K64", b"1"));
        assert_eq!(t.find(b"K64"), None);
        // a key already there is still taken, however full the table is
        assert!(t.set(b"K0", b"2"));
        assert_eq!(t.find(b"K0"), Some(Some(b"2".as_slice())));
        assert_eq!(t.iter().count(), MAX);
    }

    #[test]
    fn a_cleared_key_reads_as_unset_and_stays_in_order() {
        let mut t = Table::new();
        assert!(t.set(b"A", b"1"));
        assert!(t.set(b"B", b"2"));
        assert!(t.set(b"A", b""));
        assert_eq!(t.find(b"A"), Some(None));
        assert_eq!(
            t.iter().collect::<Vec<_>>(),
            [(b"A".as_slice(), None), (b"B".as_slice(), Some(b"2".as_slice()))]
        );
        assert_eq!(t.find(b"C"), None);
    }

    #[test]
    fn a_queued_key_twice_keeps_one_place() {
        let mut q = Queue::new();
        q.push(b"A", b"1");
        q.push(b"B", b"2");
        q.push(b"A", b"3");
        assert_eq!(q.take(), vec![(b"A".to_vec(), b"3".to_vec()), (b"B".to_vec(), b"2".to_vec())]);
        assert!(q.take().is_empty());
    }

    #[test]
    fn the_queue_takes_64_keys_and_drops_the_65th() {
        let mut q = Queue::new();
        for i in 0..=MAX {
            q.push(format!("K{i}").as_bytes(), b"1");
        }
        let taken = q.take();
        assert_eq!(taken.len(), MAX);
        assert_eq!(taken[MAX - 1], (b"K63".to_vec(), b"1".to_vec()));
    }

    #[test]
    fn what_fits() {
        assert!(Queue::fits(b"A", b""));
        assert!(Queue::fits(&[b'a'; KEY_MAX], &[b'b'; VAL_MAX]));
        assert!(!Queue::fits(b"", b"1"));
        assert!(!Queue::fits(&[b'a'; KEY_MAX + 1], b"1"));
        assert!(!Queue::fits(b"A", &[b'b'; VAL_MAX + 1]));
    }

    #[test]
    fn a_cache_is_written_only_by_a_newer_generation() {
        assert!(may_store(2, 1));
        assert!(!may_store(1, 1));
        assert!(!may_store(1, 2));
        assert!(!may_store(5, u32::MAX)); // another thread writes it now
        assert!(may_store(0, u32::MAX - 1));
        // around the wrap: 0 is newer than u32::MAX - 1
        assert!(may_store(0, u32::MAX.wrapping_sub(1)));
        assert!(!may_store(u32::MAX.wrapping_sub(1), 0));
    }

    #[test]
    fn an_option_is_found_at_a_token_start() {
        assert_eq!(opt_find(b"a=1,sharp=2", b"sharp"), Some(b"2".as_slice()));
        assert_eq!(opt_find(b"sharp=2,a=1", b"sharp"), Some(b"2,a=1".as_slice()));
        assert_eq!(opt_find(b"a=1,sharp=", b"sharp"), Some(b"".as_slice()));
        assert_eq!(opt_find(b"a=1,b=2", b"c"), None);
        // the option is the tail of another's name: it must not match inside it
        assert_eq!(opt_find(b"DM_LSFG_MULT=2,DM_LSFG=1", b"DM_LSFG"), Some(b"1".as_slice()));
        assert_eq!(opt_find(b"DM_LSFG_MULT=2", b"DM_LSFG"), None);
        assert_eq!(opt_find(b"sharp=2,sharp=3", b"sharp"), Some(b"2,sharp=3".as_slice()));
        assert_eq!(opt_find(b"", b"a"), None);
    }
}