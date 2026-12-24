//! The command buffer the game records into.
//!
//! Records are written into the command memory the game gives, as raw unaligned writes through the
//! guest's own pointers: the game may read them back at any time. A recording starts with its first
//! command, as in NVN, so an empty recording takes only its END. When a segment runs out the game's
//! out-of-memory callback is asked for more, and then [`super::cmdmem`] lends a segment of host memory.

use super::cmdmem::{self, alloc, alloc_keep, end_room, grant, new_segment, put_hdr, release, write_prepare, HOSTSEG_SMALL};
use super::code;
use super::obj::{Cmd, Dev, Ev, Pool, Sync, MAGIC_CMD, MemCallback};
use super::rec::{op, OpHdr};
use std::ffi::{c_int, c_uint, c_void};
use std::sync::atomic::{AtomicU32, Ordering::*};

/// `CMD_COPY_REC_MAX`: the largest record the host records, an uniform update of the NVN limit and its
/// header. A larger size is stale memory, never a record.
const COPY_REC_MAX: u32 = (64 << 10) + 64;
/// The most records [`copy_list`] follows in one list.
const COPY_LIST_MAX: u32 = 1 << 22;

/// `CB(c)`.
#[inline]
fn cb<'a>(c: *mut Cmd) -> &'a mut Cmd {
    // SAFETY: c is the command buffer object the game gave.
    unsafe { &mut *c }
}

/// `nvnCommandBufferInitialize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferInitialize(c: *mut Cmd, d: *mut Dev) -> c_uint {
    // SAFETY: c is the command buffer object the game gave.
    unsafe {
        std::ptr::write_bytes(c, 0, 1); // the bytes between the fields too
        *c = Cmd {
            magic: MAGIC_CMD,
            recording: 0,
            cur: std::ptr::null_mut(),
            nvn_flag10: 0,
            end: std::ptr::null_mut(),
            begin: std::ptr::null_mut(),
            cb: None,
            cb_data: std::ptr::null_mut(),
            dev: d,
            used: 0,
            tex_base: 0,
            samp_base: 0,
            ctl_size: 0,
            copy_row: 0,
            copy_img: 0,
        };
    }
    1
}

/// `nvnCommandBufferFinalize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferFinalize(c: *mut Cmd) {
    // SAFETY: c is the command buffer object the game gave.
    unsafe { (*c).magic = 0 };
}

/// `nvnCommandBufferSetMemoryCallback`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetMemoryCallback(c: *mut Cmd, f: MemCallback) {
    // SAFETY: c is the command buffer object the game gave.
    unsafe { (*c).cb = f };
}

/// `nvnCommandBufferSetMemoryCallbackData`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSetMemoryCallbackData(c: *mut Cmd, d: *mut c_void) {
    // SAFETY: c is the command buffer object the game gave.
    unsafe { (*c).cb_data = d };
}

/// `nvnCommandBufferAddCommandMemory`: the game gives `[mem + off, mem + off + n)` to record into.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferAddCommandMemory(c: *mut Cmd, p: *const Pool, off: i64, n: usize) {
    let o = cb(c);
    // An empty pool outside a recording: the game's own allocator came back empty, so a room of its own.
    if p.is_null() && n != 0 && n <= HOSTSEG_SMALL && o.recording == 0 {
        grant(o);
        return;
    }
    if p.is_null() || n < 64 {
        let sz = cmdmem::seg_size(p.is_null(), n);
        let m = cmdmem::take(Some(o), sz);
        new_segment(o, m, sz);
        return;
    }
    let mem = unsafe { (*p).mem };
    if mem.is_null() {
        crate::log!("[RED] AddCommandMemory: pool has no CPU storage");
        return;
    }
    let at = mem.wrapping_add(off as usize);
    release(at as usize, at.wrapping_add(n) as usize);
    // SAFETY: at is the pool's guest memory and n its bytes.
    write_prepare(at.cast(), n);
    new_segment(o, at, n);
    // GetCommandMemoryUsed counts from the start of the memory the game last added, across recordings.
    o.used = 0;
}

/// `nvnCommandBufferAddControlMemory`: the host's recordings contain no control-memory entries, so the
/// entire last block remains free.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferAddControlMemory(c: *mut Cmd, _m: *mut c_void, n: usize) {
    cb(c).ctl_size = n;
}

/// `nvnCommandBufferBeginRecording`: a recording starts with its first command, as in NVN.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferBeginRecording(c: *mut Cmd) {
    let o = cb(c);
    if o.recording != 0 {
        crate::log!("[RED] BeginRecording re-entered");
    }
    // 2: recording, no command yet; cmd_alloc sets begin.
    o.recording = 2;
}

