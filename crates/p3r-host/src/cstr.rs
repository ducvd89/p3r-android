//! `snprintf`-like and `strlcpy`-like copies into buffers C or the game reads.

/// Copies `s` into `out`, cut to fit, with a NUL; nothing when `out` is empty.
pub fn put(out: &mut [u8], s: &[u8]) {
    if out.is_empty() {
        return;
    }
    let n = s.len().min(out.len() - 1);
    out[..n].copy_from_slice(&s[..n]);
    out[n] = 0;
}
