use super::*;
use crate::profile;

/// A small xorshift: the tests need no more.
struct Rng(u64);
impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

const PAGES: u64 = 1000;

fn run_of(model: &[bool], p: usize) -> (u64, u64, bool) {
    let v = model[p];
    let lo = model[..p].iter().rposition(|&b| b != v).map_or(0, |i| i + 1);
    let hi = model[p..].iter().position(|&b| b != v).map_or(model.len(), |i| p + i);
    (lo as u64, hi as u64, v)
}

#[test]
fn page_bits_agree_with_a_vector_of_bools() {
    let mut rng = Rng(0x9E3779B97F4A7C15);
    let bits = PageBits::new(PAGES);
    let mut model = vec![false; PAGES as usize];
    for step in 0..20_000 {
        let first = rng.below(PAGES);
        let end = first + 1 + rng.below((PAGES - first).min(if step % 7 == 0 { PAGES } else { 90 }));
        let set = rng.below(2) == 0;
        let changed = model[first as usize..end as usize].iter().filter(|&&b| b != set).count() as u64;
        assert_eq!(bits.change(first, end, set), changed);
        model[first as usize..end as usize].fill(set);
        let (a, b) = (rng.below(PAGES), rng.below(PAGES));
        let (a, b) = (a.min(b), a.max(b));
        assert_eq!(bits.count_clear(a, b), model[a as usize..b as usize].iter().filter(|&&x| !x).count() as u64);
        let p = rng.below(PAGES);
        assert_eq!(bits.run_around(p, PAGES), run_of(&model, p as usize), "page {p}");
    }
}

#[test]
fn initialize_zeroes_only_stale_pages() {
    for ratio in [1, 4, 16] {
        let mut rng = Rng(ratio * 77 + 1);
        let (mapped, opened) = (PageBits::new(PAGES), PageBits::new(PAGES));
        let (mut m, mut o) = (vec![false; PAGES as usize], vec![false; PAGES as usize]);
        for _ in 0..3000 {
            let first = rng.below(PAGES - 64);
            let n = 1 + rng.below(60);
            if rng.below(3) == 0 {
                mapped.change(first, first + n, false);
                m[first as usize..(first + n) as usize].fill(false);
                continue;
            }
            let mut zeroed = Vec::new();
            initialize(&mapped, &opened, first * PAGE, n * PAGE, ratio, |a, b| zeroed.extend(a..b));
            let want: Vec<u64> = (first..first + n).filter(|&p| !m[p as usize] && o[(p / ratio) as usize]).collect();
            assert_eq!(zeroed, want);
            for h in first / ratio..=(first + n - 1) / ratio {
                o[h as usize] = true;
            }
            mapped.change(first, first + n, true);
            m[first as usize..(first + n) as usize].fill(true);
        }
    }
}

#[test]
fn release_keeps_host_pages_with_live_neighbours() {
    let bits = PageBits::new(64);
    bits.change(0, 16, true);
    // pages 5..11 unmapped on a 16 KiB host: page 4 and 11 are live, so only host page 2 (8..12) would
    // be whole, and it holds page 11
    bits.change(5, 11, false);
    assert_eq!(release_span(&bits, 5 * PAGE, 6 * PAGE, 4 * PAGE), (8 * PAGE, 8 * PAGE));
    bits.change(0, 16, false);
    assert_eq!(release_span(&bits, 5 * PAGE, 6 * PAGE, 4 * PAGE), (4 * PAGE, 12 * PAGE));
    assert_eq!(release_span(&bits, 5 * PAGE, 6 * PAGE, PAGE), (5 * PAGE, 11 * PAGE));
}

#[test]
fn the_games_layout() {
    let s = Space::at(0x40_0000_0000, profile::MEM_RESERVE, profile::MEM_ALIAS, profile::MEM_STACK);
    assert_eq!(s.alias, s.base + 0x1000_0000);
    assert_eq!(s.alias_cap, 64 << 30);
    assert_eq!(s.stack, s.alias + s.alias_cap);
    assert_eq!(s.heap_cap, 128 << 20);
    assert_eq!(s.heap + s.heap_cap, s.base + s.reserve);
    assert!(s.base + s.reserve < 1 << profile::ADDRESS_SPACE);
}

