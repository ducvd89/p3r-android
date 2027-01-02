//! Writes a PNG of 8-bit RGBA. zlib is the system's.

use std::ffi::{c_int, c_uint, c_ulong};

#[link(name = "z")]
unsafe extern "C" {
    fn crc32(crc: c_ulong, data: *const u8, n: c_uint) -> c_ulong;
    fn compressBound(n: c_ulong) -> c_ulong;
    fn compress2(out: *mut u8, room: *mut c_ulong, data: *const u8, n: c_ulong, level: c_int) -> c_int;
}

fn deflated(data: &[u8]) -> Option<Vec<u8>> {
    // SAFETY: only a calculation.
    let mut n = unsafe { compressBound(data.len() as c_ulong) };
    let mut out = vec![0u8; n as usize];
    // SAFETY: both buffers with their own lengths; n comes back as what was written.
    let code = unsafe { compress2(out.as_mut_ptr(), &mut n, data.as_ptr(), data.len() as c_ulong, 6) };
    out.truncate(n as usize);
    (code == 0).then_some(out)
}

fn chunk(out: &mut Vec<u8>, name: &[u8; 4], data: &[u8]) {
    out.extend((data.len() as u32).to_be_bytes());
    let from = out.len();
    out.extend(name);
    out.extend(data);
    // SAFETY: the bytes just written, with their length.
    let sum = unsafe { crc32(0, out[from..].as_ptr(), (out.len() - from) as c_uint) };
    out.extend((sum as u32).to_be_bytes());
}

/// `texels`: h rows of w RGBA texels. None when there are not as many, or zlib fails.
pub fn encode(w: usize, h: usize, texels: &[u8]) -> Option<Vec<u8>> {
    let row = w * 4;
    if row == 0 || h == 0 || texels.len() != row * h {
        return None;
    }
    // each row as its difference from the one above: flat drawings become zeros
    let mut rows = Vec::with_capacity((row + 1) * h);
    for y in 0..h {
        rows.push(2);
        let above = |x: usize| if y == 0 { 0 } else { texels[(y - 1) * row + x] };
        rows.extend((0..row).map(|x| texels[y * row + x].wrapping_sub(above(x))));
    }
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut head = [(w as u32).to_be_bytes(), (h as u32).to_be_bytes()].concat();
    head.extend([8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &head);
    chunk(&mut out, b"IDAT", &deflated(&rows)?);
    chunk(&mut out, b"IEND", &[]);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_small_picture() {
        let p = encode(2, 2, &[1, 2, 3, 4, 5, 6, 7, 8, 1, 2, 3, 4, 9, 6, 7, 8]).unwrap();
        assert_eq!(&p[..33], b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x02\0\0\0\x02\x08\x06\0\0\0\x72\xb6\x0d\x24");
        assert!(p.ends_with(b"\0\0\0\0IEND\xae\x42\x60\x82"));
        let n = u32::from_be_bytes(p[33..37].try_into().unwrap()) as usize;
        let mut rows = [0; 18];
        crate::input::zlib::inflate(&p[41..41 + n], &mut rows).unwrap();
        assert_eq!(rows, [2, 1, 2, 3, 4, 5, 6, 7, 8, 2, 0, 0, 0, 0, 4, 0, 0, 0]);
        assert!(encode(2, 2, &[0; 15]).is_none() && encode(0, 2, &[]).is_none());
    }
}
