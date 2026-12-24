//! Set 0's layout and the pipeline layout (`vka_pso.c`, "Layouts").
//!
//! A layout is made once and kept for the life of the process. It is remembered by the shaders
//! themselves as well as by its rows: building the bindings key (3 KB) and hashing it was a third of
//! the replay's CPU time at 5,500 draws a frame, so the short map is looked up first and hashed with
//! [`crate::gfx::pso::key::fnv`], not SipHash.
//!
//! [`bindings`] is the rule itself, free of Vulkan and tested; [`of`] is the maps and the two driver
//! calls around it.

use super::key::fnv;
#[cfg(all(target_os = "android", not(test)))]
use super::stats;
use crate::gfx::shader::types::{NSTAGE, Shader};
use crate::gfx::vk::*;
#[cfg(all(target_os = "android", not(test)))]
use crate::gfx::vka;
use std::ffi::c_int;
use std::hash::Hasher;

/// `DMSH_VK_STAGE_BINDINGS`: a stage's set-0 bindings start at stage * this.
pub const STAGE_BINDINGS: u32 = 64;
/// `MAXB`: more set-0 bindings than this in one pipeline is the red line, and the pipeline has no
/// layout.
pub const MAXB: usize = 6 * STAGE_BINDINGS as usize;
/// `VKA_GS_CLAIM_BINDING`: the claim words of a geometry shader that writes memory, the stage's last
/// binding.
pub const GS_CLAIM_BINDING: u16 = (3 * STAGE_BINDINGS + STAGE_BINDINGS - 1) as u16;
/// `DMSH_VK_SET_DRAW`.
const SET_DRAW: u8 = 0;
/// `DMSH_VK_KIND_TEX_POOL` and `DMSH_VK_KIND_SAMP_POOL`: set 1's, not set 0's.
const KIND_TEX_POOL: u8 = 18;
const KIND_SAMP_POOL: u8 = 19;

/// `vka_layout` (vka.h): the pipeline layout, its set 0, and whether its descriptors are pushed.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    pub layout: VkPipelineLayout,
    pub set0: VkDescriptorSetLayout,
    pub push: c_int,
    pub ndesc: u32,
}

const _: () = {
    use std::mem::{offset_of, size_of};
    assert!(size_of::<Layout>() == 24);
    assert!(offset_of!(Layout, layout) == 0);
    assert!(offset_of!(Layout, set0) == 8);
    assert!(offset_of!(Layout, push) == 16);
    assert!(offset_of!(Layout, ndesc) == 20);
};

impl Layout {
    /// As `calloc` leaves it: no layout, nothing pushed, no descriptors.
    pub const NULL: Layout = Layout { layout: VkPipelineLayout::NULL, set0: VkDescriptorSetLayout::NULL, push: 0, ndesc: 0 };

    /// Whether a layout was made: the C's answer of `vka_layout_of`.
    pub fn ok(self) -> bool {
        !self.layout.is_null()
    }
}

/// One set-0 binding of a pipeline: where it is, what it is, how many, and the stages that read it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Row {
    pub binding: u16,
    pub desc: u8,
    pub count: u16,
    pub stages: u16,
}

/// More set-0 bindings than [`MAXB`] in one pipeline: the red line, and no layout.
#[derive(Debug)]
pub struct TooMany;

