//! What the loader reads out of a rewritten module: the rewriter's tables, the ELF tables inside the
//! image, and the few facts the host takes from the SDK's own code.
//!
//! Everything here works on plain bytes and words, so it is tested on any machine against the real
//! modules. `loader` does the mapping and the writing.

use std::ops::Range;

pub const KEY_SLOTS: usize = 4;
/// The page size the rewriter lays the modules out for.
pub const PAGE: u64 = 0x4000;

pub fn page_up(v: u64) -> u64 {
    (v + PAGE - 1) & !(PAGE - 1)
}

pub fn page_down(v: u64) -> u64 {
    v & !(PAGE - 1)
}

/// `%lx` of the rewriter's tables: hex with or without `0x`. A minus sign negates, wrapping: a gate of
/// a module whose patch area is before the base has a negative offset.
pub fn hex(s: &str) -> Option<u64> {
    let (neg, s) = match s.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, s),
    };
    let digits = s.strip_prefix("0x").unwrap_or(s);
    let n = digits.bytes().take_while(u8::is_ascii_hexdigit).count();
    let v = u64::from_str_radix(&digits[..n], 16).ok()?;
    Some(if neg { v.wrapping_neg() } else { v })
}

// ---- <module>.fixups.tsv ----

#[derive(Debug, Default, PartialEq)]
pub struct Layout {
    /// The patch area relative to the base; negative when it stands before the base.
    pub patch_off: i64,
    pub image_size: u64,
    pub file_image_len: u64,
    pub key_page_off: u64,
    pub key_page_size: u64,
    pub text_end: u64,
    pub ro_off: u64,
    pub data_off: u64,
    pub ue_malloc_vt: u64,
    pub ue_malloc_slot: u32,
    pub ue_malloc_self: u64,
    pub ue_malloc_self_ptr: u64,
    pub ue_tls_alloc: u64,
    pub ue_tls_free: u64,
    /// Unreal's console variables the rewriter found, name and offset.
    pub ue_cvars: Vec<(String, u64)>,
    pub build_id: String,
    pub key_idx: [u32; KEY_SLOTS],
}

/// The most console variables a module's record holds, and the longest name with its NUL.
pub const UE_CVAR_MAX: usize = 48;
pub const UE_CVAR_NAME: usize = 40;

const KEY_NAMES: [&str; KEY_SLOTS] = ["KEY_K18_IDX", "KEY_KTLS_IDX", "KEY_KTLR_IDX", "KEY_KGATE_IDX"];
const OLD: &str = "the output comes from an old rewriter; rewrite the modules again with dm/tools/patch_nso.py";

/// Every line is `# KEY<tab>value`. Any other row is the output of an old rewriter, which changed code
/// at load time, and is refused.
pub fn parse_layout(text: &str) -> Result<Layout, String> {
    let mut l = Layout::default();
    let (mut seen, mut android) = (0u32, false);
    for line in text.lines() {
        let mut w = line.split_ascii_whitespace();
        let (Some("#"), Some(key), Some(value)) = (w.next(), w.next(), w.next()) else { return Err(OLD.into()) };
        if key == "BUILD_ID" {
            l.build_id = value.chars().take(32).collect();
            continue;
        }
        let v = hex(value).ok_or(OLD)?;
        match key {
            "PATCH_OFF" => l.patch_off = v as i64,
            "IMAGE_SIZE" => l.image_size = v,
            "FILE_IMAGE_LEN" => l.file_image_len = v,
            "KEY_PAGE_OFF" => l.key_page_off = v,
            "KEY_PAGE_SIZE" => l.key_page_size = v,
            "TEXT_END" => l.text_end = v,
            "RO_OFF" => l.ro_off = v,
            "DATA_OFF" => l.data_off = v,
            "UE_MALLOC_VT" => l.ue_malloc_vt = v,
            "UE_MALLOC_SLOT" => l.ue_malloc_slot = v as u32,
            "UE_MALLOC_SELF" => l.ue_malloc_self = v,
            "UE_MALLOC_SELF_PTR" => l.ue_malloc_self_ptr = v,
            "UE_TLS_ALLOC" => l.ue_tls_alloc = v,
            "UE_TLS_FREE" => l.ue_tls_free = v,
            "TARGET_ANDROID" => android = v != 0,
            // A second patch area after the image: only for a text longer than a branch reaches, which
            // none of this game's modules is
            "BACK_OFF" | "BACK_LEN" => return Err("a patch area after the image is not supported".into()),
            _ => {
                if let Some(name) = key.strip_prefix("UE_CVAR:") {
                    if l.ue_cvars.len() == UE_CVAR_MAX || name.len() >= UE_CVAR_NAME {
                        return Err(format!("too many Unreal console variables, or too long a name: {key}"));
                    }
                    l.ue_cvars.push((name.into(), v));
                } else if let Some(k) = KEY_NAMES.iter().position(|&n| n == key) {
                    // the one decimal value of the table
                    l.key_idx[k] = value.parse().map_err(|_| OLD)?;
                    seen |= 1 << k;
                }
            }
        }
    }
    if !android {
        return Err("rewritten for another system: rewrite the modules with dm/tools/patch_nso.py --target android".into());
    }
    if l.patch_off == 0 || l.key_page_off % PAGE != 0 || l.key_page_size != PAGE || seen != (1 << KEY_SLOTS) - 1 {
        return Err(OLD.into());
    }
    if l.patch_off < 0
        && (l.image_size == 0
            || l.file_image_len == 0
            || l.file_image_len % PAGE != 0
            || l.patch_off.unsigned_abs() % PAGE != 0
            || l.key_page_off + l.key_page_size > l.image_size)
    {
        return Err("patch area before the base, but IMAGE_SIZE / FILE_IMAGE_LEN missing or wrong".into());
    }
    Ok(l)
}

