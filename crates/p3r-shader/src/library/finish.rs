//! One translated shader → its library entry and modules: the passes in vk_android_build.py finish's order.

use super::json::Value;
use super::reflect::{self, Stage, kind};
use super::write::{EntryFields, ENTRY_SIZE, binding_records, entry, entry_hash};
use crate::passes::module::{Module, Result};
use crate::passes::{caps, io, promote, rawload, shuffle};
use std::collections::{BTreeSet, HashSet};

const SPEC_GL_DEPTH: u32 = 0;
const SPEC_ALPHA_FUNC: u32 = 1;
const SHARED_MAX: u32 = 32768;
const MOD_BASE: u32 = 0;
const MOD_UINT: u32 = 1;
const MOD_UINT_MIXED: u32 = 2;
const MOD_SHUFFLE_LDS: u32 = 4;
/// The translator's HMMA helper: its lowering is not ported (this game has no such instruction).
const HMMA_NAME: &[u8] = b"dmsh_hmma16816_f16";

/// What the translator was asked for this shader, as far as the library records it.
pub struct Job {
    pub key: u64,
    pub stage: Stage,
    pub c1: Vec<u8>,
    pub local: [u32; 3],
    pub shared: u64,
    pub no_facts: bool,
    pub early_fragment_tests: bool,
    pub transform_feedback: bool,
    /// vertex input locations the job already declares (its `attr`)
    pub attr: BTreeSet<u32>,
    /// this is the second translation, with the integer inputs declared
    pub retranslated: bool,
}

fn hex(s: &str) -> Result<Vec<u8>> {
    if s.len() % 2 != 0 || !s.is_ascii() {
        return Err("bad hex".into());
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(|_| "bad hex".to_string())).collect()
}

impl Job {
    /// From one job object of the translator's job file.
    pub fn from_json(v: &Value) -> Result<Job> {
        let text = |k: &str| v.get(k).and_then(Value::str).ok_or_else(|| format!("job: no {k}"));
        let flag = |k: &str| v.get(k).is_some_and(Value::truthy);
        let mut local = [1; 3];
        if let Some(l) = v.get("local").filter(|l| l.truthy()) {
            for (d, s) in local.iter_mut().zip(l.arr()) {
                *d = s.int().ok_or("job: bad local")? as u32;
            }
        }
        let mut attr = BTreeSet::new();
        if let Some(Value::Obj(a)) = v.get("attr") {
            for (k, _) in a {
                attr.insert(k.parse().map_err(|_| "job: bad attr")?);
            }
        }
        Ok(Job {
            key: u64::from_str_radix(text("key")?, 16).map_err(|_| "job: bad key")?,
            stage: Stage::parse(text("stage")?)?,
            c1: hex(text("c1")?)?,
            local,
            shared: v.get("shared").and_then(Value::int).unwrap_or(0) as u64,
            no_facts: flag("no_facts"),
            early_fragment_tests: flag("early_fragment_tests"),
            transform_feedback: flag("tf"),
            attr,
            retranslated: false,
        })
    }
}

/// What the profile's tables and the earlier shaders say about this one.
#[derive(Default)]
pub struct Context {
    /// vertex shader: the input locations its paired pixel shaders read
    pub paired_inputs: BTreeSet<u32>,
    /// pixel shader listed for dual-source blending (not ported)
    pub dual_want: bool,
    /// pixel shader drawn with mesh programs (not ported)
    pub mesh_prim: bool,
}

/// How often each pass changed something.
#[derive(Debug, Default, Clone)]
pub struct Stats {
    pub counts: std::collections::BTreeMap<&'static str, usize>,
}

impl Stats {
    fn hit(&mut self, name: &'static str, fired: bool) {
        *self.counts.entry(name).or_insert(0) += usize::from(fired);
    }
    pub fn add(&mut self, o: &Stats) {
        for (k, v) in &o.counts {
            *self.counts.entry(k).or_insert(0) += v;
        }
    }
}

pub struct Built {
    pub entry: [u8; ENTRY_SIZE],
    pub binds: Vec<u8>,
    pub c1: Vec<u8>,
    /// (variant, SPIR-V), the base module first. The caller validates them.
    pub modules: Vec<(u32, Vec<u8>)>,
    /// pixel shader: the input locations it reads, for its vertex shaders
    pub ps_inputs: Option<BTreeSet<u32>>,
    pub stats: Stats,
}

