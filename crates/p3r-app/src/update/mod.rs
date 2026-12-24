//! Finding an app update among the releases of a GitHub repository, downloading its APK and checking it.

pub mod calls;
pub mod download;
pub mod problem;
pub mod releases;
pub mod version;

pub use download::{Answer, Device, Web, run, verify};
pub use problem::{Next, Problem, Why, mb};
pub use releases::{Offer, Want, allowed, list_url, newest};
pub use version::Version;
