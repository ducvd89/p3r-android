//! How this device runs a library's modules (`vka_shader.c`'s `sg_plan`, `shuffle_plan`, `quad_shfl`,
//! `gs_fill`, `cs_variant`, `refusal`). Pure: what it needs of the device comes in as [`Caps`], and the
//! log lines come back as text for the caller to log.
//!
//! A module built for 64-lane subgroups splits ballots and shuffles into 32-lane halves, so it is right on
//! 32 or 64 lanes; one built for n lanes, on n.

use crate::gfx::shader_lib::{Bind, Entry};

/// `VK_DRIVER_ID_MESA_TURNIP`.
pub const DRIVER_TURNIP: i32 = 18;
/// `VK_DRIVER_ID_QUALCOMM_PROPRIETARY`.
pub const DRIVER_QUALCOMM: i32 = 8;
/// `DMSH_VK_SHARED_MAX` (`dm/gfx/nvn/dmsh_abi_vk.h`): the shared memory a shuffle-through-memory module
/// needs.
pub const SHARED_MAX: u32 = 32768;

/// `DMSH_VK_F_SUBGROUP`.
pub const F_SUBGROUP: u16 = 4;
const F_NV_PASSTHROUGH: u16 = 16;
const F_NV_VIEWPORT: u16 = 32;
const F_INTERLOCK: u16 = 64;

/// `DMSH_VK_BF_RW`.
const BF_RW: u8 = 1;
/// `DMSH_VK_KIND_SBUF`, `DMSH_VK_KIND_SBUF_UBO`, `DMSH_VK_KIND_IMG`, `DMSH_VK_KIND_TEX_UBO`,
/// `DMSH_VK_KIND_TEX_DYN`, `DMSH_VK_KIND_SAMP_DYN`, `DMSH_VK_KIND_UNKNOWN`.
const KIND_SBUF: u8 = 5;
const KIND_SBUF_UBO: u8 = 6;
const KIND_IMG: u8 = 10;
const KIND_TEX_UBO: u8 = 14;
const KIND_TEX_DYN: u8 = 23;
const KIND_SAMP_DYN: u8 = 24;
const KIND_UNKNOWN: u8 = 255;

/// `DMSH_VK_STAGE_GS`, `DMSH_VK_STAGE_FS`, `DMSH_VK_STAGE_CS`.
pub const STAGE_GS: u8 = 3;
pub const STAGE_FS: u8 = 4;
pub const STAGE_CS: u8 = 5;
/// `VK_DESCRIPTOR_TYPE_STORAGE_IMAGE`.
const DESC_STORAGE_IMAGE: u8 = 3;

/// The six stages `sg_plan` plans, in its order, with their `VkShaderStageFlags` bit.
const STAGE_BIT: [u32; 6] = [1, 2, 4, 8, 16, 32];
const STAGE_NAME: [&str; 6] = ["vertex", "tess control", "tess evaluation", "geometry", "fragment", "compute"];

/// What of the device a plan is made from.
#[derive(Clone, Copy)]
pub struct Caps {
    pub driver_id: i32,
    pub subgroup_size: u32,
    pub subgroup_min: u32,
    pub subgroup_max: u32,
    /// `VkShaderStageFlags` with subgroup operations.
    pub subgroup_stages: u32,
    /// The stages a pipeline may pin the subgroup size in.
    pub subgroup_req_stages: u32,
    pub subgroup_quad: bool,
    pub geom: bool,
    pub max_shared: u32,
}

/// How the library's modules run here.
#[derive(Clone, Copy, Default)]
pub struct Plan {
    /// The subgroup size each stage's pipelines require; 0 = none.
    pub pin: [u32; 6],
    /// A stage whose subgroup operations run as one-invocation subgroups.
    pub one: [bool; 6],
    /// Compute subgroup shuffles through workgroup memory.
    pub shuffle_lds: bool,
    /// Quad operations in the fragment stage.
    pub quad: bool,
    /// A geometry shader's empty runs filled.
    pub gs_fill: bool,
    /// The device's subgroup stages, with the geometry stage taken off on Turnip.
    pub stages: u32,
    pub turnip: bool,
}

