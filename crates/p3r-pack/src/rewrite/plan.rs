//! A rewrite plan, version 1: where the sites of one module of one build are and what each becomes.
//! It holds no game words; those are read from the module (`work/rewrite-plan/FORMAT.md` defines it).
//!
//! Everything checkable without the module is checked here: the format, the numbers that name things,
//! and that each list of addresses ascends.

use crate::input::{Error, Result};

const MAGIC: &[u8; 8] = b"P3RPLAN\x01";
pub const MODULES: [&str; 3] = ["main", "subsdk0", "sdk"];
/// The console variables a fixups row names by number.
const CVARS: [&str; 26] = [
    "t.MaxFPS",
    "rhi.SyncInterval",
    "nvn.SyncInterval",
    "r.Streaming.PoolSize",
    "Project.FrameRateLimit",
    "r.Shadow.MaxResolution",
    "r.Shadow.MaxCSMResolution",
    "r.Shadow.CSM.MaxCascades",
    "r.Shadow.DistanceScale",
    "r.Streaming.MipBias",
    "r.MipMapLODBias",
    "r.MaxAnisotropy",
    "r.SSR.Quality",
    "r.DepthOfFieldQuality",
    "r.MotionBlurQuality",
    "r.AmbientOcclusionLevels",
    "r.SSS.Quality",
    "r.LightFunctionQuality",
    "r.EyeAdaptationQuality",
    "r.ViewDistanceScale",
    "r.StaticMeshLODDistanceScale",
    "r.DynamicRes.OperationMode",
    "r.DynamicRes.MinScreenPercentage",
    "r.DynamicRes.MaxScreenPercentage",
    "r.TemporalAA.Upsampling",
    "r.Upscale.Quality",
];
/// The most entries of one jump table.
const JUMPS_MAX: u64 = 0x1_0000;

pub struct Segment {
    pub offset: u32,
    pub size: u32,
    pub sha256: [u8; 32],
}

/// Why a cut was made; its text goes to `cuts.tsv`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CutReason {
    Malloc { ctor: u64, vtable: u64, slot: u64 },
    NodeAreaLimit,
    NodeAreaLength,
}

pub struct Edit {
    pub at: u32,
    pub words: Vec<u32>,
    pub reason: CutReason,
}

/// A fixups constant: its key as written, and the value.
pub type Row = (String, u64);

/// A rewrite site. `s` and `t` are the scratch registers of the x18 kinds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// `mask` bit `i`: the register field at bit 0, 5, 10, 16 holds x18.
    Plain {
        s: u32,
        t: u32,
        mask: u8,
    },
    Cond {
        s: u32,
        t: u32,
    },
    PcRel,
    /// `br x18` into a run of instructions at `base`.
    Pads {
        base: i64,
        count: u32,
    },
    /// `br x18` through a table of offsets from `anchor`.
    Table {
        table: i64,
        anchor: i64,
        count: u32,
    },
    TpRead,
    TpRoRead,
    TpWrite,
    Svc,
    Cntpct,
    Ctr,
}

pub struct Site {
    pub at: u32,
    pub kind: Kind,
}

pub struct Obs {
    pub at: u32,
    pub number: u32,
    pub reason: u8,
}

pub struct Spin {
    pub head: u32,
    /// The loop's words, ascending; `head` is one of them.
    pub nodes: Vec<u32>,
}

pub struct Plan {
    /// Index into `MODULES`.
    pub module: usize,
    pub build_id: [u8; 32],
    pub segments: [Segment; 3],
    pub bss: u32,
    pub far: bool,
    pub patch_off: i64,
    pub key_page: u32,
    pub image_size: u32,
    pub file_len: u32,
    pub edits: Vec<Edit>,
    pub rows: Vec<Row>,
    pub sites: Vec<Site>,
    pub obs: Vec<Obs>,
    pub spins: Vec<Spin>,
}

impl Plan {
    pub fn name(&self) -> &'static str {
        MODULES[self.module]
    }
}

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

