//! The programs.
//!
//! A program object holds its stages' `NVNshaderData` and a serial. The host's per-stage keys live in a
//! side table by serial, not in the object: the game may copy its program objects after SetShaders and
//! draw with the copies, and keyed by address a copy had no keys and made them at its first draw from a
//! control section NVN guarantees only during SetShaders. The record keeps the object SetShaders ran on
//! as its owner, so a copy's Finalize leaves the record to the owner, which may still draw with it.
//!
//! The key is the first 8 bytes of SHA-256 over the control section and the code area. The control
//! section is only guaranteed valid during SetShaders, so the keys are made there; a stage whose code
//! area was not yet in any memory pool then is made the first time it is asked for.

use super::obj::{Dev, Prog, ShaderData, MAGIC_PROG};
use super::{code, sub, sys};
use crate::sha256::Sha256;
use std::collections::HashMap;
use std::ffi::{c_int, c_uint, c_void};
use std::sync::{Mutex, MutexGuard};

/// `NVN2_KEY_CTL`: the bytes of an NVN2 control section the key takes.
const NVN2_KEY_CTL: usize = 0x48;
/// The bytes of an NVN2 control section DM_NVN_SHDUMP keeps.
const NVN2_DUMP_CTL: usize = 0xd8;
/// A control section copy's size.
const CTL_COPY: usize = 0x880;
/// A stage's code area is hashed only below this.
const CODE_MAX: u32 = 1 << 24;

// ---- the side table ----

/// `prog_keys_t`: a stage's key, the bits of the stages that have one, and the object that made them.
#[derive(Default)]
struct Keys {
    key: [[u8; 8]; 6],
    ok: u8,
    /// The program object SetShaders ran on, as an address; 0: none (a frame capture's keys).
    owner: usize,
}

impl Keys {
    fn ready(&self, st: u32) -> bool {
        self.ok >> st & 1 != 0
    }
}

/// `g_pk`: the records by the program's serial. The C's pointer map keys them by `serial + 2` to keep the
/// empty slot (0) and the tombstone (1) out; a map has no such values, so the serial is the key.
static PK: Mutex<Option<HashMap<u64, Keys>>> = Mutex::new(None);

fn pk() -> MutexGuard<'static, Option<HashMap<u64, Keys>>> {
    PK.lock().unwrap_or_else(|e| e.into_inner())
}

/// `nvn_pk_may_drop`: the owner may drop the record, and so may anyone when it has none.
fn may_drop(owner: usize, p: usize) -> bool {
    owner == 0 || owner == p
}

/// `pk_drop`: the record of `p`'s serial goes when `p` is its owner.
fn drop_record(p: *const Prog) {
    // SAFETY: p is the program object the caller gave.
    let serial = unsafe { (*p).serial };
    let mut t = pk();
    if let Some(t) = t.as_mut() {
        if t.get(&serial).is_some_and(|k| may_drop(k.owner, p as usize)) {
            t.remove(&serial);
        }
    }
}

// ---- the control section's lengths ----

/// `nvn2_ctl`: an NVN2 control section (Switch 2), version 0xc9 at +4.
fn nvn2_ctl(c: *const u8) -> bool {
    // SAFETY: the caller's control section, at least 8 bytes of it.
    let (magic, ver) = unsafe { (c.cast::<u32>().read_unaligned(), c.add(4).cast::<u32>().read_unaligned()) };
    magic == 0x9876_1234 && ver == 0xc9
}

/// `nvn_ctl_lens`: the control section's bytes in the shader key and its code area's length.
///
/// NVN: +0x704 is the code area's length, and +0x20 the section's own length; a section of at least
/// 0x880 bytes uses the first 0x880, and a shorter one (SDK 10's 0x850-byte ones, followed by other
/// data) uses only its own. NVN2: the code area's length at +0x44 and the first 0x48 bytes of the
/// section.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvn_ctl_lens(control: *const c_void, nctl: *mut u32, ncode: *mut u32) {
    if control.is_null() {
        return;
    }
    // SAFETY: the caller's control section and out pointers.
    unsafe {
        let c = control.cast::<u8>();
        if nvn2_ctl(c) {
            *ncode = c.add(0x44).cast::<u32>().read_unaligned();
            *nctl = NVN2_KEY_CTL as u32;
            return;
        }
        *ncode = c.add(0x704).cast::<u32>().read_unaligned();
        let own = c.add(0x20).cast::<u32>().read_unaligned();
        *nctl = if own >= 0x760 && own < 0x880 { own } else { 0x880 };
    }
}