/// `nvnCommandBufferEndRecording`: the END takes the segment's last bytes, nothing follows it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferEndRecording(c: *mut Cmd) -> u64 {
    let o = cb(c);
    let p = alloc_keep(o, 8, 0);
    put_hdr(p, op::END, 8);
    o.recording = 0;
    end_room(o); // a room's tail after the END goes back
    o.begin as u64
}

/// `nvnCommandBufferIsRecording`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferIsRecording(c: *const Cmd) -> c_uint {
    // SAFETY: c is the command buffer object the game gave.
    u32::from(unsafe { (*c).recording != 0 })
}

// ---- copying and calling ----

static COPY_UNMAPPED_ONCE: AtomicU32 = AtomicU32::new(0);
static COPY_NOTREC_ONCE: AtomicU32 = AtomicU32::new(0);

/// `cmd_copy_list`: copies one source list into this buffer, up to its END and across its JUMPs. The
/// game may record over the source's command memory as soon as the copy is made, so the records are
/// copied now and not read again at submit.
fn copy_list(o: &mut Cmd, mut s: *const u8) {
    for n in 0..COPY_LIST_MAX {
        if s.is_null() {
            return;
        }
        // A jump, or a stale handle, into a page the guest has not mapped: reading it would fault.
        if cmdmem::unmapped(s as usize, 16) != 0 {
            if COPY_UNMAPPED_ONCE.fetch_add(1, Relaxed) == 0 {
                crate::log!(
                    "[RED] CopyCommands: record {} of the source list at {:p} is in memory the guest has not mapped: the copy stops there",
                    n,
                    s
                );
            }
            return;
        }
        // SAFETY: the 16 bytes at s are mapped guest memory.
        let h = unsafe { s.cast::<OpHdr>().read_unaligned() };
        if h.op == op::END {
            return;
        }
        if h.op == op::JUMP && h.size >= 16 {
            // SAFETY: the JUMP is at least 16 bytes, so its target is inside it.
            s = unsafe { s.add(8).cast::<*const u8>().read_unaligned() };
            continue;
        }
        if h.size < 8 || (h.size & 7) != 0 || h.op >= op::COUNT || h.size > COPY_REC_MAX || cmdmem::unmapped(s as usize, h.size as usize) != 0 {
            if COPY_NOTREC_ONCE.fetch_add(1, Relaxed) == 0 {
                crate::log!(
                    "[RED] CopyCommands: record {} of the source list at {:p} is not a record (op {}, size {}): the copy stops there",
                    n,
                    s,
                    h.op,
                    h.size
                );
            }
            return;
        }
        // SAFETY: the record's bytes are mapped guest memory and cmd_alloc gave this many.
        unsafe { std::ptr::copy_nonoverlapping(s, alloc(o, h.size), h.size as usize) };
        // SAFETY: the record's bytes are inside the list.
        s = unsafe { s.add(h.size as usize) };
    }
}

/// `nvnCommandBufferCopyCommands`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferCopyCommands(c: *mut Cmd, n: c_int, h: *const u64) {
    let o = cb(c);
    for i in 0..n.max(0) as usize {
        // SAFETY: h holds n command handles.
        let s = unsafe { *h.add(i) } as *const u8;
        copy_list(o, s);
    }
}

/// `cmd_call_lists`: CallCommands. The source stays the game's until the GPU is done with it, so only
/// a CALL record is written here.
pub fn call_lists(o: &mut Cmd, n: c_int, h: *const u64) {
    for i in 0..n.max(0) as usize {
        // SAFETY: h holds n command handles.
        let target = unsafe { *h.add(i) };
        let p = alloc(o, 16);
        put_hdr(p, op::CALL, 16);
        // SAFETY: the record is 16 bytes and the target goes in its second word.
        unsafe { p.add(8).cast::<u64>().write_unaligned(target) };
    }
}

// ---- the side-effect records ----

/// `nvnCommandBufferSignalEvent`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferSignalEvent(c: *mut Cmd, e: *const Ev, m: c_int, _loc: c_int, _flags: c_int, v: u32) {
    let o = cb(c);
    let p = alloc(o, 24);
    put_hdr(p, op::SIGNAL_EVENT, 24);
    // SAFETY: e is the event object the game gave and p is a 24-byte record.
    unsafe {
        let val = (*e).val;
        let mm = m as u32;
        p.add(8).cast::<*mut u32>().write_unaligned(val);
        p.add(16).cast::<u32>().write_unaligned(mm);
        p.add(20).cast::<u32>().write_unaligned(v);
    }
}

