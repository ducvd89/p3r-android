//! A sampled view in another format of the same texel size than an image's list takes (`vka_relist.h`,
//! `vka_fmtlist.h`): the image is remade with the format in its list, its content copied, instead of the
//! binding reading as unbound for the life of an image made before the pair was learned. A remake needs a
//! command buffer outside a render pass; one asked inside a pass is kept pending for the next draw's
//! preparation. An image is remade at most once per format.

use crate::gfx::vka::tex::FmtList;

/// `VKFL_USAGE_STORAGE` / `VKFL_FEAT_STORAGE_IMAGE`.
const USAGE_STORAGE: u32 = 0x8;
const FEAT_STORAGE_IMAGE: u32 = 0x2;

/// `vkfl_view_usage`: the usage a view of the image takes. The image's usage without storage when the
/// view's format has no storage feature, and with it otherwise.
pub fn view_usage(img_usage: u32, view_feats: u32) -> u32 {
    if view_feats & FEAT_STORAGE_IMAGE != 0 {
        img_usage
    } else {
        img_usage & !USAGE_STORAGE
    }
}

/// What a view in format `v` of an image gets: listed: made as asked; relist: the image is remade with v
/// in its list first; unbound: none.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Plan {
    Listed,
    Relist,
    Unbound,
}

/// `vkrl_view_plan`.
pub fn plan(l: &FmtList, own: u32, v: u32, pair_ok: bool, remakable: bool, takes: bool) -> Plan {
    if l.has(own, v) {
        return Plan::Listed;
    }
    if pair_ok && remakable && takes {
        Plan::Relist
    } else {
        Plan::Unbound
    }
}

/// `VKRL_N` / `VKRL_TRIES` / `VKRL_AGE`.
const N: usize = 16;
const TRIES: u8 = 8;
const AGE: u64 = 120;

#[derive(Clone, Copy, PartialEq, Eq)]
enum RState {
    Free,
    Pending,
    Done,
}

#[derive(Clone, Copy)]
struct Ent {
    im: usize,
    serial: u64,
    frame: u64,
    fmt: u32,
    state: RState,
    tries: u8,
}

/// The pending remakes, by image and format (compared, never read: an image freed and another made at
/// the same address has another serial; a freed image's entries go with it).
pub struct Relist {
    e: [Ent; N],
    npend: i32,
    next: usize,
    aged: u64,
}

impl Relist {
    pub const fn new() -> Relist {
        Relist {
            e: [Ent { im: 0, serial: 0, frame: 0, fmt: 0, state: RState::Free, tries: 0 }; N],
            npend: 0,
            next: 0,
            aged: 0,
        }
    }

    /// The entry of im (serial) for format fmt (0: any format).
    fn find(&self, im: usize, serial: u64, fmt: u32) -> Option<usize> {
        (0..N).find(|&i| {
            let e = &self.e[i];
            e.state != RState::Free && e.im == im && e.serial == serial && (fmt == 0 || e.fmt == fmt)
        })
    }

    /// Whether im (serial) has an entry for fmt at all, pending or done (`vkrl_find`).
    pub fn has(&self, im: usize, serial: u64, fmt: u32) -> bool {
        self.find(im, serial, fmt).is_some()
    }

    /// Whether im (serial) waits to be remade with fmt in its list (`relist_waits`).
    pub fn waits(&self, im: usize, serial: u64, fmt: u32) -> bool {
        self.find(im, serial, fmt).is_some_and(|i| self.e[i].state == RState::Pending)
    }

    /// Notes a remake of im with fmt to make outside a pass (frame now): true = pending now; false =
    /// already pending or done for that image and format, or no entry free (a done one is reused first).
    pub fn note(&mut self, im: usize, serial: u64, fmt: u32, now: u64) -> bool {
        if self.find(im, serial, fmt).is_some() {
            return false;
        }
        let mut idx = (0..N).find(|&i| self.e[i].state == RState::Free);
        if idx.is_none() {
            for k in 0..N {
                let i = (self.next + k) % N;
                if self.e[i].state == RState::Done {
                    idx = Some(i);
                    self.next = (self.next + k + 1) % N;
                    break;
                }
            }
        }
        let Some(i) = idx else { return false };
        self.e[i] = Ent { im, serial, frame: now, fmt, state: RState::Pending, tries: 0 };
        self.npend += 1;
        true
    }

    /// A format im waits to be remade with, or 0.
    pub fn pending(&self, im: usize, serial: u64) -> u32 {
        if self.npend == 0 {
            return 0;
        }
        for i in 0..N {
            let e = &self.e[i];
            if e.state == RState::Pending && e.im == im && e.serial == serial {
                return e.fmt;
            }
        }
        0
    }

    /// After a try with fmt: ok (remade), or refused for good (done either way); put_off: not possible
    /// now (the image held, a pass open): pending until TRIES such tries.
    pub fn tried(&mut self, im: usize, serial: u64, fmt: u32, put_off: bool, now: u64) {
        let Some(i) = self.find(im, serial, fmt) else { return };
        if self.e[i].state != RState::Pending {
            return;
        }
        self.e[i].frame = now;
        if put_off {
            self.e[i].tries = self.e[i].tries.wrapping_add(1);
            if self.e[i].tries < TRIES {
                return;
            }
        }
        self.e[i].state = RState::Done;
        self.npend -= 1;
    }

