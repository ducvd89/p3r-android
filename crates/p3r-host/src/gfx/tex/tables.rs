//! The texture cache's tables beside `vka_tex.c`: the serial → image map with tombstones
//! (`vka_smap.h`), the live images and their chains by storage address (`vka_livemap.h`), the epoch
//! stamps over the serial map, the CPU-side texture registry (`vka_treg.h`) and the pool-slot table
//! (`vka_poolslot.h`). They hold raw pointers to images whose fields are the links, so they are generic
//! over [`Linked`]; the tests and the comparison use a small struct of their own.

use std::sync::atomic::{AtomicU32, Ordering};

/// The links an image carries for these tables: its serial-map chain head and count, its place in the
/// live list, the next image in its storage-address chain, and its storage address.
pub trait Linked {
    /// (`smap_head`, `smap_n`).
    fn smap(&mut self) -> (&mut u32, &mut u32);
    fn live_ix(&mut self) -> &mut i32;
    fn mnext(&mut self) -> &mut *mut Self;
    fn mem(&self) -> usize;
}

impl Linked for crate::gfx::vka::tex::Img {
    fn smap(&mut self) -> (&mut u32, &mut u32) {
        let Self { smap_head, smap_n, .. } = self;
        (smap_head, smap_n)
    }
    fn live_ix(&mut self) -> &mut i32 {
        &mut self.live_ix
    }
    fn mnext(&mut self) -> &mut *mut Self {
        &mut self.mnext
    }
    fn mem(&self) -> usize {
        self.mem as usize
    }
}

/// `VKSM_TOMB`: never a valid serial.
const TOMB: u64 = !0u64;
/// The multiply-shift constant both maps hash with.
const GOLDEN: u64 = 0x9E37_79B9_7F4A_7C15;

/// `vksm`: the serial → image map, open addressing with tombstones. A probe runs past tombstones to the
/// key or an empty slot; a new key goes into the first tombstone seen only after the chain proved it
/// absent; live entries and tombstones are counted apart; the table is made again at the same size when
/// tombstones filled it, and grows only when live entries need it.
pub struct SerialMap<T: Linked> {
    e: Vec<Ent<T>>,
    cap: usize,
    live: usize,
    tomb: usize,
}

struct Ent<T: Linked> {
    serial: u64,
    im: *mut T,
    prev: u32,
    next: u32,
}

impl<T: Linked> Default for SerialMap<T> {
    fn default() -> Self {
        SerialMap { e: Vec::new(), cap: 0, live: 0, tomb: 0 }
    }
}

fn hslot(s: u64, cap: usize) -> usize {
    ((s.wrapping_mul(GOLDEN) >> 20) & (cap - 1) as u64) as usize
}

impl<T: Linked> SerialMap<T> {
    /// The entry of `s`, or None.
    fn get_entry(&self, s: u64) -> Option<usize> {
        if self.cap == 0 {
            return None;
        }
        let mut i = hslot(s, self.cap);
        loop {
            if self.e[i].serial == s {
                return Some(i);
            }
            if self.e[i].serial == 0 {
                return None;
            }
            i = (i + 1) & (self.cap - 1);
        }
    }

    /// s → im. Some(null): the serial is there without an image (format refused). None: not in it.
    pub fn get(&self, serial: u64) -> Option<*mut T> {
        self.get_entry(serial).map(|i| self.e[i].im)
    }

    /// Add im's chain link to entry `i`.
    fn link(&mut self, i: usize, im: *mut T) {
        self.e[i].im = im;
        self.e[i].prev = 0;
        self.e[i].next = 0;
        if im.is_null() {
            return;
        }
        let slot = (i as u32) + 1;
        // SAFETY: im is a live image the caller holds; its smap fields are its chain links.
        unsafe {
            let (head, n) = (*im).smap();
            self.e[i].next = *head;
            if *head != 0 {
                self.e[(*head as usize) - 1].prev = slot;
            }
            *head = slot;
            *n = n.wrapping_add(1);
        }
    }

