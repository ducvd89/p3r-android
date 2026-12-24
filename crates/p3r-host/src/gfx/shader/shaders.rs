//! The shader table (`vka_shader.c`'s `g_sh` under `g_mu`): one [`Shader`] per (key, library), leaked,
//! also a refused one. [`make`] is `vka_shader_make`; the rest of the file is the C's reads of the table
//! (`by_key`, `stage_keys`, `content`, `made`, `variant_key`, `drop_modules`) and the two counts the ctl
//! stats line reads.
//!
//! The mutex is never held over a rewrite or a driver call: a shader is made outside it and put in at
//! the end, and the first one in wins (the loser's base module is destroyed, as the C's is).

use super::modules;
use super::plan::{DRIVER_QUALCOMM, STAGE_CS, STAGE_FS};
use super::scan::vkid_spv_scan;
use super::statics;
use super::types::{PckEnt, Shader, Span, INST_KEY_XOR};
use crate::gfx::shader::libs;
use crate::gfx::shader::table;
use crate::gfx::shader_lib::{Entry, Shlib};
use crate::gfx::vk::*;
use crate::gfx::vka::v;
use crate::vlog;
use crate::vred;
use std::collections::HashMap;
use std::ffi::c_int;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::*};
use std::sync::{Mutex, MutexGuard};

/// `VK_DESCRIPTOR_TYPE_STORAGE_IMAGE`.
const DESC_STORAGE_IMAGE: u8 = 3;
/// `DMSH_VK_MOD_BASE`.
const MOD_BASE: usize = 0;

unsafe extern "C" {
    // gfx/shader_lib.rs
    fn vka_shlib_find(l: *const Shlib, key: u64) -> *const Entry;
    fn vka_shlib_entry_hash(l: *const Shlib, e: *const Entry) -> u64;
}

