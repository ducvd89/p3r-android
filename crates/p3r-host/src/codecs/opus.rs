//! The hardware Opus decoder's C interface, decoded in software: by the game's own libopus when a game
//! module exports it, else by the SDK's software decoder.
//!
//! A packet is Nintendo's 8-byte header (big-endian payload size, final range), then the Opus packet.
//! The decoder's state is the host's, keyed by the game's decoder object, so the game's object size
//! does not matter.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

unsafe extern "C" {
    // loader.c
    fn guest_sym(name: *const c_char) -> *mut c_void;
    fn module_of(p: *const c_void) -> *mut crate::sys::Module;
}

/// Bytes for the SDK's software `OpusDecoderType` or `OpusMultiStreamDecoderType`, larger than either.
const SDK_STATE: usize = 0x200;
/// The SDK's results: a short packet, a decode error, a rate or channel count it does not take.
const SHORT_PACKET: c_int = 6;
const DECODE_ERROR: c_int = 4;
const BAD_FORMAT: c_int = 8;

fn find(name: &CStr) -> *mut c_void {
    // SAFETY: a NUL-terminated name.
    unsafe { guest_sym(name.as_ptr()) }
}

/// The SDK function `$name` as `$type`, looked up once.
macro_rules! sdk {
    ($name:literal as $type:ty) => {{
        static F: OnceLock<usize> = OnceLock::new();
        let p = *F.get_or_init(|| {
            let p = find($name);
            if p.is_null() {
                die!("sdk lacks {}", $name.to_string_lossy());
            }
            p as usize
        });
        // SAFETY: the symbol's C++ signature, which the type states.
        unsafe { std::mem::transmute::<usize, $type>(p) }
    }};
}

type OnState = unsafe extern "C" fn(*mut c_void);
type Count = unsafe extern "C" fn(*const c_void) -> c_int;
type Decode = unsafe extern "C" fn(*mut c_void, *mut usize, *mut c_int, *mut i16, usize, *const u8, usize) -> c_int;

/// The game's libopus. The plain `opus_*` names of a module that is not the SDK: the SDK's own copy can
/// be bound to another libopus's tables by name, and then decodes wrongly.
struct GameOpus {
    size: unsafe extern "C" fn(c_int) -> c_int,
    init: unsafe extern "C" fn(*mut c_void, i32, c_int) -> c_int,
    decode: unsafe extern "C" fn(*mut c_void, *const u8, i32, *mut i16, c_int, c_int) -> c_int,
    ctl: unsafe extern "C" fn(*mut c_void, c_int, ...) -> c_int,
}
const OPUS_RESET_STATE: c_int = 4028;

fn game_opus() -> Option<&'static GameOpus> {
    static G: OnceLock<Option<GameOpus>> = OnceLock::new();
    G.get_or_init(|| {
        let names = [c"opus_decoder_get_size", c"opus_decoder_init", c"opus_decode", c"opus_decoder_ctl"];
        let f = names.map(find);
        let in_game = f.iter().all(|&p| {
            // SAFETY: a symbol's address, or null.
            !p.is_null() && unsafe { module_of(p).as_ref() }.is_some_and(|m| m.name() != "sdk")
        });
        if !in_game {
            log!("codec: hardware Opus decoder through the sdk's software OpusDecoder");
            return None;
        }
        // SAFETY: the symbol's address.
        let owner = unsafe { module_of(f[2]).as_ref() }.map_or("", |m| m.name());
        log!("codec: hardware Opus decoder through the game's own libopus (opus_decode exported by {owner})");
        // SAFETY: libopus's public signatures.
        unsafe {
            Some(GameOpus {
                size: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(c_int) -> c_int>(f[0]),
                init: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void, i32, c_int) -> c_int>(f[1]),
                decode: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void, *const u8, i32, *mut i16, c_int, c_int) -> c_int>(f[2]),
                ctl: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void, c_int, ...) -> c_int>(f[3]),
            })
        }
    })
    .as_ref()
}

#[derive(Clone, Copy)]
enum Decoder {
    /// The SDK's state, `SDK_STATE` bytes.
    Sdk(usize),
    /// A libopus decoder.
    Game { state: usize, rate: c_int, channels: c_int },
}

/// The game's decoder objects. A decoder is used by one thread at a time (the game's contract), so the
/// lock covers the look-up only and decoders decode side by side.
static DECODERS: Mutex<Vec<(usize, Decoder)>> = Mutex::new(Vec::new());

fn decoders() -> MutexGuard<'static, Vec<(usize, Decoder)>> {
    DECODERS.lock().unwrap_or_else(PoisonError::into_inner)
}

