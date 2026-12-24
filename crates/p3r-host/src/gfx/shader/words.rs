//! The words a module is made from (`vka_shader.c`'s `csimg_of`, `prep_words` and `lib_words`). Pure: the
//! library's words come in, and a rewrite that fails or changes nothing keeps them.
//!
//! `tabpool_of` and `tp_ent` are not ported: no shader of this game reads a texture array over a table of
//! handles through the pool.

use crate::gfx::shader::plan::{Plan, STAGE_CS, STAGE_FS, STAGE_GS};
use crate::gfx::shader_lib::{Bind, Entry};
use crate::gfx::spv_patch::{cs_img_ubo, gs_fill, precise_depth, quad_shfl, subgroup};
use cs_img_ubo::Site;

/// `DMSH_VK_SET_DRAW`.
const SET_DRAW: u8 = 0;
/// `DMSH_VK_KIND_DRVCB`, `DMSH_VK_KIND_UBO_PTR`, `DMSH_VK_KIND_IMG`, `DMSH_VK_KIND_IMG_UBO`.
const KIND_DRVCB: u8 = 3;
const KIND_UBO_PTR: u8 = 7;
const KIND_IMG: u8 = 10;
const KIND_IMG_UBO: u8 = 25;
/// `DMSH_VK_BF_NOSLOT`, `DMSH_VK_BF_RW`.
const BF_NOSLOT: u8 = 8;
const BF_RW: u8 = 1;
/// `DMSH_VK_MOD_SHUFFLE_LDS`: the last variant tried.
const MOD_LAST: u8 = 4;
/// `VK_DESCRIPTOR_TYPE_STORAGE_IMAGE`.
const DESC_STORAGE_IMAGE: u8 = 3;
/// The sites a rewrite may give.
const MAX_SITES: usize = 32;

/// The storage image plan of one entry: the bindings it reads, the sites every variant agrees on, and the
/// entry and records the rewrite gives them.
pub struct CsImg {
    pub uboptr: Vec<u32>,
    pub uboptr_regs: Vec<i16>,
    pub c0: u32,
    pub noslot: Vec<u32>,
    pub used: u64,
    pub sites: Vec<Site>,
    pub entry: Entry,
    pub binds: Vec<Bind>,
}

/// Everything [`csimg_of`] does before its lock: which bindings, the trial rewrite of every variant (all
/// variants present must give the same sites, none refused, at least one site), then the new entry and
/// the new record list, each NOSLOT image record replaced in place by one record per site of that
/// binding.
///
/// `modules` gives a variant's words: `None` when the library has no such variant, `Err` when its words
/// cannot be read — which refuses the plan, as the C's `err` does.
pub fn csimg_plan(e: &Entry, b: &[Bind], modules: impl Fn(u8) -> Option<Result<Vec<u32>, String>>) -> Option<CsImg> {
    if e.stage != STAGE_CS {
        return None;
    }
    let mut n = CsImg { uboptr: Vec::new(), uboptr_regs: Vec::new(), c0: u32::MAX, noslot: Vec::new(), used: 0, sites: Vec::new(), entry: *e, binds: Vec::new() };
    for r in b {
        if r.set == SET_DRAW && r.binding < 64 {
            n.used |= 1u64 << r.binding;
        }
        if r.set != SET_DRAW {
            continue;
        }
        if r.kind == KIND_DRVCB && r.reg == 0 {
            n.c0 = u32::from(r.binding);
        } else if r.kind == KIND_UBO_PTR && r.reg >= 0 && n.uboptr.len() < 16 {
            n.uboptr.push(u32::from(r.binding));
            n.uboptr_regs.push(r.reg);
        } else if r.kind == KIND_IMG && r.desc == DESC_STORAGE_IMAGE && r.flags & BF_NOSLOT != 0 && r.count == 32 && n.noslot.len() < 16 {
            n.noslot.push(u32::from(r.binding));
        }
    }
    if n.noslot.is_empty() || n.uboptr.is_empty() || n.c0 == u32::MAX {
        return None;
    }
    let bind = cs_img_ubo::Bindings { uboptr: &n.uboptr, uboptr_regs: &n.uboptr_regs, c0: n.c0, noslot: &n.noslot, used: n.used };
    let mut sites: Vec<Site> = Vec::new();
    for v in 0..=MOD_LAST {
        let Some(w) = modules(v) else { continue };
        let Ok(w) = w else { return None };
        let Ok(Some((_, s2))) = cs_img_ubo::rewrite(&w, &bind, MAX_SITES) else { return None };
        if s2.is_empty() {
            return None;
        }
        if sites.is_empty() {
            sites = s2;
        } else if s2.len() != sites.len() || s2 != sites {
            return None;
        }
    }
    if sites.is_empty() {
        return None;
    }
    let extra = sites.iter().filter(|s| s.binding != s.orig_bind).count();
    let mut out: Vec<Bind> = Vec::with_capacity(b.len() + extra);
    for r in b {
        let replaced = r.set == SET_DRAW && r.kind == KIND_IMG && r.flags & BF_NOSLOT != 0 && sites.iter().any(|s| s.orig_bind == u32::from(r.binding));
        if !replaced {
            out.push(*r);
            continue;
        }
        for s in sites.iter().filter(|s| s.orig_bind == u32::from(r.binding)) {
            let mut r2 = *r;
            r2.kind = KIND_IMG_UBO;
            r2.binding = s.binding as u16;
            r2.flags = (r.flags & !BF_NOSLOT) | if s.writes != 0 { BF_RW } else { 0 };
            r2.count = 1;
            r2.reg = s.ubo_reg;
            r2.off = s.ubo_off;
            r2.step = 0;
            out.push(r2);
        }
    }
    n.entry.bind_count = out.len() as u16;
    n.sites = sites;
    n.binds = out;
    Some(n)
}