#[test]
fn map_memory_argument_checks() {
    let (s, c) = (0x1000_0000, 0x100_0000);
    assert_eq!(map_arguments(s, c, s, 0x2000, 0x1000), 0);
    assert_eq!(map_arguments(s, c, s + 1, 0x2000, 0x1000), RES_UNALIGNED);
    assert_eq!(map_arguments(s, c, s, 0x2000, 0), RES_BAD_SIZE);
    assert_eq!(map_arguments(s, c, s, 0x2000, 0x800), RES_BAD_SIZE);
    assert_eq!(map_arguments(s, c, s, !0xFFF, 0x2000), RES_BAD_RANGE);
    assert_eq!(map_arguments(s, c, s + c, 0x2000, 0x1000), RES_BAD_REGION);
}

const BASE: u64 = 0x40_0000_0000;
const HOST_STACK: (u64, u64) = (0x7F_0000_0000, 0x80_0000);

fn image() -> Image {
    Image {
        base: 0x50_0000_0000,
        size: 0x40_0000,
        text_end: 0x10_0000,
        ro_off: 0x10_0000,
        data_off: 0x18_0000,
        key_page_off: 0x20_0000,
        key_page_size: 0x4000,
        patch_off: 0x30_0000,
        patch_len: 0x10_0000,
        back_off: 0,
        back_len: 0,
    }
}

#[test]
fn query_answers() {
    let space = Space::at(BASE, 0x1_0000_0000, 0x8000_0000, 0x1000_0000);
    let alias = PageBits::new(space.alias_cap / PAGE);
    alias.change(0x100, 0x200, true);
    let heap_len = 0x40_0000;
    let maps = [Mapping { base: space.stack + 0x1_0000, size: 0x2000, src: space.heap + 0x1000 }];
    let images = [image()];
    let view = View { space, heap_len, maps: &maps, alias: &alias, images: &images };
    let q = |a| view.query(a, HOST_STACK);
    let info = |base, size, state, perm| Info { base, size, state, attr: 0, perm };
    let src = maps[0].src;

    // the heap, split around the borrowed range
    assert_eq!(q(space.heap), info(space.heap, 0x1000, 5, 3));
    assert_eq!(q(src), Info { base: src, size: 0x2000, state: 5, attr: 1, perm: 0 });
    assert_eq!(q(src + 0x2000), info(src + 0x2000, heap_len - 0x3000, 5, 3));
    assert_eq!(q(space.heap + heap_len), info(space.heap + heap_len, space.base + space.reserve - space.heap - heap_len, 0, 0));
    // the alias region
    assert_eq!(q(space.alias + 0x150 * PAGE), info(space.alias + 0x100 * PAGE, 0x100 * PAGE, 5, 3));
    // the unused block below the alias region and the free run that starts it are one region
    assert_eq!(q(space.alias), q(space.base));
    // and the free end of the alias region runs on into the stack region, up to the first borrowed range
    assert_eq!(q(space.alias + 0x200 * PAGE), info(space.alias + 0x200 * PAGE, maps[0].base - space.alias - 0x200 * PAGE, 0, 0));
    // below the alias region: free up to its first mapped page
    assert_eq!(q(space.base), info(space.base, space.alias + 0x100 * PAGE - space.base, 0, 0));
    // the stack region
    assert_eq!(q(maps[0].base + 0x1000), info(maps[0].base, 0x2000, 0x0B, 3));
    assert_eq!(q(space.stack), q(space.alias + 0x200 * PAGE));
    assert_eq!(q(space.stack + 0x2_0000), info(space.stack + 0x1_2000, space.heap - space.stack - 0x1_2000, 0, 0));
    // a module
    let m = images[0].base;
    assert_eq!(q(m), info(m, 0x10_0000, 3, 5));
    assert_eq!(q(m + 0x10_0000), info(m + 0x10_0000, 0x8_0000, 3, 1));
    assert_eq!(q(m + 0x18_0000), info(m + 0x18_0000, 0x8_0000, 4, 3));
    assert_eq!(q(m + 0x20_0000), info(m + 0x20_0000, 0x4000, 4, 1));
    assert_eq!(q(m + 0x20_4000), info(m + 0x20_4000, 0xF_C000, 4, 3));
    assert_eq!(q(m + 0x30_0000), info(m + 0x30_0000, 0x10_0000, 4, 5));
    // the host thread's stack, and free host memory up to the end of the address space
    assert_eq!(q(HOST_STACK.0 - 8), info(HOST_STACK.0 - HOST_STACK.1, HOST_STACK.1, 0x0B, 3));
    assert_eq!(q(0), info(0, BASE, 0, 0));
    let last = q(HOST_STACK.0);
    assert_eq!((last.base, last.base.wrapping_add(last.size), last.state), (HOST_STACK.0, 0, 0));
}