    /// Remove im's chain link from entry `i`.
    fn unlink(&mut self, i: usize) {
        let im = self.e[i].im;
        if im.is_null() {
            return;
        }
        let prev = self.e[i].prev;
        let next = self.e[i].next;
        // SAFETY: im is the image entry `i` links; its smap fields are its chain links.
        unsafe {
            let (head, n) = (*im).smap();
            if prev != 0 {
                self.e[(prev as usize) - 1].next = next;
            } else {
                *head = next;
            }
            if next != 0 {
                self.e[(next as usize) - 1].prev = prev;
            }
            *n = n.wrapping_sub(1);
        }
    }

    /// The live entries again in a table of `cap` slots (no tombstones).
    fn rebuild(&mut self, cap: usize) -> bool {
        if cap > u32::MAX as usize {
            return false;
        }
        let mut n: Vec<Ent<T>> = Vec::with_capacity(cap);
        n.resize_with(cap, || Ent { serial: 0, im: std::ptr::null_mut(), prev: 0, next: 0 });
        // only touch the old chains once the new table exists: a rehash changes every slot
        for e in &self.e {
            if !e.im.is_null() {
                // SAFETY: e.im is a live image linked in the old table.
                unsafe {
                    let (head, cnt) = (*e.im).smap();
                    *head = 0;
                    *cnt = 0;
                }
            }
        }
        for e in &self.e {
            if e.serial != 0 && e.serial != TOMB {
                let mut j = hslot(e.serial, cap);
                while n[j].serial != 0 {
                    j = (j + 1) & (cap - 1);
                }
                n[j].serial = e.serial;
                n[j].im = e.im;
                n[j].prev = 0;
                n[j].next = 0;
                if !e.im.is_null() {
                    // SAFETY: e.im is a live image; its smap fields are its chain links.
                    unsafe {
                        let (head, cnt) = (*e.im).smap();
                        let slot = (j as u32) + 1;
                        n[j].next = *head;
                        if *head != 0 {
                            n[(*head as usize) - 1].prev = slot;
                        }
                        *head = slot;
                        *cnt = cnt.wrapping_add(1);
                    }
                }
            }
        }
        self.e = n;
        self.cap = cap;
        self.tomb = 0;
        true
    }

    /// s → im: true = it is in the table now (a new key, or an existing one moved to im).
    pub fn put(&mut self, serial: u64, im: *mut T) -> bool {
        if let Some(i) = self.get_entry(serial) {
            if self.e[i].im != im {
                self.unlink(i);
                self.link(i, im);
            }
            return true;
        }
        if (self.live + self.tomb + 1) * 2 > self.cap {
            let mut c = if self.cap != 0 { self.cap } else { 1024 };
            while (self.live + 1) * 4 > c {
                c *= 2;
            }
            if !self.rebuild(c) && self.live + self.tomb + 1 >= self.cap {
                return false;
            }
        }
        let mut i = hslot(serial, self.cap);
        while self.e[i].serial != 0 && self.e[i].serial != TOMB {
            i = (i + 1) & (self.cap - 1);
        }
        if self.e[i].serial == TOMB {
            self.tomb -= 1;
        }
        self.e[i].serial = serial;
        self.link(i, im);
        self.live += 1;
        true
    }

    fn del_ent(&mut self, i: usize) {
        self.unlink(i);
        self.e[i].serial = TOMB;
        self.e[i].im = std::ptr::null_mut();
        self.live -= 1;
        self.tomb += 1;
    }

    /// Remove s: true = it was there.
    pub fn del(&mut self, serial: u64) -> bool {
        match self.get_entry(serial) {
            Some(i) => {
                self.del_ent(i);
                true
            }
            None => false,
        }
    }

    /// Remove only the aliases of this image, even when the map has grown large.
    pub fn del_im(&mut self, im: *mut T) -> i32 {
        let mut n = 0;
        loop {
            // SAFETY: im is a live image the caller holds.
            let head = unsafe { (*im).smap().0 };
            if *head == 0 {
                break;
            }
            let i = (*head as usize) - 1;
            self.del_ent(i);
            n += 1;
        }
        n
    }

    pub fn live(&self) -> usize {
        self.live
    }
    pub fn cap(&self) -> usize {
        self.cap
    }
    pub fn tomb(&self) -> usize {
        self.tomb
    }
}

/// `vksm_epochs`: 256 counters for the sequential texture serials, versioning single-serial removals.
pub struct Epochs {
    e: [AtomicU32; 256],
}

