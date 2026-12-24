//! The game file: a `.nup` container (format 1, github.com/a55uka/nup), read where it is.
//!
//! One package's RomFS tree becomes an index in memory. A raw file is a slice of the container and is
//! read with `pread`; a zstd file (one frame for the whole file) is decompressed whole when it is opened.
//! The container is only ever read, and its file position is never used: a picked file's descriptor is
//! shared by every duplicate.

mod cache;
mod sha256;

use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read, Write};
use std::ops::Range;
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::FileExt;

pub use cache::{Buf, Limits};

/// The longest name Horizon takes, and the longest the container may give.
pub const NAME_MAX: usize = 0x300;
const SB_LEN: usize = 0x80;
const TOC_HEADER: u64 = 0x30;
const PKG_LEN: u64 = 0x40;
const DIR_LEN: u64 = 0x18;
const FILE_LEN: u64 = 0x50;
const NONE: u32 = u32::MAX;

/// The decompressor (zstd in the app).
pub trait Codec: Send + Sync {
    /// One whole frame into exactly `dst`.
    fn decompress(&self, src: &[u8], dst: &mut [u8]) -> Result<(), String>;
    /// The same, streamed: reads the frame from `src` and writes what it holds to `dst`.
    fn stream(&self, src: &mut dyn Read, dst: &mut dyn Write) -> Result<(), String>;
}

/// Why a container was not opened, with the errno that stands for it.
#[derive(Debug)]
pub struct OpenError {
    pub errno: i32,
    pub why: String,
}

fn bad(why: impl Into<String>) -> OpenError {
    OpenError { errno: libc::EINVAL, why: why.into() }
}

fn io_bad(e: &io::Error, what: &str) -> OpenError {
    OpenError { errno: e.raw_os_error().unwrap_or(libc::EINVAL), why: format!("{what} ({e})") }
}

/// Which package of the container: `base`, `update/<version>`, `addon/<title ID>`, `aoc/<index>`
/// (the add-on whose title ID's low 12 bits are the index), or with none the newest update, else the base.
#[derive(Debug, PartialEq, Clone, Copy)]
enum Selector {
    Newest,
    Base,
    Update(u32),
    AddOn(u64),
    Aoc(u32),
}

/// Which tree of a package is opened.
#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Tree {
    RomFs,
    ExeFs,
}

impl Tree {
    /// Where a package record holds the tree's directory.
    fn field(self) -> u64 {
        match self {
            Tree::RomFs => 0x10,
            Tree::ExeFs => 0x0c,
        }
    }
}

/// One package record of a container. `kind` is 0 base, 1 update, 2 add-on.
#[derive(Debug, PartialEq, Clone, Copy)]
pub struct PackageInfo {
    pub title_id: u64,
    pub version: u32,
    pub kind: u8,
    pub exefs: bool,
    pub romfs: bool,
}

/// `<file>.nup[:<selector>[/romfs]]` as the file's part and the selector's text. `None` when it names no `.nup`.
pub fn split_spec(spec: &[u8]) -> Option<(&[u8], &[u8])> {
    let Some(at) = spec.windows(5).rposition(|w| w == b".nup:") else {
        return spec.ends_with(b".nup").then_some((spec, &[]));
    };
    let (file, mut sel) = (&spec[..at + 4], &spec[at + 5..]);
    while let Some(s) = sel.strip_suffix(b"/") {
        sel = s;
    }
    Some((file, sel.strip_suffix(b"/romfs").unwrap_or(sel)))
}

fn parse_selector(sel: &[u8]) -> Option<Selector> {
    let s = std::str::from_utf8(sel).ok()?;
    let digits = |v: &str| (!v.is_empty() && v.bytes().all(|b| b.is_ascii_digit())).then(|| v.parse::<u32>().ok()).flatten();
    if s.is_empty() {
        Some(Selector::Newest)
    } else if s == "base" {
        Some(Selector::Base)
    } else if let Some(v) = s.strip_prefix("update/") {
        digits(v).map(Selector::Update)
    } else if let Some(v) = s.strip_prefix("aoc/") {
        digits(v).map(Selector::Aoc)
    } else {
        let v = s.strip_prefix("addon/")?;
        (v.len() == 16 && v.bytes().all(|b| b.is_ascii_hexdigit())).then(|| u64::from_str_radix(v, 16).ok()).flatten().map(Selector::AddOn)
    }
}