// ---- <module>.gates.tsv ----

#[derive(Debug, PartialEq)]
pub struct GateRow<'a> {
    /// The gate block's return point, from the module's base.
    pub ret: u64,
    pub kind: &'a str,
    pub arg: i32,
    /// Where the instruction the gate replaced stood.
    pub orig: u64,
}

pub fn parse_gates(text: &str) -> impl Iterator<Item = GateRow<'_>> {
    text.lines().filter_map(|line| {
        let mut w = line.split_ascii_whitespace();
        Some(GateRow { ret: hex(w.next()?)?, kind: w.next()?, arg: w.next()?.parse().ok()?, orig: hex(w.next()?)? })
    })
}

// ---- the ELF tables inside the image ----

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Sym {
    pub st_name: u32,
    pub st_info: u8,
    pub st_other: u8,
    pub st_shndx: u16,
    pub st_value: u64,
    pub st_size: u64,
}

pub const STB_LOCAL: u8 = 0;
pub const STB_WEAK: u8 = 2;

impl Sym {
    pub fn bind(&self) -> u8 {
        self.st_info >> 4
    }
    /// Default visibility: the definition of an earlier module may take its place.
    pub fn preemptible(&self) -> bool {
        self.bind() != STB_LOCAL && self.st_other & 3 == 0
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Rela {
    pub r_offset: u64,
    pub r_info: u64,
    pub r_addend: i64,
}

pub const R_ABS64: u32 = 257;
pub const R_GLOB_DAT: u32 = 1025;
pub const R_JUMP_SLOT: u32 = 1026;
pub const R_RELATIVE: u32 = 1027;

impl Rela {
    pub fn kind(&self) -> u32 {
        self.r_info as u32
    }
    pub fn sym(&self) -> usize {
        (self.r_info >> 32) as usize
    }
}

#[derive(Debug, Default)]
pub struct Dynamic {
    pub symtab: u64,
    pub strtab: u64,
    pub init: u64,
    pub fini: u64,
    pub init_array: u64,
    pub init_arraysz: u64,
    pub rela: u64,
    pub relasz: u64,
    pub jmprel: u64,
    pub pltrelsz: u64,
    pub relr: u64,
    pub relrsz: u64,
}

impl Dynamic {
    /// From the (tag, value) pairs of `.dynamic`, ending at the null tag.
    pub fn parse(mut entry: impl FnMut(usize) -> (i64, u64)) -> Dynamic {
        let mut d = Dynamic::default();
        for i in 0.. {
            let (tag, v) = entry(i);
            match tag {
                0 => break,
                2 => d.pltrelsz = v,
                5 => d.strtab = v,
                6 => d.symtab = v,
                7 => d.rela = v,
                8 => d.relasz = v,
                12 => d.init = v,
                13 => d.fini = v,
                23 => d.jmprel = v,
                25 => d.init_array = v,
                27 => d.init_arraysz = v,
                35 => d.relrsz = v,
                36 => d.relr = v,
                _ => {}
            }
        }
        d
    }

    /// The string table follows the symbol table, which gives its length.
    pub fn nsym(&self) -> usize {
        (self.strtab.saturating_sub(self.symtab)) as usize / size_of::<Sym>()
    }
}

/// Where `.dynamic` is: the word at +4 points to the `MOD0` header, whose next word is relative to it.
pub fn dynamic_offset(word: impl Fn(u64) -> u32) -> Option<u64> {
    let mod0 = u64::from(word(4));
    (word(mod0) == u32::from_le_bytes(*b"MOD0")).then(|| mod0.wrapping_add_signed(i64::from(word(mod0 + 4) as i32)))
}

/// DT_RELR: the compact table of relative relocations. An even entry is the offset of a word to
/// relocate; an odd one is a bitmap of the 63 words after the last one. `slot` gets each offset.
/// Returns how many, or `None` for a bitmap with no start before it.
pub fn relr_walk(entries: &[u64], mut slot: impl FnMut(u64)) -> Option<usize> {
    let (mut at, mut n) = (None::<u64>, 0);
    for &entry in entries {
        let mut v = entry;
        if v & 1 == 0 {
            slot(v);
            n += 1;
            at = Some(v + 8);
            continue;
        }
        let base = at?;
        let mut off = base;
        loop {
            v >>= 1;
            if v == 0 {
                break;
            }
            if v & 1 != 0 {
                slot(off);
                n += 1;
            }
            off += 8;
        }
        at = Some(base + 63 * 8);
    }
    Some(n)
}

// ---- symbol names ----

/// FNV-1a.
fn name_hash(name: &[u8]) -> u32 {
    name.iter().fold(2_166_136_261, |h, &b| (h ^ u32::from(b)).wrapping_mul(16_777_619))
}

/// An open-addressing table of the defined symbols' indices (0: empty). Of the symbols with one name it
/// holds the lowest index: the one a scan in table order would find.
pub fn symbol_table<'a>(syms: &[Sym], name: impl Fn(&Sym) -> &'a [u8]) -> Vec<u32> {
    let cap = (syms.len() * 2).next_power_of_two().max(16);
    let mut table = vec![0u32; cap];
    for (i, s) in syms.iter().enumerate().skip(1) {
        if s.st_shndx == 0 {
            continue;
        }
        let n = name(s);
        let mut j = name_hash(n) as usize & (cap - 1);
        loop {
            if table[j] == 0 {
                table[j] = i as u32;
                break;
            }
            if name(&syms[table[j] as usize]) == n {
                break;
            }
            j = (j + 1) & (cap - 1);
        }
    }
    table
}

pub fn symbol_find<'a, 's>(table: &[u32], syms: &'s [Sym], name: impl Fn(&Sym) -> &'a [u8], want: &[u8]) -> Option<&'s Sym> {
    let mask = table.len().checked_sub(1)?;
    let mut j = name_hash(want) as usize & mask;
    while table[j] != 0 {
        let s = &syms[table[j] as usize];
        if name(s) == want {
            return Some(s);
        }
        j = (j + 1) & mask;
    }
    None
}