/// `SG_OK`: a size a module built for `sg` lanes is right for.
fn ok(sg: u32, n: u32) -> bool {
    if sg == 64 {
        n == 32 || n == 64
    } else {
        n == sg
    }
}

fn hex(v: u64) -> String {
    if v == 0 {
        "0".into()
    } else {
        format!("{v:#x}")
    }
}

/// `sg_plan`'s per-stage decision: the pin, the stages that run one lane, and whether a stage is one
/// lane because its size is wrong for the library or varies unpinned.
fn stages(c: &Caps, sg: u32) -> (u32, u32, [u32; 6], [bool; 6], bool) {
    // No pinning on Qualcomm's own driver: its compiler crashes making some pinned compute pipelines.
    let pin_stages = if c.driver_id != DRIVER_QUALCOMM { c.subgroup_req_stages } else { 0 };
    let mut pin = 0;
    if c.subgroup_min != c.subgroup_max && pin_stages != 0 {
        let mut v = sg;
        while v >= 32 && pin == 0 {
            if ok(sg, v) && v >= c.subgroup_min && v <= c.subgroup_max {
                pin = v;
            }
            v /= 2;
        }
    }
    // Turnip's geometry stage computes subgroup operations wrong at a pinned 64.
    let mut have = c.subgroup_stages;
    if c.driver_id == DRIVER_TURNIP {
        have &= !STAGE_BIT[3];
    }
    let (mut p, mut one, mut one_new) = ([0; 6], [false; 6], false);
    for (i, b) in STAGE_BIT.iter().enumerate() {
        if have & b == 0 {
            one[i] = true;
        } else if pin != 0 && pin_stages & b != 0 {
            p[i] = pin;
        } else if !ok(sg, c.subgroup_size) || c.subgroup_min != c.subgroup_max {
            one[i] = true;
            one_new = true;
        }
    }
    (pin, pin_stages, p, one, one_new)
}

impl Plan {
    /// `sg_plan` and `shuffle_plan` of the C, for a library built for `sg` lanes.
    pub fn new(c: &Caps, sg: u32) -> Plan {
        let (_, _, pin, one, _) = stages(c, sg);
        let mut have = c.subgroup_stages;
        if c.driver_id == DRIVER_TURNIP {
            have &= !STAGE_BIT[3];
        }
        Plan {
            pin,
            one,
            shuffle_lds: c.driver_id == DRIVER_TURNIP && c.max_shared >= SHARED_MAX,
            quad: c.driver_id == DRIVER_TURNIP && c.subgroup_quad,
            gs_fill: c.driver_id == DRIVER_QUALCOMM,
            stages: have,
            turnip: c.driver_id == DRIVER_TURNIP,
        }
    }

    /// The lines `sg_plan` and `shuffle_plan` log, in their order: the caller logs them.
    pub fn lines(&self, c: &Caps, sg: u32) -> Vec<String> {
        let (pin, pin_stages, _, _, one_new) = stages(c, sg);
        let mut q = String::new();
        for (i, _) in STAGE_BIT.iter().enumerate() {
            if i > 0 {
                q.push_str(", ");
            }
            q.push_str(STAGE_NAME[i]);
            q.push(' ');
            q.push_str(if self.one[i] {
                "one lane"
            } else if self.pin[i] != 0 {
                if self.pin[i] == 64 {
                    "pinned 64"
                } else {
                    "pinned 32"
                }
            } else {
                "as built"
            });
        }
        let mut out = vec![format!(
            "subgroup shaders (built for {sg} lanes; the device's {}, {}-{}, pinnable in {}, pinned in {}): {q}",
            c.subgroup_size,
            c.subgroup_min,
            c.subgroup_max,
            hex(c.subgroup_req_stages.into()),
            hex(if pin != 0 { pin_stages.into() } else { 0 })
        )];
        if one_new {
            out.push("subgroup shaders: stages whose subgroup size is wrong for the library or varies unpinned run them as one-invocation subgroups".into());
        }
        out.push(match (self.shuffle_lds, c.driver_id == DRIVER_TURNIP) {
            (true, _) => "compute subgroup shuffles: through workgroup memory where the library has the module (DM_VK_SHUFFLE_LDS=0: the instruction)".into(),
            (false, true) => "compute subgroup shuffles: the instruction (the device's shared memory is under DMSH_VK_SHARED_MAX)".into(),
            (false, false) => "compute subgroup shuffles: the instruction (DM_VK_SHUFFLE_LDS=1: through workgroup memory)".into(),
        });
        out
    }

