//! The Graphics options: Unreal console variables the host writes into main, found by their registered
//! names (the rewriter lists them in main's fixups).

use crate::sys::{self, mem_read};
use crate::{env, ue_presets};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};

unsafe extern "C" {
    // crash.c
    fn dm_guest_write_prepare(addr: *mut c_void, len: usize);
}

const N: usize = ue_presets::CVARS.len();

struct State {
    presents: u32,
    state: [ue_presets::Saved; N],
    last: [[u32; 2]; N],
    presets_told: u32,
    waiting_told: u64,
    missing_told: u32,
}

static STATE: Mutex<State> = Mutex::new(State {
    presents: 0,
    state: [ue_presets::Saved { original: None, applied: false }; N],
    last: [[0; 2]; N],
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
    m.ue_cvar[..n].iter().find(|v| sys::c_chars(&v.name) == name).map(|v| v.off).filter(|&off| off != 0)
}

/// Every present; acts every eighth. While an option is on its variables are written each time, because the
/// game's own scalability settings write them again; when it goes off they get back what they had.
#[unsafe(no_mangle)]
pub extern "C" fn dm_ue_cvar_tick() {
    let mut st = STATE.lock().unwrap_or_else(PoisonError::into_inner);
    let st = &mut *st;
    st.presents = st.presents.wrapping_add(1);
    if st.presents % 8 != 0 {
        return;
    }
    let (want, on) = ue_presets::wanted(|option| env::int(option, 0) == 1);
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
            if st.last[i][c] != word {
                st.last[i][c] = word;
                let thread = if c == 0 { "game" } else { "render" };
                let done = if want[i].is_some() { "set" } else { "restored" };
                crate::log!("main: Unreal graphics: {name} ({thread} thread) {done} {} → {}", ty.show(current), ty.show(word));
            }
        }
        st.state[i].applied = want[i].is_some();
    }
}