/// A file part may be `fd:<n>/<name>` in place of a path: descriptor `n`, which the launcher opened for a
/// file picked with Android's picker (no path opens it). `None` for a path; an error when `n` is not open.
pub fn fd_spec(file: &[u8]) -> Option<Result<i32, i32>> {
    let rest = file.strip_prefix(b"fd:")?;
    let n = rest.iter().take_while(|b| b.is_ascii_digit()).count();
    if n == 0 || !matches!(rest.get(n), None | Some(b'/')) {
        return None;
    }
    let fd = std::str::from_utf8(&rest[..n]).ok()?.parse::<i32>().ok()?;
    // SAFETY: only asks about the descriptor.
    Some(if unsafe { libc::fcntl(fd, libc::F_GETFD) } < 0 { Err(libc::EBADF) } else { Ok(fd) })
}

/// A descriptor of its own: the launcher's stays open for the process's life.
fn open_file(file: &[u8]) -> io::Result<File> {
    match fd_spec(file) {
        None => File::open(OsStr::from_bytes(file)),
        Some(Err(e)) => Err(io::Error::from_raw_os_error(e)),
        Some(Ok(fd)) => {
            // SAFETY: duplicates a descriptor that is open; the duplicate is owned by the File.
            let d = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 0) };
            if d < 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: a new descriptor nothing else holds.
            Ok(File::from(unsafe { OwnedFd::from_raw_fd(d) }))
        }
    }
}

