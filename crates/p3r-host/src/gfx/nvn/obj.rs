//! The NVN objects that live in the game's memory (`legacy/dm/gfx/nvn/nvn_obj.h`).
//!
//! This layer writes them and the replay reads them, so the layout is the C's: every field in the C's
//! order, at the C's offset. A packed state object's bit-fields are one integer field here with a getter
//! and, where the C wrote it, a setter named as the C's field;
//! the bit order is clang's little-endian one (the first field declared is the low bits).
//!
//! Sizes and offsets are asserted below and by the same numbers in `native/abi_check.c`.

use crate::gfx::tex_layout::{TexDesc, TexLayout};
use std::ffi::{c_int, c_void};
use std::mem::{offset_of, size_of};

/// `MAGIC(a, b, c, d)`: the four characters of an object's magic, little-endian.
pub const fn magic(a: u8, b: u8, c: u8, d: u8) -> u32 {
    a as u32 | (b as u32) << 8 | (c as u32) << 16 | (d as u32) << 24
}

/// `MAGIC('D', 'E', 'V', 0)`.
pub const MAGIC_DEV: u32 = magic(b'D', b'E', b'V', 0);
/// `MAGIC('P', 'O', 'O', 'L')`.
pub const MAGIC_POOL: u32 = magic(b'P', b'O', b'O', b'L');
/// `MAGIC('T', 'E', 'X', 0)`.
pub const MAGIC_TEX: u32 = magic(b'T', b'E', b'X', 0);
/// `MAGIC('S', 'M', 'P', 0)`.
pub const MAGIC_SAMP: u32 = magic(b'S', b'M', b'P', 0);
/// `MAGIC('P', 'R', 'O', 'G')`.
pub const MAGIC_PROG: u32 = magic(b'P', b'R', b'O', b'G');
/// `MAGIC('S', 'Y', 'N', 'C')`.
pub const MAGIC_SYNC: u32 = magic(b'S', b'Y', b'N', b'C');
/// `MAGIC('E', 'V', 'N', 'T')`.
pub const MAGIC_EV: u32 = magic(b'E', b'V', b'N', b'T');
/// `MAGIC('Q', 'U', 'E', 'U')`.
pub const MAGIC_QUEUE: u32 = magic(b'Q', b'U', b'E', b'U');
/// `MAGIC('W', 'I', 'N', 'D')`.
pub const MAGIC_WIN: u32 = magic(b'W', b'I', b'N', b'D');
/// `MAGIC('C', 'M', 'D', 'B')`.
pub const MAGIC_CMD: u32 = magic(b'C', b'M', b'D', b'B');
/// `MAGIC('B', 'U', 'F', 0)`.
pub const MAGIC_BUF: u32 = magic(b'B', b'U', b'F', 0);

// ---------- nvn.h's enums, the ones these objects and the setters below use ----------

