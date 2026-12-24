//! The `DM_VK_B2T_SNAP` diagnostic (`vka_exec.c`'s `b2t_*`, `vka_snap_range`, `vka_b2t_snap_tick`).
//!
//! Each buffer → 3D texture copy into an image of the Vulkan format named by the switch has its source
//! bytes written to `$HOME/b2t-<serial>-a.bin` as the game's memory holds them when the copy is replayed,
//! and the same range again 30 presents later as `b2t-<serial>-b.bin`. With an image dump of the volume it
//! tells a fill whose source was already wrong from one the game's next write reached before the GPU ran
//! the copy.
//!
//! The table of ranges waiting for their second snapshot is private to this module, so its mutex is a
//! `std::sync::Mutex`. At most [`SNAP_N`] ranges are kept; the rest are dropped without a word.

use std::sync::Mutex;

/// How many ranges wait for their second snapshot.
pub const SNAP_N: usize = 64;
/// A range larger than this is not written (`b2t_write`'s `n > (4u << 20)`).
pub const SNAP_MAX: u64 = 4 << 20;
/// How many presents after its replay a range is written again.
pub const SNAP_DUE: u32 = 30;
/// The bytes `b2t_big` looks at: 256 words.
const BIG_BYTES: usize = 1024;

/// One range waiting for its second snapshot.
#[derive(Clone, PartialEq, Eq)]
pub struct Entry {
    pub src: u64,
    pub n: u64,
    /// The C's `char name[48]`, so at most 47 bytes of name.
    pub name: String,
    pub left: u32,
}

/// The ranges waiting, in the order they were taken.
#[derive(Default)]
pub struct Table {
    e: Vec<Entry>,
}

impl Table {
    pub fn new() -> Table {
        Table { e: Vec::new() }
    }

    /// `vka_snap_range`'s half under the lock: a full table drops the new range.
    pub fn push(&mut self, src: u64, n: u64, name: &str) {
        if self.e.len() == SNAP_N {
            return;
        }
        // The C's `char name[48]`: at most 47 bytes of name, cut where it is cut.
        let cut = &name.as_bytes()[..name.len().min(47)];
        self.e.push(Entry { src, n, name: String::from_utf8_lossy(cut).into_owned(), left: SNAP_DUE });
    }

    /// `vka_b2t_snap_tick`'s half under the lock: the ranges whose count reached zero, taken out of the
    /// table by swapping the last one into their place, as the C does.
    pub fn take_due(&mut self) -> Vec<Entry> {
        let mut due = Vec::new();
        let mut i = 0;
        while i < self.e.len() {
            self.e[i].left = self.e[i].left.wrapping_sub(1);
            if self.e[i].left == 0 {
                due.push(self.e.swap_remove(i));
            } else {
                i += 1;
            }
        }
        due
    }

    pub fn len(&self) -> usize {
        self.e.len()
    }
}

static TABLE: Mutex<Table> = Mutex::new(Table { e: Vec::new() });

/// `b2t_big`: how many of the first 256 words hold a large B10G11R11 float, an exponent of 20 or more in
/// any channel.
pub fn b2t_big(b: &[u8]) -> u32 {
    let mut k = 0u32;
    let mut i = 0;
    while i + 4 <= b.len() && i < BIG_BYTES {
        // SAFETY: i + 4 <= b.len().
        let v = u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        k += (((v >> 6) & 31) >= 20 || ((v >> 17) & 31) >= 20 || ((v >> 27) & 31) >= 20) as u32;
        i += 4;
    }
    k
}

/// What writing a snapshot asks of the host.
pub trait SnapIo {
    /// `getenv("HOME")`: `None` is no snapshot at all.
    fn home(&self) -> Option<String>;
    /// `DM_VK_B2T_SNAP` as a number: `None` is the switch not set, `Some(0)` set but zero.
    fn snap_fmt(&self) -> Option<i32>;
    /// `vka_cpu_read_gpu`.
    fn cpu_read_gpu(&mut self, src: u64, n: u64, out: *mut u8) -> bool;
    /// `fopen` / `fwrite` / `fclose`: false = the file could not be written.
    fn write_file(&mut self, path: &str, bytes: &[u8]) -> bool;
    /// `clock_gettime(CLOCK_REALTIME)`, in whole and milli seconds.
    fn now_ms(&self) -> (i64, i64);
}

