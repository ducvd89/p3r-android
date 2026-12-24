//! The libraries a run has, published so that a lookup needs no lock (`vka_shader.c`'s `g_lib`,
//! `g_mblk` / `g_nmlib` and `lib_find`).
//!
//! A library is never taken back: each one that was TAKEN is leaked and written into the next slot, and
//! the count goes up after its slot, so a reader that has seen the count sees the library too. A library
//! that was refused takes no slot, so the slots stay whole from 0.

use std::ptr;
use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering::*};

use crate::gfx::shader_lib::{Entry, Shlib};

unsafe extern "C" {
    // gfx/shader_lib.rs
    fn vka_shlib_find(l: *const Shlib, key: u64) -> *const Entry;
}

/// The most libraries a run takes, the game's included (`VKA_MLIB_BLOCK * VKA_MLIB_BLOCKS`).
pub const MAX: usize = 64 * 64;

/// The game's library and the ones added after it.
pub struct Table {
    added: [AtomicPtr<Shlib>; MAX],
    /// How many were taken.
    n: AtomicUsize,
    game: AtomicPtr<Shlib>,
}

impl Table {
    pub const fn new() -> Table {
        Table { added: [const { AtomicPtr::new(ptr::null_mut()) }; MAX], n: AtomicUsize::new(0), game: AtomicPtr::new(ptr::null_mut()) }
    }

    /// The game's library, once it is loaded.
    pub fn set_game(&self, l: &'static Shlib) {
        self.game.store(ptr::from_ref(l).cast_mut(), Release);
    }

    /// The game's library, loaded.
    pub fn game(&self) -> Option<&'static Shlib> {
        let g = self.game.load(Acquire);
        // SAFETY: set_game published it, and nothing frees it.
        (!g.is_null()).then(|| unsafe { &*g })
    }

    /// Takes a library after the ones before it; false past [`MAX`]. The caller holds the libraries'
    /// lock, as the C's `g_nmlib` is written under `g_mu`.
    pub fn push(&self, l: &'static Shlib) -> bool {
        let i = self.n.load(Acquire);
        if i >= MAX {
            return false;
        }
        self.added[i].store(ptr::from_ref(l).cast_mut(), Release);
        self.n.store(i + 1, Release);
        true
    }

    /// How many libraries were added.
    pub fn count(&self) -> usize {
        self.n.load(Acquire)
    }

    /// A key's library and entry: the game's library first, then the added ones in their order.
    pub fn find(&self, key: u64) -> Option<(&'static Entry, &'static Shlib)> {
        if let Some(g) = self.game() {
            // SAFETY: an open library.
            let e = unsafe { vka_shlib_find(g, key) };
            if !e.is_null() {
                // SAFETY: the published library, and the entry of it.
                return Some((unsafe { &*e }, g));
            }
        }
        let n = self.n.load(Acquire);
        for i in 0..n {
            let m = self.added[i].load(Acquire);
            // SAFETY: a published library.
            let m = unsafe { &*m };
            let e = unsafe { vka_shlib_find(m, key) };
            if !e.is_null() {
                // SAFETY: the published library, and the entry of it.
                return Some((unsafe { &*e }, m));
            }
        }
        None
    }
}

static TABLE: Table = Table::new();

pub fn set_game(l: &'static Shlib) {
    TABLE.set_game(l)
}

pub fn game() -> Option<&'static Shlib> {
    TABLE.game()
}

pub fn push(l: &'static Shlib) -> bool {
    TABLE.push(l)
}

pub fn count() -> usize {
    TABLE.count()
}