/// `NVNwindowOriginMode`.
pub mod origin {
    use super::c_int;
    pub const LOWER_LEFT: c_int = 0x0;
    pub const UPPER_LEFT: c_int = 0x1;
}
/// `NVNmemoryPoolFlags`.
pub mod pool_flags {
    use super::c_int;
    pub const CPU_NO_ACCESS: c_int = 0x1;
    pub const CPU_UNCACHED: c_int = 0x2;
    pub const CPU_CACHED: c_int = 0x4;
    pub const GPU_NO_ACCESS: c_int = 0x8;
    pub const GPU_UNCACHED: c_int = 0x10;
    pub const GPU_CACHED: c_int = 0x20;
    pub const SHADER_CODE: c_int = 0x40;
    pub const COMPRESSIBLE: c_int = 0x80;
    pub const PHYSICAL: c_int = 0x100;
    pub const VIRTUAL: c_int = 0x200;
}
/// `NVNtextureSwizzle`.
pub mod swizzle {
    use super::c_int;
    pub const ZERO: c_int = 0x0;
    pub const ONE: c_int = 0x1;
    pub const R: c_int = 0x2;
    pub const G: c_int = 0x3;
    pub const B: c_int = 0x4;
    pub const A: c_int = 0x5;
}
/// `NVNtextureFlags`.
pub mod tex_flags {
    use super::c_int;
    pub const COMPRESSIBLE: c_int = 0x8;
    pub const LINEAR: c_int = 0x10;
    pub const LINEAR_RENDER_TARGET: c_int = 0x40;
    /// LINEAR or LINEAR_RENDER_TARGET.
    pub const FLAGS_LINEAR: c_int = LINEAR | LINEAR_RENDER_TARGET;
}
/// `NVNshaderStage`.
pub mod stage {
    use super::c_int;
    pub const VERTEX: c_int = 0x0;
    pub const FRAGMENT: c_int = 0x1;
    pub const GEOMETRY: c_int = 0x2;
    pub const TESS_CONTROL: c_int = 0x3;
    pub const TESS_EVALUATION: c_int = 0x4;
    pub const COMPUTE: c_int = 0x5;
}
/// `NVNeventSignalMode`.
pub mod signal_mode {
    pub const WRITE: u32 = 0x0;
    pub const ADD: u32 = 0x1;
}
/// `NVNeventWaitMode`.
pub mod wait_mode {
    pub const EQUAL: u32 = 0x0;
    pub const GEQUAL_WRAP: u32 = 0x1;
}
/// `NVNcounterType`.
pub mod counter {
    pub const TIMESTAMP: u64 = 0x0;
    pub const SAMPLES_PASSED: u64 = 0x1;
    pub const TIMESTAMP_TOP: u64 = 0x10;
}
/// `NVNsyncWaitResult`.
pub mod sync_wait {
    use super::c_int;
    pub const ALREADY_SIGNALED: c_int = 0x0;
    pub const CONDITION_SATISFIED: c_int = 0x1;
    pub const TIMEOUT_EXPIRED: c_int = 0x2;
    pub const FAILED: c_int = 0x3;
}
/// `NVNface`.
pub mod face {
    use super::c_int;
    pub const NONE: c_int = 0x0;
    pub const FRONT: c_int = 0x1;
    pub const BACK: c_int = 0x2;
    pub const FRONT_AND_BACK: c_int = 0x3;
}
/// `NVNfrontFace`.
pub mod front_face {
    use super::c_int;
    pub const CW: c_int = 0x0;
    pub const CCW: c_int = 0x1;
}
/// `NVNpolygonMode`.
pub mod polygon_mode {
    use super::c_int;
    pub const POINT: c_int = 0x0;
    pub const LINE: c_int = 0x1;
    pub const FILL: c_int = 0x2;
}
/// `NVNlogicOp`.
pub mod logic_op {
    use super::c_int;
    pub const COPY: c_int = 0x3;
}
/// `NVNalphaFunc`.
pub mod alpha_func {
    use super::c_int;
    pub const ALWAYS: c_int = 0x8;
}
/// `NVNblendFunc`.
pub mod blend_func {
    use super::c_int;
    pub const ZERO: c_int = 0x1;
    pub const ONE: c_int = 0x2;
    pub const SRC_COLOR: c_int = 0x3;
    pub const ONE_MINUS_SRC_COLOR: c_int = 0x4;
    pub const SRC_ALPHA: c_int = 0x5;
    pub const ONE_MINUS_SRC_ALPHA: c_int = 0x6;
    pub const DST_ALPHA: c_int = 0x7;
    pub const ONE_MINUS_DST_ALPHA: c_int = 0x8;
    pub const DST_COLOR: c_int = 0x9;
    pub const ONE_MINUS_DST_COLOR: c_int = 0xA;
    pub const SRC_ALPHA_SATURATE: c_int = 0xB;
    pub const SRC1_COLOR: c_int = 0x10;
    pub const ONE_MINUS_SRC1_COLOR: c_int = 0x11;
    pub const SRC1_ALPHA: c_int = 0x12;
    pub const ONE_MINUS_SRC1_ALPHA: c_int = 0x13;
    pub const CONSTANT_COLOR: c_int = 0x61;
    pub const ONE_MINUS_CONSTANT_COLOR: c_int = 0x62;
    pub const CONSTANT_ALPHA: c_int = 0x63;
    pub const ONE_MINUS_CONSTANT_ALPHA: c_int = 0x64;
}
/// `NVNblendEquation`.
pub mod blend_eq {
    use super::c_int;
    pub const ADD: c_int = 0x1;
    pub const SUB: c_int = 0x2;
    pub const REVERSE_SUB: c_int = 0x3;
    pub const MIN: c_int = 0x4;
    pub const MAX: c_int = 0x5;
}
/// `NVNblendAdvancedMode`.
pub mod blend_adv {
    use super::c_int;
    pub const NONE: c_int = 0x0;
    pub const ZERO: c_int = 0x5;
    pub const SRC: c_int = 0x6;
    pub const DST: c_int = 0x7;
    pub const SRC_OVER: c_int = 0x8;
    pub const DST_OVER: c_int = 0x9;
    pub const SRC_IN: c_int = 0xA;
    pub const DST_IN: c_int = 0xB;
    pub const SRC_OUT: c_int = 0xC;
    pub const DST_OUT: c_int = 0xD;
    pub const SRC_ATOP: c_int = 0xE;
    pub const DST_ATOP: c_int = 0xF;
    pub const XOR: c_int = 0x10;
    pub const PLUS: c_int = 0x11;
    pub const PLUS_CLAMPED: c_int = 0x12;
    pub const PLUS_CLAMPED_ALPHA: c_int = 0x13;
    pub const HSL_LUMINOSITY: c_int = 0x32;
}
/// `NVNdepthFunc`.
pub mod depth_func {
    use super::c_int;
    pub const NEVER: c_int = 0x1;
    pub const LESS: c_int = 0x2;
    pub const EQUAL: c_int = 0x3;
    pub const LEQUAL: c_int = 0x4;
    pub const GREATER: c_int = 0x5;
    pub const NOTEQUAL: c_int = 0x6;
    pub const GEQUAL: c_int = 0x7;
    pub const ALWAYS: c_int = 0x8;
}
/// `NVNstencilFunc`.
pub mod stencil_func {
    use super::c_int;
    pub const NEVER: c_int = 0x1;
    pub const LESS: c_int = 0x2;
    pub const EQUAL: c_int = 0x3;
    pub const LEQUAL: c_int = 0x4;
    pub const GREATER: c_int = 0x5;
    pub const NOTEQUAL: c_int = 0x6;
    pub const GEQUAL: c_int = 0x7;
    pub const ALWAYS: c_int = 0x8;
}
/// `NVNstencilOp`.
pub mod stencil_op {
    use super::c_int;
    pub const KEEP: c_int = 0x1;
    pub const ZERO: c_int = 0x2;
    pub const REPLACE: c_int = 0x3;
    pub const INCR: c_int = 0x4;
    pub const DECR: c_int = 0x5;
    pub const INVERT: c_int = 0x6;
    pub const INCR_WRAP: c_int = 0x7;
    pub const DECR_WRAP: c_int = 0x8;
}
/// `NVNminFilter`.
pub mod min_filter {
    use super::c_int;
    pub const NEAREST: c_int = 0x0;
    pub const LINEAR: c_int = 0x1;
    pub const NEAREST_MIPMAP_NEAREST: c_int = 0x2;
    pub const LINEAR_MIPMAP_NEAREST: c_int = 0x3;
    pub const NEAREST_MIPMAP_LINEAR: c_int = 0x4;
    pub const LINEAR_MIPMAP_LINEAR: c_int = 0x5;
}
/// `NVNmagFilter`.
pub mod mag_filter {
    use super::c_int;
    pub const NEAREST: c_int = 0x0;
    pub const LINEAR: c_int = 0x1;
}
/// `NVNwrapMode`.
pub mod wrap {
    use super::c_int;
    pub const REPEAT: c_int = 0x1;
}
/// `NVNcompareFunc`.
pub mod compare_func {
    use super::c_int;
    pub const NEVER: c_int = 0x1;
    pub const LESS: c_int = 0x2;
    pub const EQUAL: c_int = 0x3;
    pub const LEQUAL: c_int = 0x4;
    pub const GREATER: c_int = 0x5;
    pub const NOTEQUAL: c_int = 0x6;
    pub const GEQUAL: c_int = 0x7;
    pub const ALWAYS: c_int = 0x8;
}
/// `NVNtextureDepthStencilMode`.
pub mod ds_mode {
    use super::c_int;
    pub const DEPTH: c_int = 0x0;
    pub const STENCIL: c_int = 0x1;
}

