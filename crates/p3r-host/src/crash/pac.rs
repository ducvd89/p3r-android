//! Armv9 pointer authentication on a phone that has none.
//!
//! The game's modules are built with the B key: PACIBSP in every prologue, RETAB in every epilogue.
//! On a core without FEAT_PAuth the hint forms are NOPs, so the return address is never signed, but
//! RETAA / RETAB and the register forms are undefined and raise SIGILL. This does what such a core
//! would have: a return goes to the unsigned x30, a sign or strip does nothing. (The loader rewrites
//! the returns to RET; this is the net under it.)

/// Whether this CPU signs pointers. With it, a SIGILL at RETAB is a real authentication failure.
#[unsafe(no_mangle)]
pub extern "C" fn dm_host_has_pac() -> i32 {
    const HWCAP_PACA: u64 = 1 << 30;
    // SAFETY: no arguments of ours.
    i32::from(unsafe { libc::getauxval(libc::AT_HWCAP) } & HWCAP_PACA != 0)
}

/// Carries out the instruction that raised SIGILL, if it is one of these. `regs` is x0..x30.
pub fn emulate(insn: u32, regs: &mut [u64], pc: &mut u64) -> bool {
    if matches!(insn, 0xd65f_0fff | 0xd65f_0bff) {
        *pc = regs[30]; // RETAB, RETAA
        return true;
    }
    if insn & 0xffc0_fc00 == 0x9ac0_3000 {
        // PACGA Xd, Xn, Xm: the SDK hashes its register file with it, stores the digest and computes it
        // again later. The key is random per boot on real hardware, so any deterministic stand-in does,
        // with the code in the upper half and zero below, as the callers expect.
        let (rd, rn, rm) = ((insn & 31) as usize, ((insn >> 5) & 31) as usize, ((insn >> 16) & 31) as usize);
        let reg = |r: usize| if r == 31 { 0 } else { regs[r] };
        let mut h = reg(rn) ^ reg(rm).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        h = (h ^ (h >> 33)).wrapping_mul(0xc2b2_ae3d_27d4_eb4f);
        h ^= h >> 29;
        if rd != 31 {
            regs[rd] = h << 32;
        }
        *pc += 4;
        return true;
    }
    // PACIA/IB/DA/DB and AUTIA/IB/DA/DB
    if insn & 0xffff_e000 == 0xdac1_0000 {
        *pc += 4;
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::emulate;

    #[test]
    fn a_core_without_pac() {
        let mut r = [0u64; 31];
        (r[30], r[1], r[2]) = (0x1234, 5, 7);
        let mut pc = 100;
        assert!(emulate(0xd65f0fff, &mut r, &mut pc) && pc == 0x1234);
        // PACGA x0, x1, x2: the C's formula gives this for 5 and 7.
        assert!(emulate(0x9ac23020, &mut r, &mut pc) && pc == 0x1238);
        assert_eq!(r[0], 0x5b75_ef05_0000_0000);
        for op in 0..8u32 {
            assert!(emulate(0xdac1_0000 | (op << 10) | 30, &mut r, &mut pc), "{op}");
        }
        assert_eq!(pc, 0x1238 + 32);
        assert!(!emulate(0xdac1_23e1, &mut r, &mut pc), "PACIZA is another encoding");
        assert!(!emulate(0, &mut r, &mut pc));
    }
}