impl Epochs {
    pub const fn new() -> Epochs {
        Epochs { e: [const { AtomicU32::new(0) }; 256] }
    }

    fn bucket(serial: u64) -> usize {
        (serial % 256) as usize
    }

    /// The stamp of `serial`: its bucket and its value now (relaxed).
    pub fn stamp(&self, serial: u64) -> Stamp {
        let bucket = Self::bucket(serial);
        Stamp { bucket, value: self.e[bucket].load(Ordering::Relaxed) }
    }

    /// Whether the stamp is still current (an acquire load after the removal published its epoch).
    pub fn valid(&self, s: Stamp) -> bool {
        s.value == self.e[s.bucket].load(Ordering::Acquire)
    }

    /// Version `serial`'s bucket (a release add, after the removal).
    pub fn bump(&self, serial: u64) {
        self.e[Self::bucket(serial)].fetch_add(1, Ordering::Release);
    }
}

impl Default for Epochs {
    fn default() -> Self {
        Self::new()
    }
}

/// `vksm_stamp`.
#[derive(Clone, Copy)]
pub struct Stamp {
    bucket: usize,
    value: u32,
}

/// `vksm_del_scoped`: remove s and, if it was there, version its bucket.
pub fn del_scoped<T: Linked>(map: &mut SerialMap<T>, epochs: &Epochs, serial: u64) {
    if map.del(serial) {
        epochs.bump(serial);
    }
}

/// `vkl_index`: the chain heads by storage address, a power of two at least twice the live images.
struct ChainIndex<T: Linked> {
    b: Vec<*mut T>,
    cap: usize,
}

fn vkl_slot(mem: usize, cap: usize) -> usize {
    (((mem as u64).wrapping_mul(GOLDEN) >> 29) & ((cap - 1) as u64)) as usize
}

/// The texture cache's live images: the list, each image's place in it, and chains by storage address.
pub struct LiveList<T: Linked> {
    v: Vec<*mut T>,
    x: ChainIndex<T>,
}

impl<T: Linked> Default for LiveList<T> {
    fn default() -> Self {
        LiveList { v: Vec::new(), x: ChainIndex { b: Vec::new(), cap: 0 } }
    }
}

impl<T: Linked> LiveList<T> {
    /// Put im at the end of its address's chain.
    fn link(&mut self, im: *mut T) {
        let s = vkl_slot(unsafe { (*im).mem() }, self.x.cap);
        // SAFETY: im is a live image the caller holds.
        unsafe {
            let mut cur = self.x.b[s];
            if cur.is_null() {
                self.x.b[s] = im;
            } else {
                loop {
                    let next = *(*cur).mnext();
                    if next.is_null() {
                        *(*cur).mnext() = im;
                        break;
                    }
                    cur = next;
                }
            }
            *(*im).mnext() = std::ptr::null_mut();
        }
    }

    /// im into the list and its chain: true = it is live.
    pub fn add(&mut self, im: *mut T) -> bool {
        self.v.push(im);
        let n = self.v.len();
        // SAFETY: im is a live image the caller holds.
        unsafe {
            *(*im).live_ix() = n as i32;
            *(*im).mnext() = std::ptr::null_mut();
        }
        if unsafe { (*im).mem() } == 0 {
            return true;
        }
        if n * 2 > self.x.cap {
            let mut c = if self.x.cap != 0 { self.x.cap } else { 1024 };
            while n * 2 > c {
                c *= 2;
            }
            self.x.b = vec![std::ptr::null_mut(); c];
            self.x.cap = c;
            // grown: every live image linked again (the new one with them)
            let with_mem: Vec<*mut T> = self.v.iter().copied().filter(|&o| unsafe { (*o).mem() } != 0).collect();
            for other in with_mem {
                self.link(other);
            }
            return true;
        }
        self.link(im);
        true
    }

