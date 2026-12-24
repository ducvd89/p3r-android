//! The rewriter: one module of the game and its plan become the eight files the app runs the module
//! from. The plan says where the sites are; every instruction comes from the player's own module.
//!
//! The module image is never copied: the words that change are kept beside it and go in as
//! `patched.bin` is written.

mod asm;
mod plan;
mod sites;
mod spin;
mod write;

#[cfg(test)]
mod tests;

pub use plan::{MODULES, Plan, parse};

use crate::input::nso::Module;
use crate::input::{Error, Result};
use crate::{report, sha};
use plan::{CutReason, Kind};
use sites::{Emitter, word_at};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

const KEY_PAGE_SIZE: u32 = 0x4000;

/// What was done to a module.
pub struct Summary {
    pub module: &'static str,
    pub sites: usize,
    pub gates: usize,
    pub cuts: usize,
    pub spins: usize,
    pub patch_len: usize,
    pub files: Vec<PathBuf>,
}

/// `{x:#x}` as Python writes it: a negative number keeps its sign in front.
fn hex(v: i64) -> String {
    if v < 0 {
        format!("-0x{:x}", v.unsigned_abs())
    } else {
        format!("0x{v:x}")
    }
}

fn bytes_hex(words: impl Iterator<Item = u32>) -> String {
    let mut s = String::new();
    for b in words.flat_map(u32::to_le_bytes) {
        let _ = write!(s, "{b:02x}");
    }
    s
}

/// Refuses any module the plan was not made from, and a plan whose layout does not fit it.
fn check(module: &Module, plan: &Plan) -> Result<()> {
    let name = plan.name();
    let fail = |why: &str| Err(Error(format!("{name}: {why}")));
    if module.build_id != plan.build_id {
        return fail("another build of the module than the rewrite plan's");
    }
    if module.bss != plan.bss {
        return fail("the bss size differs from the plan's");
    }
    let len = module.image.len() as u64;
    let mut end = 0;
    for (i, (&(offset, size), want)) in module.segments.iter().zip(&plan.segments).enumerate() {
        if (offset, size) != (want.offset, want.size) {
            return fail("the segment layout differs from the plan's");
        }
        end = u64::from(offset) + u64::from(size);
        if end > len {
            return fail("a segment lies outside the image");
        }
        if sha::digest(&module.image[offset as usize..end as usize]) != want.sha256 {
            return fail(&format!(
                "the {} segment differs from the plan's",
                ["text", "ro", "data"][i]
            ));
        }
    }
    if end != len || module.segments[0].0 != 0 {
        return fail("the image is not its three segments");
    }
    let with_bss = len + u64::from(plan.bss);
    let key_page = u64::from(plan.key_page);
    let fits = if plan.far {
        let file = u64::from(plan.file_len);
        plan.patch_off < 0 && file >= len && file - len < 0x1_0000 && key_page >= with_bss
    } else {
        let patch = u64::try_from(plan.patch_off).unwrap_or(0);
        key_page >= len
            && patch >= key_page + u64::from(KEY_PAGE_SIZE)
            && patch >= with_bss
            && patch - with_bss < 0x4_0000
    };
    if !fits {
        return fail("the plan's layout does not fit the module");
    }
    Ok(())
}

/// The module's words that change, over its image.
struct Words<'a> {
    image: &'a [u8],
    changed: BTreeMap<u32, u32>,
    text_end: u32,
}

impl Words<'_> {
    /// `at` is a whole word of text.
    fn in_text(&self, at: u32) -> Result<()> {
        if at % 4 != 0 || u64::from(at) + 4 > u64::from(self.text_end) {
            return Err(Error(format!("{at:#x} is not a word of text")));
        }
        Ok(())
    }

    /// The word as it is now.
    fn now(&self, at: u32) -> Result<u32> {
        match self.changed.get(&at) {
            Some(&w) => Ok(w),
            None => word_at(self.image, i64::from(at)),
        }
    }

    fn set(&mut self, at: u32, w: u32) {
        self.changed.insert(at, w);
    }

    fn branch(&mut self, at: u32, to: i64) -> Result<()> {
        let w = asm::b(i64::from(at), to)?;
        self.set(at, w);
        Ok(())
    }
}