/// `keys_hash`: the first 8 bytes of SHA-256 over the control section and the code area, into `out`.
///
/// `mapped`: only when the code area is in a placed pool or in a readable shader-code pool; an address
/// that is not there yet would hash guest memory that is not there. The code is hashed only when there
/// is one and it is short enough to be the game's.
fn keys_hash(sd: &ShaderData, mapped: bool, out: &mut [u8; 8]) -> bool {
    if sd.control.is_null() {
        return false;
    }
    let c = sd.control.cast::<u8>();
    let mut nctl = 0u32;
    let mut ncode = 0u32;
    // SAFETY: sd.control is the caller's control section and the two are the caller's out pointers.
    unsafe { nvn_ctl_lens(sd.control, &mut nctl, &mut ncode) };
    let code = sd.data != 0 && ncode != 0 && ncode < CODE_MAX;
    if mapped {
        // A shader-code pool that is not placed is guest memory, read here as placed memory is.
        let placed = code && (sys::addr(sd.data, ncode as u64) != 0
            // SAFETY: sd.data is ncode bytes of guest memory when it is read.
            || unsafe { code::nvn_shader_code_readable(sd.data, ncode as u64) != 0 });
        if !placed {
            return false;
        }
    }
    let mut hc = Sha256::new();
    if nvn2_ctl(c) {
        // The section's own length sits at +0x30 in a Donkey Kong Bananza BNSH file: hashed as zero.
        // SAFETY: an NVN2 control section is at least NVN2_KEY_CTL bytes.
        let mut ctl = unsafe { std::slice::from_raw_parts(c, NVN2_KEY_CTL) }.to_vec();
        ctl[0x30..0x34].copy_from_slice(&[0; 4]);
        hc.update(&ctl);
    } else {
        // SAFETY: nctl bytes of the control section.
        hc.update(unsafe { std::slice::from_raw_parts(c, nctl as usize) });
    }
    if code {
        // SAFETY: the code area is ncode bytes of guest memory.
        hc.update(unsafe { std::slice::from_raw_parts(sd.data as *const u8, ncode as usize) });
    }
    out.copy_from_slice(&hc.finish()[..8]);
    true
}

// ---- the NVN functions ----

/// `nvnProgramInitialize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnProgramInitialize(p: *mut Prog, _d: *mut Dev) -> c_uint {
    // SAFETY: p is the program object the game gave.
    unsafe {
        *p = Prog { magic: 0, nstage: 0, sd: [ShaderData::default(); 6], serial: 0 };
        (*p).magic = MAGIC_PROG;
    }
    1
}

/// `nvnProgramFinalize`: the replay's per-queue bindings go under the submit lock, then the program's
/// entry, the magic, and the keys of the old serial.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnProgramFinalize(p: *mut Prog) {
    {
        let _g = sub::lock();
        sys::prog_forget(p);
    }
    // SAFETY: p is the program object the game gave.
    sys::prog_release(p);
    // SAFETY: p is the program object the game gave.
    unsafe { (*p).magic = 0 };
    drop_record(p);
}

/// `prog_key_ready`: whether SetShaders made the stage's key.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn prog_key_ready(p: *const Prog, st: c_uint) -> c_int {
    // SAFETY: p is the program object the caller gave.
    if st >= unsafe { (*p).nstage } {
        return 0;
    }
    // SAFETY: p is the program object the caller gave.
    let serial = unsafe { (*p).serial };
    c_int::from(pk().as_ref().is_some_and(|t| t.get(&serial).is_some_and(|k| k.ready(st))))
}