/// A stage's set-0 records: the ones of set 0 that are not the pools', then a geometry shader's claim
/// words. Sorted by binding, so the same set of records gives the same rows whatever the order of the
/// stages; equal bindings keep their first order.
pub fn bindings(sh: &[Option<&'static Shader>; NSTAGE], compute: bool) -> Result<Vec<Row>, TooMany> {
    let mut rows: Vec<Row> = Vec::new();
    for (st, s) in sh.iter().enumerate() {
        let Some(s) = s else { continue };
        // Compute is stage 5; every other stage is a graphics one.
        if (st == 5) != compute {
            continue;
        }
        let e = unsafe { *s.e };
        let binds = unsafe { std::slice::from_raw_parts(s.b, e.bind_count as usize) };
        for b in binds {
            if b.set != SET_DRAW || b.kind == KIND_TEX_POOL || b.kind == KIND_SAMP_POOL {
                continue;
            }
            if rows.len() == MAXB {
                return Err(TooMany);
            }
            rows.push(Row { binding: b.binding, desc: b.desc, count: if b.count != 0 { b.count } else { 1 }, stages: stage_bit(e.stage) });
        }
        // The claim words of a geometry shader that writes memory.
        if s.gs_fx > 0 && rows.len() < MAXB {
            rows.push(Row { binding: GS_CLAIM_BINDING, desc: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER as u8, count: 1, stages: stage_bit(e.stage) });
        }
    }
    rows.sort_by_key(|r| r.binding);
    Ok(rows)
}

/// The descriptors a set of rows asks for: a count of 0 is one.
pub fn descriptors(rows: &[Row]) -> u32 {
    rows.iter().map(|r| r.count as u32).sum()
}

/// `stage_bit`: the Vulkan stage of an NVN one, 0 for the ones Vulkan has no bit for.
fn stage_bit(vks: u8) -> u16 {
    match vks {
        0 => VK_SHADER_STAGE_VERTEX_BIT as u16,
        1 => VK_SHADER_STAGE_TESSELLATION_CONTROL_BIT as u16,
        2 => VK_SHADER_STAGE_TESSELLATION_EVALUATION_BIT as u16,
        3 => VK_SHADER_STAGE_GEOMETRY_BIT as u16,
        4 => VK_SHADER_STAGE_FRAGMENT_BIT as u16,
        5 => VK_SHADER_STAGE_COMPUTE_BIT as u16,
        _ => 0,
    }
}

/// A hasher as cheap as the C's FNV: the short map is looked up once a draw. It starts at the C's
/// offset basis, as `vka_pw_fnv` does.
#[derive(Clone, Copy)]
pub struct Fnv(u64);

impl Default for Fnv {
    fn default() -> Fnv {
        Fnv(crate::gfx::pso::key::FNV0)
    }
}

impl Hasher for Fnv {
    fn write(&mut self, b: &[u8]) {
        self.0 = fnv(b, self.0);
    }
    fn write_usize(&mut self, v: usize) {
        self.write(&v.to_le_bytes());
    }
    fn write_u8(&mut self, v: u8) {
        self.write(&[v]);
    }
    fn write_u16(&mut self, v: u16) {
        self.write(&v.to_le_bytes());
    }
    fn write_u32(&mut self, v: u32) {
        self.write(&v.to_le_bytes());
    }
    fn write_u64(&mut self, v: u64) {
        self.write(&v.to_le_bytes());
    }
    fn finish(&self) -> u64 {
        self.0
    }
}

/// The short map's key: the shaders' addresses, the ones of the other kind left out, and whether this
/// is a compute layout.
#[cfg(all(target_os = "android", not(test)))]
fn short(sh: &[Option<&'static Shader>; NSTAGE], compute: bool) -> [u64; NSTAGE] {
    let mut k = [0u64; NSTAGE];
    for (st, s) in sh.iter().enumerate() {
        if (st == 5) == compute {
            k[st] = s.map_or(0, |s| std::ptr::from_ref(s) as u64);
        }
    }
    k
}

#[cfg(all(target_os = "android", not(test)))]
fn lock() -> std::sync::MutexGuard<'static, stats::Shared> {
    stats::lock()
}

/// The layout of these stages' records, with the pools' set 1. None: the driver refused it, and it is
/// remembered as refused so it is never tried again.
///
/// Every caller of the C's `vka_layout_of` tests its answer and skips the draw, the dispatch or the
/// prewarm key when it is 0, so nobody reads the layout out after a failure; this returns none instead
/// of filling one.
#[cfg(all(target_os = "android", not(test)))]
pub fn of(sh: &[Option<&'static Shader>; NSTAGE], compute: bool) -> Option<Layout> {
    let sk = short(sh, compute);
    if let Some(l) = lock().short.get(&sk).copied() {
        return l.ok().then_some(l);
    }
    let l = slow(sh, compute);
    lock().short.entry(sk).or_insert(l);
    l.ok().then_some(l)
}

/// The layout, made once: the rows' map first, then the two driver calls. `g_mu` is held from the
/// lookup by rows to the end, as in the C: a layout is made once, and no other lock is taken under it.
#[cfg(all(target_os = "android", not(test)))]
fn slow(sh: &[Option<&'static Shader>; NSTAGE], compute: bool) -> Layout {
    // The layout holds the pool's sets: made first (vka_tex.c).
    // SAFETY: the device is up and the texture pool is initialised before any pipeline is made.
    unsafe { vka_tex_bindless_ready() };
    let Ok(rows) = bindings(sh, compute) else {
        pvred_once!("more than {MAXB} set-0 bindings in one pipeline");
        return Layout::NULL;
    };
    let mut g = lock();
    if let Some(l) = g.rows.get(&rows).copied() {
        return l;
    }
    let ndesc = descriptors(&rows);
    // SAFETY: the device is up.
    let v = unsafe { vka::v() };
    let mut l = Layout::NULL;
    l.ndesc = ndesc;
    // DM_VK_PUSH_DESC=0 makes draw / compute layouts allocate and bind descriptor sets instead of
    // pushing them; on by default, and only where the device takes them.
    l.push = (v.push_desc != 0 && ndesc <= v.max_push) as c_int;
    let lb: Vec<VkDescriptorSetLayoutBinding> = rows
        .iter()
        .map(|r| VkDescriptorSetLayoutBinding {
            binding: r.binding.into(),
            descriptorType: r.desc.into(),
            descriptorCount: r.count.into(),
            stageFlags: r.stages.into(),
            pImmutableSamplers: std::ptr::null(),
        })
        .collect();
    let mut set0 = VkDescriptorSetLayout::NULL;
    let li = VkDescriptorSetLayoutCreateInfo {
        sType: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
        pNext: std::ptr::null(),
        flags: if l.push != 0 { VK_DESCRIPTOR_SET_LAYOUT_CREATE_PUSH_DESCRIPTOR_BIT_KHR } else { 0 },
        bindingCount: lb.len() as u32,
        pBindings: lb.as_ptr(),
    };
    // SAFETY: the create info and its bindings outlive the call.
    let mut r = unsafe { vka::vkCreateDescriptorSetLayout(v.dev, &li, std::ptr::null(), &mut set0) };
    l.set0 = set0;
    if r == VK_SUCCESS {
        // Set 1 the pool (bindless tables), set 2 the pool reads' bitmap when it is reported.
        let sets = [set0, unsafe { vka_bindless_layout() }, unsafe { vka_pfb_layout() }];
        let n = if sets[1].is_null() { 1 } else if sets[2].is_null() { 2 } else { 3 };
        let pi = VkPipelineLayoutCreateInfo { sType: VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO, setLayoutCount: n, pSetLayouts: sets.as_ptr(), ..Default::default() };
        // SAFETY: the three layouts outlive the call.
        r = unsafe { vka::vkCreatePipelineLayout(v.dev, &pi, std::ptr::null(), &mut l.layout) };
    }
    if r != VK_SUCCESS {
        static SAID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if SAID.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 8 {
            pvred!("pipeline layout of {} bindings ({} descriptors): {}", rows.len(), ndesc, r);
        }
        l.layout = VkPipelineLayout::NULL;
    }
    g.counters.nlayouts += 1;
    *g.rows.entry(rows).or_insert(l)
}

#[cfg(all(target_os = "android", not(test)))]
unsafe extern "C" {
    // vka_tex.c: the pool's sets, made before a layout holds them.
    pub fn vka_tex_bindless_ready();
    pub fn vka_bindless_layout() -> VkDescriptorSetLayout;
    pub fn vka_pfb_layout() -> VkDescriptorSetLayout;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::shader_lib::{Bind, Entry};

    /// A shader of `stage` with these records.
    fn mk(key: u64, stage: u8, gs_fx: i32, binds: &[Bind]) -> &'static Shader {
        let e: &'static Entry = Box::leak(Box::new(Entry { key, stage, bind_count: binds.len() as u16, .._entry() }));
        let b: &'static [Bind] = Box::leak(Box::new(binds.to_vec()));
        let s = Box::leak(Box::new(Shader::blank(key, std::ptr::null())));
        s.e = e;
        s.b = b.as_ptr();
        s.gs_fx = gs_fx;
        s
    }

    const fn _entry() -> Entry {
        Entry {
            key: 0,
            vin_types: 0,
            stage: 0,
            mod_count: 0,
            flags: 0,
            module: 0,
            bind: 0,
            bind_count: 0,
            fout_types: 0,
            local: [0; 3],
            fout_mask: 0,
            uint_mask: 0,
            shared: 0,
            c1_off: 0,
            c1_len: 0,
            vin_mask: 0,
            c1_off_hi: 0,
            reserved: 0,
        }
    }

    fn bind(kind: u8, desc: u8, binding: u16, set: u8, count: u16) -> Bind {
        Bind { kind, desc, binding, set, flags: 0, count, reg: 0, off: 0, skind: 0, dim: 0, sreg: 0, soff: 0, step: 0, bytes: 0 }
    }

    fn none() -> [Option<&'static Shader>; NSTAGE] {
        [None; NSTAGE]
    }

    #[test]
    fn the_rows_are_the_set_0_ones_of_every_stage() {
        let mut sh = none();
        sh[0] = Some(mk(1, 0, 0, &[bind(1, 1, 3, SET_DRAW, 2), bind(8, 2, 0, SET_DRAW, 0)]));
        sh[4] = Some(mk(2, 4, 0, &[bind(8, 2, 3, SET_DRAW, 1)]));
        let rows = bindings(&sh, false).unwrap();
        // A count of 0 is one; the vertex shader's binding 0 and the pixel shader's 3 are the same
        // binding, and the vertex one comes first.
        assert_eq!(
            rows,
            vec![
                Row { binding: 0, desc: 2, count: 1, stages: VK_SHADER_STAGE_VERTEX_BIT as u16 },
                Row { binding: 3, desc: 1, count: 2, stages: VK_SHADER_STAGE_VERTEX_BIT as u16 },
                Row { binding: 3, desc: 2, count: 1, stages: VK_SHADER_STAGE_FRAGMENT_BIT as u16 },
            ]
        );
        assert_eq!(descriptors(&rows), 4);
    }

    #[test]
    fn the_pools_are_not_set_0() {
        let mut sh = none();
        sh[0] = Some(mk(1, 0, 0, &[bind(KIND_TEX_POOL, 7, 0, SET_DRAW, 1), bind(KIND_SAMP_POOL, 3, 1, SET_DRAW, 1), bind(1, 1, 2, SET_DRAW, 1)]));
        sh[1] = Some(mk(2, 1, 0, &[bind(1, 1, 9, 1, 1)]));
        let rows = bindings(&sh, false).unwrap();
        assert_eq!(rows, vec![Row { binding: 2, desc: 1, count: 1, stages: VK_SHADER_STAGE_VERTEX_BIT as u16 }]);
    }

    #[test]
    fn compute_is_stage_five_only() {
        let mut sh = none();
        sh[0] = Some(mk(1, 0, 0, &[bind(1, 1, 1, SET_DRAW, 1)]));
        sh[5] = Some(mk(2, 5, 0, &[bind(1, 1, 2, SET_DRAW, 1)]));
        assert_eq!(bindings(&sh, true).unwrap(), vec![Row { binding: 2, desc: 1, count: 1, stages: VK_SHADER_STAGE_COMPUTE_BIT as u16 }]);
        assert_eq!(bindings(&sh, false).unwrap(), vec![Row { binding: 1, desc: 1, count: 1, stages: VK_SHADER_STAGE_VERTEX_BIT as u16 }]);
    }

    #[test]
    fn a_geometry_shader_that_writes_memory_claims_its_last_binding() {
        let mut sh = none();
        sh[3] = Some(mk(1, 3, 1, &[bind(1, 1, 4, SET_DRAW, 1)]));
        assert_eq!(
            bindings(&sh, false).unwrap(),
            vec![
                Row { binding: 4, desc: 1, count: 1, stages: VK_SHADER_STAGE_GEOMETRY_BIT as u16 },
                Row { binding: GS_CLAIM_BINDING, desc: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER as u8, count: 1, stages: VK_SHADER_STAGE_GEOMETRY_BIT as u16 },
            ]
        );
        // A geometry shader that writes nothing claims nothing.
        sh[3] = Some(mk(2, 3, 0, &[bind(1, 1, 4, SET_DRAW, 1)]));
        assert_eq!(bindings(&sh, false).unwrap().len(), 1);
    }

    #[test]
    fn more_than_maxb_rows_is_the_red_line() {
        let mut sh = none();
        // One record more than the line: the last one is refused, and so is the claim after it.
        let binds: Vec<Bind> = (0..=MAXB as u16).map(|i| bind(1, 1, i, SET_DRAW, 1)).collect();
        sh[0] = Some(mk(1, 0, 1, &binds));
        assert!(bindings(&sh, false).is_err());
        // Exactly at the line: every record is kept and the claim words are not.
        let binds: Vec<Bind> = (0..MAXB as u16).map(|i| bind(1, 1, i, SET_DRAW, 1)).collect();
        sh[0] = Some(mk(2, 0, 1, &binds));
        let rows = bindings(&sh, false).unwrap();
        assert_eq!(rows.len(), MAXB);
        assert_eq!(rows[MAXB - 1].binding, (MAXB - 1) as u16);
    }

    #[test]
    fn the_hasher_is_the_c_s_fnv() {
        let mut h = Fnv::default();
        h.write(b"abc");
        assert_eq!(h.finish(), fnv(b"abc", crate::gfx::pso::key::FNV0));
        let mut h = Fnv::default();
        h.write_u32(7);
        assert_eq!(h.finish(), fnv(&7u32.to_le_bytes(), crate::gfx::pso::key::FNV0));
    }
}