fn bad(why: impl std::fmt::Display) -> Error {
    Error(format!("rewrite plan: {why}"))
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self
            .at
            .checked_add(n)
            .filter(|&e| e <= self.data.len())
            .ok_or_else(|| bad("cut short"))?;
        let v = &self.data[self.at..end];
        self.at = end;
        Ok(v)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.take(N)?.try_into().expect("N bytes were taken"))
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.array::<1>()?[0])
    }

    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    fn uv(&mut self) -> Result<u64> {
        let mut n = 0u64;
        for shift in (0..64).step_by(7) {
            let c = self.u8()?;
            let bits = u64::from(c & 0x7F);
            if (bits << shift) >> shift != bits {
                break;
            }
            n |= bits << shift;
            if c & 0x80 == 0 {
                return Ok(n);
            }
        }
        Err(bad("a number does not fit 64 bits"))
    }

    fn uv32(&mut self) -> Result<u32> {
        u32::try_from(self.uv()?).map_err(|_| bad("a number does not fit 32 bits"))
    }

    /// A distance in words.
    fn sv(&mut self) -> Result<i64> {
        let v = self.uv()?;
        let n = (v >> 1) as i64;
        let n = if v & 1 != 0 { -n - 1 } else { n };
        if !(-(1 << 30)..(1 << 30)).contains(&n) {
            return Err(bad("a distance out of range"));
        }
        Ok(n)
    }

    /// The next address: `uv` words on from `last`. Only the first of a list may stand still (`first`).
    fn address(&mut self, last: u32, first: bool) -> Result<u32> {
        let words = self.uv()?;
        if words == 0 && !first {
            return Err(bad("addresses do not ascend"));
        }
        words
            .checked_mul(4)
            .and_then(|d| d.checked_add(u64::from(last)))
            .and_then(|a| u32::try_from(a).ok())
            .ok_or_else(|| bad("an address out of range"))
    }
}

fn edits(r: &mut Reader) -> Result<Vec<Edit>> {
    let mut out: Vec<Edit> = Vec::new();
    let mut at = 0;
    for i in 0..r.uv()? {
        at = r.address(at, i == 0)?;
        let n = r.uv32()? as usize;
        let bytes = r.take(n.checked_mul(4).ok_or_else(|| bad("cut short"))?)?;
        let words: Vec<u32> = bytes
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        if words.is_empty()
            || out
                .last()
                .is_some_and(|p| u64::from(p.at) + 4 * p.words.len() as u64 > u64::from(at))
        {
            return Err(bad("an empty or overlapping edit"));
        }
        let reason = match r.uv()? {
            1 => CutReason::Malloc {
                ctor: r.uv()?,
                vtable: r.uv()?,
                slot: r.uv()?,
            },
            2 => CutReason::NodeAreaLimit,
            3 => CutReason::NodeAreaLength,
            n => return Err(bad(format!("unknown edit reason {n}"))),
        };
        out.push(Edit { at, words, reason });
    }
    Ok(out)
}

fn rows(r: &mut Reader) -> Result<Vec<Row>> {
    let mut out = Vec::new();
    for _ in 0..r.uv()? {
        let key = match r.uv()? {
            1 => "UE_MALLOC_VT".to_string(),
            2 => "UE_MALLOC_SLOT".to_string(),
            3 => {
                let n = r.uv()?;
                let name = usize::try_from(n)
                    .ok()
                    .and_then(|n| CVARS.get(n))
                    .ok_or_else(|| bad(format!("unknown console variable {n}")))?;
                format!("UE_CVAR:{name}")
            }
            n => return Err(bad(format!("unknown fixups row {n}"))),
        };
        out.push((key, r.uv()?));
    }
    Ok(out)
}

/// The two scratch registers of one byte.
fn scratch(r: &mut Reader) -> Result<(u32, u32)> {
    let b = u32::from(r.u8()?);
    let (s, t) = (b >> 4, b & 15);
    if s == t {
        return Err(bad("one register given as both scratch registers"));
    }
    Ok((s, t))
}

