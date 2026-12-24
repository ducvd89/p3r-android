//! The binding walker of the NVN-to-Vulkan replay: what each binding record of a shader entry is filled
//! from, given the NVN state a draw or dispatch sees. No Vulkan: vka_draw.c turns the answers into
//! descriptors. The C callers see it through `vka_bind.h`.
//!
//! It runs for every stage of every draw and dispatch: it allocates nothing and reads guest memory only
//! through the caller's `rd`.
//!
//! Handles. A combined handle is texture ID (low 20 bits) and sampler ID (high 12) inside the pool the
//! queue selected: the pool's base is added only after a field is taken out. A small pool's reserved IDs
//! (below `tex_first` / `samp_first`) have no host entry and read as none: base + ID would land in the
//! previous pool's range.

use super::shader_lib::{Bind, Entry};
use std::ffi::{c_char, c_int, c_void};
use std::fmt::{self, Write};
use std::mem::{MaybeUninit, offset_of, size_of};

// Numbers of nvn/dmsh_abi.h: the driver constant buffers c0 and c2, and the pushed bank
const DRV_SIZE: usize = 0xA00;
const PUSH_BANK: c_int = 24;
const PUSH_SIZE: usize = 0x100;
const SEPTEX_SLOT0: usize = 128;
const C2_ROW: usize = 8;
const C2_TEX: usize = 0x20;
const C2_TEX_SLOTS: usize = 41;
const C2_IMG: usize = 0x120;
const C2_IMG_SLOTS: usize = 8;
const C2_SEPTEX: usize = 0x168;
const C2_SAMP: usize = 0x568;
const C2_SEP_SLOTS: usize = 128;
const C0_ROW: usize = 0x10;
const C0_SSBO_SLOTS: usize = 16;
const C0_SSBO_VS: usize = 0x110;
const C0_SSBO_CS: usize = 0x310;
const C0_SSBO_GS: usize = 0x410;
const C0_SSBO_PS: usize = 0x510;
const C0_SSBO_TS: usize = 0x670;
const C0_SSBO_MS: usize = 0x770;
const C0_DISPATCH: usize = 0x200;
const C0_DISPATCH_NVN2: usize = 4;
const C0_CS_UBO: usize = 0x210;
const C0_CS_UBO_SLOTS: usize = 16;
const C0_POINT_SIZE: usize = 0x610;
const C0_SAMPLE_TABLE: usize = 0x620;
const C0_SAMPLE_INFO: usize = 0x630;
const C0_BASE_INSTANCE: usize = 0x644;

// nvn/dmsh_abi_vk.h: binding kinds, flags, the pools' descriptor set
const KIND_CBUF: u8 = 1;
const KIND_C1: u8 = 2;
const KIND_DRVCB: u8 = 3;
const KIND_SUPPORT: u8 = 4;
const KIND_SBUF: u8 = 5;
const KIND_SBUF_UBO: u8 = 6;
const KIND_UBO_PTR: u8 = 7;
const KIND_TEX: u8 = 8;
const KIND_TBUF: u8 = 9;
const KIND_IMG: u8 = 10;
const KIND_SAMP: u8 = 11;
const KIND_SAMP_TEX: u8 = 12;
const KIND_SAMP_ID: u8 = 13;
const KIND_TEX_UBO: u8 = 14;
const KIND_SAMP_UBO: u8 = 15;
const KIND_TEX_C2A: u8 = 16;
const KIND_SAMP_C2A: u8 = 17;
const KIND_TEX_POOL: u8 = 18;
const KIND_SAMP_POOL: u8 = 19;
const KIND_GMEM_MAP: u8 = 20;
const KIND_GMEM_LOG: u8 = 21;
const KIND_SHARED_SPILL: u8 = 22;
const KIND_TEX_DYN: u8 = 23;
const KIND_SAMP_DYN: u8 = 24;
const KIND_IMG_UBO: u8 = 25;
const KIND_UNKNOWN: u8 = 255;
const BF_NOSLOT: u8 = 8;
const BF_SAMP_RAW: u8 = 16;
const SET_POOL: u8 = 1;

// VkDescriptorType
const DESC_UNIFORM_TEXEL_BUFFER: u8 = 4;
const DESC_STORAGE_BUFFER: u8 = 7;

