//! The services `plat/plat.h` names, on Linux and Bionic: memory, threads and their guest slots, waiting,
//! signal contexts and the small things about the process and the phone.

pub mod context;
pub mod guest;
pub mod memory;
pub mod process;
pub mod slots;
pub mod sync;
pub mod threads;