// ---- what the host takes from the SDK ----

fn find_from(hay: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    hay.get(from..)?.windows(needle.len()).position(|w| w == needle).map(|p| p + from)
}

/// The SDK's version from the string its libraries keep in read-only data, `NintendoSDK_nnSdk-10_4_0`.
/// The Switch 2's name a variant first: `NintendoSdk_nnSdk-Generic_20_5_19`. Returns the major version
/// and the text after `nnSdk-`.
pub fn sdk_version(ro: &[u8]) -> Option<(u32, &[u8])> {
    let mut at = 0;
    while let Some(p) = find_from(ro, at, b"_nnSdk-") {
        at = p + 7;
        if p < 11 || !ro[p - 11..p].eq_ignore_ascii_case(b"NintendoSDK") {
            continue;
        }
        let mut v = p + 7;
        while ro.get(v).is_some_and(u8::is_ascii_alphabetic) {
            v += 1;
        }
        if v > p + 7 && ro.get(v) == Some(&b'_') {
            v += 1;
        }
        let digits = ro[v..].iter().take_while(|c| c.is_ascii_digit()).count();
        if digits > 0 {
            let major = std::str::from_utf8(&ro[v..v + digits]).ok()?.parse().ok()?;
            let text = &ro[p + 7..ro.len().min(p + 27)];
            let len = text.iter().position(|&c| c == 0).unwrap_or(text.len());
            return Some((major, &text[..len]));
        }
    }
    None
}