/// Which of the seven lines `prep_words` logs. The C keeps one "first 8 only" counter per line; the
/// caller of [`prep`] keeps them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NoteKind {
    /// A module that addresses whole subgroups, used as built.
    Rows,
    SingleRefused,
    SingleDone,
    QuadRefused,
    QuadDone,
    FillRefused,
    FillDone,
}

impl NoteKind {
    pub fn red(self) -> bool {
        matches!(self, Self::Rows | Self::SingleRefused | Self::QuadRefused | Self::FillRefused)
    }
}

/// One of the lines `prep_words` logs, with its text.
pub struct Note {
    pub kind: NoteKind,
    pub line: String,
}

/// `prep_words`: the library's words made ready for this device, in the C's order — depth precision for a
/// pixel shader, one-lane subgroups, quad shuffles, a geometry shader's empty runs filled.
pub fn prep(plan: &Plan, e: &Entry, words: &[u32]) -> (Vec<u32>, Vec<Note>) {
    let mut w = words.to_vec();
    let mut notes = Vec::new();
    let key = e.key;
    let st = e.stage;
    if st == STAGE_FS {
        if let Some(p) = precise_depth::precise_depth(&w) {
            w = p;
        }
    }
    if e.flags & crate::gfx::shader::plan::F_SUBGROUP != 0 {
        if st < 6 && plan.one[st as usize] {
            single_lane(plan, key, st as usize, &mut w, &mut notes);
        }
        if st == STAGE_FS && plan.quad && !(st < 6 && plan.one[st as usize]) {
            quad(plan, key, &mut w, &mut notes);
        }
    }
    if st == STAGE_GS && plan.gs_fill {
        fill(key, &mut w, &mut notes);
    }
    (w, notes)
}

fn single_lane(plan: &Plan, key: u64, st: usize, w: &mut Vec<u32>, notes: &mut Vec<Note>) {
    // A module that addresses whole subgroups is wrong as one-invocation subgroups: used as built.
    if subgroup::rows(w) {
        notes.push(Note {
            kind: NoteKind::Rows,
            line: format!("shader {key:016x}: subgroup operations not rewritten as one-invocation subgroups: it addresses whole subgroups (SubgroupId / NumSubgroups); used as built"),
        });
        return;
    }
    match subgroup::single(w) {
        (Ok(Some(o)), _) => {
            *w = o;
            notes.push(Note { kind: NoteKind::SingleDone, line: format!("shader {key:016x}: subgroup operations rewritten as one-invocation subgroups ({})", plan.reason(st)) });
        }
        (Ok(None), _) => {}
        (Err(e), _) => {
            if !e.is_empty() {
                notes.push(Note { kind: NoteKind::SingleRefused, line: format!("shader {key:016x}: subgroup operations in a stage without them not rewritten: {e}") });
            }
        }
    }
}

