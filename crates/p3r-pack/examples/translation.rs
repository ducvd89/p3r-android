//! Makes the app's translation file from a translation for the PC version (an IoStore set of `.pak`, `.utoc` and
//! `.ucas`), keeping only what the translators changed. Files whose original is not the same in both versions of the
//! game are left out, and so are movies. The game's own bytes do not get into it.
//!
//! `translation <game.nup> <the PC version's Paks folder> <the set, without its ending> <out>` writes the body; then
//! `zstd -19 --long=26` it and put `translation::MAGIC` and the body's length (8 bytes) in front.
//! `translation check <game.nup> <file> <folder>` joins it as the phone does.

use p3r_pack::input::{Error, Result, dump::Game, keys::Key, pak::Pak, src::Src, src::Tree, toc::Toc};
use p3r_pack::overlay::{package_chunk, read_header};
use p3r_pack::translation::{Change, Loose, PAKS, Text, Translation, make};
use std::collections::HashMap;
use std::path::Path;

struct Folder(String);

impl Tree for Folder {
    fn open(&self, path: &str) -> Result<Src> {
        Src::file(std::fs::File::open(Path::new(&self.0).join(path)).map_err(|e| Error(format!("{path}: {e}")))?)
    }
}

type Files = HashMap<String, Vec<u8>>;

/// The packages with these chunk IDs, and the fonts by name.
fn originals(tree: &dyn Tree, paks: &[String], game: &Game, want: &[u64]) -> Result<(HashMap<u64, Vec<u8>>, Files)> {
    let ids: HashMap<[u8; 12], u64> = want.iter().map(|&id| (package_chunk(id), id)).collect();
    let (mut packages, mut fonts, mut keys) = (HashMap::new(), Files::new(), game.keys());
    let mut key: Option<Key> = None;
    for path in paks {
        let src = tree.open(path)?;
        key = keys.for_pak(&src, path)?.or(key);
        let pak = Pak::open(src, key.as_ref(), path)?;
        for m in pak.members().filter(|m| m.ends_with(".ufont")) {
            fonts.insert(format!("{}{m}", pak.mount.trim_start_matches("../")), pak.read(m)?);
        }
        let toc = Toc::open(tree, &path.replace(".pak", ".utoc"), key.as_ref())?;
        for i in 0..toc.len() {
            if let Some(&id) = toc.chunk_id(i).and_then(|c| ids.get(c)) {
                packages.insert(id, toc.read(i)?);
            }
        }
    }
    Ok((packages, fonts))
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    if let ["check", game, file, out] = args[..] {
        let began = std::time::Instant::now();
        println!("{:?} in {:?}", make(game.as_bytes(), Path::new(file), Path::new(out))?, began.elapsed());
        return Ok(());
    }
    let [game, pc, set, out] = args[..] else { return Err("see the top of this file".into()) };
    let game = Game::open(game.as_bytes())?;
    let patch = Folder(String::new());
    let toc = Toc::open(&patch, &format!("{set}.utoc"), None)?;
    let (_, language, stores) = read_header(&toc.read(toc.len() - 1)?)?;
    let want: Vec<u64> = stores.iter().map(|(s, _)| s.id).collect();
    let names = |suffix: &str, folder: &str| (0..6).map(|i| format!("{folder}pakchunk{i}-{suffix}.pak")).collect::<Vec<_>>();
    let (here, our_fonts) = originals(&game.romfs()?, &names("Sage", &format!("{PAKS}/")), &game, &want)?;
    let (there, their_fonts) = originals(&Folder(pc.into()), &names("WindowsNoEditor", ""), &game, &want)?;
    let (mut texts, mut other, mut same) = (Vec::new(), 0, 0);
    for (i, (store, source)) in stores.into_iter().enumerate() {
        let new = toc.read(i)?;
        match (here.get(&store.id), there.get(&store.id)) {
            (Some(a), Some(b)) if a == b && *a == new => same += 1,
            (Some(a), Some(b)) if a == b => texts.push(Text { store, source, change: Change::new(a, &new) }),
            _ => other += 1,
        }
    }
    let pak = Pak::open(patch.open(&format!("{set}.pak"))?, None, set)?;
    let mut loose = Vec::new();
    for m in pak.members().filter(|m| m.ends_with(".ufont")) {
        let end = |files: &Files| files.iter().find(|(p, _)| p.rsplit('/').next() == m.rsplit('/').next()).map(|(p, b)| (p.clone(), b.clone()));
        let ((path, a), (_, b)) = end(&our_fonts).zip(end(&their_fonts)).ok_or_else(|| Error(format!("{m}: no original")))?;
        if a != b {
            return Err(Error(format!("{m}: another font in each version")));
        }
        loose.push(Loose { path, change: Change::new(&a, &pak.read(m)?) });
    }
    println!("{} texts and {} fonts; {other} texts with another original left out, {same} without a change", texts.len(), loose.len());
    std::fs::write(out, Translation { language, texts, loose }.encode()).map_err(|e| Error(format!("{out}: {e}")))
}
