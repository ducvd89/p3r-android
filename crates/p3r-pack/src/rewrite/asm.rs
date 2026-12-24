//! The AArch64 words the rewriter writes and the few it reads out of the game.
//!
//! An encoder that has a reach returns an error outside it; the others take register numbers below 32
//! and immediates their callers have bounded.

use crate::input::{Error, Result};

pub const NOP: u32 = 0xD503_201F;
/// `brk #0x18`
pub const BRK18: u32 = 0xD420_0300;
/// `stp x29, x30, [sp, #-16]!`
pub const PUSH_FP_LR: u32 = 0xA9BF_7BFD;
/// `ldp x29, x30, [sp], #16`
pub const POP_FP_LR: u32 = 0xA8C1_7BFD;

fn reach(off: i64, bits: u32, what: &str, from: i64) -> Result<u32> {
    let limit = 1i64 << (bits + 1);
    if off % 4 != 0 || !(-limit..limit).contains(&off) {
        return Err(Error(format!(
            "{what} at {} does not reach ({off:#x} bytes away)",
            crate::rewrite::hex(from)
        )));
    }
    Ok((off >> 2) as u32 & ((1u32 << bits) - 1))
}

pub fn b(from: i64, to: i64) -> Result<u32> {
    Ok(0x1400_0000 | reach(to - from, 26, "b", from)?)
}

pub fn beq(from: i64, to: i64) -> Result<u32> {
    Ok(0x5400_0000 | reach(to - from, 19, "b.eq", from)? << 5)
}

fn pair(base: u32, t: u32, t2: u32, off: i64) -> u32 {
    base | ((off / 8) as u32 & 0x7F) << 15 | t2 << 10 | 31 << 5 | t
}

/// `stp xt, xt2, [sp, #off]`
pub fn stp(t: u32, t2: u32, off: i64) -> u32 {
    pair(0xA900_0000, t, t2, off)
}

/// `ldp xt, xt2, [sp, #off]`
pub fn ldp(t: u32, t2: u32, off: i64) -> u32 {
    pair(0xA940_0000, t, t2, off)
}

pub fn stur(t: u32, n: u32, off: i32) -> u32 {
    0xF800_0000 | (off as u32 & 0x1FF) << 12 | n << 5 | t
}

pub fn ldur(t: u32, n: u32, off: i32) -> u32 {
    0xF840_0000 | (off as u32 & 0x1FF) << 12 | n << 5 | t
}

/// `ldr xt, [xn, #8 * i]`
pub fn ldr(t: u32, n: u32, i: u32) -> u32 {
    0xF940_0000 | i << 10 | n << 5 | t
}

/// `str xt, [xn]`
pub fn str(t: u32, n: u32) -> u32 {
    0xF900_0000 | n << 5 | t
}

pub fn adrp(d: u32, pc: i64, target: i64) -> Result<u32> {
    let pages = ((target & !0xFFF) - (pc & !0xFFF)) >> 12;
    if !(-(1 << 20)..(1 << 20)).contains(&pages) {
        return Err(Error(format!(
            "adrp at {} does not reach {}",
            crate::rewrite::hex(pc),
            crate::rewrite::hex(target)
        )));
    }
    let imm = pages as u32;
    Ok(0x9000_0000 | (imm & 3) << 29 | (imm >> 2 & 0x7FFFF) << 5 | d)
}

/// `add xd, xn, #imm{, lsl #12}`
pub fn addi(d: u32, n: u32, imm: u32, shift12: bool) -> u32 {
    0x9100_0000 | u32::from(shift12) << 22 | imm << 10 | n << 5 | d
}

pub fn subi(d: u32, n: u32, imm: u32, shift12: bool) -> u32 {
    0xD100_0000 | u32::from(shift12) << 22 | imm << 10 | n << 5 | d
}

pub fn add(d: u32, n: u32, m: u32) -> u32 {
    0x8B00_0000 | m << 16 | n << 5 | d
}

pub fn cmp(n: u32, m: u32) -> u32 {
    0xEB00_001F | m << 16 | n << 5
}

pub fn br(n: u32) -> u32 {
    0xD61F_0000 | n << 5
}

pub fn blr(n: u32) -> u32 {
    0xD63F_0000 | n << 5
}

