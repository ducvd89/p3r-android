//! The translator's resource names: `<stage>_<kind><type>_cb<slots>_<handle>` (Ryujinx's TextureHandle encoding).

/// Bytes from one slot's handle word to the next, and the c2 tables' places (dmsh_abi.h).
pub const C2_ROW: u64 = 8;
pub const C2_TEX: u64 = 0x20;
pub const C2_IMG: u64 = 0x120;
pub const C2_IMG_SLOTS: u64 = 8;
pub const C2_SEPTEX: u64 = 0x168;
pub const C2_SAMP: u64 = 0x568;
pub const SEPTEX_SLOT0: u64 = 128;

/// A matched name: the slots word (None for `tcb`) and the handle.
#[derive(Clone, Copy)]
struct Handle {
    slots: Option<u64>,
    h: u64,
}

fn number(s: &[u8], radix: u32) -> Option<u64> {
    s.iter().try_fold(0u64, |a, &c| a.checked_mul(radix.into())?.checked_add((c as char).to_digit(radix)?.into()))
}

fn run(s: &[u8], f: impl Fn(u8) -> bool) -> usize {
    s.iter().position(|&c| !f(c)).unwrap_or(s.len())
}

fn upper_hex(c: u8) -> bool {
    c.is_ascii_digit() || (b'A'..=b'F').contains(&c)
}

/// `[a-z]+_[KINDS]\w*?_(?:cb(\d+)|tcb)_([0-9A-F]+)` at the start of `name` (the whole of it when `full`).
fn handle(name: &str, kinds: &[u8], tcb: bool, full: bool) -> Option<Handle> {
    let s = name.as_bytes();
    let stage = run(s, |c| c.is_ascii_lowercase());
    if stage == 0 || s.get(stage) != Some(&b'_') || !s.get(stage + 1).is_some_and(|c| kinds.contains(c)) {
        return None;
    }
    let mut i = stage + 2;
    loop {
        if s.get(i) == Some(&b'_') {
            let t = &s[i + 1..];
            let (slots, rest) = if let Some(t) = t.strip_prefix(b"cb") {
                let n = run(t, |c| c.is_ascii_digit());
                (number(&t[..n], 10).filter(|_| n > 0).map(Some), &t[n..])
            } else if let Some(t) = t.strip_prefix(b"tcb").filter(|_| tcb) {
                (Some(None), t)
            } else {
                (None, t)
            };
            if let (Some(slots), Some(rest)) = (slots, rest.strip_prefix(b"_")) {
                let n = run(rest, upper_hex);
                if n > 0 && (!full || n == rest.len()) {
                    return Some(Handle { slots, h: number(&rest[..n], 16)? });
                }
            }
        }
        if !s.get(i).is_some_and(|&c| c.is_ascii_alphanumeric() || c == b'_') {
            return None;
        }
        i += 1;
    }
}

/// A texture's or image's place: (slot, sampler slot, handle type).
pub fn decode_tex(name: &str) -> Option<(Option<u64>, Option<u64>, u64)> {
    let Handle { slots, h } = handle(name, b"ti", true, false)?;
    let tb = slots.map_or(2, |s| s & 0xffff);
    let sb: i64 = match slots {
        Some(s) if s >> 16 != 0 => (s >> 16) as i64 - 1,
        _ => tb as i64,
    };
    let (o0, o1, ty) = (h & 0x3fff, (h >> 14) & 0x3fff, h >> 28);
    let slot = |word: u64, base: u64, cb: i64| -> Option<u64> {
        (cb == 2 && word * 4 >= base && (word * 4 - base) % C2_ROW == 0).then(|| (word * 4 - base) / C2_ROW)
    };
    let both = [o0, o1];
    let words = &both[..if ty != 0 { 2 } else { 1 }];
    let kind = name.as_bytes()[run(name.as_bytes(), |c| c.is_ascii_lowercase()) + 1];
    if kind == b'i' {
        let s = words
            .iter()
            .filter(|&&x| (C2_IMG..C2_IMG + C2_ROW * C2_IMG_SLOTS).contains(&(x * 4)))
            .find_map(|&x| slot(x, C2_IMG, tb as i64));
        return Some((s, None, ty));
    }
    let tw = if ty == 3 { &both[..1] } else { words };
    let t = tw
        .iter()
        .find(|&&x| x * 4 < C2_SEPTEX && slot(x, C2_TEX, tb as i64).is_some())
        .and_then(|&x| slot(x, C2_TEX, tb as i64))
        .or_else(|| {
            tw.iter()
                .find(|&&x| x * 4 < C2_SAMP && slot(x, C2_SEPTEX, tb as i64).is_some())
                .and_then(|&x| slot(x, C2_SEPTEX, tb as i64))
                .map(|v| SEPTEX_SLOT0 + v)
        });
    let s = if ty == 3 {
        None
    } else {
        words.iter().filter(|&&x| x * 4 >= C2_SAMP).find_map(|&x| slot(x, C2_SAMP, sb))
    };
    Some((t, s, ty))
}

