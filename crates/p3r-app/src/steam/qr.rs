//! A QR code for a short text (ISO/IEC 18004: bytes, error correction M, versions 1 to 6).

/// Per version: data bytes in a block, check bytes in a block, blocks.
const VERSIONS: [(usize, usize, usize); 6] = [(16, 10, 1), (28, 16, 1), (44, 26, 1), (32, 18, 2), (43, 24, 2), (27, 16, 4)];

/// The product in the field of 256 that the check bytes use.
fn times(a: u8, b: u8) -> u8 {
    (0..8).rev().fold(0, |z: u8, i| (z << 1) ^ (z >> 7) * 0x1d ^ (b >> i & 1) * a)
}

fn check(data: &[u8], n: usize) -> Vec<u8> {
    let (mut by, mut root) = (vec![0; n], 1);
    by[n - 1] = 1;
    for _ in 0..n {
        for i in 0..n {
            by[i] = times(by[i], root) ^ by.get(i + 1).copied().unwrap_or(0);
        }
        root = times(root, 2);
    }
    data.iter().fold(vec![0; n], |mut rest: Vec<u8>, d| {
        let f = d ^ rest.remove(0);
        rest.push(0);
        rest.iter_mut().zip(&by).for_each(|(r, b)| *r ^= times(*b, f));
        rest
    })
}

/// All bytes in the order they are drawn, and the version.
fn code(text: &[u8]) -> Option<(Vec<u8>, usize)> {
    let v = VERSIONS.iter().position(|(d, _, blocks)| text.len() + 2 <= d * blocks)?;
    let (d, e, blocks) = VERSIONS[v];
    // 4 bits: bytes; 8 bits: how many; the text; 4 bits: end
    let mut data = vec![0x40 | (text.len() >> 4) as u8, (text.len() << 4) as u8];
    for b in text {
        *data.last_mut()? |= b >> 4;
        data.push(b << 4);
    }
    data.extend([0xec, 0x11].iter().cycle().take(d * blocks - data.len()));
    let parts: Vec<&[u8]> = data.chunks(d).collect();
    let checks: Vec<Vec<u8>> = parts.iter().map(|p| check(p, e)).collect();
    let mut out: Vec<u8> = (0..d).flat_map(|i| parts.iter().map(move |p| p[i])).collect();
    out.extend((0..e).flat_map(|i| checks.iter().map(move |c| c[i])));
    Some((out, v + 1))
}

type Grid = Vec<Vec<bool>>;

fn masked(mask: usize, r: usize, c: usize) -> bool {
    0 == match mask {
        0 => (r + c) % 2,
        1 => r % 2,
        2 => c % 3,
        3 => (r + c) % 3,
        4 => (r / 2 + c / 3) % 2,
        5 => r * c % 2 + r * c % 3,
        6 => (r * c % 2 + r * c % 3) % 2,
        _ => ((r + c) % 2 + r * c % 3) % 2,
    }
}

/// How hard a pattern is to read, by the standard's four rules.
fn penalty(g: &Grid) -> usize {
    let n = g.len();
    let mut sum = 0;
    for turned in [false, true] {
        for i in 0..n {
            let line: Vec<bool> = (0..n).map(|j| if turned { g[j][i] } else { g[i][j] }).collect();
            sum += line.chunk_by(|a, b| a == b).filter(|r| r.len() >= 5).map(|r| r.len() - 2).sum::<usize>();
            const FINDER: [bool; 11] = [true, false, true, true, true, false, true, false, false, false, false];
            sum += 40 * line.windows(11).filter(|w| w.iter().eq(&FINDER) || w.iter().rev().eq(&FINDER)).count();
        }
    }
    let same = |r: usize, c: usize| g[r][c] == g[r][c + 1] && g[r][c] == g[r + 1][c] && g[r][c] == g[r + 1][c + 1];
    sum += 3 * (0..n - 1).flat_map(|r| (0..n - 1).map(move |c| (r, c))).filter(|&(r, c)| same(r, c)).count();
    let dark = g.iter().flatten().filter(|d| **d).count();
    sum + 10 * ((dark * 20).abs_diff(n * n * 10) / (n * n))
}

