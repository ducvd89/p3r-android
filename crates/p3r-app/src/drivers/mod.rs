//! Custom graphics drivers: the folder of installed ones, a zip's install into it, and the releases to download from.

pub mod releases;
pub mod store;

pub use releases::{Asset, MAX_ZIP, answer, assets, list_url};
pub use store::{Driver, Refused, fallback_name, install, list, remove, safe};
