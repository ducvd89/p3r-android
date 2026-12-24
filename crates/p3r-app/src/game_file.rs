//! The player's game file: whether it is this game, in a version the app can play.

use crate::game;
use p3r_pack::input::dump::Game;
use std::os::fd::BorrowedFd;

#[derive(Debug)]
pub enum Refused {
    NotNup,
    Unreadable(String),
    OtherGame,
    Version,
}

impl Refused {
    /// A sentence for the player.
    pub fn text(&self) -> String {
        match self {
            Refused::NotNup => "This is not a .nup file.".into(),
            Refused::Unreadable(_) => "The game file cannot be read. Copy it to this device and pick it again.".into(),
            Refused::OtherGame => format!("This file is another game. Pick {}.", game::NAME),
            Refused::Version => "This version of the game is not supported.".into(),
        }
    }
}

/// A file Java opened is read through its descriptor; `fd` -1: `name` is the path.
pub fn spec(name: &str, fd: i32) -> String {
    if fd < 0 {
        return name.into();
    }
    let file = name.rsplit('/').next().unwrap_or(name);
    format!("fd:{fd}/{file}")
}

/// A pipe or a folder cannot be read at any place, as the game file is.
fn seekable(fd: i32) -> bool {
    if fd < 0 {
        return true;
    }
    // SAFETY: the caller's descriptor stays open for the call; it is only duplicated here.
    let own = unsafe { BorrowedFd::borrow_raw(fd) }.try_clone_to_owned();
    own.is_ok_and(|fd| std::fs::File::from(fd).metadata().is_ok_and(|m| m.is_file()))
}

/// The file, opened, when it is this game. The version is not judged here.
pub fn open(name: &str, fd: i32) -> Result<Game, Refused> {
    if !name.to_ascii_lowercase().ends_with(".nup") {
        return Err(Refused::NotNup);
    }
    if !seekable(fd) {
        return Err(Refused::Unreadable("not a plain file".into()));
    }
    let game_file = Game::open(spec(name, fd).as_bytes()).map_err(|e| Refused::Unreadable(e.0))?;
    if format!("{:016X}", game_file.title_id) != game::TITLE_ID {
        return Err(Refused::OtherGame);
    }
    Ok(game_file)
}

/// The build ID of `main` as `game::BUILD_ID` writes it: its first 16 bytes.
pub fn main_build(file: &Game) -> Result<String, Refused> {
    let id = file.build_id("main").map_err(|e| Refused::Unreadable(e.0))?;
    Ok(id[..16].iter().map(|b| format!("{b:02X}")).collect())
}

/// The version and build of a file that can be prepared.
pub fn check(name: &str, fd: i32) -> Result<(u32, String), Refused> {
    let file = open(name, fd)?;
    let build = main_build(&file)?;
    if build != game::BUILD_ID {
        return Err(Refused::Version);
    }
    Ok((file.version, build))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_descriptor_is_named_by_the_file_name_alone() {
        assert_eq!(spec("/a/b.nup", -1), "/a/b.nup");
        assert_eq!(spec("content/x y.nup", 7), "fd:7/x y.nup");
    }

    #[test]
    fn what_is_no_game_file_is_refused_by_its_kind() {
        assert!(matches!(check("a.zip", -1), Err(Refused::NotNup)));
        assert!(matches!(check("/nonexistent/a.nup", -1), Err(Refused::Unreadable(_))));
        let mut pipe = [0; 2];
        // SAFETY: two descriptors into an array of two.
        assert_eq!(unsafe { libc::pipe(pipe.as_mut_ptr()) }, 0);
        assert!(matches!(check("a.nup", pipe[0]), Err(Refused::Unreadable(_))));
        // SAFETY: the two just made.
        unsafe { libc::close(pipe[0]) };
        // SAFETY: as above.
        unsafe { libc::close(pipe[1]) };
    }
}
