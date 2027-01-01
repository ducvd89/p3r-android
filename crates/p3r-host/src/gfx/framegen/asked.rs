//! Which engine the player asked for, and when the library has to start again for it. Read again after
//! every live switch, so engine, precision and the Lossless.dll change while the game runs.

/// Which of the library's backends makes the frames.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Engine {
    Lsfg3,
    Lsfg4,
    Mako,
}

impl Engine {
    /// `DM_FG_ENGINE`, else by whether there is a Lossless.dll.
    fn choose(set: Option<&str>, dll: bool) -> Engine {
        match set {
            Some("mako") => Engine::Mako,
            Some("lsfg4") => Engine::Lsfg4,
            Some("lsfg") => Engine::Lsfg3,
            _ if dll => Engine::Lsfg3,
            _ => Engine::Mako,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Engine::Lsfg3 => "LSFG 3.1",
            Engine::Lsfg4 => "LSFG 4.0",
            Engine::Mako => "MAKO-FG (experimental)",
        }
    }
}

/// A Lossless.dll: its path, size and time, so that another file put in its place is another one.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Dll {
    pub path: String,
    pub stamp: (u64, u64),
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Asked {
    pub engine: Engine,
    pub fp16: bool,
    pub dll: Option<Dll>,
}

/// What the library is started with and keeps until it is started again.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Run {
    pub engine: Engine,
    pub gens: i32,
    pub flow: i32,
    pub perf: bool,
    pub fp16: bool,
    pub dll: Option<Dll>,
}

impl Asked {
    fn of(engine: Option<&str>, fp16: bool, dll: Option<String>, stamp: impl Fn(&str) -> (u64, u64)) -> Asked {
        let dll = dll.map(|path| Dll { stamp: stamp(&path), path });
        Asked { engine: Engine::choose(engine, dll.is_some()), fp16, dll }
    }

    /// From the switches as they are now.
    pub fn read() -> Asked {
        use crate::env;
        let stamp = |path: &str| {
            let Ok(m) = std::fs::metadata(path) else { return (0, 0) };
            let at = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
            (m.len(), at.map_or(0, |d| d.as_secs()))
        };
        Asked::of(env::get("DM_FG_ENGINE").as_deref(), env::on("DM_BF_FP16", true), env::non_empty("DM_LSFG_DLL"), stamp)
    }

    /// The start that `engine` needs. Only what it uses is in it: LSFG 4.0 has one model in full precision,
    /// MAKO-FG no dll.
    pub fn run(&self, engine: Engine, gens: i32, flow: i32, perf: bool) -> Run {
        let four = engine == Engine::Lsfg4;
        Run { engine, gens, flow, perf: perf && !four, fp16: self.fp16 && !four, dll: self.dll.clone().filter(|_| engine != Engine::Mako) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(engine: Option<&str>, dll: Option<&str>, stamp: u64) -> Asked {
        Asked::of(engine, true, dll.map(String::from), |_| (stamp, 1))
    }

    #[test]
    fn the_engine_asked_for_or_the_one_there_is() {
        assert_eq!(asked(None, None, 0).engine, Engine::Mako);
        assert_eq!(asked(None, Some("/a"), 0).engine, Engine::Lsfg3);
        assert_eq!(asked(Some("mako"), Some("/a"), 0).engine, Engine::Mako);
        assert_eq!(asked(Some("lsfg4"), None, 0).engine, Engine::Lsfg4);
    }

    #[test]
    fn the_library_starts_again_only_for_what_its_engine_uses() {
        let a = asked(Some("lsfg"), Some("/a"), 1);
        let other_dll = asked(Some("lsfg"), Some("/a"), 2);
        let full = Asked { fp16: false, ..a.clone() };
        let run = |a: &Asked, e| a.run(e, 1, 50, false);
        for e in [Engine::Lsfg3, Engine::Lsfg4] {
            assert_ne!(run(&a, e), run(&other_dll, e), "another file at the same place");
        }
        assert_eq!(run(&a, Engine::Mako), run(&other_dll, Engine::Mako));
        assert_ne!(run(&a, Engine::Lsfg3), run(&full, Engine::Lsfg3));
        assert_ne!(run(&a, Engine::Mako), run(&full, Engine::Mako));
        assert_eq!(run(&a, Engine::Lsfg4), run(&full, Engine::Lsfg4));
        assert_eq!(a.run(Engine::Lsfg4, 1, 50, true), a.run(Engine::Lsfg4, 1, 50, false));
        assert_ne!(run(&a, Engine::Lsfg3), run(&a, Engine::Mako));
        assert_ne!(a.run(Engine::Lsfg3, 1, 50, false), a.run(Engine::Lsfg3, 2, 50, false));
    }
}