/// `b2t_write`: one range of guest memory to `$HOME/<name>-<which>.bin`, with its log line.
fn write(io: &mut dyn SnapIo, name: &str, which: char, src: u64, n: u64, when: &str) {
    let Some(home) = io.home() else { return };
    if n > SNAP_MAX {
        return;
    }
    let mut b = vec![0u8; n as usize];
    // SAFETY: the block is n bytes and outlives the call.
    if !io.cpu_read_gpu(src, n, b.as_mut_ptr()) {
        crate::vlog!("b2t snap: {}: the source {:#x} ({} bytes) is not readable {}", name, src, n, when);
        return;
    }
    let p = format!("{}/{}-{}.bin", home, name, which);
    let wrote = io.write_file(&p, &b);
    let (sec, msec) = io.now_ms();
    crate::vlog!(
        "b2t snap: {} source {:#x}, {} bytes {}: {} of the first 256 words large -> {} ({}.{:03})",
        name,
        src,
        n,
        when,
        b2t_big(&b),
        if wrote { p.as_str() } else { "(not written)" },
        sec,
        msec
    );
}

/// `vka_snap_range`: a range of guest memory as it is now, and 30 presents later.
pub fn snap_range(io: &mut dyn SnapIo, name: &str, src: u64, n: u64) {
    range(io, &mut *table_lock(), name, src, n);
}

/// `vka_b2t_snap_tick`, each present: the second snapshot of each copy taken.
pub fn snap_tick(io: &mut dyn SnapIo) {
    tick(io, &mut *table_lock());
}

/// The module's shared table, locked.
pub fn table_lock() -> std::sync::MutexGuard<'static, Table> {
    TABLE.lock().unwrap_or_else(|e| e.into_inner())
}

/// [`snap_range`] over a table the caller holds.
pub fn range(io: &mut dyn SnapIo, t: &mut Table, name: &str, src: u64, n: u64) {
    write(io, name, 'a', src, n, "at the replay");
    t.push(src, n, name);
}

/// [`snap_tick`] over a table the caller holds.
pub fn tick(io: &mut dyn SnapIo, t: &mut Table) {
    if t.len() == 0 {
        return;
    }
    let due = t.take_due();
    for e in &due {
        write(io, &e.name, 'b', e.src, e.n, "30 presents later");
    }
}

