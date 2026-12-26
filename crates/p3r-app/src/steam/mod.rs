//! Uploads a save to the player's Steam Cloud, as the Steam client on a PC does it: sign-in by a QR code that the player scans with
//! Steam's own app, then the client's connection (`link`). Steam's web service takes no player's sign-in for this. No password passes
//! through here, and nothing is kept here: the caller has the token.

mod cloud;
mod link;
mod proto;
pub mod qr;
#[cfg(test)]
mod tests;
pub mod upload;

pub use cloud::{Login, SIGN_IN_AGAIN, Save, sign_in, sign_out};

/// What went wrong, for the player.
pub type Result<T> = std::result::Result<T, String>;

/// The phone's side: connections, and what the player sees.
pub trait Net {
    /// A request over https; the answer's body. Anything but success is an error.
    fn http(&mut self, method: &str, url: &str, headers: &[(String, String)], body: &[u8]) -> Result<Vec<u8>>;
    /// Opens the one lasting connection, encrypted, to a server whose name is checked.
    fn open(&mut self, host: &str, port: u16) -> Result<()>;
    fn write(&mut self, data: &[u8]) -> Result<()>;
    /// The next bytes, at least one.
    fn read(&mut self) -> Result<Vec<u8>>;
    fn close(&mut self);
    /// `qr` with the code's lines, `work` with a sentence, or `part` with how many of how many.
    fn show(&mut self, what: &str, text: &str);
    fn sleep(&mut self, ms: u64);
    /// The player left the page.
    fn stopped(&mut self) -> bool;
}
