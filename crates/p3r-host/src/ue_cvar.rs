//! The Graphics options: Unreal console variables the host writes into main, found by their registered
//! names (the rewriter lists them in main's fixups).

use crate::sys::{self, mem_read};
use crate::{env, profile, ue_presets};
use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};

unsafe extern "C" {
    // crash.c
    fn dm_guest_write_prepare(addr: *mut c_void, len: usize);
}

const N: usize = ue_presets::CVARS.len();

struct State {
    presents: u32,
    state: [ue_presets::Saved; N],
    /// What was written last, for the log.
    last: [[Option<u32>; 2]; N],
    presets_told: u32,
    waiting_told: u64,
    missing_told: u32,
}

static STATE: Mutex<State> = Mutex::new(State {
    presents: 0,
    state: [ue_presets::Saved { original: None, applied: false }; N],
    last: [[None; 2]; N],
    presets_told: 0,
    waiting_told: 0,
    missing_told: 0,
});

fn read<const L: usize>(at: u64) -> Option<[u8; L]> {
    let mut b = [0u8; L];
    (at >= 0x1000 && mem_read(at, &mut b)).then_some(b)
}

/// main's offset of the console variable registered under `name`.
fn find(m: &sys::Module, name: &str) -> Option<u64> {
    let n = (m.n_ue_cvar.max(0) as usize).min(m.ue_cvar.len());
    let listed = m.ue_cvar[..n].iter().find(|v| sys::c_chars(&v.name) == name).map(|v| v.off).filter(|&off| off != 0);
    listed.or_else(|| {
        let known = m.build_id() == profile::MAIN_BUILD;
        ue_presets::PLACES.iter().find(|p| known && p.0 == name).map(|p| p.1)
    })
}

/// Whether the whole scene is sent at this present: `every` 0 never, 1 always, else for [`SEND`] presents
/// in each `every`.
fn sends(every: i32, present: u32) -> bool {
    match every {
        ..=0 => false,
        1 => true,
        n => present % (n as u32) < SEND,
    }
}

/// The presents one sending lasts: the game's render thread reads the flag once a frame, some frames late.
const SEND: u32 = 3;

/// What `DM_UE_SCENE_UPLOAD` is when nothing sets it: twice a second at 60 fps. The whole scene each frame
/// costs nothing that can be measured either (a full mall, 2026-12-27).
const SEND_EVERY: i32 = 30;

/// `DM_UE_SCENE_UPLOAD`: has the game send its objects' data to the GPU again. By itself it sends each
/// object once, when it is added or moves; what is lost then stays wrong until the next area: walls and
/// floors not drawn, or another area's in their place.
fn scene_upload(present: u32) {
    static WROTE: AtomicU32 = AtomicU32::new(0);
    let every = env::int("DM_UE_SCENE_UPLOAD", SEND_EVERY);
    if every <= 0 && WROTE.load(Relaxed) == 0 {
        return;
    }
    let Some(m) = sys::module("main").filter(|m| m.build_id() == profile::MAIN_BUILD) else { return };
    let at = m.base_addr() + profile::SCENE_UPLOAD;
    let word = u32::from(sends(every, present));
    let Some(current) = read(at).map(u32::from_le_bytes) else { return };
    if current > 1 || current == word {
        return;
    }
    // SAFETY: an aligned word of main's data that was just read; the graphics layer is told first.
    unsafe {
        dm_guest_write_prepare(at as *mut c_void, 4);
        AtomicU32::from_ptr(at as *mut u32).store(word, Relaxed);
    }
    if WROTE.swap(word, Relaxed) == 0 && every != TOLD.swap(every, Relaxed) {
        crate::log!("main: the scene's objects are sent to the GPU again: DM_UE_SCENE_UPLOAD={every}");
    }
}