/// Whether the SDK was built for the Switch 2: its file system access log names the spec.
pub fn built_for_ounce(ro: &[u8]) -> bool {
    find_from(ro, 0, b"spec: Ounce").is_some()
}

/// The switch over the items of NVN2's `nvnDeviceGetInteger`, as offsets from the module's base.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Nvn2Switch {
    /// The byte table: item to the case's distance from `cases`, in words.
    pub table: u64,
    pub cases: u64,
    pub last: u32,
}

/// NVN2's driver is compiled into the game's SDK. Its switch loads w0 with the API's major version
/// (231), then jumps through a byte table: `cmp wN, #last` / `mov w0, #231` / `adr` / `adrp` + `add`
/// (the table) / `ldrb` / `add` / `br`. `text` is the module's code from its base.
pub fn find_nvn2_switch(text: &[u32], ro: Range<u64>) -> Option<Nvn2Switch> {
    const MOV_W0_231: u32 = 0x5280_1CE0;
    // the sign-extended 21-bit immediate of adr / adrp
    let imm21 = |w: u32| (i64::from((((w >> 3) & 0x1F_FFFC) | ((w >> 29) & 3)) << 11)) as i32 >> 11;
    for p in 8..text.len().saturating_sub(9) {
        if text[p] != MOV_W0_231 {
            continue;
        }
        let (mut table, mut cases, mut last) = (None, None, 0u32);
        let (mut ldrb, mut br) = (false, false);
        for q in p - 8..=p + 8 {
            let (w, next, pc) = (text[q], text[q + 1], q as u64 * 4);
            if w & 0xFFC0_001F == 0x7100_001F {
                last = (w >> 10) & 0xFFF;
            } else if w & 0x9F00_0000 == 0x9000_0000 && next & 0xFFC0_0000 == 0x9100_0000 {
                let page = (pc & !0xFFF).wrapping_add_signed(i64::from(imm21(w)) * 4096);
                table = Some(page.wrapping_add(u64::from((next >> 10) & 0xFFF)));
            } else if w & 0x9F00_0000 == 0x1000_0000 {
                cases = Some(pc.wrapping_add_signed(i64::from(imm21(w))));
            } else if w & 0xFFE0_FC00 == 0x3860_6800 {
                ldrb = true;
            } else if w & 0xFFFF_FC1F == 0xD61F_0000 {
                br = true;
            }
        }
        if let (Some(table), Some(cases)) = (table, cases)
            && last > 1
            && ldrb
            && br
            && table >= ro.start
            && table + u64::from(last) < ro.end
        {
            return Some(Nvn2Switch { table, cases, last });
        }
    }
    None
}

/// The value of a case that is a constant: `mov w0, #v` then `b`. Other cases read a table or the
/// GPU's description.
pub fn nvn2_constant(first: u32, second: u32) -> Option<i32> {
    (first & 0xFFE0_001F == 0x5280_0000 && second & 0xFC00_0000 == 0x1400_0000).then_some(((first >> 5) & 0xFFFF) as i32)
}

// ---- code the loader changes before sealing it ----