/// `prog_key`: the stage's key, made here when SetShaders did not. The hash runs outside the table's
/// lock: two threads hashing the same stage at once end with the same key, and neither holds the lock
/// over a read of guest memory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn prog_key(p: *const Prog, st: c_uint, key: *mut [u8; 8]) -> c_int {
    // SAFETY: p is the program object the caller gave.
    if st >= unsafe { (*p).nstage } {
        return 0;
    }
    // SAFETY: p is the program object the caller gave, and st is below its stage count.
    let (sd, serial) = unsafe { ((*p).sd[st as usize], (*p).serial) };
    // read under one lock: the record may be dropped between two
    let made = pk().as_ref().and_then(|t| t.get(&serial).filter(|k| k.ready(st)).map(|k| k.key[st as usize]));
    if let Some(v) = made {
        // SAFETY: the caller's out array.
        unsafe { *key = v };
        return 1;
    }
    let mut out = [0u8; 8];
    let made = keys_hash(&sd, false, &mut out);
    let mut t = pk();
    let k = t.get_or_insert_with(HashMap::new).entry(serial).or_default();
    if made {
        k.key[st as usize] = out;
    }
    k.ok |= 1 << st;
    // SAFETY: the caller's out array.
    unsafe { *key = k.key[st as usize] };
    1
}

/// `nvnProgramSetShaders`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnProgramSetShaders(p: *mut Prog, n: c_int, sd: *const ShaderData) -> c_uint {
    if n < 0 || n > 6 {
        crate::log!("[RED] ProgramSetShaders stage count {n}");
        return 0;
    }
    let n = n as usize;
    let mut stages = [ShaderData::default(); 6];
    // SAFETY: sd is an array of n stages, n at most 6 (none: the pointer may be null).
    unsafe { std::ptr::copy(sd, stages.as_mut_ptr(), n) };
    let stages = &stages[..n];
    // The old serial's keys and the replay's entry go with the old serial.
    sys::prog_release(p);
    drop_record(p);
    // SAFETY: p is the program object the game gave.
    let o = unsafe { &mut *p };
    o.nstage = n as u32;
    o.sd[..n].copy_from_slice(stages);
    o.serial = sys::new_serial();
    // The keys are made here: the control section is only guaranteed valid during this call, and the
    // code area lives in a memory pool and stays valid while the program is in use.
    let dump = dump_on();
    let mut keys = [[0u8; 8]; 6];
    let mut ok = 0u8;
    for (i, s) in stages.iter().enumerate() {
        if keys_hash(s, true, &mut keys[i]) {
            ok |= 1 << i;
        }
        // DM_NVN_SHDUMP: keep a copy of the control section so the replay can save shaders missing from
        // the map. Never freed; the app sets the variable.
        if dump && !s.control.is_null() {
            // SAFETY: the control section holds at least as many bytes as the copy takes of it.
            let take = if nvn2_ctl(s.control.cast::<u8>()) { NVN2_DUMP_CTL } else { CTL_COPY };
            let mut c = vec![0u8; CTL_COPY];
            c[..take].copy_from_slice(unsafe { std::slice::from_raw_parts(s.control.cast::<u8>(), take) });
            o.sd[i].control = Box::leak(c.into_boxed_slice()).as_mut_ptr().cast::<c_void>();
        }
    }
    {
        let mut t = pk();
        let k = t.get_or_insert_with(HashMap::new).entry(o.serial).or_default();
        k.key[..n].copy_from_slice(&keys[..n]);
        k.ok = ok;
        k.owner = p as usize;
    }
    // Not under the table's lock: the prefetch asks prog_key_ready and prog_key for each stage.
    sys::prog_prefetch(p);
    1
}

/// `DM_NVN_SHDUMP`, read once.
static DUMP: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

fn dump_on() -> bool {
    if DUMP.load(std::sync::atomic::Ordering::Relaxed) < 0 {
        DUMP.store(i32::from(crate::env::is_set("DM_NVN_SHDUMP")), std::sync::atomic::Ordering::Relaxed);
    }
    DUMP.load(std::sync::atomic::Ordering::Relaxed) != 0
}

#[cfg(test)]
mod tests {
    use super::sys::SERIAL;
    use super::*;
    use crate::gfx::nvn::obj::Pool;