// vka_bind.h
/// NVN stages: 0 vertex, 1 fragment, 2 geometry, 3 and 4 tessellation, 5 compute, 6 task, 7 mesh.
pub const NSTAGE: usize = 8;
/// Texture slots of a stage: combined 0-127, separate 128-255.
pub const NTEX: usize = SEPTEX_SLOT0 + C2_SEP_SLOTS;
/// `vka_res.what`.
pub mod what {
    /// Nothing bound: a null descriptor, or a placeholder of the record's dim.
    pub const NULL: u8 = 0;
    /// Guest memory [addr, addr + size); size 0: to the end of its placed chunk.
    pub const BUF: u8 = 1;
    /// The shader's own c1 bytes.
    pub const C1: u8 = 2;
    pub const SUPPORT: u8 = 3;
    /// A driver constant buffer the replay fills (`vka_drv_fill`).
    pub const DRV: u8 = 4;
    /// Texture `tid` (0 none) with sampler `sid` (0 none), through a view of shape `dim`.
    pub const TEX: u8 = 5;
    /// Storage image of texture `tid`.
    pub const IMG: u8 = 6;
    /// Buffer texture of texture `tid`.
    pub const TBUF: u8 = 7;
    /// The guest to device address table of raw global memory.
    pub const GMEM_MAP: u8 = 8;
    /// That memory's write log.
    pub const GMEM_LOG: u8 = 9;
    /// A compute program's shared memory past the device's limit; size: one workgroup's slice.
    pub const SHARED_SPILL: u8 = 10;
}
/// `vka_res.flags`: an element of a dynamic handle array (most hold nothing the shader reads).
const RF_DYN: u8 = 0x80;
/// `dmsh_vk_bind.flags` of a record `vka_tabpool_record` rewrote.
const BF_TABPOOL: u8 = 0x40;
/// `*uses_pool`: the shader reads set 1.
const POOL_READS: c_int = 1;
/// `*uses_pool`: it has dynamic handle arrays, so c2 holds slot indices.
const POOL_DYN: c_int = 2;
const WALK_REFUSE: c_int = -1;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Range {
    pub addr: u64,
    pub size: u64,
}

/// `vka_bstate`: what the draw path keeps of the NVN bindings, by NVN stage. Handles are the guest's.
#[repr(C)]
pub struct BindState {
    pub ubo: [[Range; 16]; NSTAGE],
    pub ssbo: [[Range; 16]; NSTAGE],
    pub tex: [[u64; NTEX]; NSTAGE],
    pub samp: [[u64; 128]; NSTAGE],
    pub img: [[u64; 32]; NSTAGE],
    /// Pushed constants: graphics, compute.
    pub push: [[u8; PUSH_SIZE]; 2],
    pub tex_base: i32,
    pub samp_base: i32,
    pub tex_first: i32,
    pub samp_first: i32,
    pub base_instance: u32,
    pub dispatch: [u32; 3],
    pub nvn2: u32,
    pub samples: u32,
}

/// `vka_res`: what one descriptor is filled from.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Res {
    pub what: u8,
    pub desc: u8,
    pub flags: u8,
    pub dim: u8,
    pub binding: u16,
    pub elem: u16,
    pub bank: i16,
    pub tid: i32,
    pub sid: i32,
    pub addr: u64,
    pub size: u64,
}

const _: () = {
    assert!(size_of::<Range>() == 16);
    assert!(offset_of!(BindState, ssbo) == 2048);
    assert!(offset_of!(BindState, tex) == 4096);
    assert!(offset_of!(BindState, samp) == 20480);
    assert!(offset_of!(BindState, img) == 28672);
    assert!(offset_of!(BindState, push) == 30720);
    assert!(offset_of!(BindState, tex_base) == 31232);
    assert!(offset_of!(BindState, dispatch) == 31252);
    assert!(offset_of!(BindState, samples) == 31268);
    assert!(size_of::<BindState>() == 31272);
    assert!(offset_of!(Res, binding) == 4);
    assert!(offset_of!(Res, bank) == 8);
    assert!(offset_of!(Res, tid) == 12);
    assert!(offset_of!(Res, addr) == 24);
    assert!(size_of::<Res>() == 40);
    assert!(C2_TEX + C2_ROW * C2_TEX_SLOTS == C2_SEPTEX && C2_SEPTEX + C2_ROW * C2_SEP_SLOTS == C2_SAMP);
    assert!(C2_SAMP + C2_ROW * C2_SEP_SLOTS <= DRV_SIZE);
};