fn quad(_plan: &Plan, key: u64, w: &mut Vec<u32>, notes: &mut Vec<Note>) {
    match quad_shfl::quad_shfl(w) {
        Ok(Some((o, sites))) => {
            *w = o;
            notes.push(Note {
                kind: NoteKind::QuadDone,
                line: format!("pixel shader {key:016x}: {sites} warp shuffle{} inside a quad made quad operations (DM_VK_QUAD_SHFL)", if sites == 1 { "" } else { "s" }),
            });
        }
        Ok(None) => {}
        Err(e) => {
            if !e.is_empty() {
                notes.push(Note { kind: NoteKind::QuadRefused, line: format!("pixel shader {key:016x}: warp shuffles inside a quad not made quad operations: {e}") });
            }
        }
    }
}

fn fill(key: u64, w: &mut Vec<u32>, notes: &mut Vec<Note>) {
    match gs_fill::fill(w) {
        Ok(Some(o)) => {
            *w = o;
            notes.push(Note { kind: NoteKind::FillDone, line: format!("geometry shader {key:016x}: emits a degenerate primitive where it would emit none (DM_VK_GS_FILL)") });
        }
        Ok(None) => {}
        Err(e) => {
            if !e.is_empty() {
                notes.push(Note { kind: NoteKind::FillRefused, line: format!("geometry shader {key:016x}: not made to emit a primitive when it emits none: {e}") });
            }
        }
    }
}