// ---------- The devices, queues and pools ----------

/// `dev_builder_t`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DevBuilder {
    pub flags: u32,
}

/// `dev_t_`: the device object in the game's memory.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Dev {
    pub magic: u32,
    pub flags: u32,
    pub origin: c_int,
    pub depth_mode: c_int,
    pub dbg_cb: *mut c_void,
    pub dbg_data: *mut c_void,
}

/// `queue_builder_t`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct QueueBuilder {
    pub dev: *mut Dev,
    pub flags: u32,
    pub cmd_sz: u64,
    pub comp_sz: u64,
    pub ctl_sz: u64,
    pub flush: u64,
    pub mem: *mut c_void,
    pub mem_sz: u64,
}

/// `queue_t`. `origin_ll`: the device origin when the queue was initialized (its raster flip).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Queue {
    pub magic: u32,
    pub dev: *mut Dev,
    pub submits: u64,
    pub origin_ll: c_int,
    pub serial: u64,
}

/// `pool_builder_t`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PoolBuilder {
    pub dev: *mut Dev,
    pub mem: *mut u8,
    pub size: u64,
    pub flags: u32,
}

/// `struct vpool`: a virtual pool's sparse state. Opaque here; `Pool::vp` is only tested for null and
/// passed back to the game.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct VPool {
    _opaque: [u64; 1],
}

/// `pool_t`. `vmode`: 0 not mapped yet, 1 aliased onto one physical pool, 2 sparse.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Pool {
    pub magic: u32,
    pub flags: u32,
    pub mem: *mut u8,
    pub size: u64,
    pub vp: *mut VPool,
    pub vmode: c_int,
}

/// `dpool_t`: a texture or sampler descriptor pool.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DPool {
    pub pool: *const Pool,
    pub off: i64,
    pub n: c_int,
}

/// `buf_builder_t`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BufBuilder {
    pub dev: *mut Dev,
    pub pool: *const Pool,
    pub off: i64,
    pub size: u64,
}

/// `buf_t`. The eight bytes between the pool and the offset are the driver's: a guest ring allocator
/// writes the offset and the size at +0x18 and +0x20 directly.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Buf {
    pub magic: u32,
    pub pool: *const Pool,
    pub reserved: [u8; 8],
    pub off: i64,
    pub size: u64,
}

// ---------- Textures, views and samplers ----------

/// `tex_builder_t`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct TexBuilder {
    pub dev: *mut Dev,
    pub d: TexDesc,
    pub pool: *mut Pool,
    pub off: i64,
    pub has_layout: u8,
    pub layout: [u8; 8],
    pub pkg_data: *const c_void,
    /// The C's bit-field byte: `set_swz` bit 0, `stencil` bit 1.
    pub swz_bits: u8,
    /// `TextureBuilderSetSwizzle`: r | g << 3 | b << 6 | a << 9.
    pub swz: u16,
    /// `TextureBuilderSetGLTextureName`; 0 = none.
    pub gl_name: u32,
}

impl TexBuilder {
    pub fn new() -> TexBuilder {
        TexBuilder {
            dev: std::ptr::null_mut(),
            d: TexDesc::default(),
            pool: std::ptr::null_mut(),
            off: 0,
            has_layout: 0,
            layout: [0; 8],
            pkg_data: std::ptr::null(),
            swz_bits: 0,
            swz: 0,
            gl_name: 0,
        }
    }
    /// `set_swz`.
    pub fn set_swz(&self) -> bool {
        self.swz_bits & 1 != 0
    }
    pub fn mark_set_swz(&mut self) {
        self.swz_bits |= 1;
    }
    /// `stencil`: the texture reads the stencil of its depth-stencil storage.
    pub fn stencil(&self) -> bool {
        self.swz_bits & 2 != 0
    }
    pub fn mark_stencil(&mut self, on: bool) {
        if on {
            self.swz_bits |= 2;
        } else {
            self.swz_bits &= !2;
        }
    }
}

impl Default for TexBuilder {
    fn default() -> Self {
        Self::new()
    }
}

/// `tex_t`. Packed to 0x80: newer SDKs allocate NVNtexture as 0x80 bytes, and a larger record wrote past
/// the object's end into the next heap block.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Tex {
    pub magic: u32,
    pub d: TexDesc,
    pub has_layout: u8,
    /// The C's bit-field byte: `set_swz` bit 0, `stencil` bit 1.
    pub swz_bits: u8,
    pub swz: u16,
    pub l: TexLayout,
    pub mem: *mut u8,
    pub pool: *mut Pool,
    pub off: i64,
    pub layout: [u8; 8],
    /// Initialization serial: the replay layer's key for the host texture (the game may copy the object
    /// by value, so an object pointer cannot be stored).
    pub serial: u64,
}

impl Tex {
    pub fn new() -> Tex {
        Tex {
            magic: 0,
            d: TexDesc::default(),
            has_layout: 0,
            swz_bits: 0,
            swz: 0,
            l: TexLayout::default(),
            mem: std::ptr::null_mut(),
            pool: std::ptr::null_mut(),
            off: 0,
            layout: [0; 8],
            serial: 0,
        }
    }
    /// `set_swz`.
    pub fn set_swz(&self) -> bool {
        self.swz_bits & 1 != 0
    }
    /// `nvnTextureInitialize` copies the builder's bit into the object.
    pub fn mark_set_swz(&mut self) {
        self.swz_bits |= 1;
    }
    /// `stencil`.
    pub fn stencil(&self) -> bool {
        self.swz_bits & 2 != 0
    }
    pub fn mark_stencil(&mut self, on: bool) {
        if on {
            self.swz_bits |= 2;
        } else {
            self.swz_bits &= !2;
        }
    }
}