/// `vka_read_fn`: reads guest memory, 1 when it could.
pub type ReadFn = Option<unsafe extern "C" fn(*mut c_void, u64, *mut c_void, usize) -> c_int>;

/// The handle of a combined texture slot. Past slot 31 a slot shares its word with an image slot, and
/// a bound image wins.
fn tex_slot(s: &BindState, st: usize, reg: u32) -> u64 {
    let reg = reg as usize;
    if (32..32 + C2_IMG_SLOTS).contains(&reg) && s.img[st][reg - 32] != 0 {
        s.img[st][reg - 32]
    } else if reg < NTEX {
        s.tex[st][reg]
    } else {
        0
    }
}

/// The handle the driver's c2 holds at byte `off` for a stage.
fn c2_handle(s: &BindState, st: usize, off: u32) -> u64 {
    let off = off as usize;
    let row = |base: usize, end: usize| (base..end).contains(&off).then(|| off - base).filter(|d| d % C2_ROW == 0).map(|d| d / C2_ROW);
    if let Some(r) = row(C2_TEX, C2_SEPTEX) {
        tex_slot(s, st, r as u32)
    } else if let Some(r) = row(C2_SEPTEX, C2_SAMP) {
        s.tex[st][SEPTEX_SLOT0 + r]
    } else if let Some(r) = row(C2_SAMP, C2_SAMP + C2_ROW * C2_SEP_SLOTS) {
        s.samp[st][r]
    } else {
        0
    }
}

/// The host's texture ID of a handle, 0 for none.
fn tex_id(s: &BindState, handle: u32) -> i32 {
    let t = (handle & 0xfffff) as i32;
    if t != 0 && t >= s.tex_first { t.wrapping_add(s.tex_base) } else { 0 }
}

/// The host's sampler ID of a pool-local one.
fn samp_host(s: &BindState, id: i32) -> i32 {
    if id != 0 && id >= s.samp_first { id.wrapping_add(s.samp_base) } else { 0 }
}

/// The host's sampler ID of a combined handle.
fn samp_id(s: &BindState, handle: u32) -> i32 {
    samp_host(s, (handle >> 20) as i32)
}

/// Element `k`'s byte offset past the base of an array of 64-bit handles in a uniform buffer; `step`
/// is the record's size when the array is read by record.
fn elem_off(b: &Bind, k: u32) -> u32 {
    if b.count > 1 { u32::from(if b.step != 0 { b.step } else { 8 }).wrapping_mul(k) } else { 0 }
}

/// One stage's view of the state, with the caller's way to read guest memory.
struct Stage<'a> {
    s: &'a BindState,
    st: usize,
    rd: ReadFn,
    ctx: *mut c_void,
}

