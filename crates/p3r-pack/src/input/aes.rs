//! AES-256 in ECB mode, decryption only (FIPS 197): the CPU's AES instructions where it has them, else
//! plain Rust.

const SBOX: [u8; 256] = sbox();
const INV_SBOX: [u8; 256] = inverse(SBOX);
const ROUNDS: usize = 14;

const fn xtime(a: u8) -> u8 {
    (a << 1) ^ if a & 0x80 != 0 { 0x1b } else { 0 }
}

const fn mul(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0;
    while b != 0 {
        if b & 1 != 0 {
            p ^= a;
        }
        a = xtime(a);
        b >>= 1;
    }
    p
}

const fn sbox() -> [u8; 256] {
    let mut s = [0u8; 256];
    let mut x = 0;
    while x < 256 {
        // the inverse in GF(2^8) is x^254; then the affine map
        let (mut inv, mut i) = (1u8, 0);
        while i < 254 {
            inv = mul(inv, x as u8);
            i += 1;
        }
        s[x] = inv ^ inv.rotate_left(1) ^ inv.rotate_left(2) ^ inv.rotate_left(3) ^ inv.rotate_left(4) ^ 0x63;
        x += 1;
    }
    s
}

const fn inverse(s: [u8; 256]) -> [u8; 256] {
    let mut r = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        r[s[i] as usize] = i as u8;
        i += 1;
    }
    r
}

/// The encryption key schedule: 15 round keys.
fn expand(key: &[u8; 32]) -> [[u8; 16]; ROUNDS + 1] {
    let mut w = [[0u8; 4]; 4 * (ROUNDS + 1)];
    for (i, c) in key.chunks_exact(4).enumerate() {
        w[i].copy_from_slice(c);
    }
    let mut rcon = 1u8;
    for i in 8..w.len() {
        let mut t = w[i - 1];
        if i % 8 == 0 {
            t = [SBOX[t[1] as usize] ^ rcon, SBOX[t[2] as usize], SBOX[t[3] as usize], SBOX[t[0] as usize]];
            rcon = xtime(rcon);
        } else if i % 8 == 4 {
            t = t.map(|b| SBOX[b as usize]);
        }
        for k in 0..4 {
            w[i][k] = w[i - 8][k] ^ t[k];
        }
    }
    let mut out = [[0u8; 16]; ROUNDS + 1];
    for (r, round) in out.iter_mut().enumerate() {
        for k in 0..4 {
            round[4 * k..4 * k + 4].copy_from_slice(&w[4 * r + k]);
        }
    }
    out
}

fn inv_mix_columns(s: &mut [u8; 16]) {
    for c in s.chunks_exact_mut(4) {
        let a = [c[0], c[1], c[2], c[3]];
        for i in 0..4 {
            c[i] = mul(a[i], 14) ^ mul(a[(i + 1) % 4], 11) ^ mul(a[(i + 2) % 4], 13) ^ mul(a[(i + 3) % 4], 9);
        }
    }
}

fn plain_block(keys: &[[u8; 16]; ROUNDS + 1], block: &mut [u8]) {
    let mut s = [0u8; 16];
    s.copy_from_slice(block);
    let add = |s: &mut [u8; 16], k: &[u8; 16]| s.iter_mut().zip(k).for_each(|(a, b)| *a ^= b);
    add(&mut s, &keys[ROUNDS]);
    for round in (0..ROUNDS).rev() {
        // InvShiftRows and InvSubBytes: row r turns right by r
        let t = s;
        for c in 0..4 {
            for r in 0..4 {
                s[4 * c + r] = INV_SBOX[t[4 * ((c + 4 - r) % 4) + r] as usize];
            }
        }
        add(&mut s, &keys[round]);
        if round != 0 {
            inv_mix_columns(&mut s);
        }
    }
    block.copy_from_slice(&s);
}

/// One block encrypted, for the images the tests make.
#[cfg(test)]
pub(crate) fn encrypt_block(key: &[u8; 32], block: &mut [u8]) {
    let keys = expand(key);
    let add = |s: &mut [u8], k: &[u8; 16]| s.iter_mut().zip(k).for_each(|(a, b)| *a ^= b);
    add(block, &keys[0]);
    for (round, k) in keys.iter().enumerate().skip(1) {
        let t: [u8; 16] = std::array::from_fn(|i| block[i]);
        for c in 0..4 {
            for r in 0..4 {
                block[4 * c + r] = SBOX[t[4 * ((c + r) % 4) + r] as usize];
            }
        }
        if round != ROUNDS {
            for c in block.chunks_exact_mut(4) {
                let a = [c[0], c[1], c[2], c[3]];
                for i in 0..4 {
                    c[i] = mul(a[i], 2) ^ mul(a[(i + 1) % 4], 3) ^ a[(i + 2) % 4] ^ a[(i + 3) % 4];
                }
            }
        }
        add(block, k);
    }
}

#[cfg(target_arch = "aarch64")]
mod arm {
    use super::ROUNDS;
    use std::arch::aarch64::*;

