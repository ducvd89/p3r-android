//! SHA-256 (FIPS 180-4). The C side holds a state in a `plat_sha256_t` (16 u64s, `plat/plat.h`) and
//! calls these; Rust uses [`Sha256`].

use std::ffi::c_void;

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// A running hash. No heap: it lives in the caller's `plat_sha256_t`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Sha256 {
    h: [u32; 8],
    len: u64,
    buf: [u8; 64],
    nbuf: u32,
}

const _: () = assert!(std::mem::size_of::<Sha256>() <= 16 * 8 && std::mem::align_of::<Sha256>() <= 8);

fn block(h: &mut [u32; 8], p: &[u8]) {
    let mut w = [0u32; 64];
    for (w, b) in w.iter_mut().zip(p.chunks_exact(4)) {
        *w = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
    }
    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
    }
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = *h;
    for i in 0..64 {
        let t1 = hh
            .wrapping_add(e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25))
            .wrapping_add((e & f) ^ (!e & g))
            .wrapping_add(K[i])
            .wrapping_add(w[i]);
        let t2 = (a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22))
            .wrapping_add((a & b) ^ (a & c) ^ (b & c));
        (hh, g, f, e) = (g, f, e, d.wrapping_add(t1));
        (d, c, b, a) = (c, b, a, t1.wrapping_add(t2));
    }
    for (s, v) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
        *s = s.wrapping_add(v);
    }
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256 {
    pub const fn new() -> Self {
        let h = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
        Self { h, len: 0, buf: [0; 64], nbuf: 0 }
    }

    pub fn update(&mut self, mut p: &[u8]) {
        self.len = self.len.wrapping_add(p.len() as u64);
        let n = self.nbuf as usize;
        if n != 0 {
            let k = (64 - n).min(p.len());
            self.buf[n..n + k].copy_from_slice(&p[..k]);
            self.nbuf += k as u32;
            p = &p[k..];
            if self.nbuf == 64 {
                block(&mut self.h, &self.buf);
                self.nbuf = 0;
            }
        }
        let mut whole = p.chunks_exact(64);
        for b in &mut whole {
            block(&mut self.h, b);
        }
        let rest = whole.remainder();
        if !rest.is_empty() {
            self.buf[..rest.len()].copy_from_slice(rest);
            self.nbuf = rest.len() as u32;
        }
    }

    pub fn finish(mut self) -> [u8; 32] {
        let bits = self.len.wrapping_mul(8);
        let mut pad = [0u8; 72];
        pad[0] = 0x80;
        let n = self.nbuf as usize;
        let k = if n < 56 { 56 - n } else { 120 - n };
        pad[k..k + 8].copy_from_slice(&bits.to_be_bytes());
        self.update(&pad[..k + 8]);
        let mut out = [0u8; 32];
        for (o, h) in out.chunks_exact_mut(4).zip(self.h) {
            o.copy_from_slice(&h.to_be_bytes());
        }
        out
    }
}

pub fn digest(p: &[u8]) -> [u8; 32] {
    let mut s = Sha256::new();
    s.update(p);
    s.finish()
}

/// The bytes at `p`; empty for no length (C passes NULL with 0).
///
/// # Safety
/// `p` must be readable for `n` bytes when `n` is not 0.
unsafe fn bytes<'a>(p: *const c_void, n: usize) -> &'a [u8] {
    if n == 0 { &[] } else { std::slice::from_raw_parts(p.cast(), n) }
}

// The C ABI of plat.h. `plat_sha256_t` is 8-byte aligned and larger than `Sha256` (checked above).

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_sha256_init(c: *mut Sha256) {
    c.write(Sha256::new());
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_sha256_update(c: *mut Sha256, p: *const c_void, n: usize) {
    (*c).update(bytes(p, n));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_sha256_final(out: *mut [u8; 32], c: *mut Sha256) {
    out.write((*c).finish());
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plat_sha256(p: *const c_void, n: usize, out: *mut [u8; 32]) {
    out.write(digest(bytes(p, n)));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(d: [u8; 32]) -> String {
        d.iter().map(|b| format!("{b:02x}")).collect()
    }

    // The NIST example messages, and the lengths where the padding changes shape.
    #[test]
    fn known_vectors() {
        assert_eq!(hex(digest(b"")), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(hex(digest(b"abc")), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(
            hex(digest(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq")),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        assert_eq!(
            hex(digest(&vec![b'a'; 1_000_000])),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
        // As `python3 -c 'hashlib.sha256(b"a"*n)'` says.
        for (n, want) in [
            (55, "9f4390f8d30c2dd92ec9f095b65e2b9ae9b0a925a5258e241c9f1e910f734318"),
            (56, "b35439a4ac6f0948b6d6f9e3c6af0f5f590ce20f1bde7090ef7970686ec6738a"),
            (64, "ffe054fe7ae0cb6dc65c3af9b61d5209f439851db43d0ba5997337df154668eb"),
        ] {
            assert_eq!(hex(digest(&vec![b'a'; n])), want, "{n}");
        }
    }

    #[test]
    fn pieces_give_the_same_hash_through_the_c_abi() {
        let data: Vec<u8> = (0..1000u32).map(|i| (i * 7 + 3) as u8).collect();
        for step in [1, 3, 63, 64, 65, 999] {
            let mut room = [0u64; 16];
            let c = room.as_mut_ptr().cast::<Sha256>();
            let mut out = [0u8; 32];
            // SAFETY: room is the size and alignment of plat_sha256_t.
            unsafe {
                plat_sha256_init(c);
                plat_sha256_update(c, std::ptr::null(), 0);
                for p in data.chunks(step) {
                    plat_sha256_update(c, p.as_ptr().cast(), p.len());
                }
                plat_sha256_final(&mut out, c);
            }
            assert_eq!(out, digest(&data), "step {step}");
        }
    }
}