impl Stage<'_> {
    /// `n` (4 or 8) bytes at `off` of uniform slot `reg`; 0 when there is nothing to read.
    #[inline(always)]
    fn ubo_word(&self, reg: i32, off: u32, n: u32) -> u64 {
        let (Some(u), Some(rd)) = (usize::try_from(reg).ok().and_then(|r| self.s.ubo[self.st].get(r)), self.rd) else { return 0 };
        if u.addr == 0 || (u.size != 0 && u64::from(off.wrapping_add(n)) > u.size) {
            return 0;
        }
        let mut v = 0u64;
        // SAFETY: the caller's reader, writing at most 8 bytes into `v`.
        let ok = unsafe { rd(self.ctx, u.addr.wrapping_add(off.into()), (&raw mut v).cast(), n as usize) };
        if ok != 0 { v } else { 0 }
    }

    /// The sampler named by (`kind`, `sreg`, `soff`), for element `k` of record `b`: a combined image
    /// sampler's sampler half, or a sampler record's own fields.
    #[inline(always)]
    fn sampler(&self, b: &Bind, kind: u8, sreg: i16, soff: u16, k: u32) -> i32 {
        let s = self.s;
        let slot = usize::try_from(sreg).ok();
        match kind {
            KIND_SAMP_TEX => slot.and_then(|r| s.tex[self.st].get(r)).map_or(0, |&h| samp_id(s, h as u32)),
            KIND_SAMP => slot.and_then(|r| s.samp[self.st].get(r)).map_or(0, |&h| samp_id(s, h as u32)),
            // a constant of the shader: taken as it is
            KIND_SAMP_ID => i32::from(sreg).max(0),
            KIND_SAMP_UBO => {
                let w = self.ubo_word(sreg.into(), u32::from(soff).wrapping_add(elem_off(b, k)), 4) as u32;
                // handle type 2: the word is the sampler ID itself
                if b.flags & BF_SAMP_RAW != 0 { samp_host(s, (w & 0xfff) as i32) } else { samp_id(s, w) }
            }
            // the handle at c2 byte off + 8 k, ORed with the separate sampler word at soff
            KIND_SAMP_C2A => {
                let sw = if b.soff != 0xFFFF { c2_handle(s, self.st, b.soff.into()) } else { 0 };
                samp_id(s, (c2_handle(s, self.st, u32::from(b.off) + 8 * k) | sw) as u32)
            }
            _ => 0,
        }
    }

    /// The texture and sampler IDs of element `k` of a TEX, TEX_UBO or TEX_C2A record.
    #[inline(always)]
    fn texture(&self, b: &Bind, noslot: bool, k: u32) -> (i32, i32) {
        let s = self.s;
        let reg = i32::from(b.reg);
        let tid = match b.kind {
            KIND_TEX_C2A => tex_id(s, c2_handle(s, self.st, u32::from(b.off) + 8 * k) as u32),
            _ if noslot => 0,
            KIND_TEX_UBO => {
                let word = self.ubo_word(reg, u32::from(b.off).wrapping_add(elem_off(b, k)), 4) as u32;
                // A texture word and a sampler word in two uniform buffers are ORed into one handle by
                // the GPU, and the translator names "texture" and "sampler" from the order of the
                // compiler's OR. With the words the other way round, the texture word has no texture
                // field: OR both and split the result. Only then: the same handle type also covers
                // (tex & 0xFFFFF) | (samp & 0xFFF00000), which two full handles must keep reading as.
                if b.skind == KIND_SAMP_UBO && b.flags & BF_SAMP_RAW == 0 && word & 0xfffff == 0 {
                    let both = word | self.ubo_word(b.sreg.into(), u32::from(b.soff).wrapping_add(elem_off(b, k)), 4) as u32;
                    return (tex_id(s, both), samp_id(s, both));
                }
                tex_id(s, word)
            }
            _ => tex_id(s, tex_slot(s, self.st, reg as u32) as u32),
        };
        let sid = if tid != 0 && b.skind != 0 { self.sampler(b, b.skind, b.sreg, b.soff, k) } else { 0 };
        (tid, sid)
    }
}

/// `snprintf` into the caller's buffer.
struct CBuf {
    p: *mut u8,
    room: usize,
}

impl Write for CBuf {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let n = s.len().min(self.room);
        // SAFETY: `room` bytes are left before the one kept for the NUL.
        unsafe {
            std::ptr::copy_nonoverlapping(s.as_ptr(), self.p, n);
            self.p = self.p.add(n);
        }
        self.room -= n;
        Ok(())
    }
}

/// # Safety
/// `why` is null or writable for `whyn` bytes.
#[cold]
unsafe fn refuse(why: *mut c_char, whyn: usize, what: fmt::Arguments) -> c_int {
    if !why.is_null() && whyn != 0 {
        let mut out = CBuf { p: why.cast(), room: whyn - 1 };
        let _ = out.write_fmt(what);
        *out.p = 0;
    }
    WALK_REFUSE
}

unsafe fn mark(uses_pool: *mut c_int, bit: c_int) {
    if !uses_pool.is_null() {
        *uses_pool |= bit;
    }
}