    /// im out of the list (the last one takes its place) and out of its chain: true = it was live.
    pub fn del(&mut self, im: *mut T) -> bool {
        let ix = unsafe { *(*im).live_ix() };
        if ix <= 0 {
            return false;
        }
        let i = (ix - 1) as usize;
        if i >= self.v.len() || self.v[i] != im {
            return false;
        }
        self.v.swap_remove(i);
        // SAFETY: the image moved to i, if im was not the last one, is live; im is the one removed.
        unsafe {
            if let Some(&moved) = self.v.get(i) {
                *(*moved).live_ix() = (i + 1) as i32;
            }
            *(*im).live_ix() = 0;
        }
        if unsafe { (*im).mem() } != 0 && self.x.cap != 0 {
            let s = vkl_slot(unsafe { (*im).mem() }, self.x.cap);
            // SAFETY: im is in its address's chain.
            unsafe {
                let mut prev: *mut T = std::ptr::null_mut();
                let mut cur = self.x.b[s];
                while !cur.is_null() {
                    if cur == im {
                        let next = *(*im).mnext();
                        if prev.is_null() {
                            self.x.b[s] = next;
                        } else {
                            *(*prev).mnext() = next;
                        }
                        break;
                    }
                    prev = cur;
                    cur = *(*cur).mnext();
                }
            }
        }
        // SAFETY: im is the removed image.
        unsafe {
            *(*im).mnext() = std::ptr::null_mut();
        }
        true
    }

    pub fn len(&self) -> usize {
        self.v.len()
    }

    pub fn at(&self, i: usize) -> *mut T {
        self.v[i]
    }

    /// The live images whose storage starts at mem: the chain in the order the images were linked, or,
    /// with no table, the whole list (every live image is offered and the caller compares mem).
    pub fn iter_mem(&self, mem: usize) -> impl Iterator<Item = *mut T> + '_ {
        MemIter { list: self, mem, idx: 0, cur: if self.x.cap == 0 { std::ptr::null_mut() } else { self.x.b[vkl_slot(mem, self.x.cap)] }, chain: self.x.cap != 0 }
    }
}

struct MemIter<'a, T: Linked> {
    list: &'a LiveList<T>,
    mem: usize,
    idx: usize,
    cur: *mut T,
    chain: bool,
}

impl<'a, T: Linked> Iterator for MemIter<'a, T> {
    type Item = *mut T;
    fn next(&mut self) -> Option<*mut T> {
        if !self.chain {
            while self.idx < self.list.v.len() {
                let c = self.list.v[self.idx];
                self.idx += 1;
                // SAFETY: c is a live image in the list.
                if unsafe { (*c).mem() } == self.mem {
                    return Some(c);
                }
            }
            return None;
        }
        let mut c = self.cur;
        if c.is_null() {
            return None;
        }
        loop {
            // SAFETY: c is in its address's chain.
            if unsafe { (*c).mem() } == self.mem {
                self.cur = unsafe { *(*c).mnext() };
                return Some(c);
            }
            c = unsafe { *(*c).mnext() };
            if c.is_null() {
                self.cur = c;
                return None;
            }
        }
    }
}

/// `TREG_PAGE` / `TREG_PAGES`: 65,536 pages of 256, 16 M IDs.
const TREG_PAGE: usize = 256;
const TREG_PAGES: usize = 65536;

/// The CPU-side NVN texture registry: a page per 256 IDs, made on first use and never moved once made.
pub struct Pages<E> {
    pages: Vec<Option<Box<[E; TREG_PAGE]>>>,
    origin: Vec<u32>,
    ntreg: i32,
}

impl<E: Default + Clone> Default for Pages<E> {
    fn default() -> Self {
        Pages { pages: vec![None; TREG_PAGES], origin: vec![0; TREG_PAGES], ntreg: 0 }
    }
}

impl<E: Default + Clone> Pages<E> {
    /// The entry of id, or None when no page holds it.
    pub fn lookup(&self, id: i32) -> Option<&E> {
        if id < 0 {
            return None;
        }
        let p = (id as usize) / TREG_PAGE;
        if p >= TREG_PAGES {
            return None;
        }
        self.pages[p].as_ref().map(|page| &page[(id as usize) % TREG_PAGE])
    }

    /// `g_ntreg`: the IDs handed out so far.
    pub fn count(&self) -> i32 {
        self.ntreg
    }

    /// `treg_id`: the ID of the i-th inserted entry.
    pub fn id(&self, i: i32) -> i32 {
        let pi = (i as usize) / TREG_PAGE;
        self.origin[pi] as i32 + (i as usize % TREG_PAGE) as i32
    }

