//! `vka_state_op`: a state record lands in the queue's [`DState`].

use crate::gfx::bind::{Range, NSTAGE, NTEX};
use crate::gfx::nvn::draw_state::DState;
use crate::gfx::nvn::obj::Prog;
use crate::gfx::nvn::rec::{self, op};
use crate::gfx::shader::types::{ProgSh, BAD_MISSING};
use crate::vred_once;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Bytes of a push constant block.
const PUSH_SIZE: u32 = 0x100;
/// `p_bind_program.stages`: the compute stage, its own binding.
const COMPUTE_BIT: u32 = 0x20;

/// `vka_stamp`: a value never 0 and never given twice.
pub fn stamp() -> u64 {
    static STAMP: AtomicU64 = AtomicU64::new(0);
    STAMP.fetch_add(1, Relaxed).wrapping_add(1)
}

/// What a state record needs of the rest of the host.
pub trait Source {
    /// The base and the first ID with host entries of a bound pool.
    fn pool_base(&mut self, tex: bool, pool: *const c_void) -> (i32, i32);
    /// The program's shaders; `None`: not resolved.
    fn prog_ps(&mut self, prog: *const Prog) -> Option<ProgSh>;
    /// Placed guest memory read directly; false: not placed.
    fn cpu_read_gpu(&mut self, src: u64, out: &mut [u32]) -> bool;
    /// The fault-safe read; false: a byte cannot be read.
    fn mem_read(&mut self, src: u64, out: &mut [u32]) -> bool;
}

/// The stage bits whose binding a BindProgram record replaces. A program known to have no vertex shader
/// leaves the vertex stage bound: the hardware cannot disable it, and one-stage programs are bound with all
/// graphics stage bits.
pub fn bindprog_mask(stages: u32, prog: bool, known: bool, has_vs: bool) -> u32 {
    let mut m = stages & !COMPUTE_BIT;
    if prog && known && !has_vs {
        m &= !1;
    }
    m
}

/// Whether `n` entries from `first` lie within the 16, in the C's unsigned terms.
fn in16(first: i32, n: i32) -> bool {
    first as u32 <= 16 && n as u32 <= 16u32.wrapping_sub(first as u32)
}

/// The stage as an index, when the record names one.
fn stage(st: i32) -> Option<usize> {
    usize::try_from(st).ok().filter(|&s| s < NSTAGE)
}

/// A field of a record at `off`.
///
/// # Safety
/// The record holds a `T` there.
unsafe fn rd<T: Copy>(rec: *const u8, off: usize) -> T {
    // SAFETY: the caller's contract.
    unsafe { rec.add(off).cast::<T>().read_unaligned() }
}

/// `n` bytes of the record at `off` over `out`.
///
/// # Safety
/// The record holds them and `out` has room.
unsafe fn copy<T>(rec: *const u8, off: usize, out: *mut T, n: usize) {
    // SAFETY: the caller's contract; byte copy, so no alignment is asked.
    unsafe { std::ptr::copy_nonoverlapping(rec.add(off), out.cast::<u8>(), n) };
}

