//! This game's settings: what is stored, what each one adds to the start options, and how the menu shows and
//! changes it (`table`).

pub mod store;
pub mod table;

use crate::facts::Facts;
use crate::wire;
use store::{Change, Stored};

pub struct Ctx<'a> {
    pub s: &'a Stored,
    pub f: &'a Facts,
}

/// What a change or a press asks for. Java applies `writes` first, then the rest.
#[derive(Debug, Default, PartialEq)]
pub struct Effect {
    pub writes: Vec<Change>,
    /// Control lines for the running game (DM_CTL).
    pub live: Vec<String>,
    /// Calls for Java or the host: `name arg...`
    pub calls: Vec<String>,
    pub note: Option<String>,
    /// Another page to show: its name.
    pub page: Option<&'static str>,
    /// The row is armed: a second press within 3 s does it, the row says this meanwhile.
    pub arm: Option<String>,
    /// A yes / no question: (question, smaller line, the row to press again with `yes`).
    pub ask: Option<(String, String, &'static str)>,
    /// Close the menu.
    pub close: bool,
}

impl Effect {
    pub fn env(&mut self, name: &str, value: impl std::fmt::Display) {
        self.live.push(format!("env {name}={value}"));
    }

    pub fn call(&mut self, call: impl Into<String>) {
        self.calls.push(call.into());
    }

    pub fn note(&mut self, text: impl Into<String>) {
        self.note = Some(text.into());
    }

    /// Records: `W` change, `L` control line, `C` call, `N` note, `P` page, `A` arm text, `Q` question, sub,
    /// row id, `X` close.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(self.writes.iter().map(|w| format!("W\t{}", w.encode())));
        out.extend(self.live.iter().map(|l| wire::record(&["L", l])));
        out.extend(self.calls.iter().map(|c| wire::record(&["C", c])));
        out.extend(self.note.iter().map(|n| wire::record(&["N", n])));
        out.extend(self.page.iter().map(|p| wire::record(&["P", p])));
        out.extend(self.arm.iter().map(|a| wire::record(&["A", a])));
        out.extend(self.ask.iter().map(|(q, sub, id)| wire::record(&["Q", q, sub, id])));
        if self.close {
            out.push("X".into());
        }
        out.join("\n").into_bytes()
    }
}