pub fn find(key: u64) -> Option<(&'static Entry, &'static Shlib)> {
    TABLE.find(key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::shader_lib::{Entry, Header, ModuleRec, vka_shlib_check};
    use std::ffi::{c_char, c_void};

    /// A library of the given keys, one raw module each. Its image is kept for the run.
    fn lib(keys: &[u64]) -> Shlib {
        let module = [0x03u8, 0x02, 0x23, 0x07, 0x10, 0x03, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0x38, 0, 1, 0, 0, 0, 0, 0];
        let h = Header {
            magic: 0x4B56_534D,
            version: 1,
            chain: *b"chain\0\0\0\0\0\0\0\0\0\0\0",
            vk_chain: *b"vkchain\0\0\0\0\0\0\0\0\0",
            game: *b"040091C0232EE000",
            inputs: [0; 16],
            entry_count: keys.len() as u32,
            entry_off: 128,
            bind_count: 0,
            bind_off: 128 + 64 * keys.len() as u32,
            mod_count: keys.len() as u32,
            mod_off: 128 + 64 * keys.len() as u32,
            blob_off: (128 + 80 * keys.len() as u32) as u64,
            blob_size: keys.len() as u64 * module.len() as u64,
            subgroup_size: 64,
            ssbo_align: 64,
            abi: *b"abcdefabcdef",
        };
        let mut bytes: Vec<u8> = Vec::new();
        bytes.extend_from_slice(raw(&h));
        for (i, k) in keys.iter().enumerate() {
            let e = Entry {
                key: *k,
                vin_types: 0,
                stage: 4,
                mod_count: 1,
                flags: 0,
                module: i as u32,
                bind: 0,
                bind_count: 0,
                fout_types: 0,
                local: [0; 3],
                fout_mask: 0,
                uint_mask: 0,
                shared: 0,
                c1_off: 0,
                c1_len: 0,
                vin_mask: 0,
                c1_off_hi: 0,
                reserved: 0,
            };
            bytes.extend_from_slice(raw(&e));
        }
        for i in 0..keys.len() {
            let m = ModuleRec { off: i as u32 * module.len() as u32, size: module.len() as u32, stored: module.len() as u32, variant: 0, codec: 0, off_hi: 0 };
            bytes.extend_from_slice(raw(&m));
        }
        bytes.extend(std::iter::repeat_n(&module[..], keys.len()).flatten());
        let mut l = std::mem::MaybeUninit::<Shlib>::uninit();
        let mut err = [0 as c_char; 64];
        // SAFETY: a writable Shlib, null strings and an error buffer.
        let ok = unsafe { vka_shlib_check(l.as_mut_ptr(), bytes.as_ptr().cast::<c_void>(), bytes.len(), null(), null(), null(), null(), err.as_mut_ptr(), err.len()) } != 0;
        assert!(ok, "keys {keys:?}: {}", String::from_utf8_lossy(text(&err)));
        // SAFETY: vka_shlib_check wrote a whole Shlib.
        let s = unsafe { l.assume_init() };
        std::mem::forget(bytes);
        s
    }

    fn null() -> *const c_char {
        ptr::null()
    }

    fn raw<T>(v: &T) -> &[u8] {
        // SAFETY: the record types are plain integers without padding.
        unsafe { std::slice::from_raw_parts(ptr::from_ref(v).cast(), std::mem::size_of::<T>()) }
    }

    fn text(b: &[c_char]) -> &[u8] {
        let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
        // SAFETY: the first n bytes of the buffer.
        unsafe { std::slice::from_raw_parts(b.as_ptr().cast(), n) }
    }

    fn same(a: &Shlib, b: &Shlib) -> bool {
        ptr::from_ref(a) == ptr::from_ref(b)
    }

    #[test]
    fn a_taken_library_is_searched_after_the_game_s_and_in_the_order_it_was_taken() {
        // One table of its own: the statics belong to the run.
        let t = Table::new();
        let game = Box::leak(Box::new(lib(&[5, 9])));
        let first = Box::leak(Box::new(lib(&[7])));
        let second = Box::leak(Box::new(lib(&[11])));
        let third = Box::leak(Box::new(lib(&[13])));
        t.set_game(game);
        assert!(t.push(first) && t.push(second) && t.push(third));
        // A library that was refused takes no slot: the count is the number taken, which is what the
        // log line says were searched before it.
        assert_eq!(t.count(), 3);
        // a key in two libraries is the game's
        let (e, l) = t.find(5).unwrap();
        assert!(same(l, game) && (*e).key == 5);
        assert!(same(t.find(9).unwrap().1, game));
        // one only an added library has: they are searched in the order they were taken
        assert!(same(t.find(7).unwrap().1, first));
        assert!(same(t.find(11).unwrap().1, second));
        assert!(same(t.find(13).unwrap().1, third));
        assert!(t.find(15).is_none());
    }

    #[test]
    fn a_refused_library_takes_no_slot_and_nothing_is_searched_without_one() {
        let t = Table::new();
        assert!(t.game().is_none());
        assert!(t.find(5).is_none());
        let game = Box::leak(Box::new(lib(&[5])));
        t.set_game(game);
        // the first is refused: it is not pushed, so the next one takes slot 0
        let first = Box::leak(Box::new(lib(&[7])));
        let second = Box::leak(Box::new(lib(&[11])));
        assert!(t.push(first) && t.push(second));
        assert_eq!(t.count(), 2);
        assert!(same(t.find(7).unwrap().1, first));
        assert!(same(t.find(11).unwrap().1, second));
    }

    #[test]
    fn the_table_holds_at_most_its_limit() {
        let t = Table::new();
        for i in 0..MAX {
            assert!(t.push(Box::leak(Box::new(lib(&[i as u64])))), "slot {i}");
        }
        assert_eq!(t.count(), MAX);
        assert!(!t.push(Box::leak(Box::new(lib(&[u64::MAX])))));
        assert_eq!(t.count(), MAX);
    }
}