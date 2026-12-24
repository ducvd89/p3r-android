//! The programs by serial (`vka_shader.c`'s `g_pr` under `g_mu`): a program's stage keys resolved to
//! shaders, kept for the run. A released program's entry goes, as a tombstone. [`prog_shaders`] is
//! `vka_prog_shaders` to the end of the C function — the dump of the missing shaders to `DM_NVN_SHDUMP`
//! stays byte for byte what it was, because another program reads those files.

use super::shaders;
use super::types::{ProgSh, Shader, BAD_MISSING};
use crate::gfx::shader::libs;
use crate::gfx::vk::*;
use crate::vred;
use std::ffi::{CStr, c_int, c_void};
use std::sync::atomic::{AtomicU32, Ordering::*};
use std::sync::{Mutex, MutexGuard};

/// `NVNshaderData`: a stage's code address and its control section.
#[repr(C)]
struct Sd {
    data: u64,
    control: *const c_void,
}

/// `prog_t` (`nvn_obj.h`): the stage keys are not kept here; `prog_key` hashes them from the control
/// sections.
#[repr(C)]
pub struct Prog {
    magic: u32,
    nstage: u32,
    sd: [Sd; 6],
    pub serial: u64,
}

unsafe extern "C" {
    // vka_pso.c
    fn vka_pso_prefetch(md: *const [u8; 8], n: u32);
    // vka.h
    fn vka_addr(addr: u64, len: u64, buf: *mut VkBuffer, off: *mut VkDeviceSize, bda: *mut u64) -> c_int;
    // plat/plat.h
    fn plat_mem_read(addr: u64, out: *mut c_void, len: usize) -> c_int;
    // gfx/shader_lib.rs
    fn vka_shlib_key(md: *const [u8; 8]) -> u64;
}

/// `pr_find`'s table: the programs by serial. A released serial is gone, so a later draw of it resolves
/// again, as the C's tombstone does.
struct Prs(Mutex<Option<std::collections::HashMap<u64, ProgSh>>>);

// SAFETY: the table is only reached under its own mutex, and the shaders it holds are leaked and live as
// long as the process.
unsafe impl Sync for Prs {}

static PR: Prs = Prs(Mutex::new(None));

fn pr() -> MutexGuard<'static, Option<std::collections::HashMap<u64, ProgSh>>> {
    PR.0.lock().unwrap_or_else(|e| e.into_inner())
}

/// The table, made at its first use.
fn map(g: &mut Option<std::collections::HashMap<u64, ProgSh>>) -> &mut std::collections::HashMap<u64, ProgSh> {
    g.get_or_insert_with(std::collections::HashMap::new)
}

/// `vka_prog_put`: a program made by the host itself (the selftest), by serial.
pub fn put(serial: u64, ps: &ProgSh) {
    map(&mut pr()).insert(serial, *ps);
}

/// `mtl_prog_release`: the program's entry goes.
pub fn release(p: *const Prog) {
    if p.is_null() {
        return;
    }
    // SAFETY: the caller's program.
    let serial = unsafe { (*p).serial };
    if serial == 0 {
        return;
    }
    if let Some(m) = pr().as_mut() {
        m.remove(&serial);
    }
}

/// `lib_add_locked`'s drop: every program whose shaders were missing is resolved again at its next draw.
/// Their number, as the C's log line says.
pub fn missing_dropped() -> usize {
    let mut g = pr();
    let mut n = 0;
    map(&mut g).retain(|_, ps| {
        let keep = ps.bad & BAD_MISSING == 0;
        if !keep {
            n += 1;
        }
        keep
    });
    n
}

/// `vka_nvn_stage` (`vka_bind.h`): a library stage to its NVN stage, -1 when there is none.
fn nvn_stage(vks: u8) -> c_int {
    [0i32, 3, 4, 2, 1, 5, 6, 7].get(vks as usize).copied().unwrap_or(-1)
}

/// `mem_read`: the game's memory at an address.
fn mem_read(addr: u64, out: *mut c_void, n: usize) -> bool {
    // SAFETY: the caller's buffer of n bytes.
    unsafe {
        if vka_addr(addr, n as u64, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) != 0 {
            std::ptr::copy_nonoverlapping((addr as *const c_void).cast_mut(), out, n);
            return true;
        }
        plat_mem_read(addr, out, n) == 0
    }
}

