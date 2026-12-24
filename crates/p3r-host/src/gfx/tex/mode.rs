//! Where a new image's content comes from (`vka_tex.c` `storage_mode`, with `mem_any`, `mem_any_mapped`,
//! `storage_sampled_content` and `mem_hash`).
//!
//! On the Switch a texture is its storage: what the CPU wrote there is what the GPU reads. The replay keeps
//! images in memory of their own, so content the CPU put into the storage is copied in, and every other
//! texture starts cleared to zero and is GPU content from then on:
//! * `Track` — uploaded now and again whenever the CPU writes its pages: a packaged layout, a CPU-written
//!   one, a linear texture in a pool the CPU can write, a buffer texture's rows, a video pool, a
//!   block-compressed texture whose storage holds data at its first use, a SPARSE texture in a plain pool,
//!   a texture first used as a sample over storage the GPU has not written, and the follow rule's first-use
//!   shape.
//! * `Fill` — uploaded once: a CPU_NO_ACCESS or CPU_UNCACHED pool, or a range the CPU flushed before the
//!   first use, and the storage holds data.
//! * `Sparse` — a sparse virtual pool's sampled texture: read through the page table, not at its address.
//! * `Zero` — GPU content (render targets, copy destinations, shader images): cleared.
//!
//! The follow rule (`vka_texfollow.h`) takes the first-use shape for every game whose profile key is not in
//! force, unless a GPU-written image of a live pool lies over the storage. Its decisions are reported back
//! (`Out`) so the caller counts them and writes the log lines; this module never logs.
//!
//! The constants of this game are folded in: NVN2 (coherent memory, so a sampled texture's content is its
//! storage whether or not it holds data yet), `tex_dirty_upload` and `tex_flush_upload` not set (the rule's
//! first-use path is the only one, and the profile-key counter never runs), and `sparse_plain_all` on by
//! default (a SPARSE texture in a plain pool is tracked whatever its format).

use crate::gfx::tex::rules;
use crate::gfx::tex_layout::{TexDesc, TARGET_BUFFER};
use crate::gfx::vka::tex::Fmt;

/// `NVN_MEMORY_POOL_FLAGS_CPU_NO_ACCESS`.
const POOL_CPU_NO_ACCESS: u32 = 0x1;
/// `NVN_MEMORY_POOL_FLAGS_CPU_UNCACHED`.
const POOL_CPU_UNCACHED: u32 = 0x2;
/// `NVN_MEMORY_POOL_FLAGS_VIRTUAL`.
const POOL_VIRTUAL: u32 = 0x200;
/// `NVN_TEXTURE_FLAGS_IMAGE`.
const TEX_IMAGE: u32 = 0x4;
/// `NVN_TEXTURE_FLAGS_COMPRESSIBLE`.
const TEX_COMPRESSIBLE: u32 = 0x8;
/// `NVN_TEXTURE_FLAGS_LINEAR`.
const TEX_LINEAR: u32 = 0x10;
/// `NVN_TEXTURE_FLAGS_SPARSE`.
const TEX_SPARSE: u32 = 0x20;
/// `NVN_TEXTURE_FLAGS_LINEAR_RENDER_TARGET`.
const TEX_LINEAR_RT: u32 = 0x40;

/// `ST_ZERO`, `ST_FILL`, `ST_TRACK`, `ST_SPARSE`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Mode {
    /// GPU content: cleared.
    #[default]
    Zero,
    /// Uploaded once from the storage.
    Fill,
    /// Uploaded from the storage and again when the CPU writes its pages.
    Track,
    /// A sparse virtual pool's texture: read through its page table.
    Sparse,
}

/// `mem_any`: whether any byte of the storage is not zero. Read eight bytes at a time, then bytewise.
pub fn any(b: &[u8]) -> bool {
    let mut i = 0;
    while i + 8 <= b.len() {
        if u64::from_le_bytes(b[i..i + 8].try_into().unwrap()) != 0 {
            return true;
        }
        i += 8;
    }
    b[i..].iter().any(|&x| x != 0)
}

