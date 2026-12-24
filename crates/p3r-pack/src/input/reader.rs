//! Little-endian fields of a table from a game file: a read past its end is an error that names it.

use super::{Error, Result};

pub struct Reader<'a> {
    b: &'a [u8],
    pub pos: usize,
    what: &'a str,
}

impl<'a> Reader<'a> {
    pub fn new(b: &'a [u8], pos: usize, what: &'a str) -> Self {
        Reader { b, pos, what }
    }

    pub fn left(&self) -> usize {
        self.b.len().saturating_sub(self.pos)
    }

    pub fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.pos.checked_add(n).filter(|&e| e <= self.b.len());
        let Some(end) = end else {
            return Err(Error(format!("{}: {n:#x} bytes at {:#x} do not fit in its {:#x}", self.what, self.pos, self.b.len())));
        };
        let out = &self.b[self.pos..end];
        self.pos = end;
        Ok(out)
    }

    pub fn skip(&mut self, n: usize) -> Result<()> {
        self.take(n).map(drop)
    }

    pub fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let mut a = [0; N];
        a.copy_from_slice(self.take(N)?);
        Ok(a)
    }

    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.array::<1>()?[0])
    }

    pub fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.array()?))
    }

    pub fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    pub fn i32(&mut self) -> Result<i32> {
        Ok(i32::from_le_bytes(self.array()?))
    }

    pub fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.array()?))
    }

    /// A count of records of at least `each` bytes, no more than what is left can hold.
    pub fn count(&mut self, each: usize) -> Result<usize> {
        let n = self.i32()?;
        usize::try_from(n)
            .ok()
            .filter(|&n| n <= self.left() / each.max(1))
            .ok_or_else(|| Error(format!("{}: {n} entries do not fit in it", self.what)))
    }

    /// An `FString`: its length with the NUL, then UTF-8, or for a negative length UTF-16.
    pub fn fstr(&mut self) -> Result<String> {
        let n = self.i32()?;
        if n < 0 {
            let len = (n.unsigned_abs() as usize).checked_mul(2).ok_or_else(|| Error(format!("{}: a string is too long", self.what)))?;
            let raw = self.take(len)?;
            let units: Vec<u16> = raw.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            let text = String::from_utf16(&units[..units.len() - 1]).map_err(|_| Error(format!("{}: a string is not UTF-16", self.what)))?;
            return Ok(text);
        }
        let raw = self.take(n as usize)?;
        Ok(String::from_utf8_lossy(&raw[..raw.len().saturating_sub(1)]).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_of_both_widths_and_bounds() {
        let mut b = 3i32.to_le_bytes().to_vec();
        b.extend_from_slice(b"ab\0");
        b.extend_from_slice(&(-3i32).to_le_bytes());
        b.extend_from_slice(&[b'c', 0, b'd', 0, 0, 0]);
        let mut r = Reader::new(&b, 0, "t");
        assert_eq!(r.fstr().unwrap(), "ab");
        assert_eq!(r.fstr().unwrap(), "cd");
        assert!(r.u8().is_err());
        for bad in [i32::MIN, i32::MAX, -1000] {
            assert!(Reader::new(&bad.to_le_bytes(), 0, "t").fstr().is_err());
            assert!(Reader::new(&bad.to_le_bytes(), 0, "t").count(4).is_err());
        }
    }
}