/// The C's `g_sh`: one shader per (key, library), by the library's address. A shader holds raw pointers,
/// so the mutex is made `Sync` by hand: nothing else touches the table while the lock is held. The map is
/// made at its first use, so the static is const.
struct Sh(Mutex<Option<HashMap<(u64, usize), &'static Shader>>>);
// SAFETY: the lock is held over every read and write of the table.
unsafe impl Sync for Sh {}

static SH: Sh = Sh(Mutex::new(None));

fn sh() -> MutexGuard<'static, Option<HashMap<(u64, usize), &'static Shader>>> {
    SH.0.lock().unwrap_or_else(|e| e.into_inner())
}

/// The table, under the mutex, made at its first use.
fn with<T>(f: impl FnOnce(&mut HashMap<(u64, usize), &'static Shader>) -> T) -> T {
    let mut g = sh();
    f(g.get_or_insert_with(HashMap::new))
}

/// `sh_find`: the shader of a key in a library.
fn find(key: u64, lib: *const Shlib) -> Option<&'static Shader> {
    with(|g| g.get(&(key, lib as usize)).copied())
}

/// `g_idecl`: the shaders that declare an image's format.
static IDECL: AtomicU64 = AtomicU64::new(0);

/// `vka_shader_imgdecl_count`: shaders made so far that declare a shader image's format.
pub fn imgdecl_count() -> u32 {
    IDECL.load(Relaxed) as u32
}

/// `vka_shader_dyn_count`: 0. The dynamic texture handle proof (`dyn_refusal`) is not ported; the ctl
/// stats line keeps its two words.
pub fn dyn_count(_proven: c_int) -> u32 {
    0
}

/// `vka_shader_make`: the shader of a key in a library, made at its first use and kept, also a refused
/// one. `None` when it is refused or not in the library.
pub fn make(lib: &'static Shlib, key: u64) -> Option<&'static Shader> {
    if let Some(s) = find(key, std::ptr::from_ref(lib)) {
        return (s.bad == 0).then_some(s);
    }
    // SAFETY: the shader is leaked and lives as long as the process.
    let s: &'static mut Shader = Box::leak(Box::new(Shader::blank(key, lib)));
    // SAFETY: an open library; the entry is in its image, which lives as long.
    let Some(e) = (unsafe { vka_shlib_find(lib, key).as_ref::<'static>() }) else {
        return put(s, key, Some("not in the shader library".into()));
    };
    s.e = e;
    s.b = lib.binds(e).as_ptr();
    // SAFETY: an open library and an entry of it.
    s.chash = unsafe { vka_shlib_entry_hash(lib, e) };
    let caps = modules::caps();
    let binds = lib.binds(e);
    let mut why: Option<std::borrow::Cow<str>> = super::plan::Plan::refusal(&caps, e, binds).map(Into::into);
    if why.is_none()
        && let Some(ci) = modules::csimg_of(lib, e)
    {
        // The storage image plan: then `e` and `b` are the rewritten ones.
        s.e = &ci.entry;
        s.b = ci.binds.as_ptr();
    }
    let m = why.is_none().then(|| lib.module(e, MOD_BASE as c_int)).flatten();
    if why.is_none() && m.is_none() {
        why = Some("no base module".into());
    }
    s.fcomp = [0xf; 8];
    if let Some(m) = m {
        let fc = (e.stage == STAGE_FS).then_some(&mut s.fcomp);
        match modules::spv_module(lib, e, m, key, fc, MOD_BASE as c_int) {
            Ok(mod_) => s.mods[MOD_BASE] = mod_,
            Err(err) => why = Some(err.into()),
        }
    }
    // SAFETY: the device is up.
    s.idecl_views = (unsafe { v() }.driver_id != DRIVER_QUALCOMM) as u8;
    if m.is_some() && why.is_none() && (s.idecl_views != 0 || e.stage == STAGE_CS) {
        // The records the draws use: the rewritten ones when there are.
        let img = records(s).iter().any(|b| b.desc == DESC_STORAGE_IMAGE);
        // The library's own words, not the rewritten ones.
        let w = img.then(|| modules::spirv(lib, m.unwrap()).ok()).flatten();
        if let Some(w) = w {
            let tab = vkid_spv_scan(&w);
            let nd = tab.n;
            s.idecl = tab;
            if nd != 0 && s.idecl_views != 0 {
                let k = IDECL.fetch_add(1, Relaxed) + 1;
                if k == 1 || k & (k - 1) == 0 {
                    vlog!(
                        "shader images in their declared format: {k} shaders declare one (this one {key:016x}, {nd} image{s}; DM_VK_IMG_DECL=0 off)",
                        s = if nd == 1 { "" } else { "s" }
                    );
                }
            }
        }
    }
    // `gs_fx` stays 0: the geometry claim is not ported.
    if why.is_none() && e.c1_len != 0 {
        let mut sp = Span { buf: VkBuffer::NULL, ptr: std::ptr::null_mut(), off: 0 };
        // SAFETY: the device is up.
        if statics::give(u64::from(e.c1_len), unsafe { v() }.ub_align, &mut sp) {
            // SAFETY: lib.c1 put the bytes in the library's image, and the span holds c1_len of them.
            unsafe { std::ptr::copy_nonoverlapping(lib.c1(e).unwrap().as_ptr(), sp.ptr, e.c1_len as usize) };
            s.c1 = sp;
            s.c1_len = u64::from(e.c1_len);
        } else {
            why = Some("no static memory for its c1 bytes".into());
        }
    }
    put(s, key, why)
}

/// The C's tail of `vka_shader_make`, under the mutex: the first one in wins, and the loser's base
/// module is destroyed.
fn put(s: &'static mut Shader, key: u64, why: Option<std::borrow::Cow<str>>) -> Option<&'static Shader> {
    if let Some(why) = why {
        s.bad = 1;
        static SAID: AtomicU32 = AtomicU32::new(0);
        if SAID.fetch_add(1, Relaxed) < 64 {
            vred!(
                "shader {key:016x} ({}): {why}; its draws are skipped",
                s.e.is_null().then_some("?").unwrap_or_else(|| stage_name(unsafe { (*s.e).stage }))
            );
        }
    }
    // Looked up and put in under one lock: two threads often make the same shader at once.
    let s: &'static Shader = s;
    let h = with(|g| *g.entry((key, s.lib as usize)).or_insert(s));
    if !std::ptr::eq(h, s) && !s.mods[MOD_BASE].is_null() {
        modules::destroy(s.mods[MOD_BASE]);
    }
    (h.bad == 0).then_some(h)
}

/// A shader's records: its library's, or the storage image plan's.
fn records(s: &Shader) -> &'static [crate::gfx::shader_lib::Bind] {
    // SAFETY: the entry and its bind_count records live as long as the process.
    unsafe { std::slice::from_raw_parts(s.b, (*s.e).bind_count as usize) }
}

/// `stage_name`.
pub fn stage_name(s: u8) -> &'static str {
    ["vertex", "tess control", "tess evaluation", "geometry", "fragment", "compute", "task", "mesh"].get(s as usize).copied().unwrap_or("?")
}

/// `vka_shader_by_key`: the game library's shader of key, the library loaded first if needed.
pub fn by_key(key: u64) -> Option<&'static Shader> {
    if !libs::load() {
        return None;
    }
    // A key no library has goes to the game's: `make` says it once and remembers it as refused.
    let lib = libs::find(key).map(|(_, l)| l).or_else(table::game)?;
    make(lib, key)
}

/// `vka_shader_lib_stage_keys`: the library's keys of one stage, at most `max` of them in `out`, in key
/// order: how many the library has, -1 = no library.
pub fn stage_keys(stage: c_int, out: *mut u64, max: c_int) -> c_int {
    if !libs::load() {
        return -1;
    }
    let mut n = 0;
    for e in table::game().unwrap().entries() {
        if i32::from(e.stage) == stage {
            if n < max {
                // SAFETY: the caller's array holds `max` keys.
                unsafe { *out.add(n as usize) = e.key };
            }
            n += 1;
        }
    }
    n
}

/// `vka_shader_content`: key's entry in the game's library as a hash of its bytes, 0 = not there.
pub fn content(key: u64) -> u64 {
    if !libs::load() {
        return 0;
    }
    let l = table::game().unwrap();
    // SAFETY: an open library.
    let e = unsafe { vka_shlib_find(l, key) };
    if e.is_null() {
        0
    } else {
        // SAFETY: e is an entry of l.
        unsafe { vka_shlib_entry_hash(l, e) }
    }
}

/// `vka_shader_made`: the game library's shaders this run made, with their entry hashes, in a `malloc`ed
/// array the caller frees.
pub fn made(n: *mut usize) -> *mut PckEnt {
    let mut out = Vec::new();
    {
        let g = with(|g| g.iter().map(|(_, s)| *s).collect::<Vec<_>>());
        if libs::lib_state() > 0 {
            for s in g {
                if s.lib != std::ptr::from_ref(table::game().unwrap()) || s.bad != 0 || s.chash == 0 {
                    continue;
                }
                // SAFETY: the shader's entry is in its library.
                if let Some(e) = unsafe { s.e.as_ref() }
                    && e.key == s.key
                {
                    out.push(PckEnt { key: s.key, hash: s.chash });
                }
            }
        }
    }
    if out.is_empty() {
        // SAFETY: the caller's pointer.
        unsafe { *n = 0 };
        return std::ptr::null_mut();
    }
    let p = unsafe { libc::malloc(out.len() * std::mem::size_of::<PckEnt>()) }.cast::<PckEnt>();
    if p.is_null() {
        // SAFETY: the caller's pointer.
        unsafe { *n = 0 };
        return std::ptr::null_mut();
    }
    // SAFETY: a fresh block of out.len() records.
    unsafe { std::ptr::copy_nonoverlapping(out.as_ptr(), p, out.len()) };
    // SAFETY: the caller's pointer.
    unsafe { *n = out.len() };
    p
}

/// `vka_shader_variant_key`: 1 when a key is no library key but an instanced variant's, without a red
/// line. Only the game's library is searched, as in the C.
pub fn variant_key(key: u64) -> c_int {
    if !libs::load() {
        return 0;
    }
    let lib = table::game().unwrap();
    // SAFETY: an open library.
    let has = |k: u64| !unsafe { vka_shlib_find(lib, k) }.is_null();
    (!has(key) && has(key ^ INST_KEY_XOR)) as c_int
}

/// `vka_shader_drop_modules`: the modules of every shader of the table destroyed, for the end of the
/// preparing step. A shader with a derived module is left as it is.
pub fn drop_modules() -> usize {
    let all: Vec<*mut Shader> = with(|g| g.values().map(|&s| s as *const Shader as *mut Shader).collect());
    modules::drop_modules(&all)
}