impl Built {
    pub fn hash(&self) -> String {
        entry_hash(&self.entry, &self.binds, &self.c1, self.modules.iter().map(|(v, d)| (*v, &d[..])))
    }
}

pub enum Outcome {
    /// These vertex inputs are used only as integer bits: translate again with them declared uint, then finish
    /// that module with `retranslated` set and them added to `attr`.
    Retranslate(Vec<u32>),
    Built(Box<Built>),
}

/// The pixel shader's extra modules and the mask of its integer targets.
fn ps_variants(m: &Module, st: &mut Stats) -> Result<(Vec<(u32, Vec<u8>)>, u32)> {
    let mut out = Vec::new();
    let mut mask = 0;
    let float: BTreeSet<u32> = io::io(m, crate::passes::module::SC_OUTPUT)?
        .into_iter()
        .filter(|&(_, (_, t))| m.int_type(m.scalar_of(t)).is_none())
        .map(|(l, _)| l)
        .collect();
    let from_int: BTreeSet<u32> = io::int_outputs(m)?.intersection(&float).copied().collect();
    if !from_int.is_empty() || !io::const_written_outputs(m)?.is_empty() {
        let mut u = m.copy();
        if !io::retype_outputs(&mut u, &float)?.is_empty() {
            out.push((MOD_UINT, u.data()));
            st.hit("retype_outputs (uint)", true);
        }
        if !from_int.is_empty() && float.difference(&from_int).next().is_some() {
            let mut u = m.copy();
            let done = io::retype_outputs(&mut u, &from_int)?;
            if !done.is_empty() {
                out.push((MOD_UINT_MIXED, u.data()));
                mask = done.iter().filter(|&&l| l < 8).map(|l| 1 << l).sum();
                st.hit("retype_outputs (mixed)", true);
            }
        }
    }
    Ok((out, mask))
}