fn cut_text(at: u32, reason: CutReason) -> String {
    let region = |what: &str, reg: &str| {
        format!(
            "AddressRegionManager constructor: {what} mov {reg},#0x3fe00000 → mov {reg},#0x3e00000 [function match]"
        )
    };
    match reason {
        CutReason::Malloc { ctor, vtable, slot } => format!(
            "FMallocBinned3 (Unreal Engine 4.26 / 4.27): its constructor at {ctor:#x}, called at {at:#x}; its vtable {vtable:#x}, the name getter slot {slot}: the constructor call at {at:#x} → nop, gate OBS_UE_MALLOC on it (ue_malloc.py)"
        ),
        CutReason::NodeAreaLimit => region("node area limit", "w8"),
        CutReason::NodeAreaLength => region(
            "length of the node area registered as an occupied region",
            "w9",
        ),
    }
}

/// `reason` is 1 to 6, as the plan was checked for.
fn gate_text(reason: u8, number: u32) -> String {
    match reason {
        1 => "FMallocBinned3 constructor call (cut): the object in x0; the host puts its allocator's vtable in (hle_uemalloc.c)".into(),
        2 => "VammManager::AllocateAddressRegion entry: the size in x2".into(),
        3 => format!("VammManager::AllocateAddressRegion: the new region's address in x{}, stored through the out pointer", number >> 8),
        4 => "VammManager::FreeAddressRegion entry: the address in x1".into(),
        5 => "StandardAllocator::Initialize(void *, size_t) entry: the size in x2, capped when the address in x1 is null".into(),
        _ => "StandardAllocator::Initialize(void *, size_t, bool) entry: the size in x2, capped when the address in x1 is null".into(),
    }
}

/// Ascending offsets merged into (offset, length) runs.
fn runs(words: &BTreeSet<u32>) -> Vec<(u32, u32)> {
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for &a in words {
        match runs.last_mut() {
            Some((at, len)) if *at + *len == a => *len += 4,
            _ => runs.push((a, 4)),
        }
    }
    runs
}