/// The constant sampler ID of a type-3 handle.
pub fn const_sampler(name: &str) -> Option<u64> {
    let h = handle(name, b"t", true, false)?.h;
    (h >> 28 == 3).then_some((h >> 14) & 0x3fff)
}

pub enum UboSampler {
    Id(u64),
    At(u64, u64),
}

/// A bindless handle in the game's own uniform buffer: (texture (uniform slot, byte offset), sampler).
pub fn decode_ubo_tex(name: &str) -> Option<((u64, u64), UboSampler)> {
    let Handle { slots, h } = handle(name, b"t", false, false)?;
    let slots = slots?;
    let tb = slots & 0xffff;
    let sb: i64 = if slots >> 16 != 0 { (slots >> 16) as i64 - 1 } else { tb as i64 };
    let (o0, o1, ty) = (h & 0x3fff, (h >> 14) & 0x3fff, h >> 28);
    if ty == 5 {
        return ((3..=16).contains(&tb) && slots >> 16 == 0).then(|| ((tb - 3, o0 * 4), UboSampler::At(tb - 3, o0 * 4)));
    }
    if !(3..=16).contains(&tb) || !matches!(ty, 0 | 1 | 3) || (ty == 1 && !(3..=16).contains(&sb)) {
        return None;
    }
    let sampler = match ty {
        3 => UboSampler::Id(o1),
        1 => UboSampler::At(sb as u64 - 3, o1 * 4),
        _ => UboSampler::At(tb - 3, o0 * 4),
    };
    Some(((tb - 3, o0 * 4), sampler))
}

/// The bytes from one element's handle to the next of an array read by record, else 0.
pub fn ubo_tex_step(name: &str) -> u64 {
    let h = handle(name, b"t", false, false).map_or(0, |x| x.h);
    if h >> 28 == 5 { ((h >> 14) & 0x3fff) * 4 } else { 0 }
}

/// An array of handles in c2: (byte offset of element 0, byte offset of the sampler word).
pub fn c2_array(name: &str) -> Option<(u64, Option<u64>)> {
    let Handle { slots, h } = handle(name.strip_suffix("Smplr").unwrap_or(name), b"t", false, true)?;
    let slots = slots?;
    if h >> 28 == 0 && slots == 2 {
        return Some(((h & 0x3fff) * 4, None));
    }
    (h >> 28 == 1 && slots & 0xffff == 2 && slots >> 16 == 3).then(|| ((h & 0x3fff) * 4, Some(((h >> 14) & 0x3fff) * 4)))
}

/// An image whose handle is in the game's own uniform buffer: (uniform slot, byte offset).
pub fn ubo_img(name: &str) -> Option<(u64, u64)> {
    let Handle { slots, h } = handle(name, b"i", false, false)?;
    let bank = slots?;
    ((3..=16).contains(&bank) && h >> 28 == 0).then(|| (bank - 3, (h & 0x3fff) * 4))
}

/// (uniform slot, byte offset) of a type-2 handle's sampler ID word.
pub fn type2_sampler(name: &str) -> Option<(u64, u64)> {
    let Handle { slots, h } = handle(name, b"t", false, true)?;
    let slots = slots?;
    let sb = (slots >> 16) as i64 - 1;
    (h >> 28 == 2 && slots & 0xffff == 2 && (3..=16).contains(&sb)).then(|| (sb as u64 - 3, ((h >> 14) & 0x3fff) * 4))
}

/// The texture slot of a type-2 handle, from its first word alone.
pub fn type2_texture(name: &str) -> Option<u64> {
    type2_sampler(name)?;
    let b = (handle(name, b"t", false, true)?.h & 0x3fff) * 4;
    if (C2_TEX..C2_SEPTEX).contains(&b) && (b - C2_TEX) % C2_ROW == 0 {
        return Some((b - C2_TEX) / C2_ROW);
    }
    (C2_SEPTEX..C2_SAMP).contains(&b).then_some(b).filter(|b| (b - C2_SEPTEX) % C2_ROW == 0).map(|b| SEPTEX_SLOT0 + (b - C2_SEPTEX) / C2_ROW)
}

/// A handle in c[slots & 0xffff] with its sampler word in c2: ((uniform slot, byte offset), separate sampler slot).
pub fn ubo_tex_c2_sampler(name: &str) -> Option<((u64, u64), Option<u64>)> {
    let Handle { slots, h } = handle(name, b"t", false, false)?;
    let slots = slots?;
    if !((3..=16).contains(&(slots & 0xffff)) && slots >> 16 == 3 && h >> 28 == 1) {
        return None;
    }
    let s = decode_tex(name).and_then(|d| d.1);
    Some((((slots & 0xffff) - 3, (h & 0x3fff) * 4), s))
}