pub fn finish(job: &Job, spv: &[u8], res_json: &[u8], ctx: &Context) -> Result<Outcome> {
    let mut st = Stats::default();
    let stage = job.stage;
    if stage == Stage::Ds || stage == Stage::Hs {
        return Err("tessellation stages are not ported".into());
    }
    if ctx.dual_want {
        return Err("dual-source output is not ported".into());
    }
    if ctx.mesh_prim {
        return Err("per-primitive inputs are not ported".into());
    }
    let res = reflect::Res::parse(res_json)?;
    if res.mesh {
        return Err("mesh programs are not ported".into());
    }
    let mut m = Module::parse(spv)?;
    if stage == Stage::Vs && !job.retranslated {
        let extra: Vec<u32> = io::integer_only_inputs(&m)?.into_iter().filter(|l| !job.attr.contains(l)).collect();
        if !extra.is_empty() {
            return Ok(Outcome::Retranslate(extra));
        }
    }
    let vcull = stage == Stage::Gs && io::private_viewport_mask(&mut m)?;
    st.hit("private_viewport_mask", vcull);
    if stage == Stage::Vs {
        let split = io::split_input_arrays(&mut m)?;
        st.hit("split_input_arrays", !split.is_empty());
    }
    let n = caps::strip_unused_caps(&mut m);
    st.hit("strip_unused_caps", n > 0);
    let n = caps::formatless_storage_caps(&mut m)?;
    st.hit("formatless_storage_caps", n > 0);
    let n = caps::extended_format_caps(&mut m)?;
    st.hit("extended_format_caps", n > 0);
    let n = caps::workgroup_plain_arrays(&mut m)?;
    st.hit("workgroup_plain_arrays", n > 0);
    let n = caps::precise_minmax(&mut m);
    st.hit("precise_minmax", n > 0);
    let n = caps::txq_extra_components(&mut m)?;
    st.hit("txq_extra_components", n > 0);
    if stage == Stage::Cs && m.names.iter().any(|(&i, n)| n == HMMA_NAME && m.functions().contains(&i)) {
        return Err("the HMMA helper's lowering is not ported".into());
    }
    // lower_image_offsets runs inside promote_locals; counted apart.
    let fetch = m.ins.iter().any(|x| (x[0] & 0xffff) == 95 && x.len() >= 6 && x[5] & 0x10 != 0);
    let sample = m.ins.iter().any(|x| matches!(x[0] & 0xffff, 87..=90) && {
        let mi = if (x[0] & 0xffff) < 89 { 5 } else { 6 };
        x.len() > mi && x[mi] & 0x10 != 0
    });
    st.hit("lower_image_offsets (fetch)", fetch);
    st.hit("lower_sample_offsets", sample);
    let before = m.ins.len();
    promote::promote_locals(&mut m)?;
    st.hit("promote_locals/simplify_helpers", m.ins.len() != before);
    let n = promote::loop_pool_search(&mut m)?;
    st.hit("loop_pool_search", n > 0);
    let n = caps::buffer_textures_split(&mut m)?;
    st.hit("buffer_textures_split", n > 0);
    let n = caps::nonuniform_arrays(&mut m)?;
    st.hit("nonuniform_arrays", n > 0);
    let mut binds = reflect::bind(stage, &mut m, &res)?;
    let tables: HashSet<u32> = binds.iter().filter(|e| e.kind == kind::GMEM_MAP).map(|e| e.id).collect();
    let n = rawload::cache_raw_loads(&mut m, &tables)?;
    st.hit("cache_raw_loads", n > 0);
    let mut ps_inputs = None;
    if stage == Stage::Vs {
        let have = io::io_locations(&m, crate::passes::module::SC_OUTPUT)?;
        let want: BTreeSet<u32> = ctx.paired_inputs.iter().copied().filter(|l| !have.contains_key(l)).collect();
        let pad = io::init_outputs(&mut m, &want)?;
        st.hit("init_outputs (padded)", !pad.is_empty());
    } else if stage == Stage::Ps {
        ps_inputs = Some(io::io_locations(&m, crate::passes::module::SC_INPUT)?.into_keys().collect());
    }
    let gl = matches!(stage, Stage::Vs | Stage::Gs) && io::gl_depth(&mut m, SPEC_GL_DEPTH)?;
    st.hit("gl_depth", gl);
    let alpha = stage == Stage::Ps && io::alpha_test(&mut m, SPEC_ALPHA_FUNC)?;
    st.hit("alpha_test", alpha);
    let mut mods = vec![(MOD_BASE, m.data())];
    let mut uint_mask = 0;
    if stage == Stage::Ps {
        let (more, mask) = ps_variants(&m, &mut st)?;
        mods.extend(more);
        uint_mask = mask;
    }
    if stage == Stage::Cs {
        let mut x = m.copy();
        if shuffle::shuffle_lds(&mut x, SHARED_MAX)? > 0 {
            mods.push((MOD_SHUFFLE_LDS, x.data()));
            st.hit("shuffle_lds", true);
        }
    }
    let fa = reflect::facts(stage, &m, &res)?;
    let mut flags = fa.flags;
    for (on, f) in [
        (job.early_fragment_tests, reflect::F_EARLY_Z),
        (job.transform_feedback, reflect::F_TF),
        (job.no_facts, reflect::F_NO_FACTS),
        (gl, reflect::F_GL_DEPTH),
        (alpha, reflect::F_ALPHA_TEST),
        (vcull, reflect::F_VIEWPORT_CULL),
    ] {
        if on {
            flags |= f;
        }
    }
    let mut shared = job.shared;
    for e in binds.iter_mut().filter(|e| e.kind == kind::SHARED_SPILL) {
        match res.shared_spill {
            Some((bytes, workgroup)) => {
                e.bytes = bytes;
                shared = workgroup;
            }
            None => e.kind = kind::UNKNOWN, // the replay then refuses the shader
        }
    }
    let records = binding_records(&binds)?;
    let fields = EntryFields {
        key: job.key,
        stage: stage as u8,
        modules: mods.len(),
        flags,
        local: job.local,
        shared,
        uint_mask,
        vin: &fa.vin,
        fout: &fa.fout,
        c1_len: job.c1.len(),
    };
    let entry = entry(&fields, binds.len())?;
    Ok(Outcome::Built(Box::new(Built {
        entry,
        binds: records,
        c1: job.c1.clone(),
        modules: mods,
        ps_inputs,
        stats: st,
    })))
}