fn lookup(key: *const c_void) -> Option<Decoder> {
    decoders().iter().find(|e| e.0 == key as usize).map(|e| e.1)
}

fn remove(key: *const c_void) -> Option<Decoder> {
    let mut d = decoders();
    d.iter().position(|e| e.0 == key as usize).map(|i| d.swap_remove(i).1)
}

fn sdk_state(key: *const c_void) -> *mut c_void {
    match lookup(key) {
        Some(Decoder::Sdk(s)) => s as *mut c_void,
        _ => die!("Opus decoder {key:p} was not initialized by the host"),
    }
}

/// The key's SDK state, made at its first initialisation.
fn sdk_state_new(key: *const c_void) -> *mut c_void {
    if lookup(key).is_none() {
        // SAFETY: a plain allocation.
        let s = unsafe { libc::calloc(1, SDK_STATE) };
        if s.is_null() {
            die!("Opus decoder calloc");
        }
        decoders().push((key as usize, Decoder::Sdk(s as usize)));
    }
    sdk_state(key)
}

fn free(d: Decoder) {
    let (Decoder::Sdk(state) | Decoder::Game { state, .. }) = d;
    // SAFETY: from calloc, and no longer listed.
    unsafe { libc::free(state as *mut c_void) };
}

/// The payload of a packet with its 8-byte header.
fn payload(packet: &[u8]) -> Option<&[u8]> {
    let n = u32::from_be_bytes(packet.get(..4)?.try_into().ok()?) as usize;
    packet.get(8..)?.get(..n)
}

// ---- one stream ----

hle_force!(c"_ZN2nn5codec36GetHardwareOpusDecoderWorkBufferSizeEiii", c"hwopus service; work buffer computed for the software decoder",
    fn work_size(rate: c_int, channels: c_int, _option: c_int) -> usize {
        sdk!(c"_ZN2nn5codec28GetOpusDecoderWorkBufferSizeEii" as unsafe extern "C" fn(c_int, c_int) -> usize)(rate, channels)
    });

unsafe fn init_decoder(key: *mut c_void, rate: c_int, channels: c_int, buffer: *mut c_void, size: usize) -> c_int {
    let Some(g) = game_opus() else {
        let init = sdk!(c"_ZN2nn5codec21InitializeOpusDecoderEPNS0_15OpusDecoderTypeEiiPvm"
            as unsafe extern "C" fn(*mut c_void, c_int, c_int, *mut c_void, usize) -> c_int);
        // SAFETY: a state of the host's and the game's work buffer.
        return unsafe { init(sdk_state_new(key), rate, channels, buffer, size) };
    };
    // Initialising again replaces the decoder.
    if let Some(d) = remove(key) {
        free(d);
    }
    // SAFETY: libopus's calls on a block of the size it asks for.
    unsafe {
        let n = (g.size)(channels);
        let state = if n > 0 { libc::calloc(1, n as usize) } else { std::ptr::null_mut() };
        if state.is_null() || (g.init)(state, rate, channels) != 0 {
            libc::free(state);
            return BAD_FORMAT; // and no decoder is left: its calls answer as for none
        }
        decoders().push((key as usize, Decoder::Game { state: state as usize, rate, channels }));
    }
    0
}

// Decoding and logging need more stack than some of the game's threads have: these run on the big one.
hle_force_big!(c"_ZN2nn5codec29InitializeHardwareOpusDecoderEPNS0_23HardwareOpusDecoderTypeEiiPvmi", c"hwopus service; replaced by a software decoder",
    fn initialize(key: *mut c_void, rate: c_int, channels: c_int, buffer: *mut c_void, size: usize, _option: c_int) -> c_int {
        let result = init_decoder(key, rate, channels, buffer, size);
        static LOGGED: AtomicU32 = AtomicU32::new(0);
        if LOGGED.fetch_add(1, Relaxed) < 16 {
            log!("codec: hardware Opus decoder {key:p}: {rate} Hz, {channels} channels, work buffer {size:#x}: result {result:#x}");
        }
        result
    });

hle_force!(c"_ZN2nn5codec27FinalizeHardwareOpusDecoderEPNS0_23HardwareOpusDecoderTypeE", c"hwopus service; software decoder",
    fn finalize(key: *mut c_void) {
        let Some(d) = remove(key) else { return };
        if let Decoder::Sdk(s) = d {
            sdk!(c"_ZN2nn5codec19FinalizeOpusDecoderEPNS0_15OpusDecoderTypeE" as OnState)(s as *mut c_void);
        }
        free(d);
    });

