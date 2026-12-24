//! Reads the player's own game file when `P3R_GAME` names it, and is skipped without it. Nothing of the
//! file is printed.

use p3r_pack::input::dump::Game;
use p3r_pack::input::pak::Pak;
use p3r_pack::input::src::Tree;
use p3r_pack::input::toc::Toc;

const PAKS: &str = "xrd777/Content/Paks";

#[test]
fn the_game_file_opens_and_its_containers_read() {
    let Some(path) = std::env::var_os("P3R_GAME") else {
        return;
    };
    let game = Game::open(path.as_encoded_bytes()).unwrap();
    assert_eq!(game.title_id, 0x0400_91c0_232e_e000);
    let main = game.module("main").unwrap();
    assert_eq!(main.build_id[..8], [0xd6, 0xc4, 0x15, 0xc3, 0xd1, 0xff, 0x71, 0x49]);
    let romfs = game.romfs().unwrap();
    let mut keys = game.keys();
    for (name, _) in romfs.list(PAKS).unwrap().into_iter().filter(|(n, dir)| !dir && n.ends_with(".pak")) {
        let src = romfs.open(&format!("{PAKS}/{name}")).unwrap();
        let key = keys.for_pak(&src, &name).unwrap();
        let pak = Pak::open(src, key.as_ref(), &name).unwrap();
        if let Some(first) = pak.members().next() {
            assert_eq!(pak.read(first).unwrap().len() as u64, pak.entry(first).unwrap().raw);
        }
        let toc = Toc::open(&romfs, &format!("{PAKS}/{}.utoc", name.trim_end_matches(".pak")), key.as_ref()).unwrap();
        assert_eq!(toc.names().unwrap().len(), toc.len() - 1);
        toc.read(0).unwrap();
    }
}
