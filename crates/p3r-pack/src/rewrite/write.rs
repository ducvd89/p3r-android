//! The output files: each is written under a temporary name, and they are renamed only when all of them
//! are written, so a file under its real name is whole.

use crate::input::{Error, Result};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

const CHUNK: usize = 1 << 20;

pub struct Outputs {
    dir: PathBuf,
    stem: &'static str,
    /// (temporary, final) of the files not yet renamed.
    pending: Vec<(PathBuf, PathBuf)>,
}

impl Outputs {
    pub fn new(dir: &Path, stem: &'static str) -> Result<Outputs> {
        std::fs::create_dir_all(dir)
            .map_err(|e| Error(format!("cannot make {}: {e}", dir.display())))?;
        Ok(Outputs {
            dir: dir.to_path_buf(),
            stem,
            pending: Vec::new(),
        })
    }

    /// Writes `<stem>.<ext>` under its temporary name.
    pub fn file(
        &mut self,
        ext: &str,
        fill: impl FnOnce(&mut dyn Write) -> std::io::Result<()>,
    ) -> Result<()> {
        let name = format!("{}.{ext}", self.stem);
        let temporary = self.dir.join(format!(".{name}.{}.tmp", std::process::id()));
        self.pending.push((temporary.clone(), self.dir.join(&name)));
        File::create(&temporary)
            .and_then(|f| {
                let mut out = BufWriter::with_capacity(CHUNK, f);
                fill(&mut out)?;
                out.flush()
            })
            .map_err(|e| Error(format!("cannot write {name}: {e}")))
    }

    pub fn commit(mut self) -> Result<Vec<PathBuf>> {
        let mut done = Vec::new();
        while let Some((temporary, path)) = self.pending.first().cloned() {
            std::fs::rename(&temporary, &path)
                .map_err(|e| Error(format!("cannot rename to {}: {e}", path.display())))?;
            self.pending.remove(0);
            done.push(path);
        }
        Ok(done)
    }
}

impl Drop for Outputs {
    fn drop(&mut self) {
        for (temporary, _) in &self.pending {
            let _ = std::fs::remove_file(temporary);
        }
    }
}

fn zeros(out: &mut dyn Write, mut n: u64) -> std::io::Result<()> {
    let block = vec![0u8; CHUNK.min(usize::try_from(n).unwrap_or(CHUNK))];
    while n != 0 {
        let k = n.min(block.len() as u64);
        out.write_all(&block[..k as usize])?;
        n -= k;
    }
    Ok(())
}

/// The image with the words of `changed` in place of its own, zeros up to `len`, then the patch area:
/// written from the image where it lies, without a second copy of it.
pub fn patched(
    out: &mut dyn Write,
    image: &[u8],
    changed: &BTreeMap<u32, u32>,
    len: u64,
    patch: &[u8],
) -> std::io::Result<()> {
    let mut done = 0;
    for (&at, &w) in changed {
        out.write_all(&image[done..at as usize])?;
        out.write_all(&w.to_le_bytes())?;
        done = at as usize + 4;
    }
    out.write_all(&image[done..])?;
    zeros(out, len - image.len() as u64)?;
    out.write_all(patch)
}
