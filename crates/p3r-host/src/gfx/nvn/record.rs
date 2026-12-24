//! Writing one record into the command memory.
//!
//! A record is its `{op, size}` header, then its payload, `size` counting the header and rounded up to 8.
//! [`rec`] clears the payload as well, the padding too: the replay's shader keys compare a record's bytes,
//! so a byte left over from an earlier record would change one.

use super::cmdmem::{alloc, put_hdr};
use super::code::{self, Kind};
use super::obj::{Cmd, Tex, VsSt, View, MAGIC_TEX};
use super::rec::{op, BufRange, BindHandles, BindVattr, BindVbuf, BindVstream, Draw, DrawIdx};
use std::mem::{offset_of, size_of};
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering::*};

/// `CB(c)`.
#[inline]
pub(super) fn cb<'a>(c: *mut Cmd) -> &'a mut Cmd {
    // SAFETY: c is the command buffer object the game gave.
    unsafe { &mut *c }
}

/// A payload whose last field is an array, so [`rec_n`] can record its prefix and n of its elements.
pub trait ArrAt {
    /// The array's byte offset in the payload.
    const AT: usize;
    /// One element's size.
    const E: usize;
}

impl ArrAt for BindVattr {
    const AT: usize = offset_of!(BindVattr, st);
    const E: usize = size_of::<u32>();
}
impl ArrAt for BindVstream {
    const AT: usize = offset_of!(BindVstream, st);
    const E: usize = size_of::<VsSt>();
}
impl ArrAt for BindVbuf {
    const AT: usize = offset_of!(BindVbuf, r);
    const E: usize = size_of::<BufRange>();
}
impl ArrAt for BindHandles {
    const AT: usize = offset_of!(BindHandles, h);
    const E: usize = size_of::<u64>();
}

/// `rec`: a record of `payload` bytes — the header, the payload cleared and the pointer into it.
pub fn rec(c: *mut Cmd, op: u32, payload: usize) -> *mut u8 {
    let sz = (8usize + payload + 7) & !7;
    let p = alloc(cb(c), sz as u32);
    put_hdr(p, op, sz as u32);
    // SAFETY: p is a record of sz bytes, so sz - 8 bytes follow its header.
    unsafe {
        ptr::write_bytes(p.add(8), 0, sz - 8);
        p.add(8)
    }
}

/// `REC(c, OP, T)`: a record of one whole payload type.
pub fn rec_t<T>(c: *mut Cmd, op: u32) -> *mut T {
    rec(c, op, size_of::<T>()).cast()
}

/// `RECN(c, OP, T, ARR, N)`: a record of T's fields before its array and N of its elements. The replay
/// reads only the first N, so a binding of one buffer does not write the tail of a sixteen-element array.
pub fn rec_n<T: ArrAt>(c: *mut Cmd, op: u32, n: usize) -> *mut T {
    rec(c, op, T::AT + T::E * n).cast()
}

/// `SNAP_OFF(T)`: where the texture snapshots of a record of T start, after the struct rounded up to 8.
pub const fn snap_off<T>() -> usize {
    (size_of::<T>() + 7) & !7
}

/// `REC_SNAP(c, OP, T, K)`: a record of T followed by K texture snapshots.
pub fn rec_snap<T>(c: *mut Cmd, op: u32, k: usize) -> *mut T {
    rec(c, op, snap_off::<T>() + k * size_of::<Tex>()).cast()
}

/// `rec_draw`: a draw record. The indirect and multi-draw fields are written only when the draw uses
/// them, so a plain draw takes 24 bytes of payload instead of the whole 40.
pub fn rec_draw(c: *mut Cmd, d: Draw) {
    code::bind(Kind::Ind, d.ind, 16);
    code::bind(Kind::Ind, d.mdi_cnt, 4);
    let n = if d.ind != 0 || d.mdi_cnt != 0 { size_of::<Draw>() } else { offset_of!(Draw, ind) };
    let p = rec(c, op::DRAW, n);
    // SAFETY: rec gave n bytes of payload and d holds n of them.
    unsafe {
        ptr::copy_nonoverlapping(ptr::addr_of!(d).cast::<u8>(), p, n);
        // The four padding bytes before `ind` are not part of the draw: the record's bytes are the
        // same for the same parameters, which the replay's shader keys compare.
        ptr::write_bytes(p.add(offset_of!(Draw, ind) - 4), 0, 4);
    }
}