/// Applies a state record's payload `rec` to `d`; false: the record is no state record.
///
/// # Safety
/// `rec` is the payload of a record of operation `opn`, 8-aligned as the streams are.
pub unsafe fn op_with(src: &mut impl Source, d: &mut DState, opn: u32, rec: *const c_void) -> bool {
    let a = rec.cast::<u8>();
    if d.inited == 0 {
        d.reset(stamp);
    }
    if opn != op::BIND_UBO && opn != op::BIND_UBO_SMALL {
        d.bind_gen = d.bind_gen.wrapping_add(1);
    }
    // SAFETY (all reads below): the caller's payload holds the fields of the operation's record; counts
    // are checked against the arrays before they index anything.
    unsafe {
        match opn {
            op::SET_TEX_POOL | op::SET_SAMP_POOL => {
                let tex = opn == op::SET_TEX_POOL;
                let (base, first) = src.pool_base(tex, rd::<*const c_void>(a, 0));
                if tex {
                    d.b.tex_base = base;
                    d.b.tex_first = first;
                } else {
                    d.b.samp_base = base;
                    d.b.samp_first = first;
                }
            }
            op::BIND_PROGRAM => {
                let prog: *const Prog = rd(a, 0);
                let stages: u32 = rd(a, 8);
                if stages & COMPUTE_BIT != 0 {
                    d.cprog = prog;
                }
                let mut m = stages;
                if !prog.is_null() && m & 1 != 0 {
                    let ps = src.prog_ps(prog).filter(|p| p.bad & BAD_MISSING == 0);
                    let has_vs = ps.is_some_and(|p| !p.sh[0].is_null() || p.bad & 1 != 0);
                    m = bindprog_mask(m, true, ps.is_some(), has_vs);
                }
                // stage 5 is compute, bound above
                for st in (0..NSTAGE).filter(|&st| st != 5) {
                    if m >> st & 1 != 0 {
                        d.bst[st] = prog;
                    }
                }
            }
            op::BIND_STATE => match rd::<i32>(a, 0) {
                0 => {
                    let w: u64 = rd(a, 4);
                    d.blend[(w & 7) as usize].w = w;
                }
                1 => copy(a, 4, std::ptr::addr_of_mut!(d.color), size_of_val(&d.color)),
                2 => copy(a, 4, std::ptr::addr_of_mut!(d.chmask), size_of_val(&d.chmask)),
                3 => copy(a, 4, std::ptr::addr_of_mut!(d.ms), size_of_val(&d.ms)),
                4 => copy(a, 4, std::ptr::addr_of_mut!(d.poly), size_of_val(&d.poly)),
                5 => copy(a, 4, std::ptr::addr_of_mut!(d.ds), size_of_val(&d.ds)),
                _ => {}
            },
            op::BIND_VATTR => {
                d.s_vfmt = stamp();
                let (first, n): (i32, i32) = (rd(a, 0), rd(a, 4));
                // The bind replaces the whole attribute state: inputs past its count read the default.
                if in16(first, n) {
                    std::ptr::write_bytes(d.attr.as_mut_ptr(), 0, d.attr.len());
                    d.nattr = 0;
                    copy(a, 8, d.attr.as_mut_ptr().add(first as usize), 4 * n as usize);
                    d.nattr = d.nattr.max(first + n);
                }
            }
            op::BIND_VSTREAM => {
                d.s_vfmt = stamp();
                let (first, n): (i32, i32) = (rd(a, 0), rd(a, 4));
                if in16(first, n) {
                    copy(a, 8, d.stream.as_mut_ptr().add(first as usize), 8 * n as usize);
                    d.nstream = d.nstream.max(first + n);
                }
            }
            op::BIND_VBUF | op::BIND_VBUF1 => {
                let mut tmp = rec::BindVbuf::default();
                let b = rec::vbuf_rec(opn, a, &mut tmp);
                d.s_vbuf = stamp();
                if in16(b.first, b.n) {
                    for k in 0..b.n as usize {
                        d.vbuf[b.first as usize + k] = Range { addr: b.r[k].address, size: b.r[k].size };
                    }
                }
            }
            op::BIND_UBO | op::BIND_UBO_SMALL => {
                let mut tmp = rec::BindBuf::default();
                let b = rec::bind_buf_rec(opn, a, &mut tmp);
                if let (Some(st), 0..16) = (stage(b.stage), b.index) {
                    d.ubo_dirty[st] |= 1 << b.index;
                    d.b.ubo[st][b.index as usize] = Range { addr: b.addr, size: b.size };
                }
            }
            op::BIND_SSBO => {
                let b: rec::BindBuf = rd(a, 0);
                if let (Some(st), 0..16) = (stage(b.stage), b.index) {
                    d.b.ssbo[st][b.index as usize] = Range { addr: b.addr, size: b.size };
                    d.s_ssbo[st] = stamp();
                }
            }
            op::BIND_TEX | op::BIND_TEX1 => {
                let mut tmp = rec::BindHandles::default();
                let b = rec::bind_rec(opn, a, &mut tmp);
                if !(0..=32).contains(&b.n) {
                    vred_once!("texture bind record with count {}: overwritten after recording", b.n);
                    return true;
                }
                let n = b.n as usize;
                let mut h = [0u64; 32];
                for k in 0..n {
                    h[k] = b.h[k];
                }
                if b.defer != 0 && b.src != 0 && n != 0 {
                    // the handles as memory holds them now; a word that cannot be read keeps the record's
                    let mut w = [0u32; 32];
                    if src.cpu_read_gpu(b.src, &mut w[..n]) || src.mem_read(b.src, &mut w[..n]) {
                        for k in 0..n {
                            h[k] = u64::from(w[k]);
                        }
                    } else {
                        for k in 0..n {
                            if src.mem_read(b.src.wrapping_add(4 * k as u64), &mut w[k..=k]) {
                                h[k] = u64::from(w[k]);
                            }
                        }
                    }
                }
                if let Some(st) = stage(b.stage) {
                    if b.first >= 0 && i64::from(b.first) + n as i64 <= NTEX as i64 {
                        let f = b.first as usize;
                        d.b.tex[st][f..f + n].copy_from_slice(&h[..n]);
                        d.s_tex[st] = stamp();
                    }
                }
            }
            op::BIND_SAMP | op::BIND_IMG => {
                let (st, first, n): (i32, i32, i32) = (rd(a, 0), rd(a, 4), rd(a, 8));
                let max = if opn == op::BIND_SAMP { 128 } else { 32 };
                if let Some(st) = stage(st) {
                    if first >= 0 && n >= 0 && i64::from(first) + i64::from(n) <= max {
                        let to: *mut u64 = if opn == op::BIND_SAMP { d.b.samp[st].as_mut_ptr() } else { d.b.img[st].as_mut_ptr() };
                        copy(a, 24, to.add(first as usize), 8 * n as usize);
                        d.s_tex[st] = stamp();
                    }
                }
            }
            op::STENCIL => {
                let b: rec::Stencil = rd(a, 0);
                for f in 0..2 {
                    if b.face & (1 << f) != 0 {
                        match b.which {
                            0 => d.st_vmask[f] = b.value_mask as u32,
                            1 => d.st_wmask[f] = b.mask as u32,
                            _ => d.st_ref[f] = b.ref_ as u32,
                        }
                    }
                }
            }
            op::POLY_OFFSET => d.po = rd(a, 0),
            op::VIEWPORTS => {
                let (first, n): (i32, i32) = (rd(a, 0), rd(a, 4));
                // entries past the array are cut, not refused
                let lo = (-i64::from(first)).max(0);
                let hi = i64::from(n).min(16 - i64::from(first)).min(16);
                for i in lo..hi {
                    d.vp[(i64::from(first) + i) as usize] = rd(a, 8 + 24 * i as usize);
                }
                d.has_vp = 1;
            }
            op::DEPTH_RANGE => d.dr = [rd(a, 0), rd(a, 4)],
            op::DEPTH_CLAMP => d.depth_clamp = rd(a, 0),
            op::VP_SWIZZLE => {
                let (first, n): (i32, i32) = (rd(a, 0), rd(a, 4));
                if first >= 0 && n >= 0 && i64::from(first) + i64::from(n) <= 16 {
                    copy(a, 8, d.vp_sw.as_mut_ptr().add(first as usize), 4 * n as usize);
                }
            }
            op::BLEND_COLOR => d.blend_color = rd(a, 0),
            op::ALPHA_REF => d.alpha_ref = rd(a, 0),
            op::PUSH_CONST => {
                let compute: u16 = rd(a, 0);
                let offset: u16 = rd(a, 2);
                let size: u32 = rd(a, 4);
                if u32::from(offset).wrapping_add(size) <= PUSH_SIZE && size <= PUSH_SIZE {
                    let block = &mut d.b.push[usize::from(compute != 0)];
                    copy(a, 8, block.as_mut_ptr().add(usize::from(offset)), size as usize);
                    d.s_push = stamp();
                }
            }
            op::PRIM_RESTART => d.restart = rd(a, 0),
            op::RAST_DISCARD => d.rast_discard = rd(a, 0),
            _ => return false,
        }
    }
    true
}

/// `vka_state_op`, on the replay thread.
///
/// # Safety
/// As [`op_with`]; no borrow of the replay's state is held.
#[cfg(all(target_os = "android", not(test)))]
pub unsafe fn op(d: &mut DState, opn: u32, rec: *const c_void) -> bool {
    // SAFETY: the caller's contract.
    unsafe { op_with(&mut super::live::Live, d, opn, rec) }
}

#[cfg(test)]
mod tests;
