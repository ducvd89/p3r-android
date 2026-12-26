//! Protocol buffers, as far as Steam's messages need them.

/// A message being written.
#[derive(Default)]
pub struct Msg(Vec<u8>);

impl Msg {
    fn varint(&mut self, mut n: u64) {
        while n > 127 {
            self.0.push(n as u8 | 128);
            n >>= 7;
        }
        self.0.push(n as u8);
    }

    pub fn int(mut self, field: u32, n: u64) -> Msg {
        self.varint(u64::from(field) << 3);
        self.varint(n);
        self
    }

    pub fn fixed(mut self, field: u32, n: u64) -> Msg {
        self.varint(u64::from(field) << 3 | 1);
        self.0.extend(n.to_le_bytes());
        self
    }

    pub fn bytes(mut self, field: u32, v: impl AsRef<[u8]>) -> Msg {
        self.varint(u64::from(field) << 3 | 2);
        self.varint(v.as_ref().len() as u64);
        self.0.extend(v.as_ref());
        self
    }

    pub fn done(self) -> Vec<u8> {
        self.0
    }
}

enum Field {
    Number(u64),
    Bytes(Vec<u8>),
}

/// A message that was read. What is not in it, or of another kind, reads as nothing.
#[derive(Default)]
pub struct Fields(Vec<(u32, Field)>);

impl Fields {
    /// None when the bytes are no message.
    pub fn read(mut b: &[u8]) -> Option<Fields> {
        fn varint(b: &mut &[u8]) -> Option<u64> {
            let mut n = 0;
            for shift in (0..64).step_by(7) {
                let (&c, rest) = b.split_first()?;
                *b = rest;
                n |= u64::from(c & 127) << shift;
                if c < 128 {
                    return Some(n);
                }
            }
            None
        }
        fn take<'a>(b: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
            let (a, rest) = b.split_at_checked(n)?;
            *b = rest;
            Some(a)
        }
        let mut out = Vec::new();
        while !b.is_empty() {
            let key = varint(&mut b)?;
            let v = match key & 7 {
                0 => Field::Number(varint(&mut b)?),
                1 => Field::Number(u64::from_le_bytes(take(&mut b, 8)?.try_into().ok()?)),
                2 => {
                    let n = usize::try_from(varint(&mut b)?).ok()?;
                    Field::Bytes(take(&mut b, n)?.to_vec())
                }
                5 => Field::Number(u32::from_le_bytes(take(&mut b, 4)?.try_into().ok()?).into()),
                _ => return None,
            };
            out.push((u32::try_from(key >> 3).ok()?, v));
        }
        Some(Fields(out))
    }

    pub fn number(&self, field: u32) -> Option<u64> {
        self.0.iter().rev().find_map(|(k, v)| match v {
            Field::Number(n) if *k == field => Some(*n),
            _ => None,
        })
    }

    pub fn all(&self, field: u32) -> impl Iterator<Item = &[u8]> {
        self.0.iter().filter_map(move |(k, v)| match v {
            Field::Bytes(b) if *k == field => Some(b.as_slice()),
            _ => None,
        })
    }

    pub fn bytes(&self, field: u32) -> Option<&[u8]> {
        self.all(field).last()
    }

    pub fn text(&self, field: u32) -> String {
        String::from_utf8_lossy(self.bytes(field).unwrap_or_default()).into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_comes_back() {
        let b = Msg::default().int(1, 300).bytes(2, "ab").fixed(10, u64::MAX).int(7, u64::from(-102i32 as u32)).bytes(2, "cd").done();
        assert_eq!(b[..5], [8, 0xac, 2, 18, 2]);
        let f = Fields::read(&b).unwrap();
        assert_eq!((f.number(1), f.number(10), f.number(7), f.number(2)), (Some(300), Some(u64::MAX), Some(4_294_967_194), None));
        assert_eq!((f.all(2).count(), f.text(2).as_str(), f.text(3).as_str()), (2, "cd", ""));
        for cut in [1, 4, 8, b.len() - 1] {
            assert!(Fields::read(&b[..cut]).is_none(), "{cut}");
        }
        assert!(Fields::read(&[0xff; 12]).is_none());
        assert!(Fields::read(&[18, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 1]).is_none(), "a length past the end");
    }
}
