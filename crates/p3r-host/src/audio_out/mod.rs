//! `nn::audio` AudioOut over AAudio. The game appends PCM16 blocks at 48 kHz; once a block has played
//! it goes to the released queue and the output's event is signalled. All that is heard of this game
//! comes through here (CRI's own output, six channels).

pub mod queue;

#[cfg(target_os = "android")]
mod device;
#[cfg(target_os = "android")]
pub(crate) use device::{HostOutput, HostWork};