    /// A control section of `own` bytes at +0x20 and a code length at +0x704, as long as a key reads of
    /// it (0x880).
    fn ctl(own: u32, ncode: u32) -> Vec<u8> {
        let mut v = vec![0u8; 0x880];
        v[0x20..0x24].copy_from_slice(&own.to_le_bytes());
        v[0x704..0x708].copy_from_slice(&ncode.to_le_bytes());
        v
    }

    fn lens(c: &[u8]) -> (u32, u32) {
        let (mut nctl, mut ncode) = (0, 0);
        // SAFETY: c is the test's control section.
        unsafe { nvn_ctl_lens(c.as_ptr().cast::<c_void>(), &mut nctl, &mut ncode) };
        (nctl, ncode)
    }

    fn fresh() -> Prog {
        Prog { magic: MAGIC_PROG, nstage: 0, sd: [ShaderData::default(); 6], serial: 0 }
    }

    /// A stage whose control section and code are both readable, so SetShaders can key it: the code area
    /// must be in placed memory or in a shader-code pool for `mapped` to pass.
    fn stage(ctl: &Vec<u8>, code: &mut Vec<u8>) -> ShaderData {
        sys::set_placed(true);
        ShaderData { data: code.as_mut_ptr() as u64, control: ctl.as_ptr().cast::<c_void>() }
    }

    #[test]
    fn a_nvn_section_takes_its_own_length_between_0x760_and_0x880() {
        assert_eq!(lens(&ctl(0x760, 0x100)), (0x760, 0x100));
        assert_eq!(lens(&ctl(0x850, 0x100)), (0x850, 0x100));
        assert_eq!(lens(&ctl(0x87f, 0x100)), (0x87f, 0x100));
        // Below the floor and at or above the ceiling: the whole 0x880.
        assert_eq!(lens(&ctl(0x75f, 0x100)), (0x880, 0x100));
        assert_eq!(lens(&ctl(0x880, 0x100)), (0x880, 0x100));
        assert_eq!(lens(&ctl(0x2000, 0x100)), (0x880, 0x100));
    }

    #[test]
    fn an_nvn2_section_takes_0x48_and_its_code_length_at_0x44() {
        let mut c = ctl(0, 0x999);
        c[0..4].copy_from_slice(&0x9876_1234u32.to_le_bytes());
        c[4..8].copy_from_slice(&0xc9u32.to_le_bytes());
        c[0x44..0x48].copy_from_slice(&0x200u32.to_le_bytes());
        assert_eq!(lens(&c), (NVN2_KEY_CTL as u32, 0x200));
        // The same bytes with another version are an NVN section again.
        c[4..8].copy_from_slice(&0xcau32.to_le_bytes());
        assert_eq!(lens(&c), (0x880, 0x999));
    }

    #[test]
    fn a_key_is_the_first_eight_bytes_of_the_sha256_of_the_section_and_the_code() {
        let c = ctl(0x880, 4);
        let code = [1u8, 2, 3, 4];
        let mut hc = Sha256::new();
        hc.update(&c);
        hc.update(&code);
        let want: [u8; 8] = hc.finish()[..8].try_into().unwrap();
        let sd = ShaderData { data: code.as_ptr() as u64, control: c.as_ptr().cast::<c_void>() };
        let mut out = [0u8; 8];
        assert!(keys_hash(&sd, false, &mut out));
        assert_eq!(out, want);
    }

    #[test]
    fn an_nvn2_key_hashes_the_first_0x48_bytes_with_0x30_as_zero() {
        let mut c = ctl(0, 0);
        c[0..4].copy_from_slice(&0x9876_1234u32.to_le_bytes());
        c[4..8].copy_from_slice(&0xc9u32.to_le_bytes());
        c[0x30..0x34].copy_from_slice(&[7, 8, 9, 10]);
        let mut ctl = c[..NVN2_KEY_CTL].to_vec();
        ctl[0x30..0x34].copy_from_slice(&[0; 4]);
        let mut hc = Sha256::new();
        hc.update(&ctl);
        let want: [u8; 8] = hc.finish()[..8].try_into().unwrap();
        let sd = ShaderData { data: 0, control: c.as_ptr().cast::<c_void>() };
        let mut out = [0u8; 8];
        assert!(keys_hash(&sd, false, &mut out));
        assert_eq!(out, want);
    }