/// `nvnCommandBufferFenceSync`: the replay fences the sync with the submission that reaches this point.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferFenceSync(c: *mut Cmd, s: *mut Sync, _cond: c_int, _flags: c_int) {
    let o = cb(c);
    let p = alloc(o, 16);
    put_hdr(p, op::FENCE_SYNC, 16);
    // SAFETY: s is the sync object the game gave and p is a 16-byte record.
    unsafe { p.add(8).cast::<*mut Sync>().write_unaligned(s) };
}

/// `nvnCommandBufferResetCounter`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferResetCounter(c: *mut Cmd, t: c_int) {
    let o = cb(c);
    let p = alloc(o, 16);
    put_hdr(p, op::RESET_COUNTER, 16);
    // SAFETY: p is a 16-byte record.
    unsafe { p.add(8).cast::<u64>().write_unaligned(t as u64) };
}

/// `nvnCommandBufferReportCounter`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferReportCounter(c: *mut Cmd, t: c_int, a: u64) {
    code::bind(code::Kind::Report, a, 16);
    let o = cb(c);
    let p = alloc(o, 24);
    put_hdr(p, op::REPORT_COUNTER, 24);
    // SAFETY: p is a 24-byte record.
    unsafe {
        p.add(8).cast::<u64>().write_unaligned(t as u64);
        p.add(16).cast::<u64>().write_unaligned(a);
    }
}

/// `nvnCommandBufferCopyBufferToBuffer`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferCopyBufferToBuffer(c: *mut Cmd, src: u64, dst: u64, n: usize, _flags: c_int) {
    code::bind(code::Kind::Copy, src, n as u64);
    code::bind(code::Kind::Copy, dst, n as u64);
    let o = cb(c);
    let p = alloc(o, 32);
    put_hdr(p, op::COPY_B2B, 32);
    // SAFETY: p is a 32-byte record.
    unsafe {
        p.add(8).cast::<u64>().write_unaligned(src);
        p.add(16).cast::<u64>().write_unaligned(dst);
        p.add(24).cast::<u64>().write_unaligned(n as u64);
    }
}

/// `nvnCommandBufferUpdateUniformBuffer`: the data is copied into command memory at record time, as NVN
/// says the caller may modify the original after recording.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nvnCommandBufferUpdateUniformBuffer(c: *mut Cmd, buf: u64, _bufsz: usize, off: i64, n: usize, data: *const c_void) {
    let dst = buf.wrapping_add(off as u64);
    code::bind(code::Kind::Update, dst, n as u64);
    let o = cb(c);
    let sz = (24usize + n) as u32;
    let p = alloc(o, sz);
    put_hdr(p, op::UPDATE_UB, sz.wrapping_add(7) & !7);
    // SAFETY: p is a record of at least 24 + n bytes and data holds n bytes.
    unsafe {
        p.add(8).cast::<u64>().write_unaligned(dst);
        p.add(16).cast::<u64>().write_unaligned(n as u64);
        std::ptr::copy_nonoverlapping(data.cast::<u8>(), p.add(24), n);
    }
}

