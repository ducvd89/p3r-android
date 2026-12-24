//! The patch area and the stub of each site. The area is filled by appending, so a stub's address
//! follows from all the stubs before it.
//!
//! A stub finds this thread's slots through `tpidr_el0`: the thread block's word 2 holds the slot block,
//! and the key page holds each slot's offset in it.

use super::asm;
use super::hex;
use super::plan::{Kind, Site};
use crate::input::{Error, Result};

/// The key page's words: guest x18, the guest's two thread pointers, the gate to the host.
const K18: u32 = 0;
const KTLS: u32 = 1;
const KTLR: u32 = 2;
const KGATE: u32 = 3;

/// A call to the host, as `gates.tsv` lists it.
pub struct Gate {
    /// The return address: where the host is called from.
    pub ret: i64,
    pub kind: &'static str,
    pub arg: u64,
    /// The module offset the stub stands for.
    pub at: u32,
}

pub struct Emitter {
    /// Image offset of the patch area.
    pub base: i64,
    key_page: i64,
    pub patch: Vec<u8>,
    pub gates: Vec<Gate>,
}

/// The word at `at` of a module image.
pub fn word_at(image: &[u8], at: i64) -> Result<u32> {
    usize::try_from(at)
        .ok()
        .and_then(|a| image.get(a..a.checked_add(4)?))
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .ok_or_else(|| Error(format!("no word at {} in the module", hex(at))))
}

fn refuse<T>(at: u32, why: &str) -> Result<T> {
    Err(Error(format!("site {at:#x}: {why}")))
}

impl Emitter {
    pub fn new(base: i64, key_page: i64) -> Self {
        Emitter {
            base,
            key_page,
            patch: Vec::new(),
            gates: Vec::new(),
        }
    }

    pub fn here(&self) -> i64 {
        self.base + self.patch.len() as i64
    }

    pub fn emit(&mut self, words: &[u32]) {
        for w in words {
            self.patch.extend_from_slice(&w.to_le_bytes());
        }
    }

    /// Writes the word of an earlier, reserved place.
    pub fn set(&mut self, at: usize, w: u32) {
        self.patch[at..at + 4].copy_from_slice(&w.to_le_bytes());
    }

    /// `b to`
    pub fn jump(&mut self, to: i64) -> Result<()> {
        let w = asm::b(self.here(), to)?;
        self.emit(&[w]);
        Ok(())
    }

    /// `r` = this thread's slot block.
    fn thread_block(&mut self, r: u32) {
        self.emit(&[asm::mrs_tp(r), asm::ldr(r, r, 2)]);
    }

    /// `r` = the address of this thread's slot `key`; `r` holds the slot block, `tmp` is spoiled.
    fn slot_address(&mut self, r: u32, tmp: u32, key: u32) -> Result<()> {
        let page = asm::adrp(tmp, self.here(), self.key_page)?;
        self.emit(&[page, asm::ldr(tmp, tmp, key), asm::add(r, r, tmp)]);
        Ok(())
    }

    /// Saves `s` and `t` below sp, then `s` = guest x18 and `t` = its slot's address.
    fn borrow_x18(&mut self, s: u32, t: u32, save: i64) -> Result<()> {
        self.emit(&[asm::stp(s, t, save)]);
        self.thread_block(t);
        self.slot_address(t, s, K18)?;
        self.emit(&[asm::ldr(s, t, 0)]);
        Ok(())
    }

    /// Calls the host through the gate slot.
    pub fn gate(&mut self, kind: &'static str, arg: u64, at: u32) -> Result<()> {
        self.emit(&[asm::PUSH_FP_LR]);
        self.thread_block(30);
        self.slot_address(30, 29, KGATE)?;
        self.emit(&[asm::ldr(30, 30, 0), asm::ldr(29, 31, 0), asm::blr(30)]);
        self.gates.push(Gate {
            ret: self.here(),
            kind,
            arg,
            at,
        });
        self.emit(&[asm::POP_FP_LR]);
        Ok(())
    }