    /// `treg_at`: the i-th inserted entry.
    pub fn at(&mut self, i: i32) -> &mut E {
        let pi = (i as usize) / TREG_PAGE;
        let pp = (self.origin[pi] as usize) / TREG_PAGE;
        &mut self.pages[pp].as_mut().unwrap()[(i as usize) % TREG_PAGE]
    }

    /// `treg_add`: the entry of id, making its page if needed. None for a non-positive or out-of-range
    /// id.
    pub fn add(&mut self, id: i32) -> Option<&mut E> {
        if id <= 0 {
            return None;
        }
        let p = (id as usize) / TREG_PAGE;
        if p >= TREG_PAGES {
            return None;
        }
        if self.pages[p].is_none() {
            self.pages[p] = Some(Box::new(std::array::from_fn(|_| E::default())));
            self.origin[(self.ntreg as usize) / TREG_PAGE] = (p * TREG_PAGE) as u32;
            self.ntreg += TREG_PAGE as i32;
        }
        self.pages[p].as_mut().map(|page| &mut page[(id as usize) % TREG_PAGE])
    }
}

/// `vkps`: what each slot of the pool tables holds. A slot is written only when the view it would get
/// differs from the one it holds, judged by the view handle and its image's serial.
#[derive(Default)]
pub struct Slots {
    e: Vec<SlotEnt>,
    pub writes: u64,
    pub changes: u64,
}

#[derive(Clone, Copy)]
struct SlotEnt {
    v: usize,
    serial: u64,
}

impl Slots {
    /// Slot id will hold view v of the image with serial: (true, the view it replaces or 0) = write it;
    /// (false, 0) = it holds that view already, or v is null.
    pub fn put(&mut self, id: u32, v: usize, serial: u64) -> (bool, usize) {
        if v == 0 {
            return (false, 0);
        }
        if (id as usize) >= self.e.len() {
            let mut n = if self.e.len() != 0 { self.e.len() } else { 1024 };
            while (n as u64) <= id as u64 {
                n *= 2;
            }
            self.e.resize(n, SlotEnt { v: 0, serial: 0 });
        }
        let s = &mut self.e[id as usize];
        if s.v == v && s.serial == serial {
            return (false, 0);
        }
        let old = s.v;
        if s.v != 0 {
            self.changes += 1;
        }
        s.v = v;
        s.serial = serial;
        self.writes += 1;
        (true, old)
    }

