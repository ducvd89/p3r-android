//! `pc_save export <this version's save> <any PC save of the player> <slot> <out>` (`export-no-dlc`: without DLC that PC save does not know), or
//! `pc_save check <folder of PC saves> <folders of this version's saves>...`: each one there and back. `pc_save list <folder>`.

use p3rapp::saves::pc;
use std::path::{Path, PathBuf};

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            files(&p, out);
        } else if e.file_name().to_string_lossy().starts_with("SaveData0") || p.parent().is_some_and(|d| d.to_string_lossy().contains("SaveData0")) {
            out.push(p);
        }
    }
    out.sort();
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let read = |p: &str| std::fs::read(p).unwrap();
    if let [mode, here, like, slot, out] = &args[..]
        && mode.starts_with("export")
    {
        let (data, left) = pc::export(&read(here), &read(like), slot.parse().unwrap(), mode == "export-no-dlc").unwrap();
        println!("{:?}, left out {left:?}", pc::info(&data).unwrap());
        std::fs::write(out, data).unwrap();
        return;
    }
    if args[0] == "list" {
        let mut all = Vec::new();
        files(Path::new(&args[1]), &mut all);
        for f in all {
            println!("{} {:?}", f.display(), pc::info(&std::fs::read(&f).unwrap()));
        }
        return;
    }
    let mut pcs = Vec::new();
    files(Path::new(&args[1]), &mut pcs);
    let pcs: Vec<Vec<u8>> = pcs.iter().map(|p| std::fs::read(p).unwrap()).collect();
    let mut same = 0;
    for p in &pcs {
        let slot = pc::info(p).unwrap().slot.unwrap();
        same += usize::from(pc::export(&pc::convert(p, 9, 5).unwrap(), p, slot, true).unwrap() == (p.clone(), pc::Left::default()));
    }
    println!("PC, here, PC: {same} of {} the same file", pcs.len());
    let mut own = Vec::new();
    args[2..].iter().for_each(|d| files(Path::new(d), &mut own));
    let mut seen = std::collections::BTreeSet::new();
    let (mut good, mut n) = (0, 0);
    for f in own {
        let here = std::fs::read(&f).unwrap();
        if !here.starts_with(b"GVAS") || !seen.insert(here.clone()) {
            continue;
        }
        n += 1;
        let slot = pc::info(&here).unwrap().slot.unwrap_or(1);
        // each block's record holds the time it was written, which the PC's does not: those seven words are left out
        let timeless = |data: &[u8]| {
            let mut out = data.to_vec();
            let area = data.len() - 13 - 917_888;
            for r in [18_004, 50_784, 83_568, 116_352, 149_136, 181_920, 214_704] {
                out[area + r * 4 + 20..][..4].fill(0);
            }
            out
        };
        match pc::export(&here, &pcs[n % pcs.len()], slot, false) {
            Ok((out, left)) => {
                let back = pc::convert(&out, slot, 0).unwrap();
                let (here, back) = (timeless(&here), timeless(&back));
                let differ: Vec<usize> = (0..here.len().max(back.len())).step_by(4).filter(|i| here.get(*i..i + 4) != back.get(*i..i + 4)).collect();
                good += usize::from(differ.is_empty());
                if !differ.is_empty() {
                    let area = here.len() - 13 - 917_888;
                    let words: Vec<usize> = differ.iter().map(|d| (d - area) / 4).filter(|w| *w < 32_780).collect();
                    println!("{}: left out {left:?}, {} words differ, in the first block {words:?}", f.display(), differ.len());
                }
            }
            Err(e) => println!("{}: {e}", f.display()),
        }
    }
    println!("here, PC, here: {good} of {n} the same file");
}