/// Rewrites `module` by `plan` into `<outdir>/<module>.*`. On an error no file of the module is replaced
/// or left half written.
pub fn rewrite(module: &Module, plan: &Plan, outdir: &Path) -> Result<Summary> {
    check(module, plan)?;
    let image = &module.image[..];
    let text_end = module.text_end();
    let mut words = Words {
        image,
        changed: BTreeMap::new(),
        text_end,
    };
    let build = bytes_hex(
        plan.build_id[..16]
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])),
    );
    let header = format!("# BUILD_ID\t{build}\n");

    let mut cuts = header.clone();
    for edit in &plan.edits {
        let mut old = Vec::new();
        for (i, &new) in edit.words.iter().enumerate() {
            let at = u32::try_from(u64::from(edit.at) + 4 * i as u64)
                .map_err(|_| Error("an edit outside text".into()))?;
            words.in_text(at)?;
            old.push(words.now(at)?);
            words.set(at, new);
        }
        let _ = writeln!(
            cuts,
            "{:#x}\t{}\t{}\t{}",
            edit.at,
            bytes_hex(old.into_iter()),
            bytes_hex(edit.words.iter().copied()),
            cut_text(edit.at, edit.reason)
        );
    }

    let mut e = Emitter::new(plan.patch_off, i64::from(plan.key_page));
    // sites.tsv: one line a site, then the pad jumps, the table jumps and the spin waits
    let (mut listed, mut pads, mut tables, mut waits) =
        (String::new(), String::new(), String::new(), String::new());
    for site in &plan.sites {
        let at = site.at;
        words.in_text(at)?;
        let w = words.now(at)?;
        let name = match site.kind {
            Kind::Plain { .. }
            | Kind::Cond { .. }
            | Kind::PcRel
            | Kind::Pads { .. }
            | Kind::Table { .. } => "x18",
            Kind::TpRead => "tpidr_r",
            Kind::TpRoRead => "tpidrro_r",
            Kind::TpWrite => "tpidr_w",
            Kind::Svc => "svc",
            Kind::Cntpct => "cntpct",
            Kind::Ctr => "ctr",
        };
        let _ = writeln!(listed, "{at:#x}\t{name}");
        if site.kind == Kind::Ctr {
            // no stub: the constant takes the instruction's place
            if w & !31 != asm::MRS_CTR || w & 31 == 18 {
                return Err(Error(format!(
                    "site {at:#x}: no read of ctr_el0 into a usable register"
                )));
            }
            words.set(at, asm::movz_ctr(w & 31));
            continue;
        }
        let start = e.here();
        let targets = e.site(site, w, image, i64::from(text_end))?;
        match site.kind {
            Kind::Pads { base, count } => {
                let _ = writeln!(pads, "{at:#x}\tJ\t{}\t{count}", hex(base));
            }
            Kind::Table { .. } => {
                let all: Vec<String> = targets.into_iter().map(hex).collect();
                let _ = writeln!(tables, "{at:#x}\tT\t{}", all.join(" "));
            }
            _ => {}
        }
        words.branch(at, start)?;
    }

    let mut observed = header.clone();
    for obs in &plan.obs {
        let at = obs.at;
        words.in_text(at)?;
        let w = words.now(at)?;
        // the word runs from the stub instead
        if asm::is_pc_bound(w) || asm::is_branch(w) || asm::is_register_branch(w) {
            return Err(Error(format!(
                "gate {at:#x}: the instruction there cannot be moved"
            )));
        }
        let start = e.here();
        e.gate("obs", u64::from(obs.number), at)?;
        e.emit(&[w]);
        e.jump(i64::from(at) + 4)?;
        words.branch(at, start)?;
        let _ = writeln!(
            observed,
            "{at:#x}\t{}\t{w:08x}\t{}",
            obs.number,
            gate_text(obs.reason, obs.number)
        );
    }

    let mut changed = BTreeSet::new();
    for region in &plan.spins {
        for &node in &region.nodes {
            words.in_text(node)?;
            changed.insert(node);
        }
        let back = spin::emit(&mut e, region, image, |at, w| words.set(at, w))?;
        let all: Vec<String> = back.iter().map(|a| format!("{a:#x}")).collect();
        let _ = writeln!(waits, "{:#x}\tS\t{}", region.head, all.join(" "));
    }

    // the patch area lies before the module base: it must end before it
    if plan.far && e.patch.len() as i64 > -plan.patch_off - i64::from(KEY_PAGE_SIZE) {
        return Err(Error(format!(
            "{}: a patch area of {:#x} bytes does not fit before the module",
            plan.name(),
            e.patch.len()
        )));
    }

    for (&at, &w) in &words.changed {
        if word_at(image, i64::from(at))? != w {
            changed.insert(at);
        }
    }
    let runs = runs(&changed);

    let mut fixups = String::new();
    let far = [
        ("IMAGE_SIZE", plan.image_size),
        ("FILE_IMAGE_LEN", plan.file_len),
    ];
    let layout = [
        ("KEY_PAGE_OFF", plan.key_page),
        ("KEY_PAGE_SIZE", KEY_PAGE_SIZE),
        ("TEXT_END", text_end),
        ("RO_OFF", module.segments[1].0),
        ("DATA_OFF", module.segments[2].0),
    ];
    let _ = writeln!(fixups, "# PATCH_OFF\t{}", hex(plan.patch_off));
    for (key, value) in layout.iter().chain(far.iter().filter(|_| plan.far)) {
        let _ = writeln!(fixups, "# {key}\t{value:#x}");
    }
    for (i, key) in ["K18", "KTLS", "KTLR", "KGATE"].iter().enumerate() {
        let _ = writeln!(fixups, "# KEY_{key}_IDX\t{i}");
    }
    fixups.push_str("# TARGET_ANDROID\t1\n");
    for (key, value) in &plan.rows {
        let _ = writeln!(fixups, "# {key}\t{value:#x}");
    }
    fixups.push_str(&header);

    let mut gates = String::new();
    for g in &e.gates {
        let _ = writeln!(gates, "{}\t{}\t{}\t{:#x}", hex(g.ret), g.kind, g.arg, g.at);
    }
    let mut changes = header;
    for (at, len) in &runs {
        let _ = writeln!(changes, "{at:#x}\t{len:#x}");
    }
    let sites_text = [listed, pads, tables, waits].concat();

    report::checkpoint()?;
    let mut out = write::Outputs::new(outdir, plan.name())?;
    let len = if plan.far {
        u64::from(plan.file_len)
    } else {
        plan.patch_off as u64
    };
    out.file("patched.bin", |f| {
        write::patched(f, image, &words.changed, len, &e.patch)
    })?;
    for (ext, text) in [
        ("fixups.tsv", &fixups),
        ("gates.tsv", &gates),
        ("sites.tsv", &sites_text),
        ("cuts.tsv", &cuts),
        ("obs.tsv", &observed),
        ("changed.tsv", &changes),
    ] {
        out.file(ext, |f| f.write_all(text.as_bytes()))?;
    }
    out.file("orig.bin", |f| {
        runs.iter()
            .try_for_each(|&(at, n)| f.write_all(&image[at as usize..(at + n) as usize]))
    })?;
    Ok(Summary {
        module: plan.name(),
        sites: plan.sites.len(),
        gates: e.gates.len(),
        cuts: plan.edits.len(),
        spins: plan.spins.len(),
        patch_len: e.patch.len(),
        files: out.commit()?,
    })
}