/// The code's squares, true for dark, without a border; None for a text that is too long.
pub fn encode(text: &str) -> Option<Grid> {
    let (bytes, version) = code(text.as_bytes())?;
    let n = 17 + 4 * version;
    let mut g: Vec<Vec<Option<bool>>> = vec![vec![None; n]; n];
    let ring = |r: i32, c: i32| r.abs().max(c.abs());
    if version > 1 {
        for (r, c) in (-2..=2).flat_map(|r| (-2..=2).map(move |c| (r, c))) {
            g[(n as i32 - 7 + r) as usize][(n as i32 - 7 + c) as usize] = Some(ring(r, c) != 1);
        }
    }
    for (y, x) in [(3, 3), (3, n as i32 - 4), (n as i32 - 4, 3)] {
        for (r, c) in (-4..=4).flat_map(|r| (-4..=4).map(move |c| (r, c))) {
            if let Some(m) = usize::try_from(y + r).ok().and_then(|r| g.get_mut(r)).and_then(|l| l.get_mut(usize::try_from(x + c).ok()?)) {
                *m = Some(!matches!(ring(r, c), 2 | 4));
            }
        }
    }
    for i in 8..n - 8 {
        (g[6][i], g[i][6]) = (Some(i % 2 == 0), Some(i % 2 == 0));
    }
    // where the format goes, twice; its lowest bit first
    let format: Vec<[(usize, usize); 2]> = (0..15)
        .map(|i| {
            let a = match i {
                0..6 => (i, 8),
                6 => (7, 8),
                7 => (8, 8),
                8 => (8, 7),
                _ => (8, 14 - i),
            };
            [a, if i < 8 { (8, n - 1 - i) } else { (n - 15 + i, 8) }]
        })
        .collect();
    format.iter().flatten().for_each(|&(r, c)| g[r][c] = Some(false));
    g[n - 8][8] = Some(true);

    let mut bits = bytes.iter().flat_map(|b| (0..8).rev().map(move |i| b >> i & 1 == 1));
    let mut free = Vec::new();
    for (k, right) in (0..n).rev().filter(|c| *c != 6).collect::<Vec<_>>().chunks(2).enumerate() {
        for i in 0..n {
            let r = if k % 2 == 0 { n - 1 - i } else { i };
            free.extend(right.iter().map(|&c| (r, c)).filter(|&(r, c)| g[r][c].is_none()));
        }
    }
    let data: Vec<((usize, usize), bool)> = free.into_iter().map(|at| (at, bits.next().unwrap_or(false))).collect();
    let made = |mask: usize| {
        let mut out: Grid = g.iter().map(|l| l.iter().map(|m| m.unwrap_or(false)).collect()).collect();
        data.iter().for_each(|&((r, c), on)| out[r][c] = on ^ masked(mask, r, c));
        // level M is 00
        let rest = (0..10).fold(mask, |v, _| v << 1 ^ (v >> 9) * 0x537);
        let word = (mask << 10 | rest) ^ 0x5412;
        format.iter().enumerate().for_each(|(i, p)| p.iter().for_each(|&(r, c)| out[r][c] = word >> i & 1 == 1));
        out
    };
    (0..8).map(made).min_by_key(penalty)
}

/// Lines of 0 and 1.
pub fn text(content: &str) -> String {
    let line = |l: Vec<bool>| l.iter().map(|d| if *d { '1' } else { '0' }).collect::<String>();
    encode(content).unwrap_or_default().into_iter().map(line).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_bytes_of_the_standards_example() {
        // ISO/IEC 18004 annex I, "01234567" in version 1-M
        let data = [0x10, 0x20, 0x0c, 0x56, 0x61, 0x80, 0xec, 0x11, 0xec, 0x11, 0xec, 0x11, 0xec, 0x11, 0xec, 0x11];
        assert_eq!(check(&data, 10), [0xa5, 0x24, 0xd4, 0xc1, 0xed, 0x36, 0xc7, 0x87, 0x2c, 0x55]);
    }

    #[test]
    fn sizes_and_marks() {
        for (len, n) in [(1, 21), (14, 21), (15, 25), (26, 25), (45, 33), (84, 37), (106, 41)] {
            let g = encode(&"a".repeat(len)).unwrap();
            assert!(g.len() == n && g.iter().all(|l| l.len() == n), "{len}");
            for (r, c) in [(0, 0), (0, n - 7), (n - 7, 0)] {
                assert!((0..7).all(|i| g[r][c + i] && g[r + 6][c + i] && g[r + i][c] && g[r + i][c + 6]) && g[r + 3][c + 3] && !g[r + 1][c + 1]);
            }
            assert!((8..n - 8).all(|i| g[6][i] == (i % 2 == 0)) && g[n - 8][8]);
        }
        assert!(encode(&"a".repeat(107)).is_none());
    }

    /// `cargo test qr -- --nocapture --ignored` prints codes for another reader to check.
    #[test]
    #[ignore = "prints codes for another reader"]
    fn print() {
        for len in [1, 14, 15, 26, 27, 42, 43, 62, 63, 84, 85, 106] {
            let t: String = "https://s.team/q/1/1234567890123456789".chars().cycle().take(len).collect();
            println!("code {t}\n{}", text(&t));
        }
    }
}
