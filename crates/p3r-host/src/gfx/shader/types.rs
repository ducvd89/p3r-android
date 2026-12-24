//! The types `vka_shader.c` and the C around it share (`vka.h`): a shader, a program's resolved shaders,
//! the retype keys and the pipeline cache's entry list. The C reads and writes these structs, so every
//! field, its order and its size are the C's; the `const _` blocks below are the layout, and
//! `native/abi_check.c` asserts the same numbers with clang.

use crate::gfx::shader::scan::ID_MAX;
use crate::gfx::shader_lib::{Bind, Entry, Shlib};
use crate::gfx::vk::{VkBuffer, VkDeviceSize, VkShaderModule};
use std::ffi::c_int;

/// `vka_span`: a scratch block's buffer, the pointer into it and the offset in it. Defined here, where
/// the Mac compiles it, and re-exported as [`crate::gfx::vka::Span`].
#[repr(C)]
pub struct Span {
    pub buf: VkBuffer,
    pub ptr: *mut u8,
    pub off: VkDeviceSize,
}

/// `VKA_NSTAGE` (`vka_bind.h`): NVN stages, 0 vertex to 7 mesh.
pub const NSTAGE: usize = 8;
/// `VKA_MOD_TERRAIN_NORMAL`: the runtime-only single-sample variant, never stored in the library or in a
/// prewarm key.
pub const MOD_TERRAIN_NORMAL: usize = 5;
/// `VKA_BAD_MISSING`: a program stage's shader is not in the library (its NVN stage is unknown).
pub const BAD_MISSING: u32 = 1 << NSTAGE;
/// `VKA_INST_KEY_XOR`: an instanced variant's key is its base shader's key XOR this.
pub const INST_KEY_XOR: u64 = 0x494e5354_494e5354;

/// `vkid_tab`: set 0 binding to the `VkFormat` its shader image declaration names.
#[repr(C)]
pub struct IdTab {
    pub b: [u16; ID_MAX],
    pub f: [u32; ID_MAX],
    pub n: u8,
}

/// `vka_shader`: one library entry with its modules made. It lives as long as the process.
#[repr(C)]
pub struct Shader {
    pub key: u64,
    pub e: *const Entry,
    pub b: *const Bind,
    /// The library the entry is in.
    pub lib: *const Shlib,
    /// Library and runtime variants; the base is made when the shader is made. Read and written through
    /// [`AtomicU64`](std::sync::atomic::AtomicU64) on the field's address: other threads read it without
    /// the lock.
    pub mods: [VkShaderModule; MOD_TERRAIN_NORMAL + 1],
    /// Vertex modules with integer-fed inputs retyped, by masks. Null until the first is kept.
    pub vin: *mut Made<VinKey>,
    /// Pixel modules with float outputs retyped for integer targets, by masks. Null until the first is kept.
    pub fout: *mut Made<VinKey>,
    /// The c1 bytes in static memory (none when `c1_len` is 0).
    pub c1: Span,
    pub c1_len: VkDeviceSize,
    /// Refused: no module, an unknown binding, an NV-only capability.
    pub bad: c_int,
    /// A geometry shader's memory writes; above 0 its draws bind a claim buffer.
    pub gs_fx: c_int,
    pub gs_claim: VkShaderModule,
    /// Compute modules with float storage images retyped for integer textures, by masks.
    pub img: *mut Made<ImgKey>,
    /// Stage modules with float textures and images retyped for integer textures.
    pub tex: *mut Made<TexKey>,
    /// An instanced variant: the uniform binding it was made for + 1.
    pub inst_bind: u32,
    /// A geometry shader's modules with outputs added for a pixel shader's inputs.
    pub gslink: *mut Made<GsKey>,
    /// A pixel shader's colour output write mask; all 0xf when not read.
    pub fcomp: [u8; 8],
    /// Its library entry's hash, for the pipeline cache's stamp; 0 = not in the library.
    pub chash: u64,
    pub idecl: IdTab,
    /// Its `idecl` formats are also the views of those images.
    pub idecl_views: u8,
}

/// `vka_progsh`: a program's stage keys resolved to shaders, by NVN stage.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct ProgSh {
    pub sh: [*mut Shader; NSTAGE],
    /// Stages whose shader is refused (bit = NVN stage) or `BAD_MISSING`.
    pub bad: u32,
}

impl Shader {
    /// A shader before its entry is read: every field as `calloc` leaves it, but for the key and the
    /// library, which `vka_shader_make` sets first.
    pub fn blank(key: u64, lib: *const Shlib) -> Shader {
        Shader {
            key,
            e: std::ptr::null(),
            b: std::ptr::null(),
            lib,
            mods: [VkShaderModule::NULL; MOD_TERRAIN_NORMAL + 1],
            vin: std::ptr::null_mut(),
            fout: std::ptr::null_mut(),
            c1: Span { buf: VkBuffer::NULL, ptr: std::ptr::null_mut(), off: 0 },
            c1_len: 0,
            bad: 0,
            gs_fx: 0,
            gs_claim: VkShaderModule::NULL,
            img: std::ptr::null_mut(),
            tex: std::ptr::null_mut(),
            inst_bind: 0,
            gslink: std::ptr::null_mut(),
            fcomp: [0xf; 8],
            chash: 0,
            idecl: IdTab { b: [0; ID_MAX], f: [0; ID_MAX], n: 0 },
            idecl_views: 0,
        }
    }
}

