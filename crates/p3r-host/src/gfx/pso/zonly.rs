//! Draws that write no colour on Qualcomm's own driver (`vka_zonly.h`).
//!
//! The driver (512.676, Adreno 740) gives such a draw's pixel shader wrong inputs: every pixel of a
//! 16x16 block reads one stale value. With any colour channel written they are right. So the targets
//! chosen here are written through blend ZERO, ONE, which leaves them as they were.

/// Unsigned normalized and sRGB colour formats (VkFormat numbers of the core 1.0 formats). Blending
/// clamps their source to the format's range first, so ZERO times a NaN or infinite pixel shader
/// output cannot reach the target; a float target would take the NaN. Not signed normalized: there
/// blending ONE times the target turns -128 (-1.0) into -127.
const FIXED: [u32; 28] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 15, 16, 22, 23, 29, 30, 36, 37, 43, 44, 50, 51, 57, 58, 64, 70, 77, 84, 91];

/// Whether a format is fixed point, so blending cannot take a NaN or an infinite output.
pub fn fixed(f: u32) -> bool {
    FIXED.contains(&f)
}

/// The colour targets (bit per attachment) whose pixel shader output is of the float class, as the
/// draw takes them: none with the whole module of the UINT kind, not `uint_mask`'s with the mixed one.
/// A target of another class has its mask set to 0 by the draw, and blending it would be undefined.
pub fn float_outs(types: u32, uint_mask: u32, all_uint: bool) -> u32 {
    if all_uint {
        return 0;
    }
    let mut r = 0;
    for i in 0..8 {
        if uint_mask >> i & 1 == 0 && types >> (2 * i) & 3 == 0 {
            r |= 1 << i;
        }
    }
    r
}

/// The colour targets (bit per attachment) to write through blend ZERO, ONE: none when any channel of
/// any target is written; else each target with a format that is fixed point and blendable
/// (`blendable`: bit per attachment, from the device) and that the pixel shader writes (`fout_mask`).
/// The slices are `ncolor` long; only the first 8 count.
pub fn targets(fmt: &[u32], mask: &[u8], fout_mask: u32, blendable: u32) -> u32 {
    let mut r = 0;
    for i in 0..fmt.len().min(mask.len()).min(8) {
        if mask[i] != 0 {
            return 0;
        }
        if fmt[i] != 0 && fout_mask >> i & 1 != 0 && blendable >> i & 1 != 0 && fixed(fmt[i]) {
            r |= 1 << i;
        }
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_is_the_unsigned_and_srgb_formats() {
        assert!(fixed(1));
        assert!(fixed(9));
        assert!(fixed(91));
        assert!(!fixed(0));
        assert!(!fixed(10));
        assert!(!fixed(92));
        // Signed normalized is not in the list: blending ONE would change it by one code.
        assert!(!fixed(11));
    }

    #[test]
    fn float_outs_leaves_out_the_uint_targets() {
        // Every target of the float class.
        assert_eq!(float_outs(0, 0, false), 0xff);
        // A target of another class is not one of them.
        assert_eq!(float_outs(1, 0, false), 0xfe);
        assert_eq!(float_outs(0b01_01, 0, false), 0xff & !3);
        // The mixed module's uint targets are not either.
        assert_eq!(float_outs(0, 0b101, false), 0xff & !0b101);
        // The whole module of the UINT kind: none.
        assert_eq!(float_outs(0, 0, true), 0);
    }

    #[test]
    fn targets_are_the_fixed_ones_the_shader_writes() {
        let fmt = [22u32, 0, 37, 1];
        let mask = [0u8; 8];
        // Written, blendable and fixed point.
        assert_eq!(targets(&fmt, &mask, 0b1101, 0b1101), 0b1101);
        // Not written by the shader.
        assert_eq!(targets(&fmt, &mask, 0b0100, 0b1101), 0b0100);
        // Not blendable on this device.
        assert_eq!(targets(&fmt, &mask, 0b1101, 0b0001), 0b0001);
        // No format: nothing to write through.
        assert_eq!(targets(&[0u32; 8], &mask, 0xff, 0xff), 0);
        // Any channel written anywhere: the draw is not depth only.
        let mut mask = mask;
        mask[3] = 1;
        assert_eq!(targets(&fmt, &mask, 0b1101, 0b1101), 0);
        // A format that is not fixed point is left as it is.
        assert_eq!(targets(&[10u32], &mask, 1, 1), 0);
        // Only the first 8 count.
        let mut fmt = [0u32; 12];
        fmt[8] = 22;
        let mask = [0u8; 12];
        assert_eq!(targets(&fmt, &mask, 0x1ff, 0x1ff), 0);
        fmt[0] = 22;
        assert_eq!(targets(&fmt, &mask, 0x1ff, 0x1ff), 1);
    }
}
