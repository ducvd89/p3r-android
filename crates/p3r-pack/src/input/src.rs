//! Bytes that can be read at any place: a file of the game file, or a buffer.

use super::{Error, Result, zeroed};
use crate::nup::Buf;
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::sync::Arc;

#[derive(Clone)]
pub enum Src {
    /// A slice of a file, read with `pread`.
    Extent { file: Arc<File>, off: u64, len: u64 },
    Memory(Arc<Buf>),
}

/// Files by their path in a folder of the game file.
pub trait Tree {
    fn open(&self, path: &str) -> Result<Src>;
}

impl Src {
    pub fn file(file: File) -> Result<Src> {
        let len = file.metadata()?.len();
        Ok(Src::Extent { file: Arc::new(file), off: 0, len })
    }

    pub fn bytes(v: Vec<u8>) -> Src {
        Src::Memory(Arc::new(Buf::Heap(v)))
    }

    pub fn len(&self) -> u64 {
        match self {
            Src::Extent { len, .. } => *len,
            Src::Memory(b) => b.len() as u64,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn check(&self, at: u64, n: u64) -> Result<()> {
        if at.checked_add(n).is_none_or(|end| end > self.len()) {
            return Err(Error(format!("{n:#x} bytes at {at:#x} do not lie inside the file ({:#x} bytes)", self.len())));
        }
        Ok(())
    }

    pub fn read_exact_at(&self, out: &mut [u8], at: u64) -> Result<()> {
        self.check(at, out.len() as u64)?;
        match self {
            Src::Extent { file, off, .. } => {
                // macOS refuses one read of 2 GiB or more
                for (i, part) in out.chunks_mut(1 << 30).enumerate() {
                    file.read_exact_at(part, off + at + ((i as u64) << 30))?;
                }
            }
            Src::Memory(b) => out.copy_from_slice(&b[at as usize..at as usize + out.len()]),
        }
        Ok(())
    }

    /// `n` bytes at `at`; the range is checked before anything is allocated.
    pub fn read_at(&self, at: u64, n: u64) -> Result<Vec<u8>> {
        self.check(at, n)?;
        let mut v = zeroed(usize::try_from(n).map_err(|_| Error("too large".into()))?)?;
        self.read_exact_at(&mut v, at)?;
        Ok(v)
    }

    /// The whole of a file that is meant to fit in memory, of at most `limit` bytes.
    pub fn read_all(&self, limit: u64) -> Result<Vec<u8>> {
        if self.len() > limit {
            return Err(Error(format!("a file of {:#x} bytes, more than the {limit:#x} expected", self.len())));
        }
        self.read_at(0, self.len())
    }
}