    /// The stub of one site; `w` is the module's word there, `image` the module as the file has it.
    /// Returns every target of a table jump, in table order. `Ctr` has no stub and is not taken.
    pub fn site(&mut self, site: &Site, w: u32, image: &[u8], text_end: i64) -> Result<Vec<i64>> {
        let at = site.at;
        let a = i64::from(at);
        let next = a + 4;
        let start = self.here();
        let mut targets = Vec::new();
        match site.kind {
            Kind::Plain { s, t, mask } => {
                let mut moved = w;
                for (bit, pos) in [0, 5, 10, 16].into_iter().enumerate() {
                    if mask >> bit & 1 != 0 {
                        if moved >> pos & 31 != 18 {
                            return refuse(at, "no x18 in a register field the plan names");
                        }
                        moved = moved & !(31 << pos) | s << pos;
                    }
                }
                // an instruction that moves sp writes below it: the scratch pair is saved deep
                let delta = asm::sp_writeback(w);
                let save = if delta == 0 { -16 } else { -112 };
                let restore = save - delta;
                if delta < -96 || restore % 8 != 0 || !(-512..=504).contains(&restore) {
                    return refuse(at, "the instruction moves sp too far");
                }
                self.borrow_x18(s, t, save)?;
                self.emit(&[moved, asm::str(s, t), asm::ldp(s, t, restore)]);
                self.jump(next)?;
            }
            Kind::Cond { s, t } => {
                if !asm::is_compare_branch(w) || w & 31 != 18 {
                    return refuse(at, "no conditional branch on x18");
                }
                let target = asm::branch_target(w, a)?;
                self.borrow_x18(s, t, -16)?;
                let keep = if asm::is_tbz(w) {
                    0xFFF8_0000
                } else {
                    0xFF00_0000
                };
                // taken: three words on
                self.emit(&[w & keep | 3 << 5 | s, asm::ldp(s, t, -16)]);
                self.jump(next)?;
                self.emit(&[asm::ldp(s, t, -16)]);
                self.jump(target)?;
            }
            Kind::PcRel => {
                let (rd, target, adr) = asm::pc_relative(w, a)?;
                if rd != 18 {
                    return refuse(at, "the address does not go to x18");
                }
                // x18's old value is overwritten, so it is not loaded
                self.emit(&[asm::stp(0, 1, -16)]);
                self.thread_block(1);
                self.slot_address(1, 0, K18)?;
                let page = asm::adrp(0, self.here(), target)?;
                self.emit(&[page]);
                if adr {
                    self.emit(&[asm::addi(0, 0, (target & 0xFFF) as u32, false)]);
                }
                self.emit(&[asm::str(0, 1), asm::ldp(0, 1, -16)]);
                self.jump(next)?;
            }
            Kind::Pads { base, count } => {
                self.branch_start()?;
                // equally spaced landing pads, one per instruction of the run at `base`
                self.emit(&[asm::ldur(17, 31, -24)]);
                let count = i64::from(count);
                if base < 0 || base % 4 != 0 || base + 4 * count > text_end {
                    return refuse(at, "the jump table's code is not in text");
                }
                let pads = start + 4 * 24;
                let distance = pads - base;
                let op = if distance >= 0 { asm::addi } else { asm::subi };
                let distance = distance.unsigned_abs();
                let (mut high, low) = (distance >> 12, (distance & 0xFFF) as u32);
                if high > 0xFFF * 16 {
                    return refuse(at, "the landing pads are too far from the table's code");
                }
                while high != 0 {
                    let h = high.min(0xFFF);
                    self.emit(&[op(16, 16, h as u32, true)]);
                    high -= h;
                }
                if low != 0 {
                    self.emit(&[op(16, 16, low, false)]);
                }
                self.emit(&[asm::br(16)]);
                if self.here() > pads {
                    return refuse(at, "the landing pads are too far from the table's code");
                }
                while self.here() < pads {
                    self.emit(&[asm::NOP]);
                }
                let tails = pads + 4 * count;
                for i in 0..count {
                    self.jump(tails + 8 * i)?;
                }
                for i in 0..count {
                    self.emit(&[asm::ldur(16, 31, -16)]);
                    self.jump(base + 4 * i)?;
                }
            }
            Kind::Table {
                table,
                anchor,
                count,
            } => {
                self.branch_start()?;
                for i in 0..i64::from(count) {
                    let target = anchor + i64::from(word_at(image, table + 4 * i)? as i32);
                    if target < 0 || target % 4 != 0 || target >= text_end {
                        return refuse(at, "a jump table entry does not point into text");
                    }
                    targets.push(target);
                }
                let mut unique = targets.clone();
                unique.sort_unstable();
                unique.dedup();
                // x16 = guest x18, compared with each target in turn
                let pads = self.here() + 4 * (4 * unique.len() as i64 + 1);
                for (k, &t) in unique.iter().enumerate() {
                    let page = asm::adrp(17, self.here(), t)?;
                    self.emit(&[
                        page,
                        asm::addi(17, 17, (t & 0xFFF) as u32, false),
                        asm::cmp(16, 17),
                    ]);
                    let equal = asm::beq(self.here(), pads + 12 * k as i64)?;
                    self.emit(&[equal]);
                }
                self.emit(&[asm::BRK18]);
                for &t in &unique {
                    self.emit(&[asm::ldur(16, 31, -16), asm::ldur(17, 31, -24)]);
                    self.jump(t)?;
                }
            }
            Kind::TpRead | Kind::TpRoRead => {
                let (op, key) = if site.kind == Kind::TpRead {
                    (asm::MRS_TPIDR, KTLS)
                } else {
                    (asm::MRS_TPIDRRO, KTLR)
                };
                let n = w & 31;
                if w & !31 != op || n == 18 || n == 31 {
                    return refuse(at, "no read of the thread pointer into a usable register");
                }
                let tmp = if n == 16 { 17 } else { 16 };
                self.emit(&[asm::stur(tmp, 31, -16)]);
                self.thread_block(n);
                self.slot_address(n, tmp, key)?;
                self.emit(&[asm::ldr(n, n, 0), asm::ldur(tmp, 31, -16)]);
                self.jump(next)?;
            }
            Kind::TpWrite => {
                let n = w & 31;
                if w & !31 != asm::MSR_TPIDR || n == 18 {
                    return refuse(at, "no write of the thread pointer from a usable register");
                }
                let t = u32::from(n == 0);
                let tmp = if n == 16 { 17 } else { 16 };
                self.emit(&[asm::stur(t, 31, -16), asm::stur(tmp, 31, -24)]);
                self.thread_block(t);
                self.slot_address(t, tmp, KTLS)?;
                self.emit(&[
                    asm::str(n, t),
                    asm::ldur(tmp, 31, -24),
                    asm::ldur(t, 31, -16),
                ]);
                self.jump(next)?;
            }
            Kind::Svc => {
                if w & 0xFFE0_001F != 0xD400_0001 {
                    return refuse(at, "no svc");
                }
                self.gate("svc", u64::from(w >> 5 & 0xFFFF), at)?;
                self.jump(next)?;
            }
            Kind::Cntpct => {
                if w & !31 != asm::MRS_CNTPCT {
                    return refuse(at, "no read of cntpct_el0");
                }
                self.gate("cntpct", u64::from(w & 31), at)?;
                self.jump(next)?;
            }
            Kind::Ctr => return refuse(at, "ctr_el0 takes no stub"),
        }
        Ok(targets)
    }

    /// The start of both `br x18` stubs: x16 and x17 can be live, so they go below sp; x16 = guest x18.
    fn branch_start(&mut self) -> Result<()> {
        self.emit(&[asm::stur(16, 31, -16), asm::stur(17, 31, -24)]);
        self.thread_block(16);
        self.slot_address(16, 17, K18)?;
        self.emit(&[asm::ldr(16, 16, 0)]);
        Ok(())
    }
}