/// Walks one stage's binding records (`e.bind_count` of them from `binds`). Writes at most `max`
/// answers to `out` and returns their count, or `VKA_WALK_REFUSE` with `why` set when the draw cannot
/// run correctly. `ssbo_align` (the library's): storage buffers of global memory are bound at their
/// address rounded down to it, the range grown by the difference, which the shader adds back; 0 (an
/// older library): at the exact address, and one off the device's `dev_align` refuses the draw.
///
/// # Safety
/// The pointers are what `vka_bind.h` says; `out` is writable for `max` records.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_walk(
    s: *const BindState,
    nvn_stage: c_int,
    e: *const Entry,
    binds: *const Bind,
    ssbo_align: u32,
    dev_align: u64,
    rd: ReadFn,
    rd_ctx: *mut c_void,
    out: *mut Res,
    max: c_int,
    uses_pool: *mut c_int,
    why: *mut c_char,
    whyn: usize,
) -> c_int {
    if !(0..NSTAGE as c_int).contains(&nvn_stage) {
        return refuse(why, whyn, format_args!("NVN stage {nvn_stage}"));
    }
    let stage = Stage { s: &*s, st: nvn_stage as usize, rd, ctx: rd_ctx };
    let (s, st) = (stage.s, stage.st);
    let mut n = 0;
    for i in 0..usize::from((*e).bind_count) {
        let b = &*binds.add(i);
        if b.kind == KIND_UNKNOWN {
            return refuse(why, whyn, format_args!("binding {} has no placed kind", b.binding));
        }
        if b.set == SET_POOL || b.kind == KIND_TEX_POOL || b.kind == KIND_SAMP_POOL {
            mark(uses_pool, POOL_READS);
            continue;
        }
        let reg = i32::from(b.reg);
        let noslot = b.flags & BF_NOSLOT != 0 || reg < 0;
        let slot = (!noslot).then_some(reg as usize);
        for k in 0..u32::from(b.count.max(1)) {
            if n >= max {
                return refuse(why, whyn, format_args!("more than {max} descriptors"));
            }
            // plain locals, not a `Res` being filled in: built in memory, the record costs a stall a copy
            let (mut what, mut flags, mut bank, mut tid, mut sid, mut addr, mut size) = (what::NULL, b.flags, 0, 0, 0, 0, 0);
            macro_rules! buf {
                ($range:expr) => {
                    if let Some(u) = $range
                        && u.addr != 0
                    {
                        (what, addr, size) = (what::BUF, u.addr, u.size);
                    }
                };
            }
            macro_rules! tex {
                ($kind:expr, $id:expr) => {
                    let id = $id;
                    if id != 0 {
                        (what, tid) = ($kind, id);
                    }
                };
            }
            match b.kind {
                KIND_CBUF => {
                    buf!(slot.and_then(|g| s.ubo[st].get(g)));
                }
                KIND_C1 => what = what::C1,
                KIND_SUPPORT => what = what::SUPPORT,
                KIND_DRVCB => (what, bank) = (what::DRV, b.reg),
                KIND_SBUF => {
                    buf!(slot.and_then(|g| s.ssbo[st].get(g)));
                }
                KIND_UBO_PTR => {
                    buf!(slot.and_then(|g| s.ubo[st].get(g)));
                }
                KIND_SBUF_UBO => {
                    let found = if noslot { 0 } else { stage.ubo_word(reg, b.off.into(), 8) };
                    // the size is not known: to the end of the chunk
                    buf!(Some(&Range { addr: found, size: 0 }));
                }
                KIND_TEX | KIND_TEX_UBO | KIND_TEX_C2A => {
                    let (texture, sampler) = stage.texture(b, noslot, k);
                    if texture != 0 {
                        (what, tid, sid) = (what::TEX, texture, sampler);
                    }
                }
                KIND_TBUF => {
                    tex!(what::TBUF, slot.map_or(0, |g| tex_id(s, tex_slot(s, st, g as u32) as u32)));
                }
                // a fallback array of dynamic handles: element k is slot k, since c2 holds slot
                // indices for such a shader (vka_drv_fill, VKA_POOL_DYN)
                KIND_TEX_DYN => {
                    mark(uses_pool, POOL_DYN);
                    let k = k as usize;
                    let handle = match k {
                        0..128 if s.tex[st][k] != 0 => s.tex[st][k],
                        0..128 => s.tex[st][SEPTEX_SLOT0 + k],
                        _ => 0,
                    };
                    flags |= RF_DYN;
                    let kind = if b.desc == DESC_UNIFORM_TEXEL_BUFFER { what::TBUF } else { what::TEX };
                    tex!(kind, tex_id(s, handle as u32));
                }
                KIND_SAMP_DYN => {
                    mark(uses_pool, POOL_DYN);
                    let k = k as usize;
                    let handle = match k {
                        0..128 if s.samp[st][k] != 0 => s.samp[st][k],
                        0..128 => s.tex[st][k],
                        _ => 0,
                    };
                    let sampler = samp_id(s, handle as u32);
                    if sampler != 0 {
                        (what, sid) = (what::TEX, sampler);
                    }
                }
                KIND_IMG => {
                    let handle = slot.and_then(|g| s.img[st].get(g)).copied().unwrap_or(0);
                    tex!(what::IMG, tex_id(s, handle as u32));
                }
                // the image handle the game keeps in its uniform buffer
                KIND_IMG_UBO => {
                    let word = if noslot { 0 } else { stage.ubo_word(reg, u32::from(b.off).wrapping_add(elem_off(b, k)), 4) };
                    tex!(what::IMG, tex_id(s, word as u32));
                }
                // a sampler on its own: its own fields name it
                KIND_SAMP | KIND_SAMP_TEX | KIND_SAMP_ID | KIND_SAMP_UBO | KIND_SAMP_C2A => {
                    let sampler = if noslot && b.kind != KIND_SAMP_C2A {
                        0
                    } else {
                        let soff = if b.kind == KIND_SAMP_C2A { b.soff } else { b.off };
                        stage.sampler(b, b.kind, b.reg, soff, k)
                    };
                    // its textures come from the pool (vka_shader.c tabpool)
                    if b.flags & BF_TABPOOL != 0 {
                        mark(uses_pool, POOL_READS);
                    }
                    if sampler != 0 {
                        (what, sid) = (what::TEX, sampler);
                    }
                }
                KIND_GMEM_MAP => what = what::GMEM_MAP,
                KIND_GMEM_LOG => what = what::GMEM_LOG,
                KIND_SHARED_SPILL => {
                    if b.bytes == 0 || b.bytes % 4 != 0 {
                        let text = format_args!("binding {}: shared memory spill of {} bytes a slice", b.binding, b.bytes);
                        return refuse(why, whyn, text);
                    }
                    (what, size) = (what::SHARED_SPILL, b.bytes.into());
                }
                _ => return refuse(why, whyn, format_args!("binding {}: kind {}", b.binding, b.kind)),
            }
            if what == what::BUF && b.desc == DESC_STORAGE_BUFFER {
                if ssbo_align != 0 {
                    let d = addr & u64::from(ssbo_align - 1);
                    addr -= d;
                    if size != 0 {
                        size = size.wrapping_add(d);
                    }
                } else if dev_align != 0 && addr & (dev_align - 1) != 0 {
                    let text = format_args!(
                        "storage buffer (binding {}, slot {reg}) at {addr:#x} is not {dev_align}-byte aligned (a library built before ssbo_align)",
                        b.binding
                    );
                    return refuse(why, whyn, text);
                }
            }
            let (desc, dim, binding, elem) = (b.desc, b.dim, b.binding, k as u16);
            out.add(n as usize).write(Res { what, desc, flags, dim, binding, elem, bank, tid, sid, addr, size });
            n += 1;
        }
    }
    n
}