    /// Why a stage's subgroup operations run as one-invocation subgroups, for the log line.
    pub fn reason(&self, stage: usize) -> &'static str {
        if stage == STAGE_GS as usize && self.turnip {
            "Turnip's geometry stage (DM_VK_SUBGROUP_GS)"
        } else if stage < 6 && self.stages & STAGE_BIT[stage] != 0 {
            "the device's subgroup size in this stage is not the library's and cannot be pinned"
        } else {
            "the device has none in this stage"
        }
    }

    /// The compute module variant a pipeline of a shader uses: the shuffle-through-memory one where the
    /// device takes it and the shader does not run as one lane, else the base.
    /// [`Variant::BaseOneLane`] is the base one because the shader runs as one-invocation subgroups: the
    /// caller logs it once per key.
    pub fn cs_variant(&self, flags: u16, stage: u8, has_lds: bool) -> Variant {
        if stage != STAGE_CS || !self.shuffle_lds || !has_lds {
            return Variant::Base;
        }
        if flags & F_SUBGROUP != 0 && self.one[STAGE_CS as usize] {
            return Variant::BaseOneLane;
        }
        Variant::ShuffleLds
    }

    /// What the replay cannot run yet, decided once per shader: the C's `refusal`, with the dynamic
    /// texture handles of `dyn_refusal` refused as they are.
    pub fn refusal(c: &Caps, e: &Entry, binds: &[Bind]) -> Option<&'static str> {
        if e.flags & (F_NV_PASSTHROUGH | F_NV_VIEWPORT) != 0 {
            return Some("NV-only geometry passthrough / viewport mask (a library built before the gs_passthrough answer)");
        }
        if e.flags & F_INTERLOCK != 0 {
            return Some("fragment shader interlock");
        }
        if e.stage == STAGE_GS && !c.geom {
            return Some("a geometry shader on a device without geometryShader");
        }
        for b in binds {
            if b.kind == KIND_UNKNOWN {
                return Some("a binding the build could not place");
            }
        }
        for b in binds {
            if b.kind == KIND_TEX_DYN || b.kind == KIND_SAMP_DYN {
                return Some("dynamic texture handles, which none of this game's shaders used when this was written");
            }
        }
        None
    }

    /// Cases the C handled that none of this game's shaders have, and whose code is not ported: the
    /// caller logs one red line naming the shader and goes on.
    pub fn unknown(e: &Entry, binds: &[Bind]) -> Option<&'static str> {
        for b in binds {
            if b.kind == KIND_TEX_UBO && b.count >= 2 {
                return Some("a texture array over a table of handles: entries past 31 read element 31");
            }
        }
        if e.stage == STAGE_GS {
            for b in binds {
                let image = b.kind == KIND_IMG && b.desc == DESC_STORAGE_IMAGE;
                let buffer = b.kind == KIND_SBUF || b.kind == KIND_SBUF_UBO;
                if (image || buffer) && b.flags & BF_RW != 0 {
                    return Some("a geometry shader that writes memory: its writes may repeat");
                }
            }
        }
        None
    }
}