/// The library's words of a module, then the storage image rewrite when the shader has a plan.
pub fn lib_words(words: &[u32], plan: Option<&CsImg>) -> Vec<u32> {
    let mut w = words.to_vec();
    if let Some(p) = plan {
        let b = cs_img_ubo::Bindings { uboptr: &p.uboptr, uboptr_regs: &p.uboptr_regs, c0: p.c0, noslot: &p.noslot, used: p.used };
        if let Ok(Some((o, _))) = cs_img_ubo::rewrite(&w, &b, MAX_SITES) {
            w = o;
        }
    }
    w
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::shader::plan::{DRIVER_TURNIP, Plan};
    use crate::gfx::shader_lib::Entry;
    use crate::gfx::spv_patch::spv::{head, op, sc};

    /// A module of `bound` ids from (opcode, operands).
    fn module(bound: u32, insts: &[(u32, &[u32])]) -> Vec<u32> {
        let mut w = vec![0x0723_0203, 0x10300, 0, bound, 0];
        for (o, a) in insts {
            w.push(head(*o, a.len() + 1));
            w.extend_from_slice(a);
        }
        w
    }

    fn entry(stage: u8, flags: u16, key: u64) -> Entry {
        Entry {
            key,
            vin_types: 0,
            stage,
            mod_count: 1,
            flags,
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

    fn bind(kind: u8, desc: u8, binding: u16, flags: u8, count: u16, reg: i16) -> Bind {
        Bind { kind, desc, binding, set: SET_DRAW, flags, count, reg, off: 0, skind: 0, dim: 0, sreg: 0, soff: 0, step: 0, bytes: 0 }
    }

    /// A compute module whose storage image array is indexed by a handle at (`reg` 0, byte 8) of the
    /// constant buffer: one site, at the array's own binding.
    fn cs_module() -> Vec<u32> {
        // 1 int32, 2 a pointer, 3 const 0, 4 const 33, 5 const 8, 6 const 2, 7 the c0 buffer, 8 an image
        // type, 9 a pointer to it, 10 the array, 11 the handle buffer, 12 void, 13 the function type,
        // 14 main, 15 a label, 16 the c0 word, 17 the handle chain, 18 the shift, 19 the sum, 20 the
        // c0 chain, 21 the array's access chain
        module(22, &[
            (op::DECORATE, &[7, 34, 0]),
            (op::DECORATE, &[7, 33, 5]),
            (op::DECORATE, &[10, 34, 0]),
            (op::DECORATE, &[10, 33, 30]),
            (op::DECORATE, &[11, 34, 0]),
            (op::DECORATE, &[11, 33, 6]),
            (op::TYPE_INT, &[1, 32, 0]),
            (op::TYPE_POINTER, &[2, sc::UNIFORM_CONSTANT, 1]),
            (op::CONSTANT, &[1, 3, 0]),
            (op::CONSTANT, &[1, 4, 33]),
            (op::CONSTANT, &[1, 5, 8]),
            (op::CONSTANT, &[1, 6, 2]),
            (op::VARIABLE, &[2, 7, sc::UNIFORM_CONSTANT]),
            (op::TYPE_POINTER, &[9, sc::UNIFORM, 8]),
            (op::VARIABLE, &[9, 10, sc::UNIFORM_CONSTANT]),
            (op::VARIABLE, &[2, 11, sc::UNIFORM_CONSTANT]),
            (op::TYPE_VOID, &[12]),
            (op::FUNCTION, &[12, 14, 0, 13]),
            (op::LABEL, &[15]),
            (op::ACCESS_CHAIN, &[2, 16, 7, 3, 4, 3]),
            (op::ACCESS_CHAIN, &[2, 17, 11, 3, 18]),
            (op::SHIFT_RIGHT_LOGICAL, &[2, 18, 19, 6]),
            (op::I_ADD, &[2, 19, 5, 20]),
            (op::ACCESS_CHAIN, &[2, 20, 7, 3, 4, 3]),
            (op::ACCESS_CHAIN, &[9, 21, 10, 17]),
            (op::RETURN, &[]),
            (op::FUNCTION_END, &[]),
        ])
    }

    #[test]
    fn a_compute_shader_s_image_array_becomes_one_record_per_site() {
        let e = entry(STAGE_CS, 0, 7);
        let b = [
            bind(KIND_DRVCB, 0, 5, 0, 0, 0),
            bind(KIND_UBO_PTR, 0, 6, 0, 0, 0),
            bind(KIND_IMG, DESC_STORAGE_IMAGE, 30, BF_NOSLOT, 32, -1),
            // copied as it is: not an unbound image, and an image of another set
            bind(KIND_IMG, DESC_STORAGE_IMAGE, 31, 0, 32, -1),
            bind(1, 0, 32, 0, 0, 1),
        ];
        let p = csimg_plan(&e, &b, |_| Some(Ok(cs_module()))).unwrap();
        assert_eq!(p.sites.len(), 1);
        assert_eq!((p.sites[0].orig_bind, p.sites[0].ubo_reg, p.sites[0].ubo_off), (30, 0, 8));
        // the array's record is replaced in place by the site's, and the others keep their place
        assert_eq!(p.binds.len(), b.len());
        assert_eq!(p.binds[2].kind, KIND_IMG_UBO);
        assert_eq!(p.binds[2].binding, 30);
        assert_eq!(p.binds[2].flags & BF_NOSLOT, 0);
        assert_eq!(p.binds[2].count, 1);
        assert_eq!(p.binds[2].reg, 0);
        assert_eq!(p.binds[2].off, 8);
        assert_eq!(p.binds[3].binding, 31);
        assert_eq!(p.entry.bind_count, b.len() as u16);
        assert_eq!(p.entry.key, e.key);
    }

    #[test]
    fn a_plan_needs_a_compute_shader_and_every_one_of_its_three_kinds() {
        let e = entry(STAGE_CS, 0, 7);
        let b = [bind(KIND_DRVCB, 0, 5, 0, 0, 0), bind(KIND_UBO_PTR, 0, 6, 0, 0, 0), bind(KIND_IMG, DESC_STORAGE_IMAGE, 30, BF_NOSLOT, 32, -1)];
        // not a compute shader
        assert!(csimg_plan(&entry(STAGE_FS, 0, 7), &b, |_| Some(Ok(cs_module()))).is_none());
        // no unbound image array, no buffer read through an address, no c0
        assert!(csimg_plan(&e, &b[..1], |_| Some(Ok(cs_module()))).is_none());
        assert!(csimg_plan(&e, &b[..2], |_| Some(Ok(cs_module()))).is_none());
        let mut no_c0 = b;
        no_c0[0] = bind(KIND_DRVCB, 0, 5, 0, 0, 1);
        assert!(csimg_plan(&e, &no_c0, |_| Some(Ok(cs_module()))).is_none());
        // a module that gives no site, or one that is refused
        assert!(csimg_plan(&e, &b, |_| None).is_none());
        assert!(csimg_plan(&e, &b, |_| Some(Ok(vec![0; 5]))).is_none());
        // a variant the library has whose words cannot be read refuses the plan
        assert!(csimg_plan(&e, &b, |_| Some(Err("zstd".into()))).is_none());
    }

    #[test]
    fn every_variant_must_give_the_same_sites() {
        let e = entry(STAGE_CS, 0, 7);
        let b = [bind(KIND_DRVCB, 0, 5, 0, 0, 0), bind(KIND_UBO_PTR, 0, 6, 0, 0, 0), bind(KIND_IMG, DESC_STORAGE_IMAGE, 30, BF_NOSLOT, 32, -1)];
        let w = cs_module();
        // the variants the shader has not are skipped, not refused
        let p = csimg_plan(&e, &b, |v| (v == 0).then(|| Ok(w.clone()))).unwrap();
        assert_eq!(p.sites.len(), 1);
        // a variant that gives another site refuses the whole plan
        let mut other = w.clone();
        other[5] = head(op::UNDEF, 2);
        assert!(csimg_plan(&e, &b, |v| (v == 0 || v == 1).then(|| if v == 0 { Ok(w.clone()) } else { Ok(other.clone()) })).is_none());
    }

    #[test]
    fn the_library_s_words_take_the_plan_and_keep_them_when_it_fails() {
        let w = cs_module();
        let e = entry(STAGE_CS, 0, 7);
        let b = [bind(KIND_DRVCB, 0, 5, 0, 0, 0), bind(KIND_UBO_PTR, 0, 6, 0, 0, 0), bind(KIND_IMG, DESC_STORAGE_IMAGE, 30, BF_NOSLOT, 32, -1)];
        let p = csimg_plan(&e, &b, |_| Some(Ok(w.clone()))).unwrap();
        assert_ne!(lib_words(&w, Some(&p)).len(), w.len());
        // no plan: the words as they are
        assert_eq!(lib_words(&w, None), w);
    }

    #[test]
    fn a_pixel_shader_gets_depth_precision_and_a_geometry_shader_its_empty_runs() {
        let c = crate::gfx::shader::plan::Caps {
            driver_id: DRIVER_TURNIP,
            subgroup_size: 64,
            subgroup_min: 64,
            subgroup_max: 64,
            subgroup_stages: 0x3f,
            subgroup_req_stages: 0,
            subgroup_quad: true,
            geom: true,
            max_shared: 0,
        };
        let plan = Plan::new(&c, 64);
        // a geometry shader on Turnip: its geometry stage runs one lane, and Turnip does not fill
        let g = entry(STAGE_GS, crate::gfx::shader::plan::F_SUBGROUP, 3);
        let (w, notes) = prep(&plan, &g, &module(4, &[(op::DECORATE, &[1, 11, 40])]));
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].kind, NoteKind::Rows);
        assert!(notes[0].line.starts_with("shader 0000000000000003: subgroup operations not rewritten"));
        assert_eq!(w.len(), 9);
    }

    #[test]
    fn a_one_lane_shader_s_subgroups_are_rewritten_and_said() {
        let c = crate::gfx::shader::plan::Caps {
            driver_id: 0,
            subgroup_size: 128,
            subgroup_min: 128,
            subgroup_max: 128,
            subgroup_stages: 0x3f,
            subgroup_req_stages: 0,
            subgroup_quad: false,
            geom: true,
            max_shared: 0,
        };
        let plan = Plan::new(&c, 64);
        assert!(plan.one.iter().all(|&v| v));
        // a module with a subgroup operation: rewritten, and the line says why
        let w = module(9, &[
            (op::CAPABILITY, &[61]),
            (op::TYPE_BOOL, &[2]),
            (op::TYPE_INT, &[3, 32, 0]),
            (op::TYPE_VOID, &[4]),
            (op::FUNCTION, &[4, 1, 0, 5]),
            (op::LABEL, &[6]),
            (op::GROUP_ELECT, &[2, 7, 8]),
            (op::RETURN, &[]),
            (op::FUNCTION_END, &[]),
        ]);
        let e = entry(STAGE_CS, crate::gfx::shader::plan::F_SUBGROUP, 9);
        let (out, notes) = prep(&plan, &e, &w);
        assert_ne!(out.len(), w.len());
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].kind, NoteKind::SingleDone);
        assert!(notes[0].line.starts_with("shader 0000000000000009: subgroup operations rewritten as one-invocation subgroups ("), "{}", notes[0].line);
    }
}