    /// The view and the image serial slot `id` holds, or none when the table does not reach it (it was
    /// never written).
    pub fn get(&self, id: u32) -> Option<(usize, u64)> {
        self.e.get(id as usize).map(|e| (e.v, e.serial))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct T {
        smap_head: u32,
        smap_n: u32,
        live_ix: i32,
        mnext: *mut T,
        mem: usize,
    }

    impl Linked for T {
        fn smap(&mut self) -> (&mut u32, &mut u32) {
            let Self { smap_head, smap_n, .. } = self;
            (smap_head, smap_n)
        }
        fn live_ix(&mut self) -> &mut i32 {
            &mut self.live_ix
        }
        fn mnext(&mut self) -> &mut *mut T {
            &mut self.mnext
        }
        fn mem(&self) -> usize {
            self.mem
        }
    }

    fn img(mem: usize) -> *mut T {
        Box::leak(Box::new(T { smap_head: 0, smap_n: 0, live_ix: 0, mnext: std::ptr::null_mut(), mem }))
    }

    #[test]
    fn serial_map_basics() {
        let mut m = SerialMap::<T>::default();
        let a = img(0x1000);
        let b = img(0x2000);
        assert!(m.get(1).is_none());
        assert!(m.put(1, a));
        assert_eq!(m.get(1), Some(a));
        assert_eq!(m.live(), 1);
        // a serial with no image
        assert!(m.put(2, std::ptr::null_mut()));
        assert_eq!(m.get(2), Some(std::ptr::null_mut()));
        // move an existing serial to another image
        assert!(m.put(1, b));
        assert_eq!(m.get(1), Some(b));
        assert_eq!(m.live(), 2);
        assert!(m.del(1));
        assert!(!m.del(1));
        assert!(m.get(1).is_none());
        assert_eq!(m.live(), 1);
    }

    #[test]
    fn serial_map_tombstones_and_growth() {
        let mut m = SerialMap::<T>::default();
        let ims: Vec<*mut T> = (0..2000).map(|k| img(0x1000 + k * 0x10)).collect();
        for (k, &im) in ims.iter().enumerate() {
            assert!(m.put(k as u64 + 1, im));
        }
        assert_eq!(m.live(), 2000);
        // delete every other: tombstones fill, then a rehash at the same size
        for k in (0..2000).step_by(2) {
            assert!(m.del(k as u64 + 1));
        }
        assert_eq!(m.live(), 1000);
        assert!(m.tomb() > 0);
        // the survivors are still found
        for k in (1..2000).step_by(2) {
            assert_eq!(m.get(k as u64 + 1), Some(ims[k]));
        }
        // del_im removes one image's aliases
        let n = m.del_im(ims[1]);
        assert_eq!(n, 1);
        assert!(m.get(2).is_none());
    }

    #[test]
    fn epochs_version_removals() {
        let mut m = SerialMap::<T>::default();
        let a = img(0x1000);
        m.put(5, a);
        let e = Epochs::new();
        let s = e.stamp(5);
        assert!(e.valid(s));
        del_scoped(&mut m, &e, 5);
        assert!(!e.valid(s)); // the removal versioned the bucket
        assert!(m.get(5).is_none());
    }

    #[test]
    fn live_list_order_and_chains() {
        let mut l = LiveList::<T>::default();
        let a = img(0x1000);
        let b = img(0x1000); // same storage
        let c = img(0x2000);
        assert!(l.add(a));
        assert!(l.add(b));
        assert!(l.add(c));
        assert_eq!(l.len(), 3);
        assert_eq!(l.at(0), a);
        // the chain of 0x1000 is in link order: a then b
        let chain: Vec<*mut T> = l.iter_mem(0x1000).collect();
        assert_eq!(chain, vec![a, b]);
        assert_eq!(l.iter_mem(0x2000).collect::<Vec<_>>(), vec![c]);
        // del moves the last into its place
        assert!(l.del(a));
        assert_eq!(l.len(), 2);
        assert_eq!(l.at(0), c);
        assert_eq!(l.iter_mem(0x1000).collect::<Vec<_>>(), vec![b]);
        assert!(!l.del(a));
        // del of the LAST image: nothing moves into its place, and the chain loses it
        assert!(l.del(c));
        assert_eq!(l.len(), 1);
        assert_eq!(l.at(0), b);
        assert_eq!(l.iter_mem(0x2000).collect::<Vec<_>>(), Vec::<*mut T>::new());
        assert!(l.del(b));
        assert_eq!(l.len(), 0);
        assert!(!l.del(b));
    }

    #[test]
    fn pages_registry() {
        let mut p = Pages::<u32>::default();
        assert_eq!(p.count(), 0);
        assert!(p.lookup(256).is_none());
        assert!(p.add(0).is_none()); // non-positive
        // an id at a page's offset 0, so at/id line up with the insertion order
        let e = p.add(256).unwrap();
        *e = 7;
        assert_eq!(p.count(), 256); // a whole page handed out
        assert_eq!(p.lookup(256), Some(&7));
        assert_eq!(p.id(0), 256);
        assert_eq!(*p.at(0), 7);
        // a page never moves: adding to another page keeps this one
        p.add(512).unwrap();
        assert_eq!(p.lookup(256), Some(&7));
        assert_eq!(p.count(), 512);
    }

    #[test]
    fn slots_write_only_on_change() {
        let mut s = Slots::default();
        // first write
        assert_eq!(s.put(0, 100, 1), (true, 0));
        assert_eq!(s.writes, 1);
        // same view and serial: no write
        assert_eq!(s.put(0, 100, 1), (false, 0));
        assert_eq!(s.writes, 1);
        // a different view over a known one: a change
        assert_eq!(s.put(0, 200, 2), (true, 100));
        assert_eq!(s.writes, 2);
        assert_eq!(s.changes, 1);
        // null view: nothing
        assert_eq!(s.put(0, 0, 0), (false, 0));
        assert_eq!(s.writes, 2);
    }
}