/// `vka_texmod_key`: which module of a stage, and the masks its textures are retyped for.
#[repr(C)]
pub struct TexKey {
    pub variant: c_int,
    pub vin_u: u32,
    pub vin_s: u32,
    pub fout_u: u32,
    pub fout_s: u32,
    pub tex_u: u64,
    pub tex_s: u64,
}

/// `vka_pck_ent`: one shader of the pipeline cache's stamp.
#[repr(C)]
pub struct PckEnt {
    pub key: u64,
    pub hash: u64,
}

/// `vka_vinmod`'s key (`vka_shader.c`): the two masks of a vertex or pixel module retyped for them.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct VinKey {
    pub u: u32,
    pub s: u32,
}

/// `vka_imgmod`'s key: the five masks of a compute module's images.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ImgKey {
    pub u: u64,
    pub s: u64,
    pub f: u64,
    pub h4: u64,
    pub h2: u64,
}

/// `vka_gslink`'s key: the vertex and pixel keys and whether the claim was made.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct GsKey {
    pub vs: u64,
    pub fs: u64,
    pub claim: c_int,
}

impl PartialEq for TexKey {
    fn eq(&self, o: &Self) -> bool {
        // The C compares the whole record with memcmp.
        self.variant == o.variant && self.vin_u == o.vin_u && self.vin_s == o.vin_s && self.fout_u == o.fout_u && self.fout_s == o.fout_s && self.tex_u == o.tex_u && self.tex_s == o.tex_s
    }
}

/// What [`Made::keep`] answers: which of two modules a shader keeps.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kept {
    /// First in the list: this one is the shader's.
    First(VkShaderModule),
    /// Another thread's came first: `had` is the shader's, and `own` is destroyed unless it is the
    /// shader's base module (which must never be destroyed).
    Lost { had: VkShaderModule, own: VkShaderModule },
}

/// A list of modules made for one shader, by a key: the first one in it wins, as the C's linked list
/// does (a thread that arrives second finds the first's module and destroys its own). One per shader and
/// per kind, leaked at its first use and never freed; [`Shader`]'s five list fields point at them.
#[derive(Default)]
pub struct Made<K> {
    list: Vec<(K, VkShaderModule)>,
}

impl<K: PartialEq> Made<K> {
    pub const fn new() -> Self {
        Self { list: Vec::new() }
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }

    /// The module kept for `k`, if there is one.
    pub fn find(&self, k: &K) -> Option<VkShaderModule> {
        self.list.iter().find(|(x, _)| x == k).map(|&(_, m)| m)
    }

    /// Keeps `module` for `k`: the first one in the list wins.
    pub fn keep(&mut self, k: K, module: VkShaderModule) -> Kept {
        if let Some(&(_, had)) = self.list.iter().find(|(x, _)| *x == k) {
            return Kept::Lost { had, own: module };
        }
        self.list.push((k, module));
        Kept::First(module)
    }
}

const _: () = {
    use std::mem::{offset_of, size_of};
    assert!(size_of::<IdTab>() == 100);
    assert!(offset_of!(IdTab, f) == 32 && offset_of!(IdTab, n) == 96);
    assert!(size_of::<Span>() == 24);
    assert!(size_of::<Shader>() == 296);
    assert!(offset_of!(Shader, key) == 0);
    assert!(offset_of!(Shader, e) == 8);
    assert!(offset_of!(Shader, b) == 16);
    assert!(offset_of!(Shader, lib) == 24);
    assert!(offset_of!(Shader, mods) == 32);
    assert!(offset_of!(Shader, vin) == 80);
    assert!(offset_of!(Shader, fout) == 88);
    assert!(offset_of!(Shader, c1) == 96);
    assert!(offset_of!(Shader, c1_len) == 120);
    assert!(offset_of!(Shader, bad) == 128);
    assert!(offset_of!(Shader, gs_fx) == 132);
    assert!(offset_of!(Shader, gs_claim) == 136);
    assert!(offset_of!(Shader, img) == 144);
    assert!(offset_of!(Shader, tex) == 152);
    assert!(offset_of!(Shader, inst_bind) == 160);
    assert!(offset_of!(Shader, gslink) == 168);
    assert!(offset_of!(Shader, fcomp) == 176);
    assert!(offset_of!(Shader, chash) == 184);
    assert!(offset_of!(Shader, idecl) == 192);
    assert!(offset_of!(Shader, idecl_views) == 292);
    assert!(size_of::<ProgSh>() == 72);
    assert!(offset_of!(ProgSh, bad) == 64);
    assert!(size_of::<TexKey>() == 40);
    assert!(offset_of!(TexKey, tex_u) == 24);
    assert!(size_of::<PckEnt>() == 16);
};