/// For a CPU without pointer authentication: the signing instructions run as no-ops there, but `retaa`
/// and `retab` are undefined. A plain `ret` is what the unsigned address needs. Returns how many.
pub fn plain_returns(text: &mut [u32]) -> usize {
    let mut n = 0;
    for w in text.iter_mut().filter(|w| matches!(**w, 0xD65F_0FFF | 0xD65F_0BFF)) {
        *w = 0xD65F_03C0;
        n += 1;
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::Path;

    const PACK: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../work/pack");

    const LAYOUT: &str = "# PATCH_OFF\t-0x2000000\n# KEY_PAGE_OFF\t0x9700000\n# KEY_PAGE_SIZE\t0x4000\n# TEXT_END\t0x5638120\n\
        # IMAGE_SIZE\t0x9704000\n# FILE_IMAGE_LEN\t0x78ec000\n# KEY_K18_IDX\t0\n# KEY_KTLS_IDX\t1\n# KEY_KTLR_IDX\t2\n\
        # KEY_KGATE_IDX\t10\n# TARGET_ANDROID\t1\n# UE_CVAR:t.MaxFPS\t0x85f8878\n# BUILD_ID\td6c415c3d1ff71490b10784f46ec5c2a\n";

    #[test]
    fn the_layout_table() {
        let l = parse_layout(LAYOUT).unwrap();
        assert_eq!(l.patch_off, -0x200_0000);
        assert_eq!(l.key_idx, [0, 1, 2, 10]);
        assert_eq!(l.ue_cvars, [("t.MaxFPS".to_string(), 0x85f8878)]);
        assert_eq!(l.build_id, "d6c415c3d1ff71490b10784f46ec5c2a");
        assert!(parse_layout(&LAYOUT.replace("TARGET_ANDROID\t1", "TARGET_ANDROID\t0")).is_err());
        assert!(parse_layout(&LAYOUT.replace("# KEY_KTLR_IDX\t2\n", "")).is_err());
        assert!(parse_layout(&format!("{LAYOUT}0x10 svc 1\n")).is_err());
    }

    #[test]
    fn gate_rows_keep_negative_offsets() {
        let g: Vec<_> = parse_gates("-0x1d2ebc8\tobs\t21\t0x1826398\n0xf320ac\tcntpct\t21\t0x140ce4\n").collect();
        assert_eq!(g[0], GateRow { ret: 0x1d2ebc8u64.wrapping_neg(), kind: "obs", arg: 21, orig: 0x1826398 });
        assert_eq!(g[1].ret, 0xf320ac);
    }

    #[test]
    fn relr_bitmaps() {
        let mut at = Vec::new();
        assert_eq!(relr_walk(&[0x100, 0b1011, 0b11], |o| at.push(o)), Some(4));
        assert_eq!(at, [0x100, 0x108, 0x118, 0x108 + 63 * 8]);
        assert_eq!(relr_walk(&[3], |_| {}), None);
    }

    #[test]
    fn the_sdk_version_string() {
        assert_eq!(sdk_version(b"..NintendoSdk_nnSdk-Generic_20_5_19\0rest").unwrap(), (20, &b"Generic_20_5_19"[..]));
        assert_eq!(sdk_version(b"x_nnSdk-1\0NintendoSDK_nnSdk-10_4_0\0").unwrap().0, 10);
        assert!(sdk_version(b"NintendoSDK_nnSdk-").is_none());
    }

    #[test]
    fn signed_returns_become_plain() {
        let mut r = [0xD65F_0FFF, 0xD65F_0BFF, 0xD65F_03C0, 1];
        assert_eq!(plain_returns(&mut r), 2);
        assert_eq!(r, [0xD65F_03C0, 0xD65F_03C0, 0xD65F_03C0, 1]);
    }

    // ---- against the game's own modules; skipped where the pack is not there ----

    /// A rewritten module as the loader lays it out from its base (bss left out), in 8-byte words.
    struct Real {
        layout: Layout,
        words: Vec<u64>,
    }

    fn real(name: &str) -> Option<Real> {
        let dir = Path::new(PACK);
        let text = std::fs::read_to_string(dir.join(format!("{name}.fixups.tsv"))).ok()?;
        let bytes = std::fs::read(dir.join(format!("{name}.patched.bin"))).ok()?;
        let layout = parse_layout(&text).unwrap();
        let mut words = vec![0u64; bytes.len().div_ceil(8)];
        for (w, b) in words.iter_mut().zip(bytes.chunks(8)) {
            let mut v = [0; 8];
            v[..b.len()].copy_from_slice(b);
            *w = u64::from_le_bytes(v);
        }
        Some(Real { layout, words })
    }

    impl Real {
        fn bytes(&self) -> &[u8] {
            // SAFETY: the same memory, as bytes.
            unsafe { std::slice::from_raw_parts(self.words.as_ptr().cast(), self.words.len() * 8) }
        }
        fn table<T>(&self, off: u64, n: usize) -> &[T] {
            let b = &self.bytes()[off as usize..off as usize + n * size_of::<T>()];
            assert_eq!(b.as_ptr() as usize % align_of::<T>(), 0);
            // SAFETY: in bounds and aligned; the tables hold plain numbers.
            unsafe { std::slice::from_raw_parts(b.as_ptr().cast(), n) }
        }
        fn dynamic(&self) -> Dynamic {
            let b = self.bytes();
            let word = |o: u64| u32::from_le_bytes(b[o as usize..o as usize + 4].try_into().unwrap());
            let at = dynamic_offset(word).expect("MOD0");
            Dynamic::parse(|i| {
                let e: &[u64] = self.table(at + 16 * i as u64, 2);
                (e[0] as i64, e[1])
            })
        }
        fn name(&self, strtab: u64, s: &Sym) -> &[u8] {
            let b = &self.bytes()[strtab as usize + s.st_name as usize..];
            &b[..b.iter().position(|&c| c == 0).unwrap()]
        }
    }

    #[test]
    fn real_modules_symbols_and_relocations() {
        for module in ["main", "subsdk0", "sdk"] {
            let Some(r) = real(module) else { return };
            let d = r.dynamic();
            let syms: &[Sym] = r.table(d.symtab, d.nsym());
            let name = |s: &Sym| r.name(d.strtab, s);
            let table = symbol_table(syms, name);
            let mut first = HashMap::new();
            for s in syms.iter().skip(1).filter(|s| s.st_shndx != 0) {
                first.entry(name(s)).or_insert(s.st_value);
            }
            assert!(!first.is_empty(), "{module}");
            for (n, v) in &first {
                assert_eq!(symbol_find(&table, syms, name, n).map(|s| s.st_value), Some(*v), "{module}");
            }
            assert!(symbol_find(&table, syms, name, b"no such symbol").is_none());

            let mut counts = [0usize; 4];
            for (off, size) in [(d.rela, d.relasz), (d.jmprel, d.pltrelsz)] {
                let relas: &[Rela] = r.table(off, size as usize / size_of::<Rela>());
                for rel in relas {
                    let k = match rel.kind() {
                        R_RELATIVE => 0,
                        R_ABS64 => 1,
                        R_GLOB_DAT => 2,
                        R_JUMP_SLOT => 3,
                        other => panic!("{module}: relocation type {other}"),
                    };
                    counts[k] += 1;
                    assert!(rel.sym() < d.nsym());
                    assert!(rel.r_offset >= r.layout.ro_off && rel.r_offset + 8 <= r.layout.key_page_off, "{module} {:#x}", rel.r_offset);
                }
            }
            let relr: &[u64] = r.table(d.relr, d.relrsz as usize / 8);
            let mut bad = 0;
            let n = relr_walk(relr, |o| bad += usize::from(o % 8 != 0 || o + 8 > r.layout.key_page_off)).unwrap();
            assert_eq!(bad, 0);
            println!("{module}: {} symbols, {} names defined, relative/abs/glob/jump {counts:?}, relr {n}", d.nsym(), first.len());
        }
    }

    #[test]
    fn real_sdk_facts() {
        let Some(r) = real("sdk") else { return };
        let l = &r.layout;
        let ro = &r.bytes()[l.ro_off as usize..l.data_off as usize];
        assert_eq!(sdk_version(ro).map(|v| v.0), Some(19));
        assert!(built_for_ounce(ro));
        let text: &[u32] = r.table(0, l.ro_off as usize / 4);
        let s = find_nvn2_switch(text, l.ro_off..l.data_off).expect("the switch");
        let items: Vec<_> = (0..=s.last)
            .filter_map(|i| {
                let at = s.cases + 4 * u64::from(r.bytes()[(s.table + u64::from(i)) as usize]);
                let c: &[u32] = r.table(at, 2);
                nvn2_constant(c[0], c[1]).map(|v| (i, v))
            })
            .collect();
        println!("{s:?} {items:?}");
        // What the C loader's search gives on this SDK; item 1 is the API's minor version. The major (231)
        // is in w0 before the jump, so item 0 is not a constant case
        assert_eq!(s, Nvn2Switch { table: 0xb74b78, cases: 0x5b5810, last: 169 });
        assert_eq!(items[0], (1, 16));
    }

    #[test]
    fn real_tables() {
        for module in ["main", "subsdk0", "sdk"] {
            let Ok(text) = std::fs::read_to_string(Path::new(PACK).join(format!("{module}.gates.tsv"))) else { return };
            assert_eq!(parse_gates(&text).count(), text.lines().count(), "{module}");
        }
    }
}