/// `mrs xr, tpidr_el0`
pub fn mrs_tp(r: u32) -> u32 {
    0xD53B_D040 | r
}

/// `movz xd, #4, lsl #16`: 64-byte cache lines, in place of `mrs xd, ctr_el0`.
pub fn movz_ctr(d: u32) -> u32 {
    0xD2A0_0080 | d
}

// ---- the system instructions at a site, without their register ----
pub const MRS_TPIDR: u32 = 0xD53B_D040;
pub const MRS_TPIDRRO: u32 = 0xD53B_D060;
pub const MSR_TPIDR: u32 = 0xD51B_D040;
pub const MRS_CNTPCT: u32 = 0xD53B_E020;
pub const MRS_CTR: u32 = 0xD53B_0020;

// ---- reading a game word ----

fn signed(v: u32, bits: u32) -> i64 {
    i64::from((v << (32 - bits)) as i32 >> (32 - bits))
}

pub fn is_b(w: u32) -> bool {
    w >> 26 == 5
}

/// `tbz` / `tbnz`
pub fn is_tbz(w: u32) -> bool {
    w & 0x7E00_0000 == 0x3600_0000
}

/// `cbz` / `cbnz` / `tbz` / `tbnz`
pub fn is_compare_branch(w: u32) -> bool {
    w & 0x7C00_0000 == 0x3400_0000
}

/// Any direct branch but `bl`.
pub fn is_branch(w: u32) -> bool {
    is_b(w) || w >> 24 == 0x54 || is_compare_branch(w)
}

/// A word that means something else at another address and is not one of `is_branch`'s: `adr`, `adrp`,
/// `bl` and a load from a literal.
pub fn is_pc_bound(w: u32) -> bool {
    w & 0x1F00_0000 == 0x1000_0000 || w >> 26 == 0x25 || w & 0x3B00_0000 == 0x1800_0000
}

/// `br` / `blr` / `ret`
pub fn is_register_branch(w: u32) -> bool {
    w & 0xFE00_0000 == 0xD600_0000
}

pub fn branch_target(w: u32, at: i64) -> Result<i64> {
    if !is_branch(w) {
        return Err(Error(format!("no branch at {}", crate::rewrite::hex(at))));
    }
    let imm = if is_b(w) {
        signed(w & 0x3FF_FFFF, 26)
    } else if is_tbz(w) {
        signed(w >> 5 & 0x3FFF, 14)
    } else {
        signed(w >> 5 & 0x7FFFF, 19)
    };
    Ok(at + 4 * imm)
}

/// (register, target, whether it is `adr`) of an `adr` / `adrp`.
pub fn pc_relative(w: u32, at: i64) -> Result<(u32, i64, bool)> {
    if w & 0x1F00_0000 != 0x1000_0000 {
        return Err(Error(format!(
            "no adr / adrp at {}",
            crate::rewrite::hex(at)
        )));
    }
    let imm = signed((w >> 5 & 0x7FFFF) << 2 | (w >> 29 & 3), 21);
    Ok(if w >> 31 != 0 {
        (w & 31, (at & !0xFFF) + (imm << 12), false)
    } else {
        (w & 31, at + imm, true)
    })
}

/// The direct branch `w`, moved to `pc` with another target.
pub fn rebranch(w: u32, pc: i64, target: i64) -> Result<u32> {
    if is_b(w) {
        return b(pc, target);
    }
    let bits = if is_tbz(w) { 14 } else { 19 };
    let imm = reach(target - pc, bits, "conditional branch", pc)?;
    Ok(w & !(((1u32 << bits) - 1) << 5) | imm << 5)
}

/// What a pre / post-indexed load or store with base sp adds to sp, else 0.
pub fn sp_writeback(w: u32) -> i64 {
    if w >> 5 & 31 != 31 {
        return 0;
    }
    // one register, imm9
    if w & 0x3B20_0400 == 0x3800_0400 {
        return signed(w >> 12 & 0x1FF, 9);
    }
    // a pair, scaled imm7
    if w & 0x3A80_0000 == 0x2880_0000 {
        let opc = w >> 30;
        let scale: i64 = if w & (1 << 26) != 0 {
            4 << opc
        } else if opc == 2 {
            8
        } else {
            4
        };
        return signed(w >> 15 & 0x7F, 7) * scale;
    }
    0
}