/// The texture IDs in the tables the library's records hold, each table once however many records (one
/// per sampler) read it; `*dim` the first such record's shape. Returns how many, at most `max`.
///
/// # Safety
/// As `vka_walk`; `ids` is writable for `max` values, `dim` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_tabpool_ids(
    s: *const BindState,
    nvn_stage: c_int,
    e: *const Entry,
    binds: *const Bind,
    rd: ReadFn,
    rd_ctx: *mut c_void,
    ids: *mut c_int,
    max: c_int,
    dim: *mut u8,
) -> c_int {
    if !(0..NSTAGE as c_int).contains(&nvn_stage) {
        return 0;
    }
    let stage = Stage { s: &*s, st: nvn_stage as usize, rd, ctx: rd_ctx };
    let mut n = 0;
    let add = |n: &mut c_int, handle: u32| {
        let tid = tex_id(stage.s, handle);
        if tid != 0 {
            ids.add(*n as usize).write(tid);
            *n += 1;
        }
    };
    let same_table = |a: &Bind, b: &Bind| a.flags & BF_TABPOOL != 0 && a.step == b.step && a.bytes & 0xffff == b.bytes & 0xffff;
    for i in 0..usize::from((*e).bind_count) {
        let b = &*binds.add(i);
        if b.flags & BF_TABPOOL == 0 || b.step == 0 || (0..i).any(|j| same_table(&*binds.add(j), b)) {
            continue;
        }
        if n == 0 && !dim.is_null() {
            *dim = b.dim;
        }
        let reg = i32::from(b.step) - 1;
        let (base, mut count) = (b.bytes & 0xffff, b.bytes >> 16);
        let Some(u) = stage.s.ubo[stage.st].get(reg as usize) else { continue };
        let Some(read) = rd else { continue };
        if u.addr == 0 || count == 0 {
            continue;
        }
        if u.size != 0 {
            if u64::from(base) + 4 > u.size {
                continue;
            }
            count = u64::from(count).min((u.size - u64::from(base) - 4) / 8 + 1) as u32;
        }
        // the table is read 64 entries at a time; where that fails, entry by entry
        let mut chunk_bytes = [MaybeUninit::<u8>::uninit(); 64 * 8];
        let mut k0 = 0;
        while k0 < count && n < max {
            let chunk = (count - k0).min(64);
            let at = base + 8 * k0;
            let span = 8 * (chunk as usize - 1) + 4;
            if read(rd_ctx, u.addr.wrapping_add(at.into()), chunk_bytes.as_mut_ptr().cast(), span) != 0 {
                for m in 0..chunk as usize {
                    if n >= max {
                        break;
                    }
                    // SAFETY: the reader filled `span` bytes, which entry m's 4 lie in.
                    add(&mut n, chunk_bytes.as_ptr().add(8 * m).cast::<u32>().read_unaligned());
                }
            } else {
                for m in 0..chunk {
                    if n >= max {
                        break;
                    }
                    add(&mut n, stage.ubo_word(reg, at + 8 * m, 4) as u32);
                }
            }
            k0 += chunk;
        }
    }
    n
}