    /// The round keys of the equivalent inverse cipher, from the encryption schedule.
    ///
    /// # Safety
    /// The CPU has the AES instructions.
    #[target_feature(enable = "aes")]
    pub unsafe fn schedule(keys: &[[u8; 16]; ROUNDS + 1]) -> [[u8; 16]; ROUNDS + 1] {
        let mut out = [[0u8; 16]; ROUNDS + 1];
        out[0] = keys[ROUNDS];
        out[ROUNDS] = keys[0];
        for i in 1..ROUNDS {
            vst1q_u8(out[i].as_mut_ptr(), vaesimcq_u8(vld1q_u8(keys[ROUNDS - i].as_ptr())));
        }
        out
    }

    /// # Safety
    /// The CPU has the AES instructions; `data` is a whole number of blocks.
    #[target_feature(enable = "aes")]
    pub unsafe fn decrypt(keys: &[[u8; 16]; ROUNDS + 1], data: &mut [u8]) {
        let k = keys.map(|k| vld1q_u8(k.as_ptr()));
        let mut chunks = data.chunks_exact_mut(64);
        // four blocks at once: the instructions overlap
        for c in &mut chunks {
            let p = c.as_mut_ptr();
            let mut s = [vld1q_u8(p), vld1q_u8(p.add(16)), vld1q_u8(p.add(32)), vld1q_u8(p.add(48))];
            for &rk in &k[..ROUNDS - 1] {
                s = s.map(|x| vaesimcq_u8(vaesdq_u8(x, rk)));
            }
            for (i, x) in s.into_iter().enumerate() {
                vst1q_u8(p.add(16 * i), veorq_u8(vaesdq_u8(x, k[ROUNDS - 1]), k[ROUNDS]));
            }
        }
        for c in chunks.into_remainder().chunks_exact_mut(16) {
            let mut x = vld1q_u8(c.as_ptr());
            for &rk in &k[..ROUNDS - 1] {
                x = vaesimcq_u8(vaesdq_u8(x, rk));
            }
            vst1q_u8(c.as_mut_ptr(), veorq_u8(vaesdq_u8(x, k[ROUNDS - 1]), k[ROUNDS]));
        }
    }
}

enum Schedule {
    #[cfg(target_arch = "aarch64")]
    Arm([[u8; 16]; ROUNDS + 1]),
    Plain([[u8; 16]; ROUNDS + 1]),
}

pub struct Decryptor(Schedule);

impl Decryptor {
    pub fn new(key: &[u8; 32]) -> Decryptor {
        let keys = expand(key);
        #[cfg(target_arch = "aarch64")]
        if std::arch::is_aarch64_feature_detected!("aes") {
            // SAFETY: the CPU has the instructions.
            return Decryptor(Schedule::Arm(unsafe { arm::schedule(&keys) }));
        }
        Decryptor(Schedule::Plain(keys))
    }

    /// Decrypts in place; a tail shorter than a block is left.
    pub fn decrypt(&self, data: &mut [u8]) {
        let whole = data.len() & !15;
        let data = &mut data[..whole];
        match &self.0 {
            // SAFETY: made only where the CPU has the instructions; a whole number of blocks.
            #[cfg(target_arch = "aarch64")]
            Schedule::Arm(k) => unsafe { arm::decrypt(k, data) },
            Schedule::Plain(k) => data.chunks_exact_mut(16).for_each(|b| plain_block(k, b)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // FIPS 197, appendix C.3
    fn vector() -> ([u8; 32], [u8; 16], [u8; 16]) {
        let key = std::array::from_fn(|i| i as u8);
        let plain = std::array::from_fn(|i| (i * 0x11) as u8);
        let cipher = [0x8e, 0xa2, 0xb7, 0xca, 0x51, 0x67, 0x45, 0xbf, 0xea, 0xfc, 0x49, 0x90, 0x4b, 0x49, 0x60, 0x89];
        (key, plain, cipher)
    }

    #[test]
    fn the_fips_197_vector_on_both_paths() {
        let (key, plain, cipher) = vector();
        for d in [Decryptor::new(&key), Decryptor(Schedule::Plain(expand(&key)))] {
            let mut b = cipher;
            d.decrypt(&mut b);
            assert_eq!(b, plain);
        }
    }

    #[test]
    fn the_tests_encryption_gives_the_fips_197_vector() {
        let (key, mut plain, cipher) = vector();
        encrypt_block(&key, &mut plain);
        assert_eq!(plain, cipher);
    }

    #[test]
    fn both_paths_agree_on_many_blocks() {
        let (key, ..) = vector();
        let data: Vec<u8> = (0..16 * 11).map(|i| (i * 37 + 1) as u8).collect();
        let (mut a, mut b) = (data.clone(), data);
        Decryptor::new(&key).decrypt(&mut a);
        Decryptor(Schedule::Plain(expand(&key))).decrypt(&mut b);
        assert_eq!(a, b);
    }
}