/// `mem_hash`: FNV-1a over the storage, eight bytes at a time and then bytewise.
pub fn hash(b: &[u8]) -> u64 {
    let mut h = 1469598103934665603u64;
    let mut i = 0;
    while i + 8 <= b.len() {
        h = (h ^ u64::from_le_bytes(b[i..i + 8].try_into().unwrap())).wrapping_mul(1099511628211);
        i += 8;
    }
    for &x in &b[i..] {
        h = (h ^ u64::from(x)).wrapping_mul(1099511628211);
    }
    h
}

/// What `storage_mode` reads from elsewhere. Each one is a lock or a walk over the live images, so it is
/// asked only where the C asks it, and in the C's order.
pub trait Ask {
    /// `nvn_pool_live` of the texture's pool: its flags and whether it is sparse. `None`: the pool was
    /// finalized, so its memory may be unmapped. Never asked without a pool.
    fn pool(&mut self) -> Option<(u32, bool)>;
    /// `dm_codec_is_video_mem` of the storage.
    fn video(&mut self) -> bool;
    /// `mem_any_mapped`: whether the storage holds any non-zero byte, pages the guest has not mapped read
    /// as zeros.
    fn any(&mut self) -> bool;
    /// `gpu_image_over`: a GPU-written image of a live pool lies over the storage.
    fn gpu_over(&mut self) -> bool;
    /// `tf_gpu_over` with no image left out: the newest GPU-write epoch over the storage, 0 for none.
    fn gpu_epoch(&mut self) -> u64;
    /// `nvn_flushed`: the CPU flushed any of the storage.
    fn flushed(&mut self) -> bool;
    /// `nvn_dirty_span`: the storage lies in a tracked range, so later CPU writes can be followed.
    fn span(&mut self) -> bool;
}

/// What a new texture is decided, and what the rule made of it. The C keeps the last four in thread-local
/// storage the caller reads after the decision; an early return leaves them as they were, and the caller
/// clears them before asking.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Out {
    pub mode: Mode,
    /// Tracked by the follow rule's first-use path.
    pub first: bool,
    /// Of those, the storage was all zero at the first use.
    pub empty: bool,
    /// The rule alone tracked it (`vka_tf_takes`): the rule decides its write-back.
    pub rule: bool,
    /// The first-use shape was declined: a GPU-written image lies over the storage.
    pub first_gpu: bool,
    /// The storage-content rule took it: whether the storage held data at the first use.
    pub nvn2: Option<bool>,
    /// The SPARSE plain-pool rule took it: whether the format is block-compressed.
    pub sparse_plain: Option<bool>,
}

/// What `storage_mode` is given: the texture's description and format, and what the caller knows of it.
pub struct In<'a> {
    pub d: &'a TexDesc,
    pub f: &'a Fmt,
    /// `t->mem`: the storage.
    pub has_mem: bool,
    /// `t->pool`.
    pub has_pool: bool,
    /// `t->has_layout`: a packaged layout.
    pub has_layout: bool,
    /// `cpuw`: the CPU wrote the storage before the image existed.
    pub cpuw: bool,
    /// `rule_cpuw`: that write came from the rule's flush mark alone.
    pub rule_cpuw: bool,
    /// `g_first_sampled`: the first use is a sample.
    pub sampled: bool,
    /// `g_first_copy_src`: the first use is a copy source.
    pub copy_src: bool,
}

/// `sparse_sampled` where `storage_mode` asks it: the storage is there, its pool is live and sparse, the
/// texture is single-sampled and its format is not depth / stencil — all three already settled above — so
/// only the target and the four flags are left to decide.
fn sparse_sampled(d: &TexDesc) -> bool {
    d.target != TARGET_BUFFER && d.flags as u32 & (TEX_LINEAR | TEX_LINEAR_RT | TEX_COMPRESSIBLE | TEX_IMAGE) == 0
}