// 0 for a decoder whose initialisation failed.
hle_force_big!(c"_ZN2nn5codec32GetHardwareOpusDecoderSampleRateEPKNS0_23HardwareOpusDecoderTypeE", c"hwopus service; software decoder",
    fn sample_rate(key: *const c_void) -> c_int {
        if let Some(Decoder::Game { rate, .. }) = lookup(key) {
            return rate;
        }
        if game_opus().is_some() {
            return 0;
        }
        sdk!(c"_ZN2nn5codec24GetOpusDecoderSampleRateEPKNS0_15OpusDecoderTypeE" as Count)(sdk_state(key))
    });

hle_force_big!(c"_ZN2nn5codec34GetHardwareOpusDecoderChannelCountEPKNS0_23HardwareOpusDecoderTypeE", c"hwopus service; software decoder",
    fn channel_count(key: *const c_void) -> c_int {
        if let Some(Decoder::Game { channels, .. }) = lookup(key) {
            return channels;
        }
        if game_opus().is_some() {
            return 0;
        }
        sdk!(c"_ZN2nn5codec26GetOpusDecoderChannelCountEPKNS0_15OpusDecoderTypeE" as Count)(sdk_state(key))
    });

hle_force_big!(c"_ZN2nn5codec24ResetHardwareOpusDecoderEPNS0_23HardwareOpusDecoderTypeE", c"hwopus service; software decoder",
    fn reset(key: *mut c_void) {
        match (lookup(key), game_opus()) {
            (Some(Decoder::Game { state, .. }), Some(g)) => {
                (g.ctl)(state as *mut c_void, OPUS_RESET_STATE);
            }
            (_, Some(_)) => {}
            _ => sdk!(c"_ZN2nn5codec16ResetOpusDecoderEPNS0_15OpusDecoderTypeE" as OnState)(sdk_state(key)),
        }
    });

hle_force_big!(c"_ZN2nn5codec33DecodeOpusInterleavedWithHardwareEPNS0_23HardwareOpusDecoderTypeEPmPiPsmPKvm", c"hwopus service; software decoder",
    fn decode(key: *mut c_void, consumed: *mut usize, samples: *mut c_int, out: *mut i16, out_size: usize, input: *const u8, input_size: usize) -> c_int {
        match (lookup(key), game_opus()) {
            (Some(Decoder::Game { state, channels, .. }), Some(g)) => {
                let packet = if input.is_null() { &[][..] } else { std::slice::from_raw_parts(input, input_size) };
                let Some(data) = payload(packet) else { return SHORT_PACKET };
                let room = (out_size / 2 / channels as usize) as c_int;
                let got = (g.decode)(state as *mut c_void, data.as_ptr(), data.len() as i32, out, room, 0);
                if got < 0 {
                    return DECODE_ERROR;
                }
                if !consumed.is_null() {
                    consumed.write(8 + data.len());
                }
                if !samples.is_null() {
                    samples.write(got);
                }
                0
            }
            // Its initialisation failed: a decode error, not a call on no state.
            (_, Some(_)) => DECODE_ERROR,
            _ => sdk!(c"_ZN2nn5codec21DecodeOpusInterleavedEPNS0_15OpusDecoderTypeEPmPiPsmPKvm" as Decode)(
                sdk_state(key), consumed, samples, out, out_size, input, input_size),
        }
    });

// ---- several streams: always the SDK's software decoder ----

hle_force!(c"_ZN2nn5codec47GetHardwareOpusMultiStreamDecoderWorkBufferSizeEiiiii", c"hwopus service; work buffer computed for the software decoder",
    fn multi_work_size(rate: c_int, channels: c_int, streams: c_int, stereo: c_int, _option: c_int) -> usize {
        sdk!(c"_ZN2nn5codec39GetOpusMultiStreamDecoderWorkBufferSizeEiiii" as unsafe extern "C" fn(c_int, c_int, c_int, c_int) -> usize)(rate, channels, streams, stereo)
    });

hle_force!(c"_ZN2nn5codec40InitializeHardwareOpusMultiStreamDecoderEPNS0_34HardwareOpusMultiStreamDecoderTypeEiiiiPKhPvmi", c"hwopus service; replaced by the software decoder",
    fn multi_initialize(key: *mut c_void, rate: c_int, channels: c_int, streams: c_int, stereo: c_int, mapping: *const u8, buffer: *mut c_void, size: usize, _option: c_int) -> c_int {
        let init = sdk!(c"_ZN2nn5codec32InitializeOpusMultiStreamDecoderEPNS0_26OpusMultiStreamDecoderTypeEiiiiPKhPvm"
            as unsafe extern "C" fn(*mut c_void, c_int, c_int, c_int, c_int, *const u8, *mut c_void, usize) -> c_int);
        init(sdk_state_new(key), rate, channels, streams, stereo, mapping, buffer, size)
    });

