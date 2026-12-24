//! The bit stream zstd reads backwards (RFC 8878 4.1): written forwards, lowest bit first, closed by a 1 bit.

pub(super) struct BitWriter<'a> {
    out: &'a mut Vec<u8>,
    acc: u64,
    used: u32,
}

impl<'a> BitWriter<'a> {
    pub fn new(out: &'a mut Vec<u8>) -> Self {
        Self { out, acc: 0, used: 0 }
    }

    /// Appends the low `bits` (at most 32) of `value`.
    #[inline]
    pub fn add(&mut self, value: u32, bits: u32) {
        self.acc |= (u64::from(value) & ((1u64 << bits) - 1)) << self.used;
        self.used += bits;
        if self.used >= 32 {
            self.out.extend_from_slice(&(self.acc as u32).to_le_bytes());
            self.acc >>= 32;
            self.used -= 32;
        }
    }

    fn pad(self) {
        let bytes = self.used.div_ceil(8) as usize;
        self.out.extend(self.acc.to_le_bytes().into_iter().take(bytes));
    }

    /// Ends a stream read backwards: the 1 bit tells the reader where it starts.
    pub fn close(mut self) {
        self.add(1, 1);
        self.pad();
    }

    /// Ends a header read forwards.
    pub fn finish(self) {
        self.pad();
    }
}
