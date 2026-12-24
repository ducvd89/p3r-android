//! A draw's program resolved to one stage's shader (`resolve`). The memory of the programs by serial is
//! [`super::progps::Memo`].

use crate::gfx::nvn::obj::Prog;
use crate::gfx::shader::types::{ProgSh, Shader, BAD_MISSING};

/// The shader of stage `st` of `p`. `Some(null)`: there is no program, or the stage cannot be drawn with
/// (its bit is set in `bad`). `None`: the program could not be looked up.
pub fn resolve(p: *const Prog, st: u32, bad: &mut u32, lookup: impl FnOnce(*const Prog) -> Option<ProgSh>) -> Option<*mut Shader> {
    if p.is_null() {
        return Some(std::ptr::null_mut());
    }
    let ps = lookup(p)?;
    if ps.bad & (1u32 << st | BAD_MISSING) != 0 {
        *bad |= 1 << st;
        return Some(std::ptr::null_mut());
    }
    Some(ps.sh[st as usize])
}

/// `prog_ps` of a live program.
///
/// # Safety
/// `p` is a program that lives while its draw is replayed.
#[cfg(all(target_os = "android", not(test)))]
pub unsafe fn lookup(memo: &mut super::progps::Memo, p: *const Prog) -> Option<ProgSh> {
    // SAFETY: no arguments.
    let lib_gen = unsafe { crate::gfx::shader::capi::vka_shader_lib_gen() };
    // SAFETY: the caller's contract.
    let serial = unsafe { (*p).serial };
    memo.lookup(lib_gen, serial, || {
        let mut ps = ProgSh { sh: [std::ptr::null_mut(); 8], bad: 0 };
        // (the registry names its own mirror of the same `prog_t`)
        (crate::gfx::shader::programs::prog_shaders(p.cast(), &mut ps) != 0).then_some(ps)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prog() -> *const Prog {
        std::ptr::NonNull::<Prog>::dangling().as_ptr()
    }

    fn some(n: usize) -> *mut Shader {
        n as *mut Shader
    }

    fn ps(bad: u32) -> ProgSh {
        let mut sh = [std::ptr::null_mut(); 8];
        sh[0] = some(16);
        sh[1] = some(32);
        ProgSh { sh, bad }
    }

    #[test]
    fn the_three_outcomes() {
        let mut bad = 0;
        assert_eq!(resolve(std::ptr::null(), 1, &mut bad, |_| panic!("not asked")), Some(std::ptr::null_mut()));
        assert_eq!(resolve(prog(), 1, &mut bad, |_| None), None);
        assert_eq!(resolve(prog(), 1, &mut bad, |_| Some(ps(1 << 0))), Some(some(32)));
        assert_eq!(bad, 0);
        assert_eq!(resolve(prog(), 1, &mut bad, |_| Some(ps(1 << 1))), Some(std::ptr::null_mut()));
        assert_eq!(bad, 1 << 1);
        // a missing shader refuses every stage asked for, and the bits add up
        assert_eq!(resolve(prog(), 5, &mut bad, |_| Some(ps(1 << 8))), Some(std::ptr::null_mut()));
        assert_eq!(bad, 1 << 1 | 1 << 5);
    }
}
