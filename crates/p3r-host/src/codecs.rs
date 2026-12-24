//! The codecs the console runs in hardware.
//!
//! - `opus`: `nn::codec::HardwareOpusDecoder` and its multistream form, on the software decoder.
//! - `aac`: AAC for the movie decoder, on Android's MediaCodec.

mod aac;
mod opus;
