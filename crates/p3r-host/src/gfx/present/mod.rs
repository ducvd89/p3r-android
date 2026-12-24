//! The present: the launcher's window, the swapchain it is presented through, the passes that draw the
//! picture into it and the launcher's overlay (`vka_present.c`). [`fit`] is where the picture lands and
//! how a turn puts it there, [`panel`] the panel's measured refresh grid, [`swapchain`] the swapchain
//! itself, [`pass`] what the four scaling passes share, [`rot`] the pre-rotation, [`fsr`] FSR 1, [`crt`]
//! the CRT look, [`sgsr`] SGSR 1 and [`overlay`] the launcher's blocks. [`queue`] is the ticket ring,
//! [`one`] one present and [`live`] the thread that runs them.

pub mod crt;
pub mod crt_spv;
pub mod fit;
pub mod fsr;
pub mod fsr_spv;
#[cfg(all(target_os = "android", not(test)))]
pub mod live;
pub mod one;
pub mod overlay;
pub mod panel;
pub mod pass;
pub mod queue;
pub mod rot;
pub mod rot_spv;
pub mod sgsr;
pub mod sgsr_spv;
pub mod swapchain;
pub mod thread;