/// `DM_UE_POKE=<offset in main>:<word>[,...]` in hex, a research switch: the words are held while it names them.
fn poke() {
    let Some(v) = env::get("DM_UE_POKE").filter(|v| !v.is_empty()) else { return };
    let Some(m) = sys::module("main").filter(|m| m.build_id() == profile::MAIN_BUILD) else { return };
    for one in v.split(',') {
        let Some((off, word)) = one.split_once(':').and_then(|(a, b)| Some((u64::from_str_radix(a, 16).ok()?, u32::from_str_radix(b, 16).ok()?))) else { continue };
        // main's data only
        if off & 3 != 0 || !(0x651_0000..0x900_0000).contains(&off) {
            continue;
        }
        let at = m.base_addr() + off;
        let Some(current) = read(at).map(u32::from_le_bytes).filter(|&c| c != word) else { continue };
        // SAFETY: an aligned word of main's data that was just read; the graphics layer is told first.
        unsafe {
            dm_guest_write_prepare(at as *mut c_void, 4);
            AtomicU32::from_ptr(at as *mut u32).store(word, Relaxed);
        }
        crate::log!("main+{off:#x}: {current:#x} → {word:#x} (DM_UE_POKE)");
    }
}

/// `DM_UE_POKE_CVAR=<offset of a console variable object in main>:<word>[,...]` in hex, a research switch: both
/// copies of the variable are held while it names them, and get back what they had when it no longer does.
fn poke_cvar() {
    static HELD: Mutex<Vec<(u64, [u32; 2])>> = Mutex::new(Vec::new());
    let v = env::get("DM_UE_POKE_CVAR").unwrap_or_default();
    let mut held = HELD.lock().unwrap_or_else(PoisonError::into_inner);
    if v.is_empty() && held.is_empty() {
        return;
    }
    let Some(m) = sys::module("main").filter(|m| m.build_id() == profile::MAIN_BUILD) else { return };
    let asked = poke_list(&v);
    let place = |off: u64| read(m.base_addr() + off + 0x10).map(u64::from_le_bytes).filter(|&at| at != 0 && at & 3 == 0);
    let write = |off: u64, words: [u32; 2]| {
        let Some(value) = place(off) else { return };
        for (c, word) in words.into_iter().enumerate() {
            let at = value + 4 * c as u64;
            let Some(current) = read(at).map(u32::from_le_bytes).filter(|&now| now != word) else { continue };
            // SAFETY: an aligned word of guest memory that was just read; the graphics layer is told first.
            unsafe {
                dm_guest_write_prepare(at as *mut c_void, 4);
                AtomicU32::from_ptr(at as *mut u32).store(word, Relaxed);
            }
            crate::log!("variable main+{off:#x} copy {c}: {current:#x} → {word:#x} (DM_UE_POKE_CVAR)");
        }
    };
    held.retain(|&(off, had)| {
        let keep = asked.iter().any(|a| a.0 == off);
        if !keep {
            write(off, had);
        }
        keep
    });
    for (off, word) in asked {
        if !held.iter().any(|h| h.0 == off) {
            let Some(b) = place(off).and_then(read::<8>) else { continue };
            let pair = u64::from_le_bytes(b);
            held.push((off, [pair as u32, (pair >> 32) as u32]));
        }
        write(off, [word; 2]);
    }
}

/// The objects and words a list names: aligned, in main's data, the others left out.
fn poke_list(v: &str) -> Vec<(u64, u32)> {
    let one = |s: &str| {
        let (a, b) = s.split_once(':')?;
        let off = u64::from_str_radix(a, 16).ok()?;
        (off & 7 == 0 && (0x651_0000..0x900_0000).contains(&off)).then_some((off, u32::from_str_radix(b, 16).ok()?))
    };
    v.split(',').filter_map(one).collect()
}

/// The options that are plain words of main's data, not console variable objects.
fn words() {
    let Some(m) = sys::module("main").filter(|m| m.build_id() == profile::MAIN_BUILD) else { return };
    for w in &ue_presets::WORDS {
        let at = m.base_addr() + w.at;
        let Some(current) = read(at).map(u32::from_le_bytes) else { continue };
        let Some(word) = w.next(current, w.options.iter().any(|o| env::int(o, 0) == 1)) else { continue };
        // SAFETY: an aligned word of main's data that was just read; the graphics layer is told first.
        unsafe {
            dm_guest_write_prepare(at as *mut c_void, 4);
            AtomicU32::from_ptr(at as *mut u32).store(word, Relaxed);
        }
        crate::log!("main: Unreal graphics: {} {} → {} ({})", w.name, w.ty.show(current), w.ty.show(word), w.options[0]);
    }
}

