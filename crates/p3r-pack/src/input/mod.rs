//! The game file and what lies in it: modules, containers, the key.

pub mod aes;
pub mod dump;
pub mod keys;
pub mod lz4;
pub mod nso;
pub mod pak;
pub mod reader;
pub mod src;
pub mod toc;
pub mod zlib;
pub mod zstd;

#[cfg(test)]
pub(crate) mod testing;

/// Why something could not be read, as text for a `[RED]` line.
#[derive(Debug, PartialEq)]
#[derive(Clone)]
pub struct Error(pub String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

impl From<String> for Error {
    fn from(s: String) -> Self {
        Error(s)
    }
}

impl From<&str> for Error {
    fn from(s: &str) -> Self {
        Error(s.to_string())
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// `n` zero bytes, or an error where the memory is not there.
pub fn zeroed(n: usize) -> Result<Vec<u8>> {
    let mut v = Vec::new();
    v.try_reserve_exact(n).map_err(|_| Error(format!("out of memory for {n} bytes")))?;
    v.resize(n, 0);
    Ok(v)
}
