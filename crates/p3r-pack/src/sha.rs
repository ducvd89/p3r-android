//! SHA-256 of a whole buffer, with the CPU's SHA-2 instructions where it has them: the module images are
//! hashed more than they are anything else.

use crate::sha256;

#[cfg(target_arch = "aarch64")]
mod hw {
    use std::arch::aarch64::*;

    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    /// Runs the whole 64-byte blocks of `data` through `state`.
    ///
    /// # Safety
    /// The CPU has the SHA-2 instructions.
    #[target_feature(enable = "neon,sha2")]
    pub unsafe fn blocks(state: &mut [u32; 8], data: &[u8]) {
        // SAFETY: each load and store is of 16 bytes inside `state`, `K` or a 64-byte block.
        unsafe {
            let mut abcd = vld1q_u32(state.as_ptr());
            let mut efgh = vld1q_u32(state.as_ptr().add(4));
            for block in data.chunks_exact(64) {
                let (abcd0, efgh0) = (abcd, efgh);
                let mut m: [uint32x4_t; 4] = std::array::from_fn(|i| {
                    vreinterpretq_u32_u8(vrev32q_u8(vld1q_u8(block.as_ptr().add(16 * i))))
                });
                // four rounds a step; the schedule of the last four steps is complete after step 11
                for i in 0..16 {
                    let k = vaddq_u32(m[i % 4], vld1q_u32(K.as_ptr().add(4 * i)));
                    let before = abcd;
                    abcd = vsha256hq_u32(abcd, efgh, k);
                    efgh = vsha256h2q_u32(efgh, before, k);
                    if i < 12 {
                        m[i % 4] = vsha256su1q_u32(
                            vsha256su0q_u32(m[i % 4], m[(i + 1) % 4]),
                            m[(i + 2) % 4],
                            m[(i + 3) % 4],
                        );
                    }
                }
                abcd = vaddq_u32(abcd, abcd0);
                efgh = vaddq_u32(efgh, efgh0);
            }
            vst1q_u32(state.as_mut_ptr(), abcd);
            vst1q_u32(state.as_mut_ptr().add(4), efgh);
        }
    }
}

#[cfg(target_arch = "aarch64")]
fn hardware(data: &[u8]) -> Option<[u8; 32]> {
    if !std::arch::is_aarch64_feature_detected!("sha2") {
        return None;
    }
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let whole = data.len() & !63;
    let rest = &data[whole..];
    // the last block or two: the rest, 0x80, zeros and the length in bits
    let mut tail = [0u8; 128];
    tail[..rest.len()].copy_from_slice(rest);
    tail[rest.len()] = 0x80;
    let n = if rest.len() < 56 { 64 } else { 128 };
    tail[n - 8..n].copy_from_slice(&(data.len() as u64 * 8).to_be_bytes());
    // SAFETY: the feature was detected above.
    unsafe {
        hw::blocks(&mut h, &data[..whole]);
        hw::blocks(&mut h, &tail[..n]);
    }
    let mut out = [0; 32];
    for (o, x) in out.chunks_exact_mut(4).zip(h) {
        o.copy_from_slice(&x.to_be_bytes());
    }
    Some(out)
}

#[cfg(not(target_arch = "aarch64"))]
fn hardware(_: &[u8]) -> Option<[u8; 32]> {
    None
}

pub fn digest(data: &[u8]) -> [u8; 32] {
    hardware(data).unwrap_or_else(|| sha256::digest(data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_instructions_and_the_plain_code_agree_at_every_padding_shape() {
        let data: Vec<u8> = (0..10_000u32).map(|i| (i * 31 + i / 251) as u8).collect();
        #[cfg(target_arch = "aarch64")]
        assert_eq!(
            hardware(&data).is_some(),
            std::arch::is_aarch64_feature_detected!("sha2")
        );
        for n in (0..300).chain([4095, 4096, 4097, 9999, 10_000]) {
            assert_eq!(digest(&data[..n]), sha256::digest(&data[..n]), "{n}");
        }
    }

    #[test]
    fn the_standard_example() {
        let want = [0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea];
        assert_eq!(digest(b"abc")[..8], want);
    }
}