static TOLD: AtomicI32 = AtomicI32::new(0);

/// Every present; acts every eighth. While an option is on its variables are written each time, because the
/// game's own scalability settings write them again; when it goes off they get back what they had.
#[unsafe(no_mangle)]
pub extern "C" fn dm_ue_cvar_tick() {
    let mut st = STATE.lock().unwrap_or_else(PoisonError::into_inner);
    let st = &mut *st;
    st.presents = st.presents.wrapping_add(1);
    scene_upload(st.presents);
    poke();
    poke_cvar();
    if st.presents % 8 != 0 {
        return;
    }
    crate::ue_memory::tick(sys::module("main").and_then(|m| find(m, "r.Streaming.PoolSize")));
    words();
    let (want, on) = ue_presets::wanted(|option| env::int(option, i32::from(ue_presets::ALWAYS.contains(&option))) == 1);
    for (k, (option, _)) in ue_presets::PRESETS.iter().enumerate() {
        if on & !st.presets_told & 1 << k != 0 {
            crate::log!("main: Unreal graphics: preset {option} is on");
        }
    }
    st.presets_told |= on;
    if on == 0 && st.state.iter().all(|s| !s.applied) {
        return;
    }
    let Some(m) = sys::module("main") else { return };
    for (i, &(name, ty)) in ue_presets::CVARS.iter().enumerate() {
        if want[i].is_none() && !st.state[i].applied {
            continue;
        }
        let Some(off) = find(m, name) else {
            if want[i].is_some() && st.missing_told < 12 {
                st.missing_told += 1;
                crate::log!("[RED] main: Unreal {name} not found in main by the rewriter (Prepare the game again): not applied");
            }
            continue;
        };
        let object = m.base_addr() + off + 0x10;
        let Some(value) = read(object).map(u64::from_le_bytes).filter(|&v| v != 0) else {
            if want[i].is_some() && st.waiting_told & 1 << i == 0 {
                st.waiting_told |= 1 << i;
                crate::log!("main: Unreal graphics: {name} at main+{off:#x} has no value yet: waiting");
            }
            continue;
        };
        let target = want[i].map(|v| ty.word(v));
        for c in 0..2 {
            let at = value + 4 * c as u64;
            let Some(current) = read(at).map(u32::from_le_bytes) else { continue };
            let Some(word) = st.state[i].word_for(target, c, current) else { continue };
            if current == word {
                continue;
            }
            // SAFETY: an aligned word of guest memory that was just read; the graphics layer is told first.
            unsafe {
                dm_guest_write_prepare(at as *mut c_void, 4);
                AtomicU32::from_ptr(at as *mut u32).store(word, Relaxed);
            }
            if st.last[i][c] != Some(word) {
                st.last[i][c] = Some(word);
                let thread = if c == 0 { "game" } else { "render" };
                let done = if want[i].is_some() { "set" } else { "restored" };
                crate::log!("main: Unreal graphics: {name} ({thread} thread) {done} {} → {}", ty.show(current), ty.show(word));
            }
        }
        st.state[i].applied = want[i].is_some();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_of_variables_keeps_only_places_in_main_s_data() {
        assert_eq!(poke_list("8564128:8,7000001:1,10:2,x:3,8564140:bf000000"), [(0x856_4128, 8), (0x856_4140, 0xbf00_0000)]);
        assert_eq!(poke_list(""), []);
    }

    #[test]
    fn the_scene_is_sent_never_always_or_now_and_then() {
        let sent = |every| (0..600).filter(|&p| sends(every, p)).count();
        assert_eq!([sent(-1), sent(0), sent(1), sent(300)], [0, 0, 600, 6]);
        assert!(sends(300, 300) && sends(300, 302) && !sends(300, 303));
    }
}