impl Default for Tex {
    fn default() -> Self {
        Self::new()
    }
}

/// The channel mapping `TextureBuilderSetSwizzle` was not asked for: identity R G B A.
pub const SWZ_IDENTITY: u16 = 2 | 3 << 3 | 4 << 6 | 5 << 9;

/// `tex_swz`: the texture's channel mapping.
pub fn tex_swz(t: &Tex) -> u32 {
    if t.set_swz() {
        u32::from(t.swz)
    } else {
        SWZ_IDENTITY as u32
    }
}

/// `view_t`. The newer SDK's NVNtextureView is 16 bytes and the game keeps it in a 16-byte stack slot.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct View {
    /// The C's bit-field byte: `set_levels` 0, `set_layers` 1, `set_format` 2, `set_target` 3,
    /// `set_swizzle` 4, `set_dsmode` 5, `dsmode` bits 6-7.
    pub flags: u8,
    pub target: u8,
    pub base_level: u8,
    pub nlevels: u8,
    pub format: u16,
    pub min_layer: u16,
    pub nlayers: u16,
    pub swz: [u8; 4],
    pub _rsv: u16,
}

impl View {
    pub const fn new() -> View {
        View {
            flags: 0,
            target: 0,
            base_level: 0,
            nlevels: 0,
            format: 0,
            min_layer: 0,
            nlayers: 0,
            swz: [0; 4],
            _rsv: 0,
        }
    }
    pub fn set_levels(&self) -> bool {
        self.flags & 1 != 0
    }
    pub fn set_layers(&self) -> bool {
        self.flags & 2 != 0
    }
    pub fn set_format(&self) -> bool {
        self.flags & 4 != 0
    }
    pub fn set_target(&self) -> bool {
        self.flags & 8 != 0
    }
    pub fn set_swizzle(&self) -> bool {
        self.flags & 0x10 != 0
    }
    pub fn set_dsmode(&self) -> bool {
        self.flags & 0x20 != 0
    }
    pub fn dsmode(&self) -> u8 {
        self.flags >> 6
    }
    pub fn mark_set_levels(&mut self) {
        self.flags |= 1;
    }
    pub fn mark_set_layers(&mut self) {
        self.flags |= 2;
    }
    pub fn mark_set_format(&mut self) {
        self.flags |= 4;
    }
    pub fn mark_set_target(&mut self) {
        self.flags |= 8;
    }
    pub fn mark_set_swizzle(&mut self) {
        self.flags |= 0x10;
    }
    pub fn mark_set_dsmode(&mut self) {
        self.flags |= 0x20;
    }
    pub fn set_dsmode_to(&mut self, m: u8) {
        self.flags = (self.flags & !0xC0) | (m & 3) << 6;
    }
}

impl Default for View {
    fn default() -> Self {
        Self::new()
    }
}

/// `samp_par`: one copy shared by builder and object. Kept at +8 of NVNsampler so that agl's hash of
/// bytes [0x08, 0x60) covers minf / magf / ws / wt.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct SampPar {
    pub minf: u8,
    pub magf: u8,
    pub ws: u8,
    pub wt: u8,
    pub wr: u8,
    pub cmp_mode: u8,
    pub cmp_func: u8,
    pub reduction: u8,
    pub lod_min: f32,
    pub lod_max: f32,
    pub lod_bias: f32,
    pub aniso: f32,
    pub border: [f32; 4],
}

impl SampPar {
    /// `nvnSamplerBuilderSetDefaults`: GL's defaults.
    pub const fn new() -> SampPar {
        SampPar {
            minf: min_filter::NEAREST_MIPMAP_LINEAR as u8,
            magf: mag_filter::LINEAR as u8,
            ws: wrap::REPEAT as u8,
            wt: wrap::REPEAT as u8,
            wr: wrap::REPEAT as u8,
            cmp_mode: 0,
            cmp_func: compare_func::LESS as u8,
            reduction: 0,
            lod_min: -1000.0,
            lod_max: 1000.0,
            lod_bias: 0.0,
            aniso: 1.0,
            border: [0.0; 4],
        }
    }
}

impl Default for SampPar {
    fn default() -> Self {
        Self::new()
    }
}

/// `samp_builder_t`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SampBuilder {
    pub dev: *mut Dev,
    pub p: SampPar,
}

/// `samp_t`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Samp {
    pub magic: u32,
    pub pad: u32,
    pub p: SampPar,
}

// ---------- Programs, syncs, events, windows ----------

/// `prog_t`. The per-stage shader keys are not kept here: the game's real NVNprogram may be smaller than
/// the header's 0xC0.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Prog {
    pub magic: u32,
    pub nstage: u32,
    pub sd: [ShaderData; 6],
    /// Table key for the replay layer's resolved result.
    pub serial: u64,
}

/// `NVNshaderData`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ShaderData {
    pub data: u64,
    pub control: *const c_void,
}

/// `sync_t`. `fenced` 2: by WindowAcquireTexture; 3 from a GL fence, `fence` then the GL layer's handle.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Sync {
    pub magic: u32,
    pub fenced: u32,
    pub fence: u64,
}

/// `ev_builder_t`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct EvBuilder {
    pub pool: *const Pool,
    pub off: i64,
}

/// `ev_t`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Ev {
    pub magic: u32,
    pub val: *mut u32,
}

/// `win_builder_t`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WinBuilder {
    pub dev: *mut Dev,
    pub native: *mut c_void,
    pub ntex: c_int,
    pub interval: c_int,
    pub tex: [*mut Tex; 4],
}

impl WinBuilder {
    pub const fn new() -> WinBuilder {
        WinBuilder { dev: std::ptr::null_mut(), native: std::ptr::null_mut(), ntex: 0, interval: 0, tex: [std::ptr::null_mut(); 4] }
    }
}

impl Default for WinBuilder {
    fn default() -> Self {
        Self::new()
    }
}