/// `vka_prog_shaders`: a program's shaders, resolved and kept. 1 = resolved (the stages the program lacks
/// are null); 0 = no library, or no program.
pub fn prog_shaders(p: *const Prog, out: *mut ProgSh) -> c_int {
    // SAFETY: the caller's output.
    unsafe { out.write(ProgSh { sh: [std::ptr::null_mut(); 8], bad: 0 }) };
    if p.is_null() {
        return 0;
    }
    // SAFETY: the caller's program.
    let p = unsafe { &*p };
    if p.serial == 0 {
        return 0;
    }
    if let Some(ps) = pr().as_ref().and_then(|m| m.get(&p.serial)).copied() {
        // SAFETY: the caller's output.
        unsafe { out.write(ps) };
        return 1;
    }
    if !libs::load() {
        // No shader library (a code-only pack): still save every shader this program asks for, so a
        // DM_NVN_SHDUMP run captures the whole set to build the library from. Each key is written once
        // (its .ctl already there: skip), so a program drawn every frame does not rewrite it.
        let Some(shd) = dump_dir() else { return 0 };
        for i in 0..p.nstage.min(6) {
            let mut md = [0u8; 8];
            // SAFETY: the stage's key.
            if unsafe { crate::gfx::nvn::program::prog_key((p as *const Prog).cast(), i, &mut md) } == 0 {
                continue;
            }
            if p.sd[i as usize].control.is_null() {
                continue;
            }
            dump(shd, p, i, unsafe { vka_shlib_key(&md) }, true);
        }
        return 0;
    }
    // SAFETY: the caller's output, and at most six stages.
    let out = unsafe { &mut *out };
    for i in 0..p.nstage.min(6) {
        let mut md = [0u8; 8];
        // SAFETY: the stage's key.
        if unsafe { crate::gfx::nvn::program::prog_key((p as *const Prog).cast(), i, &mut md) } == 0 {
            continue;
        }
        let key = unsafe { vka_shlib_key(&md) };
        let Some((e, lib)) = libs::find(key) else {
            out.bad |= BAD_MISSING;
            static SAID: AtomicU32 = AtomicU32::new(0);
            if SAID.fetch_add(1, Relaxed) < 32 {
                vred!("shader {key:016x} (program stage {i}) is not in the shader library");
            }
            if let Some(shd) = dump_dir() {
                if !p.sd[i as usize].control.is_null() {
                    dump(shd, p, i, key, false);
                }
            }
            continue;
        };
        let st = nvn_stage(e.stage);
        if st < 0 {
            // (vka_shlib_open refuses a stage past DMSH_VK_STAGE_MS)
            out.bad |= BAD_MISSING;
            continue;
        }
        if !out.sh[st as usize].is_null() {
            static SAID: AtomicU32 = AtomicU32::new(0);
            if SAID.fetch_add(1, Relaxed) < 8 {
                // SAFETY: the shader of the stage.
                let had = unsafe { (*out.sh[st as usize]).key };
                vred!(
                    "program serial {} has two {} shaders ({:016x}, {key:016x}): the second is used",
                    p.serial,
                    shaders::stage_name(e.stage),
                    had
                );
            }
        }
        out.sh[st as usize] = shaders::make(lib, key).map_or(std::ptr::null_mut(), |s| std::ptr::from_ref(s).cast_mut());
        if out.sh[st as usize].is_null() {
            out.bad |= 1u32 << st as u32;
        }
    }
    put(p.serial, out);
    1
}

/// `vka_shaders_by_keys`: the shaders of stage keys, each at its NVN stage; 0 = no library, a key the
/// library lacks, a stage already filled or a refused shader (nothing logged: the program's first draw
/// says it).
pub fn shaders_by_keys(md: &[[u8; 8]; 6], n: u32, sh: *mut *mut Shader) -> c_int {
    if !libs::load() {
        return 0;
    }
    for i in 0..n.min(6) {
        let key = unsafe { vka_shlib_key(&md[i as usize]) };
        let Some((e, lib)) = libs::find(key) else { return 0 };
        let st = nvn_stage(e.stage);
        if st < 0 {
            return 0;
        }
        // SAFETY: the caller's array of eight stage slots.
        let slot = unsafe { sh.add(st as usize) };
        if !unsafe { *slot }.is_null() {
            return 0;
        }
        let Some(s) = shaders::make(lib, key) else { return 0 };
        // SAFETY: the caller's array.
        unsafe { *slot = std::ptr::from_ref(s).cast_mut() };
    }
    1
}