/// `b2t_snap`: a buffer → 3D texture copy into an image of Vulkan format `vkf`, when the switch names it.
pub fn snap(
    io: &mut dyn SnapIo,
    t: &mut Table,
    vkf: i32,
    serial: u64,
    w: u32,
    h: u32,
    depth: u32,
    src: u64,
    r: &crate::gfx::nvn::rec::CopyRegion,
    span: u64,
    row: usize,
    img: usize,
    nz: i32,
) {
    if io.snap_fmt() != Some(vkf) {
        return;
    }
    crate::vlog!(
        "b2t snap: copy into serial {} ({}x{}x{}, VkFormat {}), region {},{},{} {}x{}x{}, row stride {}, image stride {}, layers {}",
        serial,
        w,
        h,
        depth,
        vkf,
        r.xoffset,
        r.yoffset,
        r.zoffset,
        r.width,
        r.height,
        r.depth,
        row,
        img,
        nz
    );
    range(io, t, &format!("b2t-{}", serial), src, span);
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Io {
        home: Option<String>,
        fmt: Option<i32>,
        reads: Vec<(u64, u64)>,
        read_ok: bool,
        files: Vec<(String, usize)>,
        write_ok: bool,
        now: (i64, i64),
        logs: Vec<String>,
    }

    impl Io {
        fn new() -> Io {
            Io { home: Some("/home".into()), fmt: None, reads: Vec::new(), read_ok: true, files: Vec::new(), write_ok: true, now: (1700, 250), logs: Vec::new() }
        }
    }

    impl SnapIo for Io {
        fn home(&self) -> Option<String> {
            self.home.clone()
        }
        fn snap_fmt(&self) -> Option<i32> {
            self.fmt
        }
        fn cpu_read_gpu(&mut self, src: u64, n: u64, _out: *mut u8) -> bool {
            self.reads.push((src, n));
            self.read_ok
        }
        fn write_file(&mut self, path: &str, bytes: &[u8]) -> bool {
            self.files.push((path.to_string(), bytes.len()));
            self.write_ok
        }
        fn now_ms(&self) -> (i64, i64) {
            self.now
        }
    }

    #[test]
    fn a_word_counts_when_any_of_its_three_exponents_is_20_or_more() {
        // the three fields are bits 6-10, 17-21 and 27-31: 20 in each in turn
        for shift in [6, 17, 27] {
            let v = 20u32 << shift;
            let b = v.to_le_bytes();
            assert_eq!(b2t_big(&b), 1, "shift {}", shift);
            // 19 is not large
            let b = (19u32 << shift).to_le_bytes();
            assert_eq!(b2t_big(&b), 0, "shift {}", shift);
        }
        // only the first 256 words are looked at
        assert_eq!(b2t_big(&vec![0xffu8; 4096]), 256);
        // a tail of fewer than four bytes is not a word
        assert_eq!(b2t_big(&[0xff, 0xff, 0xff]), 0);
        assert_eq!(b2t_big(&[]), 0);
    }

    #[test]
    fn a_range_is_written_now_and_taken_again_thirty_presents_later() {
        let mut io = Io::new();
        let mut t = Table::new();
        range(&mut io, &mut t, "b2t-7", 0x1000, 16);
        assert_eq!(io.files, vec![("/home/b2t-7-a.bin".to_string(), 16)]);
        assert_eq!(t.len(), 1);
        for _ in 0..SNAP_DUE - 1 {
            tick(&mut io, &mut t);
            assert_eq!(io.files.len(), 1);
        }
        tick(&mut io, &mut t);
        assert_eq!(io.files, vec![("/home/b2t-7-a.bin".to_string(), 16), ("/home/b2t-7-b.bin".to_string(), 16)]);
        assert_eq!(t.len(), 0);
        // and nothing is taken again after that
        tick(&mut io, &mut t);
        assert_eq!(io.files.len(), 2);
    }

    #[test]
    fn the_table_holds_sixty_four_and_drops_the_rest() {
        let mut io = Io::new();
        let mut t = Table::new();
        for i in 0..(SNAP_N + 5) {
            range(&mut io, &mut t, &format!("r{}", i), i as u64, 4);
        }
        assert_eq!(t.len(), SNAP_N);
        // the last five are the ones dropped, so the forty-ninth is still there
        for _ in 0..SNAP_DUE {
            tick(&mut io, &mut t);
        }
        assert!(io.files.iter().any(|(p, _)| p.ends_with("r49-b.bin")));
        assert!(!io.files.iter().any(|(p, _)| p.ends_with("r68-b.bin")));
    }

    #[test]
    fn a_range_too_big_or_unreadable_is_not_written() {
        let mut io = Io::new();
        let mut t = Table::new();
        io.home = None;
        range(&mut io, &mut t, "x", 0x1000, 4);
        assert!(io.files.is_empty());
        assert_eq!(t.len(), 1); // the range is still taken for later
        io.home = Some("/home".into());
        io.read_ok = false;
        range(&mut io, &mut t, "y", 0x2000, 4);
        assert!(io.files.is_empty());
        assert_eq!(t.len(), 2);
        io.read_ok = true;
        io.write_ok = false;
        range(&mut io, &mut t, "z", 0x3000, 4);
        assert_eq!(io.files.len(), 1);
        // and one over the limit is not read at all
        io.read_ok = true;
        io.write_ok = true;
        range(&mut io, &mut t, "big", 0x4000, SNAP_MAX + 1);
        assert_eq!(io.files.len(), 1);
        // x was never read (no HOME), y and z were, and the one over the limit was not read at all
        assert_eq!(io.reads.len(), 2);
    }

    #[test]
    fn a_copy_is_snapped_only_for_the_format_the_switch_names() {
        let mut io = Io::new();
        let mut t = Table::new();
        let r = crate::gfx::nvn::rec::CopyRegion { xoffset: 1, yoffset: 2, zoffset: 3, width: 4, height: 5, depth: 6 };
        io.fmt = Some(9);
        snap(&mut io, &mut t, 8, 12, 64, 32, 8, 0x4000, &r, 100, 16, 64, 6);
        assert!(io.files.is_empty());
        io.fmt = Some(0);
        snap(&mut io, &mut t, 0, 12, 64, 32, 8, 0x4000, &r, 100, 16, 64, 6);
        assert_eq!(io.files.len(), 1);
        assert_eq!(io.files[0].0, "/home/b2t-12-a.bin");
    }
}