/// `win_t`. `avail[i]`: the time swapchain image i can be acquired again (ns, monotonic); `pace`: this
/// window's present pacer's target time; `ticket[i]` / `pfence[i]`: the last present of image i.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Win {
    pub magic: u32,
    pub native: *mut c_void,
    pub ntex: c_int,
    pub interval: c_int,
    pub next: c_int,
    pub crop: [c_int; 4],
    pub tex: [*mut Tex; 4],
    pub presents: u64,
    pub avail: [u64; 4],
    pub pace: u64,
    pub ticket: [u64; 4],
    pub pfence: [u64; 4],
    /// The device origin when the window was initialized.
    pub origin_ll: c_int,
}

// ---------- The command buffer ----------

/// `PFNNVNCOMMANDBUFFERMEMORYCALLBACKPROC`.
pub type MemCallback = Option<unsafe extern "C" fn(*mut Cmd, c_int, usize, *mut c_void)>;

/// `cmd_t`. Commands are written into the command memory the game gives; the handle is the segment start.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Cmd {
    pub magic: u32,
    /// 0 not recording, 1 recording with records, 2 recording with no command yet.
    pub recording: u32,
    /// Write pointer of the current command memory segment.
    pub cur: *mut u8,
    /// +0x10 is left to the game: its inlined NVN header code writes byte 1 here after AddCommandMemory.
    pub nvn_flag10: u64,
    /// End of the current command memory segment.
    pub end: *mut u8,
    /// First record of this recording (its handle).
    pub begin: *mut u8,
    pub cb: MemCallback,
    pub cb_data: *mut c_void,
    pub dev: *mut Dev,
    /// Bytes written since the game last added command memory, across recordings and host segments.
    pub used: u64,
    /// Host-table bases of the texture / sampler pool this command buffer last bound; 0 = the first pool.
    pub tex_base: c_int,
    pub samp_base: c_int,
    /// Bytes in the last control memory block supplied by the game.
    pub ctl_size: usize,
    /// The last SetCopyRowStride / SetCopyImageStride recorded (0: none, tightly packed).
    pub copy_row: i64,
    pub copy_img: i64,
}

// ---------- The packed state objects ----------

/// One bit-field of a packed state object: a getter, and a setter of `v`'s low `w` bits at `shift`.
macro_rules! bitfield {
    ($name:ident, $set:ident, $shift:expr, $w:expr) => {
        pub fn $name(&self) -> u32 {
            let m = ((1u64 << $w) - 1) << $shift;
            ((self.w as u64 & m) >> $shift) as u32
        }
        pub fn $set(&mut self, v: u32) {
            let m = ((1u64 << $w) - 1) << $shift;
            self.w = ((self.w as u64 & !m) | ((v as u64 & ((1u64 << $w) - 1)) << $shift)) as _;
        }
    };
}

/// `color_st`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ColorSt {
    pub w: u32,
}

impl ColorSt {
    /// `nvnColorStateSetDefaults`: logic op COPY, alpha test ALWAYS.
    pub const fn new() -> ColorSt {
        ColorSt { w: 0 | (logic_op::COPY as u32) << 8 | (alpha_func::ALWAYS as u32) << 12 }
    }
    /// `blend_en`: one bit per target, bit i = target i blends.
    pub fn blend_en(&self) -> u32 {
        self.w & 0xff
    }
    pub fn blend_en_bit(&self, i: u32) -> bool {
        i < 8 && self.w >> i & 1 != 0
    }
    /// `nvnColorStateSetBlendEnable`.
    pub fn set_blend_en_bit(&mut self, i: u32, on: bool) {
        if i >= 8 {
            return;
        }
        if on {
            self.w |= 1 << i;
        } else {
            self.w &= !(1 << i);
        }
    }
    bitfield!(logic_op, set_logic_op, 8, 4);
    bitfield!(alpha_func, set_alpha_func, 12, 4);
}

/// `chmask_st`: 4 bits per target, r=1 g=2 b=4 a=8, bit set = write.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ChMaskSt {
    pub mask: u32,
}

impl ChMaskSt {
    /// `nvnChannelMaskStateSetDefaults`: every channel of every target writes.
    pub const fn new() -> ChMaskSt {
        ChMaskSt { mask: 0xffff_ffff }
    }
    /// `nvnChannelMaskStateSetChannelMask`: r, g, b and a of target i.
    pub fn set_channel(&mut self, i: u32, r: bool, g: bool, b: bool, a: bool) {
        if i > 7 {
            return;
        }
        let m = u32::from(r) | u32::from(g) << 1 | u32::from(b) << 2 | u32::from(a) << 3;
        self.mask = (self.mask & !(0xf << (4 * i))) | m << (4 * i);
    }
    /// The four bits of target i (0 when i is out of range), as `nvnChannelMaskStateGetChannelMask` reads.
    pub fn channel(&self, i: u32) -> u32 {
        if i >= 8 {
            return 0;
        }
        self.mask >> (4 * i) & 0xf
    }
}

/// `blend_st`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BlendSt {
    pub w: u64,
}

impl BlendSt {
    /// `nvnBlendStateSetDefaults` for target i: ONE / ZERO, ADD.
    pub const fn new(i: u32) -> BlendSt {
        BlendSt {
            w: i as u64
                | (blend_func::ONE as u64) << 3
                | (blend_func::ZERO as u64) << 10
                | (blend_func::ONE as u64) << 17
                | (blend_func::ZERO as u64) << 24
                | (blend_eq::ADD as u64) << 31
                | (blend_eq::ADD as u64) << 34,
        }
    }
    bitfield!(target, set_target, 0, 3);
    bitfield!(src_rgb, set_src_rgb, 3, 7);
    bitfield!(dst_rgb, set_dst_rgb, 10, 7);
    bitfield!(src_a, set_src_a, 17, 7);
    bitfield!(dst_a, set_dst_a, 24, 7);
    bitfield!(eq_rgb, set_eq_rgb, 31, 3);
    bitfield!(eq_a, set_eq_a, 34, 3);
    bitfield!(adv, set_adv, 37, 6);
    bitfield!(adv_npm_bit, set_adv_npm_bit, 43, 1);
    bitfield!(adv_ovl, set_adv_ovl, 44, 2);
    /// `nvnBlendStateSetAdvancedMode`: a mode past HSL_LUMINOSITY is kept as none.
    pub fn set_adv_mode(&mut self, mode: c_int) {
        let m = u32::try_from(mode).unwrap_or(0);
        self.set_adv(if m <= blend_adv::HSL_LUMINOSITY as u32 { m } else { 0 });
    }
    /// `nvnBlendStateSetAdvancedPremultipliedSrc`: the source is not premultiplied.
    pub fn set_adv_npm(&mut self, premultiplied: bool) {
        self.set_adv_npm_bit(!premultiplied as u32);
    }
}