#[test]
fn a_walk_of_the_address_space_ends_and_leaves_no_gap() {
    let space = Space::at(BASE, 0x1_0000_0000, 0x8000_0000, 0x1000_0000);
    let mut rng = Rng(12345);
    let alias = PageBits::new(space.alias_cap / PAGE);
    for _ in 0..50 {
        let p = rng.below(space.alias_cap / PAGE - 100);
        alias.change(p, p + 1 + rng.below(99), true);
    }
    let maps: Vec<Mapping> = (0..8)
        .map(|k| Mapping { base: space.stack + k * 0x10_0000, size: 0x4000, src: space.alias + k * 0x20_0000 })
        .collect();
    let images = [image()];
    let view = View { space, heap_len: 0x20_0000, maps: &maps, alias: &alias, images: &images };
    let (mut at, mut steps) = (0u64, 0);
    loop {
        let i = view.query(at, HOST_STACK);
        assert_eq!(i.base, at, "a gap or an overlap at {at:#x}");
        assert!(i.size != 0);
        at = i.base.wrapping_add(i.size);
        steps += 1;
        assert!(steps < 10_000);
        if at == 0 {
            break;
        }
    }
}

#[test]
fn module_data_backs_stacks_only_where_writable() {
    let m = image();
    assert!(m.data_backs(m.base + 0x18_0000, 0x1000));
    assert!(!m.data_backs(m.base, 0x1000));
    assert!(!m.data_backs(m.base + 0x20_0000, 0x1000));
    assert!(!m.data_backs(m.base + 0x1F_F000, 0x2000));
    assert!(!m.data_backs(m.base + 0x30_0000, 0x1000));
    assert!(m.data_backs(m.base + 0x2F_F000, 0x1000));
}

#[test]
fn unmapped_pages_read_as_zeros() {
    let mut rng = Rng(99);
    let base = 0x10_0000u64;
    for _ in 0..2000 {
        let mapped: Vec<bool> = (0..16).map(|_| rng.below(3) != 0).collect();
        // pages the bitmap still calls mapped but that fail during the copy
        let gone: Vec<bool> = (0..16).map(|_| rng.below(8) == 0).collect();
        let addr = base + rng.below(8 * PAGE);
        let len = 1 + rng.below(8 * PAGE) as usize;
        let mut dst = vec![0xEEu8; len];
        let page = |p: u64| ((p - base) / PAGE) as usize;
        let zeroed = read_mapped(&mut dst, addr, |p| mapped[page(p)], |out, from| {
            let mut n = 0;
            while n < out.len() && !gone[page(from + n as u64)] {
                assert!(mapped[page(from + n as u64)]);
                out[n] = 0x55;
                n += 1;
            }
            n
        });
        for (i, &b) in dst.iter().enumerate() {
            let p = page(addr + i as u64);
            assert_eq!(b, if mapped[p] && !gone[p] { 0x55 } else { 0 });
        }
        let pages = page(addr)..=page(addr + len as u64 - 1);
        assert_eq!(zeroed, pages.filter(|&p| !mapped[p] || gone[p]).count() as u64);
    }
}

#[test]
fn room_for_a_region() {
    let cap = 64 << 30;
    assert_eq!(alias_room(cap, &[]), (cap - 0x3E0_0000 - 0x1000_0000) & !0x1FF_FFFF);
    assert_eq!(alias_room(cap, &[(0x3E0_0000, 1 << 30)]) % 0x200_0000, 0);
    assert!(alias_room(cap, &[(0x3E0_0000, 2 << 30)]) < 62 << 30);
    assert_eq!(alias_room(cap, &[(0, cap)]), 0);
}