    /// im is freed: its entries go (any serial), pending ones off the count.
    pub fn forget(&mut self, im: usize) {
        for i in 0..N {
            if self.e[i].state != RState::Free && self.e[i].im == im {
                if self.e[i].state == RState::Pending {
                    self.npend -= 1;
                }
                self.e[i].state = RState::Free;
            }
        }
    }

    /// Once a frame (now): pending entries not noted or tried for AGE frames are let go.
    pub fn age(&mut self, now: u64) {
        if self.npend == 0 || self.aged == now {
            return;
        }
        self.aged = now;
        for i in 0..N {
            if self.e[i].state == RState::Pending && now.wrapping_sub(self.e[i].frame) > AGE {
                self.e[i].state = RState::Free;
                self.npend -= 1;
            }
        }
    }

    pub fn npend(&self) -> i32 {
        self.npend
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fl() -> FmtList {
        FmtList { any: 0, alt: 0, x: [0; 8], nx: 0 }
    }

    #[test]
    fn view_usage_rules() {
        // storage feature: keep the image's usage
        assert_eq!(view_usage(0xF, FEAT_STORAGE_IMAGE), 0xF);
        // no storage feature: drop the storage bit
        assert_eq!(view_usage(0xF, 0), 0xF & !USAGE_STORAGE);
        assert_eq!(view_usage(USAGE_STORAGE, 0), 0);
    }

    #[test]
    fn plan_rules() {
        let mut l = fl();
        l.alt = 42;
        // listed: the list takes v
        assert_eq!(plan(&l, 7, 42, false, false, false), Plan::Listed);
        // relist: pair ok, remakable, takes
        assert_eq!(plan(&l, 7, 99, true, true, true), Plan::Relist);
        // unbound: not all three
        assert_eq!(plan(&l, 7, 99, true, true, false), Plan::Unbound);
        assert_eq!(plan(&l, 7, 99, false, true, true), Plan::Unbound);
    }

    #[test]
    fn entries_lists() {
        let mut l = fl();
        let mut out = [0u32; 10];
        // no alt, no nx: no list
        assert_eq!(l.entries(7, &mut out), 0);
        l.alt = 42;
        let n = l.entries(7, &mut out);
        assert_eq!(n, 2);
        assert_eq!(&out[..2], &[7, 42]);
        l.x[0] = 99;
        l.nx = 1;
        let n = l.entries(7, &mut out);
        assert_eq!(n, 3);
        assert_eq!(&out[..3], &[7, 42, 99]);
    }

    #[test]
    fn relist_pending_lifecycle() {
        let mut r = Relist::new();
        assert_eq!(r.npend(), 0);
        assert_eq!(r.pending(1, 100), 0);
        // note a remake
        assert!(r.note(1, 100, 5, 10));
        assert_eq!(r.npend(), 1);
        assert_eq!(r.pending(1, 100), 5);
        // a second note for the same image and format: already pending
        assert!(!r.note(1, 100, 5, 11));
        // a try that succeeds: done, off the count
        r.tried(1, 100, 5, false, 12);
        assert_eq!(r.npend(), 0);
        assert_eq!(r.pending(1, 100), 0);
        // a put-off try stays pending until TRIES
        assert!(r.note(2, 200, 6, 20));
        for _ in 0..TRIES - 1 {
            r.tried(2, 200, 6, true, 21);
            assert_eq!(r.npend(), 1);
        }
        r.tried(2, 200, 6, true, 22); // the TRIES-th: done
        assert_eq!(r.npend(), 0);
    }

    #[test]
    fn waits_asks_for_the_format_itself() {
        let mut t = Relist::new();
        assert!(t.note(1, 7, 37, 1) && t.note(1, 7, 44, 1));
        assert!(t.waits(1, 7, 37) && t.waits(1, 7, 44));
        assert!(!t.waits(1, 7, 50) && !t.waits(1, 8, 37) && !t.waits(2, 7, 37));
        t.tried(1, 7, 37, false, 2);
        assert!(!t.waits(1, 7, 37) && t.waits(1, 7, 44));
    }

    #[test]
    fn relist_forget_and_age() {
        let mut r = Relist::new();
        r.note(1, 100, 5, 10);
        r.note(2, 200, 6, 10);
        assert_eq!(r.npend(), 2);
        r.forget(1);
        assert_eq!(r.npend(), 1);
        assert_eq!(r.pending(1, 100), 0);
        // age: an entry not tried for AGE frames is let go
        r.age(10 + AGE + 1);
        assert_eq!(r.npend(), 0);
        // a fresh note is not aged out before AGE
        r.note(3, 300, 7, 1000);
        r.age(1000 + AGE); // now - frame == AGE, not > AGE
        assert_eq!(r.npend(), 1);
        r.age(1000 + AGE + 1);
        assert_eq!(r.npend(), 0);
    }
}