/// `ms_st`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct MsSt {
    pub enable: u8,
    pub samples: u8,
    pub a2c: u8,
    pub a2c_dither: u8,
    pub raster_samples: u8,
    pub cov_mod: u8,
    pub cov2color_en: u8,
    pub cov2color_out: u8,
    pub sl_en: u8,
    pub sl_grid: u8,
}

/// `poly_st`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PolySt {
    pub w: u32,
}

impl PolySt {
    /// `nvnPolygonStateSetDefaults`: no cull, CCW, fill.
    pub const fn new() -> PolySt {
        PolySt { w: face::NONE as u32 | 1 << 2 | (polygon_mode::FILL as u32) << 3 }
    }
    bitfield!(cull, set_cull, 0, 2);
    bitfield!(front, set_front, 2, 1);
    bitfield!(mode, set_mode, 3, 2);
    bitfield!(offset_en, set_offset_en, 5, 3);
}

/// `ds_st`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DsSt {
    pub w: u64,
}

impl DsSt {
    /// `nvnDepthStencilStateSetDefaults`: depth test off, write on, LESS; stencil test off, ALWAYS, KEEP.
    pub const fn new() -> DsSt {
        DsSt {
            w: 1 << 1
                | (depth_func::LESS as u64) << 2
                | (stencil_func::ALWAYS as u64) << 7
                | (stencil_func::ALWAYS as u64) << 11
                | (stencil_op::KEEP as u64) << 15
                | (stencil_op::KEEP as u64) << 19
                | (stencil_op::KEEP as u64) << 23
                | (stencil_op::KEEP as u64) << 27
                | (stencil_op::KEEP as u64) << 31
                | (stencil_op::KEEP as u64) << 35,
        }
    }
    bitfield!(dt, set_dt, 0, 1);
    bitfield!(dw, set_dw, 1, 1);
    bitfield!(df, set_df, 2, 4);
    bitfield!(st, set_st, 6, 1);
    bitfield!(sf_f, set_sf_f, 7, 4);
    bitfield!(sf_b, set_sf_b, 11, 4);
    bitfield!(fail_f, set_fail_f, 15, 4);
    bitfield!(zfail_f, set_zfail_f, 19, 4);
    bitfield!(zpass_f, set_zpass_f, 23, 4);
    bitfield!(fail_b, set_fail_b, 27, 4);
    bitfield!(zfail_b, set_zfail_b, 31, 4);
    bitfield!(zpass_b, set_zpass_b, 35, 4);
    /// `nvnDepthStencilStateSetStencilFunc`: front and back are set by their own bits of `f`.
    pub fn set_stencil_func(&mut self, f: c_int, fn_: c_int) {
        if f & face::FRONT != 0 {
            self.set_sf_f(fn_ as u32);
        }
        if f & face::BACK != 0 {
            self.set_sf_b(fn_ as u32);
        }
    }
    /// `nvnDepthStencilStateSetStencilOp`.
    pub fn set_stencil_op(&mut self, f: c_int, fail: c_int, zfail: c_int, zpass: c_int) {
        if f & face::FRONT != 0 {
            self.set_fail_f(fail as u32);
            self.set_zfail_f(zfail as u32);
            self.set_zpass_f(zpass as u32);
        }
        if f & face::BACK != 0 {
            self.set_fail_b(fail as u32);
            self.set_zfail_b(zfail as u32);
            self.set_zpass_b(zpass as u32);
        }
    }
}

/// `va_st`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct VaSt {
    pub w: u32,
}

impl VaSt {
    bitfield!(fmt, set_fmt, 0, 8);
    bitfield!(offset, set_offset, 8, 19);
    bitfield!(stream, set_stream, 27, 5);
    /// `nvnVertexAttribStateSetFormat`: an offset of 2^19 or more does not fit: its low bits are kept and the
    /// answer is false (the C logs it).
    pub fn set_fmt_off(&mut self, f: c_int, off: i64) -> bool {
        self.set_fmt(f as u32);
        self.set_offset(off as u32);
        (0..1 << 19).contains(&off)
    }
}

/// `vs_st`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct VsSt {
    pub stride: u32,
    pub divisor: u32,
}