fn put<const N: usize>(d: &mut [u8], at: usize, v: [u8; N]) {
    d[at..at + N].copy_from_slice(&v);
}

/// The pixel stage's sample table: one byte per sample, x in the low nibble and y in the high one in
/// 1/16 pixel, at Vulkan's standard sample locations; then the index words.
fn sample_rows(d: &mut [u8; DRV_SIZE], samples: u32) {
    const POS: [[u8; 16]; 5] = {
        const fn row(v: &[u8]) -> [u8; 16] {
            let mut r = [0; 16];
            let mut i = 0;
            while i < v.len() {
                r[i] = v[i];
                i += 1;
            }
            r
        }
        [
            row(&[0x88]),
            row(&[0xCC, 0x44]),
            row(&[0x26, 0x6E, 0xA2, 0xEA]),
            row(&[0x59, 0xB7, 0x9D, 0x35, 0xD3, 0x71, 0xFB, 0x1F]),
            [0x99, 0x57, 0xA5, 0x7C, 0x63, 0xDA, 0xBD, 0x3B, 0xE6, 0x18, 0x24, 0xC2, 0x80, 0x4F, 0xFE, 0x01],
        ]
    };
    let samples = if (1..=16).contains(&samples) && samples.is_power_of_two() { samples } else { 1 };
    let log2 = samples.trailing_zeros();
    put(d, C0_SAMPLE_TABLE, POS[log2 as usize]);
    for (i, w) in [samples - 1, log2, 0, 0].into_iter().enumerate() {
        put(d, C0_SAMPLE_INFO + 4 * i, w.to_le_bytes());
    }
}

/// An address and a 32-bit size, as c0's buffer tables hold them.
fn table_row(d: &mut [u8; DRV_SIZE], at: usize, range: &Range) {
    put(d, at, range.addr.to_le_bytes());
    put(d, at + 8, (range.size as u32).to_le_bytes());
}