fn jumps(r: &mut Reader) -> Result<u32> {
    let n = r.uv()?;
    if n > JUMPS_MAX {
        return Err(bad(format!("a jump table of {n} entries")));
    }
    Ok(n as u32)
}

fn sites(r: &mut Reader) -> Result<Vec<Site>> {
    let mut out = Vec::new();
    let mut at = 0;
    for i in 0..r.uv()? {
        at = r.address(at, i == 0)?;
        let here = i64::from(at);
        let kind = match r.u8()? {
            op if op & 0x80 != 0 => {
                if op & 0x60 != 0 {
                    return Err(bad(format!("unknown site op {op:#x}")));
                }
                let (s, t) = if op & 0x10 != 0 { (0, 1) } else { scratch(r)? };
                Kind::Plain {
                    s,
                    t,
                    mask: op & 0x0F,
                }
            }
            1 => {
                let (s, t) = scratch(r)?;
                Kind::Cond { s, t }
            }
            2 => Kind::PcRel,
            3 => Kind::Pads {
                base: here + 4 * r.sv()?,
                count: jumps(r)?,
            },
            4 => Kind::Table {
                table: here + 4 * r.sv()?,
                anchor: here + 4 * r.sv()?,
                count: jumps(r)?,
            },
            5 => Kind::TpRead,
            6 => Kind::TpRoRead,
            7 => Kind::TpWrite,
            8 => Kind::Svc,
            9 => Kind::Cntpct,
            10 => Kind::Ctr,
            op => return Err(bad(format!("unknown site op {op:#x}"))),
        };
        out.push(Site { at, kind });
    }
    Ok(out)
}

fn observations(r: &mut Reader) -> Result<Vec<Obs>> {
    let mut out = Vec::new();
    for _ in 0..r.uv()? {
        let at = r.address(0, true)?;
        let number = r.uv32()?;
        let reason = r.uv()?;
        if !(1..=6).contains(&reason) {
            return Err(bad(format!("unknown gate reason {reason}")));
        }
        out.push(Obs {
            at,
            number,
            reason: reason as u8,
        });
    }
    Ok(out)
}

fn spins(r: &mut Reader) -> Result<Vec<Spin>> {
    let mut out = Vec::new();
    let mut head = 0;
    for i in 0..r.uv()? {
        head = r.address(head, i == 0)?;
        let mut nodes = Vec::new();
        let mut at = head;
        for k in 0..r.uv()? {
            at = r.address(at, k == 0)?;
            nodes.push(at);
        }
        if !nodes.contains(&head) {
            return Err(bad(format!(
                "the spin wait at {head:#x} does not hold its own head"
            )));
        }
        out.push(Spin { head, nodes });
    }
    Ok(out)
}

pub fn parse(data: &[u8]) -> Result<Plan> {
    let mut r = Reader { data, at: 0 };
    if r.take(8)? != MAGIC {
        return Err(bad("not a plan of version 1"));
    }
    let module = usize::from(r.u8()?);
    if module >= MODULES.len() {
        return Err(bad(format!("unknown module {module}")));
    }
    let build_id = r.array()?;
    let mut segment = || -> Result<Segment> {
        Ok(Segment {
            offset: r.u32()?,
            size: r.u32()?,
            sha256: r.array()?,
        })
    };
    let segments = [segment()?, segment()?, segment()?];
    let bss = r.u32()?;
    let far = match r.u8()? {
        0 => false,
        1 => true,
        n => return Err(bad(format!("unknown layout {n}"))),
    };
    let patch_off = i64::from(r.u32()? as i32);
    let key_page = r.u32()?;
    let image_size = r.u32()?;
    let file_len = r.u32()?;
    let plan = Plan {
        module,
        build_id,
        segments,
        bss,
        far,
        patch_off,
        key_page,
        image_size,
        file_len,
        edits: edits(&mut r)?,
        rows: rows(&mut r)?,
        sites: sites(&mut r)?,
        obs: observations(&mut r)?,
        spins: spins(&mut r)?,
    };
    if r.at != data.len() {
        return Err(bad("bytes after the plan"));
    }
    Ok(plan)
}