    #[test]
    fn a_stage_without_control_or_code_is_no_key() {
        let c = ctl(0x880, 4);
        let mut out = [0u8; 8];
        // No control section at all.
        assert!(!keys_hash(&ShaderData { data: 0, control: std::ptr::null() }, true, &mut out));
        // No code: mapped is not enough.
        let sd = ShaderData { data: 0, control: c.as_ptr().cast::<c_void>() };
        assert!(!keys_hash(&sd, true, &mut out));
        // Without mapped the same stage is a key over the section alone.
        assert!(keys_hash(&sd, false, &mut out));
    }

    #[test]
    fn mapped_needs_the_code_to_be_placed_or_readable() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let c = ctl(0x880, 4);
        let mut code = [0u8; 4];
        let sd = ShaderData { data: code.as_ptr() as u64, control: c.as_ptr().cast::<c_void>() };
        let mut out = [0u8; 8];
        sys::set_placed(false);
        // Not placed and not in a pool: no key.
        assert!(!keys_hash(&sd, true, &mut out));
        // Placed: a key.
        sys::set_placed(true);
        assert!(keys_hash(&sd, true, &mut out));
        sys::set_placed(false);
        // In a live shader-code pool and mapped by the guest: readable, so a key.
        let p = Pool { magic: 0, flags: 0x40, mem: code.as_mut_ptr(), size: 4, vp: std::ptr::null_mut(), vmode: 0 };
        code::add(&p);
        sys::set_guest_unmapped(0);
        assert!(keys_hash(&sd, true, &mut out));
        code::del(&p);
    }

    #[test]
    fn set_shaders_refuses_a_count_out_of_range() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut p = fresh();
        let sd = [ShaderData::default(); 6];
        // SAFETY: p and sd are the test's.
        unsafe {
            assert_eq!(nvnProgramSetShaders(&mut p, -1, sd.as_ptr()), 0);
            assert_eq!(nvnProgramSetShaders(&mut p, 7, sd.as_ptr()), 0);
        }
        assert_eq!(p.nstage, 0);
    }

    #[test]
    fn set_shaders_twice_on_one_object_releases_and_forgets_with_the_old_serial() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut p = fresh();
        let c = ctl(0x880, 4);
        let mut code = vec![1u8, 2, 3, 4];
        let sd = [stage(&c, &mut code); 6];
        sys::clear();
        let base = &mut p as *mut Prog;
        // SAFETY: p and sd are the test's.
        unsafe {
            assert_eq!(nvnProgramSetShaders(&mut p, 2, sd.as_ptr()), 1);
            let first = p.serial;
            assert_eq!(p.nstage, 2);
            assert!(prog_key_ready(&p, 0) != 0);
            assert!(prog_key_ready(&p, 2) == 0);
            assert_eq!(nvnProgramSetShaders(&mut p, 1, sd.as_ptr()), 1);
            assert_ne!(p.serial, first);
            // The old serial's record went with the old serial; the new one is there.
            assert!(pk().as_ref().unwrap().contains_key(&p.serial));
            assert!(!pk().as_ref().unwrap().contains_key(&first));
        }
        let calls = sys::calls();
        // Each SetShaders releases the old entry, asks whether each stage's code is placed, and prefetches.
        assert_eq!(
            calls,
            vec![
                sys::Call::ProgRelease(base as u64),
                sys::Call::Addr(code.as_ptr() as u64, 4),
                sys::Call::Addr(code.as_ptr() as u64, 4),
                sys::Call::ProgPrefetch(base as u64),
                sys::Call::ProgRelease(base as u64),
                sys::Call::Addr(code.as_ptr() as u64, 4),
                sys::Call::ProgPrefetch(base as u64),
            ],
            "{calls:?}"
        );
    }

    #[test]
    fn finalize_forgets_under_the_submit_lock_then_releases_and_drops() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut p = fresh();
        let c = ctl(0x880, 4);
        let mut code = vec![1u8, 2, 3, 4];
        let sd = [stage(&c, &mut code); 6];
        // SAFETY: p and sd are the test's.
        unsafe { assert_eq!(nvnProgramSetShaders(&mut p, 1, sd.as_ptr()), 1) };
        let serial = p.serial;
        sys::clear();
        let base = &mut p as *mut Prog;
        // SAFETY: p is the test's.
        unsafe { nvnProgramFinalize(&mut p) };
        assert_eq!(p.magic, 0);
        assert!(!pk().as_ref().is_some_and(|t| t.contains_key(&serial)));
        let calls = sys::calls();
        assert_eq!(calls, vec![sys::Call::ProgForget(base as u64), sys::Call::ProgRelease(base as u64)], "{calls:?}");
    }

    #[test]
    fn a_copy_of_a_program_keeps_its_keys_until_its_owner_finalizes() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut p = fresh();
        let c = ctl(0x880, 4);
        let mut code = vec![1u8, 2, 3, 4];
        let sd = [stage(&c, &mut code); 6];
        // SAFETY: p and sd are the test's.
        unsafe {
            assert_eq!(nvnProgramSetShaders(&mut p, 1, sd.as_ptr()), 1);
            let serial = p.serial;
            let mut copy = p;
            // The copy's Finalize leaves the record to its owner.
            nvnProgramFinalize(&mut copy);
            assert!(pk().as_ref().unwrap().contains_key(&serial));
            assert!(prog_key_ready(&p, 0) != 0);
            // The owner's own Finalize takes it.
            nvnProgramFinalize(&mut p);
            assert!(!pk().as_ref().unwrap().contains_key(&serial));
        }
    }

    #[test]
    fn prog_key_answers_a_stage_it_has_and_misses_one_it_has_not() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut p = fresh();
        let c = ctl(0x880, 4);
        let mut code = vec![1u8, 2, 3, 4];
        let sd = [stage(&c, &mut code); 6];
        // SAFETY: p and sd are the test's.
        unsafe {
            assert_eq!(nvnProgramSetShaders(&mut p, 1, sd.as_ptr()), 1);
            let mut key = [0u8; 8];
            assert_eq!(prog_key(&p, 0, &mut key), 1);
            assert_ne!(key, [0u8; 8]);
            // A stage past nstage: no.
            assert_eq!(prog_key(&p, 1, &mut key), 0);
            assert_eq!(prog_key_ready(&p, 1), 0);
        }
    }

    #[test]
    fn a_stage_without_a_key_is_made_on_ask_and_marked() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut p = fresh();
        let c = ctl(0x880, 4);
        let mut code = vec![1u8, 2, 3, 4];
        let sd = [stage(&c, &mut code); 6];
        // SAFETY: p and sd are the test's.
        unsafe {
            assert_eq!(nvnProgramSetShaders(&mut p, 1, sd.as_ptr()), 1);
            let serial = p.serial;
            // Clear the stage's bit as a stage SetShaders could not key would leave it.
            pk().as_mut().unwrap().get_mut(&serial).unwrap().ok = 0;
            assert_eq!(prog_key_ready(&p, 0), 0);
            let mut key = [0u8; 8];
            assert_eq!(prog_key(&p, 0, &mut key), 1);
            assert_eq!(prog_key_ready(&p, 0), 1);
            assert_ne!(key, [0u8; 8]);
        }
    }

    #[test]
    fn the_dump_copy_is_zero_past_an_nvn2_section() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut p = fresh();
        let mut c = ctl(0, 0);
        c[0..4].copy_from_slice(&0x9876_1234u32.to_le_bytes());
        c[4..8].copy_from_slice(&0xc9u32.to_le_bytes());
        let sd = [ShaderData { data: 0, control: c.as_ptr().cast::<c_void>() }; 6];
        let was = DUMP.load(std::sync::atomic::Ordering::Relaxed);
        DUMP.store(1, std::sync::atomic::Ordering::Relaxed);
        // SAFETY: p and sd are the test's.
        unsafe {
            assert_eq!(nvnProgramSetShaders(&mut p, 1, sd.as_ptr()), 1);
            let c2 = std::slice::from_raw_parts(p.sd[0].control.cast::<u8>(), CTL_COPY);
            assert_eq!(&c2[..4], &c[..4]);
            assert!(c2[NVN2_DUMP_CTL..].iter().all(|b| *b == 0));
        }
        DUMP.store(was, std::sync::atomic::Ordering::Relaxed);
    }
}