/// `storage_mode`.
pub fn decide(i: &In, ask: &mut dyn Ask) -> Out {
    let d = i.d;
    let f = i.f;
    let flags = d.flags as u32;
    if !i.has_mem || d.samples > 1 || f.kind >= 3 {
        return Out::default();
    }
    let mut pf = 0u32;
    let mut sp = false;
    if i.has_pool {
        match ask.pool() {
            Some((pool_flags, sparse)) => {
                pf = pool_flags;
                sp = sparse;
            }
            // a finalized pool: its memory may be unmapped
            None => return Out::default(),
        }
    }
    if sp {
        return Out { mode: if sparse_sampled(d) { Mode::Sparse } else { Mode::Zero }, ..Out::default() };
    }
    let linear = flags & (TEX_LINEAR | TEX_LINEAR_RT) != 0;
    let comp = f.compressed();
    let is_vid = ask.video();
    let tfm = rules::follow_mode(1);
    let shape = rules::first_shape(flags, pf, i.has_pool, i.has_layout, i.sampled, i.copy_src);
    // tex_dirty_upload is not in the profile, so its old path is never in force: the shape and
    // gpu_image_over are not asked for it, and the profile key's counter below never runs
    let dirty_first = rules::follow_key(tfm, false) && shape && !ask.gpu_over();
    let mut follow_first = false;
    let mut out = Out::default();
    if rules::follow(tfm, false) && shape {
        if ask.gpu_over() || ask.gpu_epoch() != 0 {
            out.first_gpu = true;
        } else {
            follow_first = true;
        }
    }
    // The first-use path decided the mode, not data in the storage
    let mut by_df = false;
    let mut want = Mode::Zero;
    if (i.cpuw && !i.rule_cpuw) || i.has_layout {
        want = Mode::Track;
    } else if linear && i.has_pool {
        want = Mode::Track;
    } else if d.target == TARGET_BUFFER && i.has_pool {
        want = Mode::Track;
    } else if is_vid {
        want = Mode::Track;
    } else if comp && flags & (TEX_IMAGE | TEX_COMPRESSIBLE | TEX_SPARSE) == 0 && {
        // data in the storage, or the first-use shape with the storage still empty (tracked from zeros)
        let has = ask.any();
        by_df = !has && (dirty_first || follow_first);
        has || by_df
    } {
        want = Mode::Track;
    } else if flags & TEX_SPARSE != 0 && flags & (TEX_IMAGE | TEX_COMPRESSIBLE) == 0 && i.has_pool && (i.sampled || i.copy_src)
        && pf & (POOL_CPU_NO_ACCESS | POOL_VIRTUAL) == 0 && !ask.gpu_over() {
        // a SPARSE texture outside a sparse pool is plain storage the CPU fills: taken once, it kept the
        // bytes of whatever object held the slot before
        want = Mode::Track;
        out.sparse_plain = Some(comp);
    } else if i.has_pool && rules::sampled_content(true, flags, pf, i.has_layout, comp, f.kind as i32, i.sampled, true) && !ask.gpu_over() {
        want = Mode::Track;
        out.nvn2 = Some(ask.any());
    } else if flags & TEX_COMPRESSIBLE == 0 && i.has_pool && (pf & (POOL_CPU_NO_ACCESS | POOL_CPU_UNCACHED) != 0 || ask.flushed()) && ask.any() {
        want = Mode::Fill;
    } else if dirty_first || follow_first {
        want = Mode::Track;
        by_df = true;
    }
    if by_df && want == Mode::Track && follow_first {
        out.first = true;
        out.empty = !ask.any();
    }
    // The rule's flush mark tracks it whatever the decisions above said; the image is the rule's alone only
    // where the mode-0 decisions would not track it
    let rule_first = by_df && follow_first && want == Mode::Track;
    let base_track = want == Mode::Track && !rule_first;
    let rule_mark = i.rule_cpuw && want != Mode::Track;
    if rule_mark {
        want = Mode::Track;
    }
    out.rule = rules::follow_takes(want == Mode::Track, base_track, rule_first, rule_mark);
    // No later CPU writes to follow: a pool the CPU cannot access, a virtual pool, storage outside every
    // tracked range
    if want == Mode::Track && !is_vid && (pf & (POOL_CPU_NO_ACCESS | POOL_VIRTUAL) != 0 || !ask.span()) {
        want = Mode::Fill;
    }
    if want != Mode::Track {
        out.first = false;
        out.rule = false;
    }
    out.mode = want;
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Q {
        log: Vec<&'static str>,
        pool: Option<(u32, bool)>,
        video: bool,
        any: bool,
        gpu_over: bool,
        gpu_epoch: u64,
        flushed: bool,
        span: bool,
    }

    impl Ask for Q {
        fn pool(&mut self) -> Option<(u32, bool)> {
            self.log.push("pool");
            self.pool
        }
        fn video(&mut self) -> bool {
            self.log.push("video");
            self.video
        }
        fn any(&mut self) -> bool {
            self.log.push("any");
            self.any
        }
        fn gpu_over(&mut self) -> bool {
            self.log.push("gpu_over");
            self.gpu_over
        }
        fn gpu_epoch(&mut self) -> u64 {
            self.log.push("gpu_epoch");
            self.gpu_epoch
        }
        fn flushed(&mut self) -> bool {
            self.log.push("flushed");
            self.flushed
        }
        fn span(&mut self) -> bool {
            self.log.push("span");
            self.span
        }
    }

    /// One case: the texture, the answers to the questions, and what is expected.
    #[derive(Default)]
    struct Spec {
        target: i32,
        flags: u32,
        samples: i32,
        kind: u8,
        bw: u8,
        bh: u8,
        has_mem: bool,
        has_pool: bool,
        has_layout: bool,
        cpuw: bool,
        rule_cpuw: bool,
        sampled: bool,
        copy_src: bool,
        pool: Option<(u32, bool)>,
        video: bool,
        any: bool,
        gpu_over: bool,
        gpu_epoch: u64,
        flushed: bool,
        span: bool,
    }

    fn run(s: Spec) -> (Out, Vec<&'static str>) {
        let d = TexDesc { target: s.target, flags: s.flags as i32, samples: s.samples, ..Default::default() };
        let f = Fmt { kind: s.kind, bw: s.bw, bh: s.bh, ..Default::default() };
        let i = In {
            d: &d,
            f: &f,
            has_mem: s.has_mem,
            has_pool: s.has_pool,
            has_layout: s.has_layout,
            cpuw: s.cpuw,
            rule_cpuw: s.rule_cpuw,
            sampled: s.sampled,
            copy_src: s.copy_src,
        };
        let mut q = Q {
            log: Vec::new(),
            pool: s.pool,
            video: s.video,
            any: s.any,
            gpu_over: s.gpu_over,
            gpu_epoch: s.gpu_epoch,
            flushed: s.flushed,
            span: s.span,
        };
        let out = decide(&i, &mut q);
        (out, q.log)
    }

    /// A plain 2D texture with a storage and a live, CPU-written, non-sparse pool, and no first use that
    /// reads the storage: the follow rule's shape is not it, so neither gpu_over nor gpu_epoch is asked.
    fn plain() -> Spec {
        Spec { target: 1, flags: 0, has_mem: true, has_pool: true, pool: Some((0, false)), span: true, ..Default::default() }
    }

    #[test]
    fn early_returns_ask_nothing() {
        // no storage
        let (o, l) = run(Spec { has_mem: false, ..plain() });
        assert_eq!(o, Out::default());
        assert!(l.is_empty());
        // multisampled
        let (o, l) = run(Spec { samples: 2, ..plain() });
        assert_eq!(o, Out::default());
        assert!(l.is_empty());
        // depth / stencil
        let (o, l) = run(Spec { kind: 3, ..plain() });
        assert_eq!(o, Out::default());
        assert!(l.is_empty());
    }

    #[test]
    fn finalized_pool_is_zero_and_asked_once() {
        let (o, l) = run(Spec { pool: None, ..plain() });
        assert_eq!(o, Out::default());
        assert_eq!(l, ["pool"]);
    }

    #[test]
    fn sparse_pool() {
        // a sampled 2D texture of a sparse pool: read through the page table
        let (o, l) = run(Spec { pool: Some((0, true)), ..plain() });
        assert_eq!(o.mode, Mode::Sparse);
        assert_eq!(l, ["pool"]);
        // a buffer texture, or one of the four flags, stays GPU content
        for bad in [Spec { target: 10, ..plain() }, Spec { flags: TEX_LINEAR, ..plain() },
                    Spec { flags: TEX_LINEAR_RT, ..plain() }, Spec { flags: TEX_COMPRESSIBLE, ..plain() },
                    Spec { flags: TEX_IMAGE, ..plain() }] {
            let (o, _) = run(Spec { pool: Some((0, true)), ..bad });
            assert_eq!(o.mode, Mode::Zero);
        }
    }

    #[test]
    fn cpu_written_and_packaged_are_tracked() {
        let (o, l) = run(Spec { cpuw: true, ..plain() });
        assert_eq!(o.mode, Mode::Track);
        assert_eq!(l, ["pool", "video", "span"]);
        // a packaged layout
        let (o, _) = run(Spec { has_layout: true, ..plain() });
        assert_eq!(o.mode, Mode::Track);
    }

    #[test]
    fn linear_buffer_and_video_are_tracked() {
        let (o, _) = run(Spec { flags: TEX_LINEAR, ..plain() });
        assert_eq!(o.mode, Mode::Track);
        let (o, _) = run(Spec { flags: TEX_LINEAR_RT, ..plain() });
        assert_eq!(o.mode, Mode::Track);
        let (o, _) = run(Spec { target: 10, ..plain() });
        assert_eq!(o.mode, Mode::Track);
        // a video pool: tracked, and never downgraded to a fill, so no span is asked
        let (o, l) = run(Spec { video: true, ..plain() });
        assert_eq!(o.mode, Mode::Track);
        assert_eq!(l, ["pool", "video"]);
    }

    #[test]
    fn compressed_with_data_is_tracked() {
        let (o, l) = run(Spec { bw: 4, bh: 4, any: true, ..plain() });
        assert_eq!(o.mode, Mode::Track);
        assert!(!o.first);
        assert_eq!(l, ["pool", "video", "any", "span"]);
        // IMAGE, COMPRESSIBLE or SPARSE keeps it out of this branch
        for bad in [TEX_IMAGE, TEX_COMPRESSIBLE, TEX_SPARSE] {
            let (o, _) = run(Spec { bw: 4, bh: 4, any: true, flags: bad, ..plain() });
            assert_ne!(o.mode, Mode::Track);
        }
    }

    #[test]
    fn sparse_plain_pool_is_tracked() {
        // a SPARSE texture in a plain pool, first used as a sample
        let (o, l) = run(Spec { flags: TEX_SPARSE, sampled: true, ..plain() });
        assert_eq!(o.mode, Mode::Track);
        assert_eq!(o.sparse_plain, Some(false));
        assert_eq!(l, ["pool", "video", "gpu_over", "span"]);
        // a copy source counts as a first use that reads the storage
        let (o, _) = run(Spec { flags: TEX_SPARSE, copy_src: true, ..plain() });
        assert_eq!(o.mode, Mode::Track);
        // not first used, or a GPU-written image over it, or a pool the CPU cannot write: not taken
        let (o, _) = run(Spec { flags: TEX_SPARSE, ..plain() });
        assert_eq!(o.mode, Mode::Zero);
        let (o, _) = run(Spec { flags: TEX_SPARSE, sampled: true, gpu_over: true, ..plain() });
        assert_eq!(o.mode, Mode::Zero);
        let (o, _) = run(Spec { flags: TEX_SPARSE, sampled: true, pool: Some((POOL_CPU_NO_ACCESS, false)), ..plain() });
        assert_eq!(o.mode, Mode::Zero);
        // COMPRESSIBLE is out of this branch, so a compressed SPARSE texture is not taken here either
        let (o, _) = run(Spec { flags: TEX_SPARSE | TEX_COMPRESSIBLE, bw: 4, bh: 4, sampled: true, ..plain() });
        assert_eq!(o.mode, Mode::Zero);
        assert_eq!(o.sparse_plain, None);
    }

    #[test]
    fn sampled_content_takes_the_storage() {
        // NVN2: no data check before the rule, and the storage's data is asked only after it took it
        let (o, l) = run(Spec { sampled: true, ..plain() });
        assert_eq!(o.mode, Mode::Track);
        assert_eq!(o.nvn2, Some(false));
        assert_eq!(l, ["pool", "video", "gpu_over", "gpu_epoch", "gpu_over", "any", "span"]);
        let (o, _) = run(Spec { sampled: true, any: true, ..plain() });
        assert_eq!(o.nvn2, Some(true));
        // a GPU-written image over the storage keeps the GPU's content
        let (o, _) = run(Spec { sampled: true, gpu_over: true, ..plain() });
        assert_eq!(o.mode, Mode::Zero);
        assert_eq!(o.nvn2, None);
        // not sampled, or a layout, or a compressed format, or depth / stencil: not taken
        let (o, _) = run(Spec { ..plain() });
        assert_eq!(o.nvn2, None);
        let (o, _) = run(Spec { sampled: true, has_layout: true, ..plain() });
        assert_eq!(o.mode, Mode::Track); // the layout takes it first
        let (o, _) = run(Spec { sampled: true, bw: 4, bh: 4, ..plain() });
        assert_eq!(o.nvn2, None);
        let (o, _) = run(Spec { sampled: true, kind: 3, ..plain() });
        assert_eq!(o.mode, Mode::Zero);
        // a pool the CPU cannot access, or virtual
        let (o, _) = run(Spec { sampled: true, pool: Some((POOL_VIRTUAL, false)), ..plain() });
        assert_eq!(o.mode, Mode::Zero);
    }

    #[test]
    fn flushed_storage_is_filled_once() {
        // a CPU_UNCACHED pool with data: filled once, not tracked
        let (o, l) = run(Spec { pool: Some((POOL_CPU_UNCACHED, false)), any: true, ..plain() });
        assert_eq!(o.mode, Mode::Fill);
        assert_eq!(l, ["pool", "video", "any"]);
        // the CPU flushed the range instead
        let (o, _) = run(Spec { flushed: true, any: true, ..plain() });
        assert_eq!(o.mode, Mode::Fill);
        // empty storage, or a compressed format: not taken
        let (o, _) = run(Spec { flushed: true, ..plain() });
        assert_eq!(o.mode, Mode::Zero);
        let (o, _) = run(Spec { flushed: true, any: true, flags: TEX_COMPRESSIBLE, ..plain() });
        assert_eq!(o.mode, Mode::Zero);
    }

    #[test]
    fn follow_rule_takes_the_first_use() {
        // the shape (a first use that reads the storage, a pool the CPU writes, no layout, no IMAGE /
        // COMPRESSIBLE / SPARSE) with nothing over the storage: tracked from zeros. A copy source and not a
        // sample, so the storage-content rule does not take it first and the last branch does
        let (o, l) = run(Spec { copy_src: true, ..plain() });
        assert_eq!(o.mode, Mode::Track);
        assert!(o.first);
        assert!(o.empty);
        assert!(o.rule);
        assert!(!o.first_gpu);
        assert_eq!(l, ["pool", "video", "gpu_over", "gpu_epoch", "flushed", "any", "span"]);
        // with data in the storage it is not empty
        let (o, _) = run(Spec { copy_src: true, any: true, ..plain() });
        assert!(o.first);
        assert!(!o.empty);
        // a GPU-written image over it: declined, and counted
        let (o, l) = run(Spec { copy_src: true, gpu_over: true, ..plain() });
        assert!(o.first_gpu);
        assert!(!o.first);
        assert_eq!(o.mode, Mode::Zero);
        assert_eq!(l, ["pool", "video", "gpu_over", "flushed"]);
        // a GPU write recorded over it, with no image there: also declined
        let (o, l) = run(Spec { copy_src: true, gpu_epoch: 7, ..plain() });
        assert!(o.first_gpu);
        assert_eq!(l, ["pool", "video", "gpu_over", "gpu_epoch", "flushed"]);
        // not the shape: no gpu_over, no gpu_epoch, no follow
        let (o, l) = run(Spec { ..plain() });
        assert!(!o.first_gpu);
        assert_eq!(l, ["pool", "video", "flushed"]);
    }

    #[test]
    fn tracking_needs_a_tracked_range() {
        // a pool the CPU cannot access: no later CPU write to follow, so a fill, and no span asked
        let (o, l) = run(Spec { cpuw: true, pool: Some((POOL_CPU_NO_ACCESS, false)), ..plain() });
        assert_eq!(o.mode, Mode::Fill);
        assert_eq!(l, ["pool", "video"]);
        // a virtual pool too
        let (o, _) = run(Spec { cpuw: true, pool: Some((POOL_VIRTUAL, false)), ..plain() });
        assert_eq!(o.mode, Mode::Fill);
        // storage outside every tracked range
        let (o, l) = run(Spec { cpuw: true, span: false, ..plain() });
        assert_eq!(o.mode, Mode::Fill);
        assert_eq!(l, ["pool", "video", "span"]);
        // and the rule's answers go with it
        let (o, _) = run(Spec { sampled: true, span: false, ..plain() });
        assert_eq!(o.mode, Mode::Fill);
        assert!(!o.first);
        assert!(!o.rule);
    }

    #[test]
    fn rule_mark_tracks_what_mode_zero_would_not() {
        // the rule's flush mark alone: mode 0 would not track it, so the rule does, and alone
        let (o, l) = run(Spec { rule_cpuw: true, ..plain() });
        assert_eq!(o.mode, Mode::Track);
        assert!(o.rule);
        assert!(!o.first);
        assert_eq!(l, ["pool", "video", "flushed", "span"]);
        // where mode 0 tracks it too, the rule is not alone
        let (o, _) = run(Spec { rule_cpuw: true, has_layout: true, ..plain() });
        assert_eq!(o.mode, Mode::Track);
        assert!(!o.rule);
        // and a CPU write of mode 0's own with the mark: mode 0's, not the rule's
        let (o, _) = run(Spec { rule_cpuw: true, cpuw: true, has_layout: true, ..plain() });
        assert_eq!(o.mode, Mode::Track);
        assert!(!o.rule);
    }

    #[test]
    fn questions_are_asked_once_each() {
        // the whole chain, with every question answered: pool, video, then the span at the end
        let (o, l) = run(Spec { bw: 4, bh: 4, any: true, ..plain() });
        assert_eq!(o.mode, Mode::Track);
        assert_eq!(l, ["pool", "video", "any", "span"]);
        // the storage-content rule asks the storage once, for its own log line
        let (_, l) = run(Spec { sampled: true, any: true, ..plain() });
        assert_eq!(l.iter().filter(|&&q| q == "any").count(), 1);
        // the follow rule's first-use path asks the storage twice: once for the shape's decision and once
        // for "all zero" / "with data"
        let (_, l) = run(Spec { bw: 4, bh: 4, copy_src: true, ..plain() });
        assert_eq!(l.iter().filter(|&&q| q == "any").count(), 2);
        // a fill asks neither the span nor a second storage read
        let (_, l) = run(Spec { flushed: true, any: true, ..plain() });
        assert_eq!(l, ["pool", "video", "flushed", "any"]);
    }

    #[test]
    fn storage_bytes() {
        assert!(!any(&[]));
        assert!(!any(&[0, 0, 0, 0, 0, 0, 0, 0]));
        assert!(any(&[0, 0, 0, 0, 0, 0, 0, 1]));
        // the tail past the last whole eight bytes is read bytewise
        assert!(!any(&[0, 0, 0, 0, 0, 0, 0]));
        assert!(any(&[0, 0, 0, 0, 0, 0, 1]));
        assert!(any(&[0, 0, 0, 0, 0, 0, 0, 9, 0]));
        assert_eq!(hash(&[]), 1469598103934665603);
        // FNV-1a of one zero byte
        assert_eq!(hash(&[0]), 1469598103934665603u64.wrapping_mul(1099511628211));
        // eight bytes at a time, then the tail
        let mut b = vec![0u8; 20];
        b[19] = 1;
        assert_ne!(hash(&b), hash(&vec![0u8; 20]));
        assert_eq!(hash(&b[..19]), hash(&b[..19]));
    }
}