fn u32_at(b: &[u8], at: u64) -> u32 {
    let at = at as usize;
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn u64_at(b: &[u8], at: u64) -> u64 {
    u64::from(u32_at(b, at)) | u64::from(u32_at(b, at + 4)) << 32
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Node {
    /// Children are one run of entries, sorted by name.
    Dir { first: u32, count: u32 },
    /// A raw extent of the container.
    File { off: u64, size: u64 },
    /// A compressed file: `slot` in the cache.
    Zstd { slot: u32, size: u64 },
}

struct Entry {
    name: Range<u32>,
    node: Node,
}

/// What an open file's bytes come from.
pub enum Source {
    Extent { off: u64, len: u64 },
    Memory(std::sync::Arc<Buf>),
}

/// A container whose superblock and TOC hash have been checked.
struct Container {
    file: File,
    toc: Vec<u8>,
    npk: u32,
    fsize: u64,
    blob: u64,
}

impl Container {
    fn open(path: &[u8]) -> Result<Container, OpenError> {
        let shown = String::from_utf8_lossy(path);
        let file = open_file(path).map_err(|e| io_bad(&e, &format!("cannot open {shown}")))?;
        let st = file.metadata().map_err(|e| io_bad(&e, "cannot read the file's size"))?;
        if !st.is_file() {
            return Err(bad("not a file"));
        }
        let mut sb = [0u8; SB_LEN];
        file.read_exact_at(&mut sb, 0).map_err(|e| io_bad(&e, "cannot read the superblock"))?;
        if &sb[..4] != b"NUP\x01" {
            return Err(bad("not a NUP file (magic)"));
        }
        let hsize = u64::from(u16::from_le_bytes([sb[4], sb[5]]));
        let (toc_off, toc_size, blob) = (u64_at(&sb, 8), u64_at(&sb, 0x10), u64_at(&sb, 0x38));
        let (fsize, npk, sflags) = (u64_at(&sb, 0x40), u32_at(&sb, 0x48), u32_at(&sb, 0x4c));
        let toc_end = toc_off.checked_add(toc_size);
        if hsize < SB_LEN as u64 || toc_off != hsize || blob % 16 != 0 || toc_size < TOC_HEADER || toc_size > 1 << 31 || toc_end.is_none_or(|e| blob < e) || fsize != st.len() {
            return Err(bad("superblock sizes do not match the file (copied in part?)"));
        }
        if sflags != 0 {
            return Err(bad(format!("unknown superblock flags {sflags:#x}")));
        }
        if npk == 0 {
            return Err(bad("no packages"));
        }
        let mut toc = vec![0u8; toc_size as usize];
        file.read_exact_at(&mut toc, toc_off).map_err(|e| io_bad(&e, "cannot read the TOC"))?;
        // before any value of the TOC is used
        if sha256::digest(&toc) != sb[0x18..0x38] {
            return Err(bad("the TOC's SHA-256 does not match (a damaged file)"));
        }
        if &toc[..4] != b"TOC\x01" || u32_at(&toc, 4) != npk {
            return Err(bad("bad TOC header"));
        }
        Ok(Container { file, toc, npk, fsize, blob })
    }
}

/// The package records of the container at `path` (a path, or `fd:<n>/<name>`).
pub fn packages(path: &[u8]) -> Result<Vec<PackageInfo>, OpenError> {
    let c = Container::open(path)?;
    let toc = Toc::new(&c.toc, c.npk, c.fsize, c.blob)?;
    Ok((0..u64::from(c.npk))
        .map(|i| {
            let p = TOC_HEADER + PKG_LEN * i;
            PackageInfo {
                title_id: u64_at(toc.b, p),
                version: u32_at(toc.b, p + 0x14),
                kind: toc.b[(p + 0x18) as usize],
                exefs: u32_at(toc.b, p + Tree::ExeFs.field()) != NONE,
                romfs: u32_at(toc.b, p + Tree::RomFs.field()) != NONE,
            }
        })
        .collect())
}

/// One package's RomFS (or ExeFS). Entry 0 is the root.
pub struct Image {
    pub file: File,
    entries: Vec<Entry>,
    names: Vec<u8>,
    cache: cache::Cache,
}

impl Image {
    pub fn open(spec: &[u8], codec: std::sync::Arc<dyn Codec>, limits: Limits) -> Result<Image, OpenError> {
        Self::open_tree(spec, Tree::RomFs, codec, limits)
    }

    pub fn open_tree(spec: &[u8], tree: Tree, codec: std::sync::Arc<dyn Codec>, limits: Limits) -> Result<Image, OpenError> {
        let (path, sel_text) = split_spec(spec).ok_or_else(|| bad("not a .nup path"))?;
        let c = Container::open(path)?;
        let sel = parse_selector(sel_text)
            .ok_or_else(|| bad(format!("unknown selector \"{}\" (base, update/<version> or addon/<title ID>)", String::from_utf8_lossy(sel_text))))?;
        let toc = Toc::new(&c.toc, c.npk, c.fsize, c.blob)?;
        let root = toc.pick(c.npk, sel, tree).ok_or_else(|| bad(format!("no package {sel:?} with a {tree:?}")))?;
        let (entries, names, zstd) = toc.walk(root)?;
        let base = path.rsplit(|&c| c == b'/').next().unwrap_or(path);
        let what = format!("{} package {sel:?}", String::from_utf8_lossy(base));
        Ok(Image { file: c.file, entries, names, cache: cache::Cache::new(zstd, codec, limits, what) })
    }

    /// Number of entries, the root among them.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn compressed(&self) -> usize {
        self.cache.len()
    }

    pub fn node(&self, k: u32) -> Node {
        self.entries[k as usize].node
    }

    pub fn name(&self, k: u32) -> &[u8] {
        let r = &self.entries[k as usize].name;
        &self.names[r.start as usize..r.end as usize]
    }

    /// The entry a path names. Each part is a binary search of its directory. `Err` is `ENOENT` or `ENOTDIR`.
    pub fn find(&self, rest: &[u8]) -> Result<u32, i32> {
        let mut k = 0u32;
        for part in rest.split(|&c| c == b'/').filter(|p| !p.is_empty() && *p != b".") {
            let Node::Dir { first, count } = self.node(k) else { return Err(libc::ENOTDIR) };
            let kids = &self.entries[first as usize..(first + count) as usize];
            let at = kids.binary_search_by(|e| self.names[e.name.start as usize..e.name.end as usize].cmp(part)).map_err(|_| libc::ENOENT)?;
            k = first + at as u32;
        }
        Ok(k)
    }

    /// The bytes of file `k`; a compressed one is decompressed now and stays while the result lives.
    pub fn source(&self, k: u32) -> Result<Source, String> {
        match self.node(k) {
            Node::File { off, size } => Ok(Source::Extent { off, len: size }),
            Node::Zstd { slot, .. } => self.cache.get(&self.file, slot).map(Source::Memory),
            Node::Dir { .. } => Err("a directory".into()),
        }
    }

    /// Gives up cached files nothing holds, as far as the cache's budget asks. Call after closing one.
    pub fn trim(&self) {
        self.cache.trim();
    }
}

/// The checked regions of a table of contents.
struct Toc<'a> {
    b: &'a [u8],
    nd: u64,
    nf: u64,
    o_dir: u64,
    o_file: u64,
    o_kids: u64,
    nkids: u64,
    pool: &'a [u8],
    fsize: u64,
    blob: u64,
}