/// The module a compute pipeline uses.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Variant {
    Base,
    ShuffleLds,
    /// The base one, because the shader's subgroup operations run as one-invocation subgroups.
    BaseOneLane,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::shader_lib::Bind;

    /// Turnip on the Adreno 740: 128 lanes, 64 to 128, fragment and compute pinnable.
    fn turnip() -> Caps {
        Caps {
            driver_id: DRIVER_TURNIP,
            subgroup_size: 128,
            subgroup_min: 64,
            subgroup_max: 128,
            subgroup_stages: 0x30,
            subgroup_req_stages: 0x30,
            subgroup_quad: true,
            geom: true,
            max_shared: SHARED_MAX,
        }
    }

    fn caps(driver: i32, size: u32, min: u32, max: u32) -> Caps {
        Caps {
            driver_id: driver,
            subgroup_size: size,
            subgroup_min: min,
            subgroup_max: max,
            subgroup_stages: 0x3f,
            subgroup_req_stages: 0,
            subgroup_quad: false,
            geom: true,
            max_shared: 0,
        }
    }

    /// The stage list of the first line.
    fn q(p: &Plan, c: &Caps) -> String {
        p.lines(c, 64)[0].split_once("): ").unwrap().1.to_string()
    }

    #[test]
    fn turnip_pins_fragment_and_compute_and_runs_the_rest_one_lane() {
        let c = turnip();
        let p = Plan::new(&c, 64);
        assert_eq!(
            q(&p, &c),
            "vertex one lane, tess control one lane, tess evaluation one lane, geometry one lane, fragment pinned 64, compute pinned 64"
        );
        assert_eq!((p.pin[4], p.pin[5], p.pin[0]), (64, 64, 0));
        // one line only: no stage is one lane for its size
        assert_eq!(p.lines(&c, 64).len(), 2);
        assert_eq!(
            p.lines(&c, 64)[1],
            "compute subgroup shuffles: through workgroup memory where the library has the module (DM_VK_SHUFFLE_LDS=0: the instruction)"
        );
        assert!(p.quad && !p.gs_fill && p.turnip);
    }

    #[test]
    fn qualcomm_never_pins() {
        let c = caps(DRIVER_QUALCOMM, 128, 64, 128);
        let p = Plan::new(&c, 64);
        assert!(p.pin.iter().all(|&v| v == 0));
        // every stage is one lane for its size, and the second line says so
        assert!(p.one.iter().all(|&v| v));
        let l = p.lines(&c, 64);
        assert!(l[0].contains("pinnable in 0, pinned in 0"), "{}", l[0]);
        assert_eq!(l[1], "subgroup shaders: stages whose subgroup size is wrong for the library or varies unpinned run them as one-invocation subgroups");
        assert_eq!(l[2], "compute subgroup shuffles: the instruction (DM_VK_SHUFFLE_LDS=1: through workgroup memory)");
    }

    #[test]
    fn a_fixed_size_the_library_is_right_for_runs_as_built() {
        // not Turnip: its geometry stage runs one lane whatever the size
        let c = caps(0, 64, 64, 64);
        let p = Plan::new(&c, 64);
        assert!(p.one.iter().all(|&v| !v) && p.pin.iter().all(|&v| v == 0));
        assert_eq!(p.lines(&c, 64).len(), 2);
        assert!(
            q(&p, &c) == "vertex as built, tess control as built, tess evaluation as built, geometry as built, fragment as built, compute as built",
            "{}",
            q(&p, &c)
        );
    }

    #[test]
    fn a_fixed_size_the_library_is_not_right_for_runs_one_lane() {
        let c = caps(DRIVER_TURNIP, 128, 128, 128);
        let p = Plan::new(&c, 64);
        assert!(p.one.iter().all(|&v| v));
        assert_eq!(p.lines(&c, 64).len(), 3);
    }

    #[test]
    fn a_shared_memory_too_small_leaves_the_shuffles_to_the_instruction() {
        let mut c = turnip();
        c.max_shared = SHARED_MAX - 1;
        let p = Plan::new(&c, 64);
        assert!(!p.shuffle_lds);
        assert_eq!(
            p.lines(&c, 64)[1],
            "compute subgroup shuffles: the instruction (the device's shared memory is under DMSH_VK_SHARED_MAX)"
        );
    }

    #[test]
    fn the_compute_module_is_the_shuffle_one_only_where_it_is_taken() {
        let c = turnip();
        let p = Plan::new(&c, 64);
        assert_eq!(p.cs_variant(0, STAGE_CS, true), Variant::ShuffleLds);
        // a shader with subgroup operations whose stage runs one lane takes the base one
        let mut one = p;
        one.one[STAGE_CS as usize] = true;
        assert_eq!(one.cs_variant(F_SUBGROUP, STAGE_CS, true), Variant::BaseOneLane);
        assert_eq!(one.cs_variant(0, STAGE_CS, true), Variant::ShuffleLds);
        // not a compute shader, no shuffle module, or a device that does not take it
        assert_eq!(p.cs_variant(0, STAGE_FS, true), Variant::Base);
        assert_eq!(p.cs_variant(0, STAGE_CS, false), Variant::Base);
        let no = Plan::new(&caps(DRIVER_QUALCOMM, 64, 64, 64), 64);
        assert_eq!(no.cs_variant(0, STAGE_CS, true), Variant::Base);
    }

    fn entry(stage: u8, flags: u16) -> Entry {
        Entry {
            key: 1,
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

    fn bind(kind: u8, desc: u8, flags: u8, count: u16) -> Bind {
        Bind { kind, desc, binding: 0, set: 0, flags, count, reg: 0, off: 0, skind: 0, dim: 0, sreg: 0, soff: 0, step: 0, bytes: 0 }
    }

    #[test]
    fn each_refusal_in_the_c_s_order() {
        let c = turnip();
        let nv = "NV-only geometry passthrough / viewport mask (a library built before the gs_passthrough answer)";
        assert_eq!(Plan::refusal(&c, &entry(STAGE_GS, F_NV_PASSTHROUGH), &[]), Some(nv));
        assert_eq!(Plan::refusal(&c, &entry(STAGE_GS, F_NV_VIEWPORT), &[]), Some(nv));
        assert_eq!(Plan::refusal(&c, &entry(STAGE_FS, F_INTERLOCK), &[]), Some("fragment shader interlock"));
        let mut no_geom = c;
        no_geom.geom = false;
        assert_eq!(Plan::refusal(&no_geom, &entry(STAGE_GS, 0), &[]), Some("a geometry shader on a device without geometryShader"));
        assert_eq!(Plan::refusal(&c, &entry(STAGE_GS, 0), &[bind(KIND_UNKNOWN, 0, 0, 0)]), Some("a binding the build could not place"));
        let dyn_ = "dynamic texture handles, which none of this game's shaders used when this was written";
        assert_eq!(Plan::refusal(&c, &entry(STAGE_CS, 0), &[bind(KIND_TEX_DYN, 0, 0, 0)]), Some(dyn_));
        assert_eq!(Plan::refusal(&c, &entry(STAGE_CS, 0), &[bind(KIND_SAMP_DYN, 0, 0, 0)]), Some(dyn_));
        assert_eq!(Plan::refusal(&c, &entry(STAGE_CS, 0), &[]), None);
    }

    #[test]
    fn the_cases_none_of_the_game_s_shaders_have() {
        assert_eq!(
            Plan::unknown(&entry(STAGE_CS, 0), &[bind(KIND_TEX_UBO, 0, 0, 2)]),
            Some("a texture array over a table of handles: entries past 31 read element 31")
        );
        // a single element is an array of one, which the C read as it reads one
        assert_eq!(Plan::unknown(&entry(STAGE_CS, 0), &[bind(KIND_TEX_UBO, 0, 0, 1)]), None);
        let writes = "a geometry shader that writes memory: its writes may repeat";
        assert_eq!(Plan::unknown(&entry(STAGE_GS, 0), &[bind(KIND_IMG, DESC_STORAGE_IMAGE, BF_RW, 0)]), Some(writes));
        assert_eq!(Plan::unknown(&entry(STAGE_GS, 0), &[bind(KIND_SBUF, 0, BF_RW, 0)]), Some(writes));
        // not a geometry shader, or no write
        assert_eq!(Plan::unknown(&entry(STAGE_CS, 0), &[bind(KIND_IMG, DESC_STORAGE_IMAGE, BF_RW, 0)]), None);
        assert_eq!(Plan::unknown(&entry(STAGE_GS, 0), &[bind(KIND_IMG, DESC_STORAGE_IMAGE, 0, 0)]), None);
        assert_eq!(Plan::unknown(&entry(STAGE_GS, 0), &[]), None);
    }
}