const _: () = {
    assert!(size_of::<DevBuilder>() == 4);
    assert!(size_of::<Dev>() == 32 && offset_of!(Dev, dbg_cb) == 16 && offset_of!(Dev, dbg_data) == 24);
    assert!(size_of::<QueueBuilder>() == 64 && offset_of!(QueueBuilder, flags) == 8 && offset_of!(QueueBuilder, cmd_sz) == 16);
    assert!(size_of::<Queue>() == 40 && offset_of!(Queue, dev) == 8 && offset_of!(Queue, submits) == 16 && offset_of!(Queue, origin_ll) == 24 && offset_of!(Queue, serial) == 32);
    assert!(size_of::<PoolBuilder>() == 32 && offset_of!(PoolBuilder, size) == 16 && offset_of!(PoolBuilder, flags) == 24);
    assert!(size_of::<Pool>() == 40 && offset_of!(Pool, mem) == 8 && offset_of!(Pool, size) == 16 && offset_of!(Pool, vp) == 24 && offset_of!(Pool, vmode) == 32);
    assert!(size_of::<DPool>() == 24 && offset_of!(DPool, off) == 8 && offset_of!(DPool, n) == 16);
    assert!(size_of::<BufBuilder>() == 32 && offset_of!(BufBuilder, pool) == 8 && offset_of!(BufBuilder, off) == 16 && offset_of!(BufBuilder, size) == 24);
    assert!(size_of::<Buf>() == 40 && offset_of!(Buf, off) == 24 && offset_of!(Buf, size) == 32);
    assert!(size_of::<TexBuilder>() == 96 && offset_of!(TexBuilder, d) == 8 && offset_of!(TexBuilder, pool) == 48 && offset_of!(TexBuilder, off) == 56);
    assert!(offset_of!(TexBuilder, has_layout) == 64 && offset_of!(TexBuilder, layout) == 65 && offset_of!(TexBuilder, pkg_data) == 80);
    assert!(offset_of!(TexBuilder, swz_bits) == 88 && offset_of!(TexBuilder, swz) == 90 && offset_of!(TexBuilder, gl_name) == 92);
    assert!(size_of::<Tex>() == 128 && offset_of!(Tex, d) == 4 && offset_of!(Tex, has_layout) == 44 && offset_of!(Tex, swz_bits) == 45);
    assert!(offset_of!(Tex, swz) == 46 && offset_of!(Tex, l) == 48 && offset_of!(Tex, mem) == 88 && offset_of!(Tex, pool) == 96);
    assert!(offset_of!(Tex, off) == 104 && offset_of!(Tex, layout) == 112 && offset_of!(Tex, serial) == 120);
    assert!(size_of::<View>() == 16 && offset_of!(View, target) == 1 && offset_of!(View, format) == 4 && offset_of!(View, min_layer) == 6);
    assert!(offset_of!(View, nlayers) == 8 && offset_of!(View, swz) == 10 && offset_of!(View, _rsv) == 14);
    assert!(size_of::<SampPar>() == 40 && offset_of!(SampPar, lod_min) == 8 && offset_of!(SampPar, aniso) == 20 && offset_of!(SampPar, border) == 24);
    assert!(size_of::<SampBuilder>() == 48 && offset_of!(SampBuilder, p) == 8);
    assert!(size_of::<Samp>() == 48 && offset_of!(Samp, p) == 8);
    assert!(size_of::<Prog>() == 112 && offset_of!(Prog, sd) == 8 && offset_of!(Prog, serial) == 104);
    assert!(size_of::<ShaderData>() == 16 && offset_of!(ShaderData, control) == 8);
    assert!(size_of::<Sync>() == 16 && offset_of!(Sync, fence) == 8);
    assert!(size_of::<EvBuilder>() == 16 && offset_of!(EvBuilder, off) == 8);
    assert!(size_of::<Ev>() == 16 && offset_of!(Ev, val) == 8);
    assert!(size_of::<WinBuilder>() == 56 && offset_of!(WinBuilder, ntex) == 16 && offset_of!(WinBuilder, tex) == 24);
    assert!(size_of::<Win>() == 200 && offset_of!(Win, native) == 8 && offset_of!(Win, ntex) == 16 && offset_of!(Win, crop) == 28);
    assert!(offset_of!(Win, tex) == 48 && offset_of!(Win, presents) == 80 && offset_of!(Win, avail) == 88 && offset_of!(Win, pace) == 120);
    assert!(offset_of!(Win, ticket) == 128 && offset_of!(Win, pfence) == 160 && offset_of!(Win, origin_ll) == 192);
    assert!(size_of::<Cmd>() == 104 && offset_of!(Cmd, cur) == 8 && offset_of!(Cmd, nvn_flag10) == 16 && offset_of!(Cmd, end) == 24);
    assert!(offset_of!(Cmd, begin) == 32 && offset_of!(Cmd, cb) == 40 && offset_of!(Cmd, cb_data) == 48 && offset_of!(Cmd, dev) == 56);
    assert!(offset_of!(Cmd, used) == 64 && offset_of!(Cmd, tex_base) == 72 && offset_of!(Cmd, samp_base) == 76 && offset_of!(Cmd, ctl_size) == 80);
    assert!(offset_of!(Cmd, copy_row) == 88 && offset_of!(Cmd, copy_img) == 96);
    assert!(size_of::<ColorSt>() == 4 && size_of::<ChMaskSt>() == 4 && size_of::<BlendSt>() == 8 && size_of::<MsSt>() == 10);
    assert!(size_of::<PolySt>() == 4 && size_of::<DsSt>() == 8 && size_of::<VaSt>() == 4 && size_of::<VsSt>() == 8);
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_state_bits_lie_where_the_c_declares_them() {
        let d = ColorSt::new();
        assert_eq!(d.blend_en(), 0);
        assert_eq!(d.logic_op(), logic_op::COPY as u32);
        assert_eq!(d.alpha_func(), alpha_func::ALWAYS as u32);
        let mut s = ColorSt::default();
        s.set_blend_en_bit(3, true);
        assert_eq!(s.blend_en(), 8);
        assert!(s.blend_en_bit(3) && !s.blend_en_bit(2));
        s.set_blend_en_bit(3, false);
        assert_eq!(s.blend_en(), 0);
        s.set_blend_en_bit(9, true); // out of range: nothing changes
        assert_eq!(s.blend_en(), 0);
        s.set_logic_op(0xC);
        s.set_alpha_func(1);
        assert_eq!(s.w, 0xC << 8 | 1 << 12);
    }

    #[test]
    fn channel_mask_takes_four_bits_per_target() {
        let mut s = ChMaskSt::new();
        assert_eq!(s.mask, 0xffff_ffff);
        s.set_channel(2, true, false, true, false);
        assert_eq!(s.channel(2), 5);
        assert_eq!(s.mask & (0xf << 8), 5 << 8);
        s.set_channel(9, true, true, true, true); // out of range
        assert_eq!(s.channel(9), 0);
        assert_eq!(s.channel(0), 0xf);
    }

    #[test]
    fn blend_state_defaults_and_fields() {
        let d = BlendSt::new(3);
        assert_eq!(d.target(), 3);
        assert_eq!(d.src_rgb(), blend_func::ONE as u32);
        assert_eq!(d.dst_rgb(), blend_func::ZERO as u32);
        assert_eq!(d.src_a(), blend_func::ONE as u32);
        assert_eq!(d.dst_a(), blend_func::ZERO as u32);
        assert_eq!(d.eq_rgb(), blend_eq::ADD as u32);
        assert_eq!(d.eq_a(), blend_eq::ADD as u32);
        assert_eq!(d.adv(), 0);
        let mut s = BlendSt::default();
        s.set_src_rgb(blend_func::SRC_ALPHA as u32);
        s.set_dst_rgb(blend_func::ONE_MINUS_SRC_ALPHA as u32);
        s.set_eq_a(blend_eq::MIN as u32);
        s.set_adv_ovl(3);
        assert_eq!(s.w, 5 << 3 | 6 << 10 | 4 << 34 | 3 << 44);
        s.set_adv_mode(blend_adv::SRC_OVER);
        assert_eq!(s.adv(), blend_adv::SRC_OVER as u32);
        s.set_adv_mode(blend_adv::HSL_LUMINOSITY + 1); // past the last mode: kept as none
        assert_eq!(s.adv(), 0);
        s.set_adv_npm(true);
        assert_eq!(s.adv_npm_bit(), 0);
        s.set_adv_npm(false);
        assert_eq!(s.adv_npm_bit(), 1);
    }

    #[test]
    fn polygon_and_depth_stencil_bits() {
        let p = PolySt::new();
        assert_eq!(p.cull(), face::NONE as u32);
        assert_eq!(p.front(), front_face::CCW as u32);
        assert_eq!(p.mode(), polygon_mode::FILL as u32);
        assert_eq!(p.offset_en(), 0);
        let mut p = PolySt::default();
        p.set_cull(face::BACK as u32);
        p.set_front(1);
        p.set_mode(polygon_mode::LINE as u32);
        p.set_offset_en(4);
        assert_eq!(p.w, 2 | 1 << 2 | 1 << 3 | 4 << 5);

        let d = DsSt::new();
        assert_eq!(d.dt(), 0);
        assert_eq!(d.dw(), 1);
        assert_eq!(d.df(), depth_func::LESS as u32);
        assert_eq!(d.st(), 0);
        assert_eq!(d.sf_f(), stencil_func::ALWAYS as u32);
        assert_eq!(d.sf_b(), stencil_func::ALWAYS as u32);
        for f in [d.fail_f(), d.zfail_f(), d.zpass_f(), d.fail_b(), d.zfail_b(), d.zpass_b()] {
            assert_eq!(f, stencil_op::KEEP as u32);
        }
        let mut d = DsSt::default();
        d.set_stencil_func(face::FRONT_AND_BACK, stencil_func::EQUAL);
        assert_eq!(d.sf_f(), stencil_func::EQUAL as u32);
        assert_eq!(d.sf_b(), stencil_func::EQUAL as u32);
        d.set_stencil_func(face::BACK, stencil_func::NOTEQUAL);
        assert_eq!(d.sf_f(), stencil_func::EQUAL as u32);
        assert_eq!(d.sf_b(), stencil_func::NOTEQUAL as u32);
        d.set_stencil_op(face::FRONT, stencil_op::REPLACE, stencil_op::INCR, stencil_op::DECR);
        assert_eq!((d.fail_f(), d.zfail_f(), d.zpass_f()), (3, 4, 5));
        assert_eq!((d.fail_b(), d.zfail_b(), d.zpass_b()), (0, 0, 0)); // the back face was not touched
    }

    #[test]
    fn vertex_attrib_offset_is_nineteen_bits() {
        let mut s = VaSt::default();
        assert!(s.set_fmt_off(0x21, 5));
        assert_eq!(s.fmt(), 0x21);
        assert_eq!(s.offset(), 5);
        assert!(!s.set_fmt_off(0x21, 1 << 19)); // past the packed range: the C says so and keeps the low bits
        assert_eq!(s.offset(), 0);
        s.set_stream(31);
        assert_eq!(s.stream(), 31);
    }

    #[test]
    fn view_flags_and_dsmode_share_one_byte() {
        let mut v = View::new();
        assert!(!v.set_levels() && !v.set_dsmode());
        v.mark_set_levels();
        v.mark_set_dsmode();
        v.set_dsmode_to(ds_mode::STENCIL as u8);
        assert_eq!(v.flags, 1 | 0x20 | 1 << 6);
        assert!(v.set_levels() && v.set_dsmode());
        assert_eq!(v.dsmode(), 1);
        v.mark_set_swizzle();
        assert!(v.set_swizzle());
        assert_eq!(v.flags, 1 | 0x10 | 0x20 | 1 << 6);
    }

    #[test]
    fn texture_swizzle_is_identity_until_set() {
        let mut t = Tex::new();
        assert_eq!(tex_swz(&t), SWZ_IDENTITY as u32);
        t.mark_set_swz();
        assert_eq!(tex_swz(&t), 0);
        t.swz = (swizzle::A as u16) << 9;
        assert_eq!(tex_swz(&t), 5 << 9);
        let mut b = TexBuilder::new();
        assert!(!b.stencil());
        b.mark_stencil(true);
        assert!(b.stencil() && !b.set_swz());
        b.mark_stencil(false);
        assert!(!b.stencil());
    }

    #[test]
    fn sampler_defaults_are_gl_s() {
        let p = SampPar::new();
        assert_eq!(p.minf, min_filter::NEAREST_MIPMAP_LINEAR as u8);
        assert_eq!(p.magf, mag_filter::LINEAR as u8);
        assert_eq!((p.ws, p.wt, p.wr), (1, 1, 1));
        assert_eq!(p.cmp_func, compare_func::LESS as u8);
        assert_eq!(p.lod_min, -1000.0);
        assert_eq!(p.lod_max, 1000.0);
        assert_eq!(p.aniso, 1.0);
    }

    #[test]
    fn magics_are_the_four_characters() {
        assert_eq!(MAGIC_TEX, u32::from_le_bytes(*b"TEX\0") as u32);
        assert_eq!(MAGIC_CMD, u32::from_le_bytes(*b"CMDB") as u32);
        assert_eq!(magic(1, 2, 3, 4), 0x0403_0201);
    }
}