type Walked = (Vec<Entry>, Vec<u8>, Vec<cache::Extent>);

impl<'a> Toc<'a> {
    fn new(b: &'a [u8], npk: u32, fsize: u64, blob: u64) -> Result<Self, OpenError> {
        let size = b.len() as u64;
        let (nd, nf, pool_off, pool_size) = (u64_at(b, 8), u64_at(b, 0x10), u64_at(b, 0x18), u64_at(b, 0x20));
        if nd > size / DIR_LEN || nf > size / FILE_LEN || nd + nf > u64::from(u32::MAX) {
            return Err(bad("bad TOC counts"));
        }
        let o_dir = TOC_HEADER + PKG_LEN * u64::from(npk);
        let o_file = o_dir + DIR_LEN * nd;
        let o_kids = o_file + FILE_LEN * nf;
        if o_kids > size || pool_off < o_kids || pool_off > size || pool_size > size - pool_off {
            return Err(bad("TOC regions out of bounds"));
        }
        // the children array runs up to the string pool
        let nkids = (pool_off - o_kids) / 4;
        let pool = &b[pool_off as usize..(pool_off + pool_size) as usize];
        Ok(Toc { b, nd, nf, o_dir, o_file, o_kids, nkids, pool, fsize, blob })
    }

    /// The tree's directory in the package the selector names.
    fn pick(&self, npk: u32, sel: Selector, tree: Tree) -> Option<u32> {
        let mut best: Option<(u8, u32, u32)> = None; // kind, version, root
        for i in 0..u64::from(npk) {
            let p = TOC_HEADER + PKG_LEN * i;
            let (tid, root, ver, kind) = (u64_at(self.b, p), u32_at(self.b, p + tree.field()), u32_at(self.b, p + 0x14), self.b[(p + 0x18) as usize]);
            if root == NONE {
                continue;
            }
            match sel {
                Selector::Newest if kind == 1 && best.is_none_or(|(k, v, _)| k != 1 || ver > v) => best = Some((kind, ver, root)),
                Selector::Newest if kind == 0 && best.is_none() => best = Some((kind, ver, root)),
                Selector::Base if kind == 0 => return Some(root),
                Selector::Update(want) if kind == 1 && ver == want => return Some(root),
                Selector::AddOn(want) if kind == 2 && tid == want => return Some(root),
                Selector::Aoc(index) if kind == 2 && (tid & 0xfff) as u32 == index => return Some(root),
                _ => {}
            }
        }
        best.map(|(_, _, root)| root)
    }