/// `mtl_prog_prefetch`: the program's shader parts are made in the background from now, not at its first
/// draw. Only a program whose stage keys were all made at nvnProgramSetShaders.
pub fn prefetch(p: *const Prog) {
    if p.is_null() {
        return;
    }
    // SAFETY: the caller's program.
    let p = unsafe { &*p };
    if p.serial == 0 || p.nstage == 0 {
        return;
    }
    for i in 0..p.nstage.min(6) {
        // SAFETY: the stage's key was made at nvnProgramSetShaders.
        if unsafe { crate::gfx::nvn::program::prog_key_ready((p as *const Prog).cast(), i) } == 0 {
            return;
        }
    }
    let mut md = [[0u8; 8]; 6];
    let mut n = 0u32;
    for i in 0..p.nstage.min(6) {
        // SAFETY: the stage's key.
        if unsafe { crate::gfx::nvn::program::prog_key((p as *const Prog).cast(), i, &mut md[n as usize]) } != 0 {
            n += 1;
        }
    }
    unsafe { vka_pso_prefetch(md.as_ptr(), n) };
}

/// `DM_NVN_SHDUMP`'s directory, made once. `None` when the variable is not set or is empty.
fn dump_dir() -> Option<&'static CStr> {
    static SHD: std::sync::OnceLock<Option<std::ffi::CString>> = std::sync::OnceLock::new();
    SHD.get_or_init(|| {
        let d = std::ffi::CString::new(crate::env::non_empty("DM_NVN_SHDUMP")?).ok()?;
        // SAFETY: a path; 0777 is what the C passes.
        unsafe { libc::mkdir(d.as_ptr(), 0o777) };
        Some(d)
    })
    .as_deref()
}

/// One stage's control section and code saved to `DM_NVN_SHDUMP`. `skip` is the no-library path's check
/// that the key's `.ctl` is not there yet, so a program drawn every frame does not rewrite it.
fn dump(shd: &CStr, p: &Prog, i: u32, key: u64, skip: bool) {
    let mut nctl = 0u32;
    let mut ncode = 0u32;
    // SAFETY: the caller's program, and its stage's control section.
    unsafe { crate::gfx::nvn::program::nvn_ctl_lens(p.sd[i as usize].control, &mut nctl, &mut ncode) };
    if nctl == 0x48 {
        nctl = 0xd8;
    }
    let dir = shd.to_string_lossy();
    let ctl = match std::ffi::CString::new(format!("{dir}/{key:016x}.ctl")) {
        Ok(c) => c,
        Err(_) => return,
    };
    if skip {
        // SAFETY: the file is there or not.
        if unsafe { libc::access(ctl.as_ptr(), libc::F_OK) } == 0 {
            return;
        }
    }
    // SAFETY: a new file, and the control section of nctl bytes.
    let f = unsafe { libc::fopen(ctl.as_ptr(), c"wb".as_ptr()) };
    if !f.is_null() {
        // SAFETY: the control section.
        unsafe { libc::fwrite(p.sd[i as usize].control, 1, nctl as usize, f) };
        // SAFETY: the file we opened.
        unsafe { libc::fclose(f) };
    }
    let code = match std::ffi::CString::new(format!("{dir}/{key:016x}.code")) {
        Ok(c) => c,
        Err(_) => return,
    };
    let data = p.sd[i as usize].data;
    if data != 0 && ncode != 0 && ncode < (1u32 << 24) {
        // SAFETY: ncode bytes.
        let buf = unsafe { libc::malloc(ncode as usize) };
        if !buf.is_null() && mem_read(data, buf, ncode as usize) {
            // SAFETY: a new file, and the code of ncode bytes.
            let f = unsafe { libc::fopen(code.as_ptr(), c"wb".as_ptr()) };
            if !f.is_null() {
                // SAFETY: the code area.
                unsafe { libc::fwrite(buf, 1, ncode as usize, f) };
                // SAFETY: the file we opened.
                unsafe { libc::fclose(f) };
            }
        }
        // SAFETY: malloc's pointer.
        unsafe { libc::free(buf) };
    }
}