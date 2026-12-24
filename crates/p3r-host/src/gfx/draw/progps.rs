//! `prog_ps`: a program's shaders by its serial, remembered for the replay thread. A library added while
//! the game runs starts the memory again.

use crate::gfx::shader::types::ProgSh;

const N: usize = 64;

/// Valid as zero bytes: serial 0 is never stored.
pub struct Memo {
    lib_gen: u32,
    m: [(u64, ProgSh); N],
}

impl Memo {
    /// The shaders of the program with `serial`; `resolve` asks the registry. `None`: not resolved.
    pub fn lookup(&mut self, lib_gen: u32, serial: u64, resolve: impl FnOnce() -> Option<ProgSh>) -> Option<ProgSh> {
        if lib_gen != self.lib_gen {
            self.lib_gen = lib_gen;
            for e in &mut self.m {
                e.0 = 0;
            }
        }
        let e = &mut self.m[((serial ^ serial >> 6) & (N as u64 - 1)) as usize];
        if serial != 0 && e.0 == serial {
            return Some(e.1);
        }
        let ps = resolve()?;
        if serial != 0 {
            *e = (serial, ps);
        }
        Some(ps)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ps(bad: u32) -> ProgSh {
        ProgSh { sh: [std::ptr::null_mut(); 8], bad }
    }

    #[test]
    fn a_program_is_asked_once_until_the_libraries_change() {
        let mut m = crate::gfx::draw::Draw::boxed();
        let m = &mut m.progs;
        assert_eq!(m.lookup(0, 5, || Some(ps(1))).map(|p| p.bad), Some(1));
        assert_eq!(m.lookup(0, 5, || Some(ps(2))).map(|p| p.bad), Some(1));
        assert_eq!(m.lookup(1, 5, || Some(ps(3))).map(|p| p.bad), Some(3));
        // a failure is not remembered
        assert!(m.lookup(1, 6, || None).is_none());
        assert_eq!(m.lookup(1, 6, || Some(ps(4))).map(|p| p.bad), Some(4));
        // serial 0 is asked every time
        assert_eq!(m.lookup(1, 0, || Some(ps(5))).map(|p| p.bad), Some(5));
        assert_eq!(m.lookup(1, 0, || Some(ps(6))).map(|p| p.bad), Some(6));
        // 5 and 64 ^ 4 share a place (serial ^ serial >> 6): the later one takes it
        assert_eq!((68u64 ^ 68 >> 6) & 63, 5);
        assert_eq!(m.lookup(1, 68, || Some(ps(7))).map(|p| p.bad), Some(7));
        assert_eq!(m.lookup(1, 5, || Some(ps(8))).map(|p| p.bad), Some(8));
    }
}