    /// Breadth first from `root`, so each directory's children are one run of entries. Every record the
    /// walk reaches is checked.
    fn walk(&self, root: u32) -> Result<Walked, OpenError> {
        if u64::from(root) >= self.nd {
            return Err(bad("package romfs_dir out of range"));
        }
        let mut entries = vec![Entry { name: 0..0, node: Node::Dir { first: 0, count: 0 } }];
        let (mut names, mut zstd) = (Vec::new(), Vec::new());
        let mut seen = vec![false; self.nd as usize];
        seen[root as usize] = true;
        // (directory record, the entry it became), in entry order
        let mut queue = vec![(root, 0usize)];
        let mut head = 0;
        while head < queue.len() {
            let (dir, me) = queue[head];
            head += 1;
            let d = self.o_dir + DIR_LEN * u64::from(dir);
            let (first, count) = (u64::from(u32_at(self.b, d + 8)), u64::from(u32_at(self.b, d + 12)));
            if first > self.nkids || count > self.nkids - first {
                return Err(bad("a directory's children are out of range"));
            }
            entries[me].node = Node::Dir { first: entries.len() as u32, count: count as u32 };
            let mut prev: Option<&[u8]> = None;
            for j in first..first + count {
                let id = u64::from(u32_at(self.b, self.o_kids + 4 * j));
                if id >= self.nd + self.nf {
                    return Err(bad("a child node id is out of range"));
                }
                let r = if id < self.nd { self.o_dir + DIR_LEN * id } else { self.o_file + FILE_LEN * (id - self.nd) };
                let (no, nl) = (u32_at(self.b, r) as usize, u32_at(self.b, r + 4) as usize);
                if nl == 0 || nl > NAME_MAX || no.checked_add(nl).is_none_or(|end| end > self.pool.len()) {
                    return Err(bad("a name is out of range"));
                }
                let name = &self.pool[no..no + nl];
                if name.contains(&0) || name.contains(&b'/') || name == b"." || name == b".." {
                    return Err(bad("a name is not a plain file name"));
                }
                if prev.is_some_and(|p| p >= name) {
                    return Err(bad("children are not sorted by name (or repeat a name)"));
                }
                prev = Some(name);
                let node = if id < self.nd {
                    if std::mem::replace(&mut seen[id as usize], true) {
                        return Err(bad("a directory is reached twice"));
                    }
                    queue.push((id as u32, entries.len()));
                    Node::Dir { first: 0, count: 0 }
                } else {
                    self.file(r, &mut zstd)?
                };
                let at = names.len() as u32;
                names.extend_from_slice(name);
                entries.push(Entry { name: at..names.len() as u32, node });
                if entries.len() > u32::MAX as usize || names.len() > u32::MAX as usize {
                    return Err(bad("too many entries"));
                }
            }
        }
        Ok((entries, names, zstd))
    }

    fn file(&self, r: u64, zstd: &mut Vec<cache::Extent>) -> Result<Node, OpenError> {
        let (size, off, stored) = (u64_at(self.b, r + 8), u64_at(self.b, r + 0x10), u64_at(self.b, r + 0x18));
        let codec = self.b[(r + 0x40) as usize];
        if codec > 1 {
            return Err(bad(format!("unknown codec {codec}")));
        }
        if size != 0 && (off < self.blob || off % 16 != 0 || off > self.fsize || stored > self.fsize - off) {
            return Err(bad("a file's extent is out of bounds"));
        }
        if codec == 0 {
            if stored != size {
                return Err(bad("a raw file's extent is not its size"));
            }
            return Ok(Node::File { off, size });
        }
        if stored == 0 {
            return Err(bad("an empty zstd extent"));
        }
        zstd.push(cache::Extent { off, stored, size });
        Ok(Node::Zstd { slot: zstd.len() as u32 - 1, size })
    }
}

#[cfg(test)]
pub(crate) mod testing;
#[cfg(test)]
mod tests;