hle_force!(c"_ZN2nn5codec38FinalizeHardwareOpusMultiStreamDecoderEPNS0_34HardwareOpusMultiStreamDecoderTypeE", c"hwopus service; software decoder",
    fn multi_finalize(key: *mut c_void) {
        let Some(d) = remove(key) else { return };
        let (Decoder::Sdk(s) | Decoder::Game { state: s, .. }) = d;
        sdk!(c"_ZN2nn5codec30FinalizeOpusMultiStreamDecoderEPNS0_26OpusMultiStreamDecoderTypeE" as OnState)(s as *mut c_void);
        free(d);
    });

hle_force!(c"_ZN2nn5codec43GetHardwareOpusMultiStreamDecoderSampleRateEPKNS0_34HardwareOpusMultiStreamDecoderTypeE", c"hwopus service; software decoder",
    fn multi_sample_rate(key: *const c_void) -> c_int {
        sdk!(c"_ZN2nn5codec35GetOpusMultiStreamDecoderSampleRateEPKNS0_26OpusMultiStreamDecoderTypeE" as Count)(sdk_state(key))
    });

hle_force!(c"_ZN2nn5codec45GetHardwareOpusMultiStreamDecoderChannelCountEPKNS0_34HardwareOpusMultiStreamDecoderTypeE", c"hwopus service; software decoder",
    fn multi_channel_count(key: *const c_void) -> c_int {
        sdk!(c"_ZN2nn5codec37GetOpusMultiStreamDecoderChannelCountEPKNS0_26OpusMultiStreamDecoderTypeE" as Count)(sdk_state(key))
    });

hle_force!(c"_ZN2nn5codec49GetHardwareOpusMultiStreamDecoderTotalStreamCountEPKNS0_34HardwareOpusMultiStreamDecoderTypeE", c"hwopus service; software decoder",
    fn multi_total_streams(key: *const c_void) -> c_int {
        sdk!(c"_ZN2nn5codec41GetOpusMultiStreamDecoderTotalStreamCountEPKNS0_26OpusMultiStreamDecoderTypeE" as Count)(sdk_state(key))
    });

hle_force!(c"_ZN2nn5codec50GetHardwareOpusMultiStreamDecoderStereoStreamCountEPKNS0_34HardwareOpusMultiStreamDecoderTypeE", c"hwopus service; software decoder",
    fn multi_stereo_streams(key: *const c_void) -> c_int {
        sdk!(c"_ZN2nn5codec42GetOpusMultiStreamDecoderStereoStreamCountEPKNS0_26OpusMultiStreamDecoderTypeE" as Count)(sdk_state(key))
    });

hle_force!(c"_ZN2nn5codec35ResetHardwareOpusMultiStreamDecoderEPNS0_34HardwareOpusMultiStreamDecoderTypeE", c"hwopus service; software decoder",
    fn multi_reset(key: *mut c_void) {
        sdk!(c"_ZN2nn5codec27ResetOpusMultiStreamDecoderEPNS0_26OpusMultiStreamDecoderTypeE" as OnState)(sdk_state(key))
    });

hle_force!(c"_ZN2nn5codec44DecodeOpusMultiStreamInterleavedWithHardwareEPNS0_34HardwareOpusMultiStreamDecoderTypeEPmPiPsmPKvm", c"hwopus service; software decoder",
    fn multi_decode(key: *mut c_void, consumed: *mut usize, samples: *mut c_int, out: *mut i16, out_size: usize, input: *const u8, input_size: usize) -> c_int {
        sdk!(c"_ZN2nn5codec32DecodeOpusMultiStreamInterleavedEPNS0_26OpusMultiStreamDecoderTypeEPmPiPsmPKvm" as Decode)(
            sdk_state(key), consumed, samples, out, out_size, input, input_size)
    });

// The software decoder runs on the caller's thread: there is no hardware decode time (nn::TimeSpan).
hle_force!(c"_ZN2nn5codec47GetHardwareOpusMultiStreamDecoderProcessingTimeEPKNS0_34HardwareOpusMultiStreamDecoderTypeE", c"hwopus service; no hardware decode time",
    fn multi_processing_time(_key: *const c_void) -> i64 {
        0
    });