/// c0, the stage's driver segment: buffer tables and draw or dispatch values.
fn fill_c0(s: &BindState, st: usize, d: &mut [u8; DRV_SIZE]) {
    let ssbo = match st {
        0 => Some(C0_SSBO_VS),
        1 => Some(C0_SSBO_PS),
        2 => Some(C0_SSBO_GS),
        5 => Some(C0_SSBO_CS),
        6 => Some(C0_SSBO_TS),
        7 => Some(C0_SSBO_MS),
        _ => None,
    };
    if let Some(base) = ssbo {
        for r in 0..C0_SSBO_SLOTS {
            table_row(d, base + C0_ROW * r, &s.ssbo[st][r]);
        }
    }
    if st != 5 {
        // the largest point size, to which a shader-written gl_PointSize is clamped
        put(d, C0_POINT_SIZE, 2047.0f32.to_le_bytes());
        put(d, C0_BASE_INSTANCE, s.base_instance.to_le_bytes());
    }
    if st == 1 {
        sample_rows(d, s.samples);
    }
    if st == 5 {
        for (i, groups) in s.dispatch.iter().enumerate() {
            put(d, C0_DISPATCH + 4 * i, groups.to_le_bytes());
            // NVN2's compute also reads the counts at c0 + 4, below the per-shader layout
            if s.nvn2 != 0 {
                put(d, C0_DISPATCH_NVN2 + 4 * i, groups.to_le_bytes());
            }
        }
        for r in 0..C0_CS_UBO_SLOTS {
            table_row(d, C0_CS_UBO + C0_ROW * r, &s.ubo[5][r]);
        }
    }
}

/// c2, the handle tables. A shader that reads the pools indexes them with the bound pool's own IDs, so
/// the handles are as the game bound them, without the bases; one with dynamic handle arrays gets slot
/// indices instead.
fn fill_c2(s: &BindState, st: usize, dynamic: bool, d: &mut [u8; DRV_SIZE]) {
    let (tex, img, samp) = (&s.tex[st], &s.img[st], &s.samp[st]);
    let mut word = |at: usize, v: u32| put(d, at, v.to_le_bytes());
    for r in 0..C2_IMG_SLOTS {
        word(C2_IMG + C2_ROW * r, img[r] as u32);
    }
    for r in 0..C2_TEX_SLOTS {
        let h = tex[r];
        // a combined slot past 31 is written when it is bound and the image slot it shares is not
        if r >= 32 && (h == 0 || (r - 32 < C2_IMG_SLOTS && img[r - 32] != 0)) {
            continue;
        }
        let v = if !dynamic {
            h as u32
        } else if h == 0 {
            0
        } else {
            r as u32 | if h >> 20 != 0 { (r as u32) << 20 } else { 0 }
        };
        word(C2_TEX + C2_ROW * r, v);
    }
    for r in 0..C2_SEP_SLOTS {
        let h = tex[SEPTEX_SLOT0 + r];
        let v = if !dynamic { h as u32 } else if h != 0 { r as u32 } else { 0 };
        word(C2_SEPTEX + C2_ROW * r, v);
        let h = samp[r];
        let v = if !dynamic { h as u32 } else if h != 0 { (r as u32) << 20 } else { 0 };
        word(C2_SAMP + C2_ROW * r, v);
    }
}

/// The bytes of a driver segment: c0, c2, or the pushed constants' bank.
#[unsafe(no_mangle)]
pub extern "C" fn vka_drv_size(bank: c_int) -> usize {
    if bank == PUSH_BANK { PUSH_SIZE } else { DRV_SIZE }
}

/// Fills driver segment `bank` as the GPU's driver would. `pool`: the `*uses_pool` bits of the walk.
///
/// # Safety
/// `s` is the state, `d` is writable for `vka_drv_size(bank)` bytes, `nvn_stage` is a stage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_drv_fill(s: *const BindState, nvn_stage: c_int, bank: c_int, pool: c_int, d: *mut u8) {
    let s = &*s;
    let st = nvn_stage as usize;
    if bank == PUSH_BANK {
        std::ptr::copy_nonoverlapping(s.push[usize::from(st == 5)].as_ptr(), d, PUSH_SIZE);
        return;
    }
    std::ptr::write_bytes(d, 0, DRV_SIZE);
    let d = &mut *d.cast::<[u8; DRV_SIZE]>();
    match bank {
        0 => fill_c0(s, st, d),
        2 => fill_c2(s, st, pool & POOL_DYN != 0, d),
        _ => {}
    }
}

/// Ryujinx's support buffer: zeros (the alpha test reference is word 0) and every render scale 1.0.
///
/// # Safety
/// `d` is writable for `n` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_support_fill(d: *mut u8, n: usize) {
    std::ptr::write_bytes(d, 0, n);
    let d = std::slice::from_raw_parts_mut(d, n);
    // render_scale[73], 16 bytes apart from byte 192
    for o in (192..192 + 16 * 73).step_by(16).take_while(|o| o + 4 <= n) {
        put(d, o, 1.0f32.to_le_bytes());
    }
}

#[cfg(test)]
mod tests;