// ---- the tests ----

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::nvn::sys;
    use std::cell::Cell;

    /// The callback's box: how many calls add, how many were made, the pool to add from.
    #[repr(C)]
    struct CbBox {
        give: Cell<usize>,
        calls: Cell<usize>,
        pool: *const Pool,
    }

    /// A command buffer with no memory yet, as Initialize leaves it.
    fn fresh() -> Cmd {
        let mut c = Cmd {
            magic: MAGIC_CMD,
            recording: 0,
            cur: std::ptr::null_mut(),
            nvn_flag10: 0,
            end: std::ptr::null_mut(),
            begin: std::ptr::null_mut(),
            cb: None,
            cb_data: std::ptr::null_mut(),
            dev: std::ptr::null_mut(),
            used: 0,
            tex_base: 0,
            samp_base: 0,
            ctl_size: 0,
            copy_row: 0,
            copy_img: 0,
        };
        init(&mut c);
        c
    }

    // The C entry points, wrapped so a test need not repeat the safety of an object it owns.

    fn init(c: &mut Cmd) {
        // SAFETY: c is the test's command buffer.
        unsafe { nvnCommandBufferInitialize(c, std::ptr::null_mut()) };
    }
    fn fin(c: &mut Cmd) {
        // SAFETY: c is the test's command buffer.
        unsafe { nvnCommandBufferFinalize(c) };
    }
    fn set_cb(c: &mut Cmd, f: MemCallback) {
        // SAFETY: c is the test's command buffer.
        unsafe { nvnCommandBufferSetMemoryCallback(c, f) };
    }
    fn set_cb_data(c: &mut Cmd, d: *mut c_void) {
        // SAFETY: c is the test's command buffer.
        unsafe { nvnCommandBufferSetMemoryCallbackData(c, d) };
    }
    fn add_mem(c: &mut Cmd, p: *const Pool, off: i64, n: usize) {
        // SAFETY: c is the test's command buffer and p a pool of it.
        unsafe { nvnCommandBufferAddCommandMemory(c, p, off, n) };
    }
    fn add_ctl(c: &mut Cmd, m: *mut c_void, n: usize) {
        // SAFETY: c is the test's command buffer.
        unsafe { nvnCommandBufferAddControlMemory(c, m, n) };
    }
    fn begin(c: &mut Cmd) {
        // SAFETY: c is the test's command buffer.
        unsafe { nvnCommandBufferBeginRecording(c) };
    }
    fn end(c: &mut Cmd) -> u64 {
        // SAFETY: c is the test's command buffer.
        unsafe { nvnCommandBufferEndRecording(c) }
    }
    fn is_rec(c: &Cmd) -> c_uint {
        // SAFETY: c is the test's command buffer.
        unsafe { nvnCommandBufferIsRecording(c) }
    }
    fn copy(c: &mut Cmd, n: c_int, h: *const u64) {
        // SAFETY: c is the test's command buffer and h holds n handles.
        unsafe { nvnCommandBufferCopyCommands(c, n, h) };
    }
    fn signal(c: &mut Cmd, e: *const Ev, m: c_int, v: u32) {
        // SAFETY: c and e are the test's.
        unsafe { nvnCommandBufferSignalEvent(c, e, m, 0, 0, v) };
    }
    fn fence(c: &mut Cmd, s: *mut Sync) {
        // SAFETY: c and s are the test's.
        unsafe { nvnCommandBufferFenceSync(c, s, 0, 0) };
    }
    fn reset(c: &mut Cmd, t: c_int) {
        // SAFETY: c is the test's command buffer.
        unsafe { nvnCommandBufferResetCounter(c, t) };
    }
    fn report(c: &mut Cmd, t: c_int, a: u64) {
        // SAFETY: c is the test's command buffer.
        unsafe { nvnCommandBufferReportCounter(c, t, a) };
    }
    fn copy_b2b(c: &mut Cmd, s: u64, d: u64, n: usize) {
        // SAFETY: c is the test's command buffer.
        unsafe { nvnCommandBufferCopyBufferToBuffer(c, s, d, n, 0) };
    }
    fn update_ub(c: &mut Cmd, buf: u64, off: i64, n: usize, data: *const c_void) {
        // SAFETY: c is the test's command buffer and data holds n bytes.
        unsafe { nvnCommandBufferUpdateUniformBuffer(c, buf, 4096, off, n, data) };
    }

    /// A pool of `[mem, mem + n)`, as the game's own pools are.
    fn pool_of(mem: *mut u8, n: usize) -> Pool {
        Pool { magic: 0, flags: 0, mem, size: n as u64, vp: std::ptr::null_mut(), vmode: 0 }
    }

    /// The `{op, size}` of the record at `p`.
    fn hdr(p: *const u8) -> (u32, u32) {
        // SAFETY: p is a record's start.
        let h = unsafe { p.cast::<OpHdr>().read_unaligned() };
        (h.op, h.size)
    }

    /// The 8 bytes at `p + off` as a little-endian word.
    fn word(p: *const u8, off: usize) -> u64 {
        // SAFETY: p is a record of at least off + 8 bytes.
        unsafe { p.add(off).cast::<u64>().read_unaligned() }
    }

    /// Writes `v` at `p + off`.
    fn word_to(p: *mut u8, off: usize, v: u64) {
        // SAFETY: p is a record of at least off + 8 bytes.
        unsafe { p.add(off).cast::<u64>().write_unaligned(v) };
    }

    /// The n bytes at `p` as a vector.
    fn bytes(p: *const u8, n: usize) -> Vec<u8> {
        // SAFETY: p holds n bytes.
        unsafe { std::slice::from_raw_parts(p, n).to_vec() }
    }

    /// The write pointer `n` bytes back, for a test that reads the record it has just written.
    fn sub(c: &mut Cmd, n: usize) -> *mut u8 {
        // SAFETY: the record just written is n bytes long.
        unsafe { c.cur.sub(n) }
    }

    #[test]
    fn initialize_sets_every_field_and_finalize_clears_the_magic() {
        let mut c = Cmd { magic: 0xdead, recording: 7, cur: 1 as *mut u8, nvn_flag10: 9, end: 2 as *mut u8, begin: 3 as *mut u8, cb: Some(no_cb), cb_data: 4 as *mut c_void, dev: std::ptr::null_mut(), used: 5, tex_base: 6, samp_base: 7, ctl_size: 8, copy_row: 9, copy_img: 10 };
        init(&mut c);
        assert_eq!(c.magic, MAGIC_CMD);
        assert_eq!(c.recording, 0);
        assert!(c.cur.is_null() && c.end.is_null() && c.begin.is_null());
        assert_eq!(c.nvn_flag10, 0);
        assert!(c.cb.is_none() && c.cb_data.is_null());
        assert_eq!(c.used, 0);
        assert_eq!(c.tex_base, 0);
        assert_eq!(c.samp_base, 0);
        assert_eq!(c.ctl_size, 0);
        assert_eq!(c.copy_row, 0);
        assert_eq!(c.copy_img, 0);
        fin(&mut c);
        assert_eq!(c.magic, 0);
    }

    unsafe extern "C" fn no_cb(_: *mut Cmd, _: c_int, _: usize, _: *mut c_void) {}

    #[test]
    fn the_callback_setters_store_what_they_are_given() {
        let mut c = fresh();
        set_cb(&mut c, Some(no_cb));
        set_cb_data(&mut c, 0x1234 as *mut c_void);
        assert_eq!(c.cb.map(|f| f as *const () as usize), Some(no_cb as *const () as usize));
        assert_eq!(c.cb_data, 0x1234 as *mut c_void);
    }

    #[test]
    fn add_control_memory_only_sets_the_size() {
        let mut c = fresh();
        add_ctl(&mut c, 0x99 as *mut c_void, 4096);
        assert_eq!(c.ctl_size, 4096);
        assert!(c.cur.is_null());
    }

    #[test]
    fn begin_and_end_recording_and_is_recording() {
        let mut c = fresh();
        let mut mem = vec![0u8; 4096];
        add_mem(&mut c, &pool_of(mem.as_mut_ptr(), mem.len()), 0, mem.len());
        assert_eq!(is_rec(&c), 0);
        begin(&mut c);
        assert_eq!(c.recording, 2);
        assert_eq!(is_rec(&c), 1);
        let h = end(&mut c);
        assert_eq!(h, c.begin as u64);
        assert_eq!(c.recording, 0);
        assert_eq!(is_rec(&c), 0);
        // The END is the only record: 8 bytes, op 0, at the handle.
        assert_eq!(hdr(c.begin), (op::END, 8));
        assert_eq!(c.used, 8);
    }

    #[test]
    fn the_end_may_take_the_segments_last_eight_bytes() {
        let _g = sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut c = fresh();
        let mut mem = vec![0u8; 64];
        add_mem(&mut c, &pool_of(mem.as_mut_ptr(), mem.len()), 0, mem.len());
        begin(&mut c);
        // Nothing follows it, so the END keeps no room: it is placed with keep 0.
        let p = alloc_keep(&mut c, 56, 0);
        let e = end(&mut c);
        assert_eq!(e, p as u64);
        assert_eq!(hdr(unsafe { p.add(56) }), (op::END, 8));
        assert_eq!(c.cur, unsafe { mem.as_mut_ptr().add(64) });
        assert_eq!(c.end, unsafe { mem.as_mut_ptr().add(64) });
        assert_eq!(c.used, 64);
    }

    #[test]
    fn a_recording_that_crosses_into_a_new_segment_writes_a_jump_and_counts_it() {
        let _g = sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut c = fresh();
        let mut mem = vec![0u8; 4096];
        add_mem(&mut c, &pool_of(mem.as_mut_ptr(), mem.len()), 0, mem.len());
        begin(&mut c);
        let first = alloc(&mut c, 100);
        assert_eq!(first, mem.as_mut_ptr());
        assert_eq!(c.used, 104); // 100 rounded to 8
        // A grant of fewer than 64 bytes takes a host segment of its own.
        let mut small = vec![0u8; 32];
        let pool = pool_of(small.as_mut_ptr(), 32);
        add_mem(&mut c, &pool, 0, 32);
        let seg = c.cur;
        assert_ne!(seg, mem.as_mut_ptr());
        // The JUMP stands where the last record was to go, and its 16 bytes count into used.
        assert_eq!(hdr(unsafe { mem.as_mut_ptr().add(104) }), (op::JUMP, 16));
        assert_eq!(word(unsafe { mem.as_mut_ptr().add(104) }, 8), seg as u64);
        assert_eq!(c.used, 104 + 16);
        // The handle is still the first record of the recording.
        assert_eq!(c.begin, first);
        assert_eq!(c.recording, 1);
        assert_eq!(c.end, unsafe { seg.add(256 << 10) });
    }

    #[test]
    fn every_record_is_its_header_then_its_payload() {
        let mut c = fresh();
        let mut mem = vec![0u8; 4096];
        add_mem(&mut c, &pool_of(mem.as_mut_ptr(), mem.len()), 0, mem.len());
        begin(&mut c);

        // SignalEvent: 24 bytes, the event's word, the mode and the value.
        let ev = Ev { magic: 0, val: 0xABCD as *mut u32 };
        let p = { signal(&mut c, &ev, 1, 7); sub(&mut c, 24) };
        assert_eq!(hdr(p), (op::SIGNAL_EVENT, 24));
        assert_eq!(word(p, 8), 0xABCD);
        assert_eq!(bytes(p, 24)[16..20], 1u32.to_le_bytes());
        assert_eq!(bytes(p, 24)[20..24], 7u32.to_le_bytes());

        // FenceSync: 16 bytes, the sync object.
        let mut s = Sync { magic: 0, fenced: 0, fence: 0 };
        let p = { fence(&mut c, &mut s); sub(&mut c, 16) };
        assert_eq!(hdr(p), (op::FENCE_SYNC, 16));
        assert_eq!(word(p, 8), &mut s as *mut Sync as u64);

        // ResetCounter: 16 bytes, the counter as a 64-bit word.
        let p = { reset(&mut c, 3); sub(&mut c, 16) };
        assert_eq!(hdr(p), (op::RESET_COUNTER, 16));
        assert_eq!(word(p, 8), 3);

        // ReportCounter: 24 bytes, the counter and the address.
        let p = { report(&mut c, 5, 0x1000); sub(&mut c, 24) };
        assert_eq!(hdr(p), (op::REPORT_COUNTER, 24));
        assert_eq!(word(p, 8), 5);
        assert_eq!(word(p, 16), 0x1000);

        // CopyBufferToBuffer: 32 bytes, both addresses and the length.
        let p = { copy_b2b(&mut c, 0x2000, 0x3000, 64); sub(&mut c, 32) };
        assert_eq!(hdr(p), (op::COPY_B2B, 32));
        assert_eq!(word(p, 8), 0x2000);
        assert_eq!(word(p, 16), 0x3000);
        assert_eq!(word(p, 24), 64);

        // UpdateUniformBuffer: 24 + n bytes, the destination, the length and the data.
        let data = [1u8, 2, 3, 4, 5, 6, 7, 8];
        let p = { update_ub(&mut c, 0x4000, 16, 8, data.as_ptr().cast()); sub(&mut c, 32) };
        assert_eq!(hdr(p), (op::UPDATE_UB, 32)); // 24 + 8 rounded to 8
        assert_eq!(word(p, 8), 0x4010);
        assert_eq!(word(p, 16), 8);
        assert_eq!(bytes(p, 32)[24..32], data);

        // CallCommands: one 16-byte CALL per handle.
        let lists = [0x9000u64, 0xA000];
        let before = c.cur;
        call_lists(&mut c, 2, lists.as_ptr());
        assert_eq!(hdr(before), (op::CALL, 16));
        assert_eq!(word(before, 8), 0x9000);
        assert_eq!(hdr(unsafe { before.add(16) }), (op::CALL, 16));
        assert_eq!(word(unsafe { before.add(16) }, 8), 0xA000);
        assert_eq!(c.cur, unsafe { before.add(32) });
    }

    // ---- the game's callback ----

    /// A callback that adds from its own pool on call number `give` (0: never).
    unsafe extern "C" fn cb_gives(o: *mut Cmd, _e: c_int, _need: usize, d: *mut c_void) {
        // SAFETY: the test owns the box.
        let d = unsafe { &*d.cast::<CbBox>() };
        let n = d.calls.get() + 1;
        d.calls.set(n);
        if n != d.give.get() {
            return;
        }
        // SAFETY: o is the command buffer and the pool is the test's.
        unsafe { nvnCommandBufferAddCommandMemory(o, d.pool, 0, (*d.pool).size as usize) };
    }

    /// How many times the callback was called.
    fn calls(c: &Cmd) -> usize {
        // SAFETY: the test owns the box.
        unsafe { (*c.cb_data.cast::<CbBox>()).calls.get() }
    }

    #[test]
    fn a_callback_that_adds_nothing_is_asked_twice_then_a_segment_is_lent() {
        let _g = sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut c = fresh();
        let mut mem = vec![0u8; 64];
        add_mem(&mut c, &pool_of(mem.as_mut_ptr(), mem.len()), 0, mem.len());
        begin(&mut c);
        let box_ = Box::new(CbBox { give: Cell::new(0), calls: Cell::new(0), pool: std::ptr::null() });
        set_cb(&mut c, Some(cb_gives));
        set_cb_data(&mut c, Box::into_raw(box_).cast());
        let p = alloc(&mut c, 200);
        // Two calls that add nothing, then a host segment of its own.
        assert_ne!(p, mem.as_mut_ptr());
        // No record was placed in the game's memory, so the handle is the lent segment's first record.
        assert_eq!(c.begin, p);
        assert_eq!(c.recording, 1);
        assert_eq!(calls(&c), 2);
    }

    #[test]
    fn a_callback_that_adds_too_little_still_ends_in_a_segment() {
        let _g = sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut c = fresh();
        let mut mem = vec![0u8; 64];
        add_mem(&mut c, &pool_of(mem.as_mut_ptr(), mem.len()), 0, mem.len());
        begin(&mut c);
        let mut more = vec![0u8; 64];
        let pool = pool_of(more.as_mut_ptr(), 64);
        let box_ = Box::new(CbBox { give: Cell::new(1), calls: Cell::new(0), pool: &pool });
        let raw = Box::into_raw(box_);
        set_cb(&mut c, Some(cb_gives));
        set_cb_data(&mut c, raw.cast());
        let p = alloc(&mut c, 200);
        assert_ne!(p, mem.as_mut_ptr());
        assert_eq!(c.begin, p);
        assert_eq!(calls(&c), 2);
    }

    #[test]
    fn a_callback_that_adds_enough_at_the_second_call_stops_there() {
        let _g = sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut c = fresh();
        let mut mem = vec![0u8; 64];
        add_mem(&mut c, &pool_of(mem.as_mut_ptr(), mem.len()), 0, mem.len());
        begin(&mut c);
        let mut more = vec![0u8; 512];
        let pool = pool_of(more.as_mut_ptr(), 512);
        let box_ = Box::new(CbBox { give: Cell::new(2), calls: Cell::new(0), pool: &pool });
        set_cb(&mut c, Some(cb_gives));
        set_cb_data(&mut c, Box::into_raw(box_).cast());
        let p = alloc(&mut c, 200);
        // The first call added nothing, the second gave 512 bytes: the record is in those.
        assert_eq!(p, more.as_mut_ptr());
        assert_eq!(c.begin, p);
        assert_eq!(c.end, unsafe { more.as_mut_ptr().add(512) });
        assert_eq!(calls(&c), 2);
    }

    #[test]
    fn with_no_callback_at_all_a_segment_is_lent_at_once() {
        let _g = sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut c = fresh();
        let mut mem = vec![0u8; 64];
        add_mem(&mut c, &pool_of(mem.as_mut_ptr(), mem.len()), 0, mem.len());
        begin(&mut c);
        let p = alloc(&mut c, 200);
        assert_ne!(p, mem.as_mut_ptr());
        assert_eq!(c.begin, p);
        assert_eq!(c.recording, 1);
    }

    // ---- the segments the host lends ----

    #[test]
    fn an_overlapping_grant_gives_a_segment_back_and_another_does_not() {
        let _g = sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut c = fresh();
        let mut mem = vec![0u8; 4096];
        let mut other = vec![0u8; 4096];
        // An earlier test's segment may still name guest bytes of a buffer freed since, and these may be
        // the same bytes: such a segment goes back first, so that only this test's own is counted.
        cmdmem::release(mem.as_ptr() as usize, mem.as_ptr() as usize + 4096);
        cmdmem::release(other.as_ptr() as usize, other.as_ptr() as usize + 4096);
        let (n0, free0, bytes0) = cmdmem::pool_state();
        add_mem(&mut c, &pool_of(mem.as_mut_ptr(), mem.len()), 0, mem.len());
        begin(&mut c);
        let first = alloc(&mut c, 32);
        // A grant of fewer than 64 bytes lends a segment whose origin is this recording's guest bytes.
        let mut small = vec![0u8; 32];
        let pool = pool_of(small.as_mut_ptr(), 32);
        add_mem(&mut c, &pool, 0, 32);
        let (n1, free1, bytes1) = cmdmem::pool_state();
        // Either a new segment or one a later test gave back: both are the host's, of HOSTSEG_SZ.
        assert!(n1 == n0 || n1 == n0 + 1);
        assert!(free1 == free0 || free1 + 1 == free0);
        assert_eq!(bytes1, bytes0 + u64::from(n1 > n0) * cmdmem::HOSTSEG_SZ as u64);
        // A grant over the recording's guest range reclaims that segment: its origin is [begin, cur + 16).
        let pool2 = pool_of(mem.as_mut_ptr(), 4096);
        add_mem(&mut c, &pool2, 0, 4096);
        let (n2, free2, _) = cmdmem::pool_state();
        assert_eq!(n2, n1);
        assert_eq!(free2, free1 + 1);
        // A grant over memory no segment's origin touches leaves it alone.
        let pool3 = pool_of(other.as_mut_ptr(), 4096);
        add_mem(&mut c, &pool3, 0, 4096);
        let (_, free3, _) = cmdmem::pool_state();
        assert_eq!(free3, free2);
        assert_eq!(first, mem.as_mut_ptr());
    }

    // ---- CopyCommands ----

    #[test]
    fn copy_commands_copies_across_jumps_and_stops_at_the_end() {
        let _g = sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut c = fresh();
        let mut mem = vec![0u8; 4096];
        add_mem(&mut c, &pool_of(mem.as_mut_ptr(), mem.len()), 0, mem.len());
        begin(&mut c);
        let a = alloc(&mut c, 16);
        put_hdr(a, op::FENCE_SYNC, 16);
        // A JUMP to a second segment, then the END there.
        let mut second = vec![0u8; 64];
        let j = c.cur;
        put_hdr(j, op::JUMP, 16);
        word_to(j, 8, second.as_mut_ptr() as u64);
        c.cur = unsafe { j.add(16) };
        let b = second.as_mut_ptr();
        put_hdr(b, op::RESET_COUNTER, 16);
        word_to(b, 8, 9);
        let e = unsafe { b.add(16) };
        put_hdr(e, op::END, 8);

        let mut d = fresh();
        let mut out = vec![0u8; 4096];
        add_mem(&mut d, &pool_of(out.as_mut_ptr(), out.len()), 0, out.len());
        begin(&mut d);
        let lists = [a as u64];
        copy(&mut d, 1, lists.as_ptr());
        assert_eq!(hdr(out.as_mut_ptr()), (op::FENCE_SYNC, 16));
        assert_eq!(hdr(unsafe { out.as_mut_ptr().add(16) }), (op::RESET_COUNTER, 16));
        assert_eq!(word(unsafe { out.as_mut_ptr().add(16) }, 8), 9);
        // The END ends the list and is not copied.
        assert_eq!(d.cur, unsafe { out.as_mut_ptr().add(32) });
        assert_eq!(d.used, 32);
    }

    #[test]
    fn copy_commands_stops_at_a_record_that_is_not_one() {
        let _g = sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut c = fresh();
        let mut mem = vec![0u8; 4096];
        add_mem(&mut c, &pool_of(mem.as_mut_ptr(), mem.len()), 0, mem.len());
        begin(&mut c);
        let a = alloc(&mut c, 16);
        put_hdr(a, op::FENCE_SYNC, 16);
        // A size not divisible by 8 is stale memory, not a record.
        let bad = c.cur;
        put_hdr(bad, op::DRAW, 12);
        c.cur = unsafe { bad.add(16) };
        let e = c.cur;
        put_hdr(e, op::END, 8);
        c.cur = unsafe { e.add(8) };

        let mut d = fresh();
        let mut out = vec![0u8; 4096];
        add_mem(&mut d, &pool_of(out.as_mut_ptr(), out.len()), 0, out.len());
        begin(&mut d);
        let lists = [a as u64];
        copy(&mut d, 1, lists.as_ptr());
        assert_eq!(hdr(out.as_mut_ptr()), (op::FENCE_SYNC, 16));
        // The bad record and the END after it are not copied.
        assert_eq!(d.cur, unsafe { out.as_mut_ptr().add(16) });
        assert_eq!(d.used, 16);
    }

    #[test]
    fn copy_commands_stops_at_a_list_in_memory_the_guest_has_not_mapped() {
        let _g = sys::SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        cmdmem::set_unmapped(0);
        let mut d = fresh();
        let mut out = vec![0u8; 4096];
        add_mem(&mut d, &pool_of(out.as_mut_ptr(), out.len()), 0, out.len());
        begin(&mut d);
        let lists = [7u64];
        copy(&mut d, 1, lists.as_ptr());
        cmdmem::set_unmapped(usize::MAX);
        // The list is in no mapped memory, so nothing of it was copied.
        assert_eq!(d.cur, out.as_mut_ptr());
        assert_eq!(d.used, 0);
    }
}