/// `rec_draw_idx`: as [`rec_draw`], for an indexed draw. The index buffer is named by the bytes the draw
/// reads from it, its count times the size of one index; an indirect draw or an empty one names none,
/// since the GPU reads the count from the indirect buffer.
pub fn rec_draw_idx(c: *mut Cmd, d: DrawIdx) {
    let ib = if d.ind != 0 || d.count <= 0 {
        0
    } else {
        (d.count as u64) << match d.itype {
            0 => 0,
            1 => 1,
            _ => 2,
        }
    };
    code::bind(Kind::IBuf, d.ibuf, ib);
    code::bind(Kind::Ind, d.ind, 20);
    code::bind(Kind::Ind, d.mdi_cnt, 4);
    let n = if d.ind != 0 || d.mdi_cnt != 0 { size_of::<DrawIdx>() } else { offset_of!(DrawIdx, ind) };
    // SAFETY: rec gave n bytes of payload and d holds n of them.
    unsafe { ptr::copy_nonoverlapping(ptr::addr_of!(d).cast::<u8>(), rec(c, op::DRAW_IDX, n), n) };
}

/// `copy_view`: the view into the record and whether there was one. A null view leaves the record's own
/// bytes, which [`rec`] cleared, in place.
pub fn copy_view(dst: *mut View, has: *mut u8, v: *const View) {
    // SAFETY: has is the record's flag byte and v is the game's view or null.
    unsafe {
        *has = u8::from(!v.is_null());
        if !v.is_null() {
            dst.copy_from_nonoverlapping(v, 1);
        }
    }
}

/// How many wrong-magic snapshots say their line: the first four, to tell what the game passed.
static BAD_SNAP: AtomicU32 = AtomicU32::new(0);

/// `tex_snap`: the texture object copied into the k-th snapshot slot after the record, and the pointer
/// the replay reads. A null texture gives a null pointer. An object whose magic is wrong is recorded by
/// its own pointer: the game may finalize and re-initialize the same render target between recording and
/// submitting, so the replay reads it then, when it is usually valid again, and checks the magic there.
pub fn tex_snap(rec_: *mut u8, off: usize, k: usize, t: *const Tex) -> *const Tex {
    if t.is_null() {
        return ptr::null();
    }
    // SAFETY: the record holds snap_off::<T>() + K * size_of::<Tex>() bytes, so slot k lies inside it.
    let s = unsafe { rec_.add(off + k * size_of::<Tex>()).cast::<Tex>() };
    // SAFETY: t is a texture object of size_of::<Tex>() bytes and s holds that many.
    unsafe { s.copy_from_nonoverlapping(t, 1) };
    // SAFETY: s holds a whole texture object.
    if unsafe { (*s).magic } != MAGIC_TEX {
        wrong_magic(k, t);
        return t;
    }
    s
}

/// The red line of a snapshot whose object is not a texture object. The call site is not in it: the
/// thunk is a tail jump, so the C's return address was the game's call site, and only this line read it.
fn wrong_magic(k: usize, t: *const Tex) {
    if BAD_SNAP.fetch_add(1, Relaxed) >= 4 {
        return;
    }
    // SAFETY: t is a texture object, so its first six words are readable.
    let q = unsafe { std::slice::from_raw_parts(t.cast::<u64>(), 6) };
    crate::log!(
        "[RED] texture object invalid while recording (uninitialized or already finalized): {t:p} index {k}, object start {:x} {:x} {:x} {:x} {:x} {:x}; read again at submit",
        q[0],
        q[1],
        q[2],
        q[3],
        q[4],
        q[5]
    );
}
