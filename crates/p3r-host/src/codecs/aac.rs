//! AAC for the movie decoder (`hle_movie.c`) on MediaCodec, fed raw frames with the
//! AudioSpecificConfig as csd-0. Used from the decoder's host thread: a frame is queued and the outputs
//! that are ready are taken, waiting up to 5 ms while nothing is held, so a frame comes out about one
//! frame after it went in. The C interface is `android/aac_android.h`'s.

use crate::audio_mix::channel_map;
use std::collections::VecDeque;
use std::ffi::{CStr, c_char, c_int, c_void};

type Codec = c_void;
type Format = c_void;

#[repr(C)]
#[derive(Default)]
struct BufferInfo {
    offset: i32,
    size: i32,
    presentation_us: i64,
    flags: u32,
}

const OK: c_int = 0;
const FORMAT_CHANGED: isize = -2;
const BUFFERS_CHANGED: isize = -3;
const PCM_16: i32 = 2;
const PCM_FLOAT: i32 = 4;
const MIME: &CStr = c"audio/mp4a-latm";

#[link(name = "mediandk")]
unsafe extern "C" {
    fn AMediaCodec_createDecoderByType(mime: *const c_char) -> *mut Codec;
    fn AMediaCodec_configure(c: *mut Codec, f: *const Format, window: *mut c_void, crypto: *mut c_void, flags: u32) -> c_int;
    fn AMediaCodec_start(c: *mut Codec) -> c_int;
    fn AMediaCodec_stop(c: *mut Codec) -> c_int;
    fn AMediaCodec_delete(c: *mut Codec) -> c_int;
    fn AMediaCodec_getName(c: *mut Codec, name: *mut *mut c_char) -> c_int;
    fn AMediaCodec_releaseName(c: *mut Codec, name: *mut c_char);
    fn AMediaCodec_dequeueInputBuffer(c: *mut Codec, timeout_us: i64) -> isize;
    fn AMediaCodec_getInputBuffer(c: *mut Codec, index: usize, size: *mut usize) -> *mut u8;
    fn AMediaCodec_queueInputBuffer(c: *mut Codec, index: usize, offset: libc::off_t, size: usize, time_us: u64, flags: u32) -> c_int;
    fn AMediaCodec_dequeueOutputBuffer(c: *mut Codec, info: *mut BufferInfo, timeout_us: i64) -> isize;
    fn AMediaCodec_getOutputBuffer(c: *mut Codec, index: usize, size: *mut usize) -> *mut u8;
    fn AMediaCodec_getOutputFormat(c: *mut Codec) -> *mut Format;
    fn AMediaCodec_releaseOutputBuffer(c: *mut Codec, index: usize, render: bool) -> c_int;
    fn AMediaFormat_new() -> *mut Format;
    fn AMediaFormat_delete(f: *mut Format) -> c_int;
    fn AMediaFormat_setString(f: *mut Format, name: *const c_char, value: *const c_char);
    fn AMediaFormat_setInt32(f: *mut Format, name: *const c_char, value: i32);
    fn AMediaFormat_getInt32(f: *mut Format, name: *const c_char, out: *mut i32) -> bool;
    fn AMediaFormat_setBuffer(f: *mut Format, name: *const c_char, data: *const c_void, size: usize);
}

pub struct Aac {
    codec: *mut Codec,
    /// The track's channels, what is handed out.
    channels: usize,
    rate: c_int,
    out_channels: usize,
    encoding: i32,
    /// Decoded samples not yet handed out, in the track's channel count.
    fifo: VecDeque<i16>,
    warned: bool,
}

impl Drop for Aac {
    fn drop(&mut self) {
        // SAFETY: the codec is this decoder's.
        unsafe {
            AMediaCodec_stop(self.codec);
            AMediaCodec_delete(self.codec);
        }
    }
}

const RATES: [c_int; 13] = [96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350];

/// The configuration to give the decoder, and the track's rate and channels: those given, else those
/// of the AudioSpecificConfig, else 48 kHz stereo. Without one an AAC-LC configuration is made.
fn configure(asc: &[u8], rate: &mut c_int, channels: &mut c_int) -> Vec<u8> {
    if let &[a, b, ..] = asc {
        let index = usize::from((a & 7) << 1 | b >> 7);
        let config = c_int::from(b >> 3 & 15);
        if index < RATES.len() && *rate <= 0 {
            *rate = RATES[index];
        }
        if (1..8).contains(&config) && *channels <= 0 {
            *channels = if config == 7 { 8 } else { config };
        }
    }
    if *rate <= 0 {
        *rate = 48000;
    }
    if *channels <= 0 {
        *channels = 2;
    }
    if !asc.is_empty() {
        return asc.to_vec();
    }
    let index = RATES.iter().position(|r| r == rate).unwrap_or(3) as u8;
    vec![2 << 3 | index >> 1, (index & 1) << 7 | (*channels as u8 & 15) << 3]
}

/// NULL when the phone has no AAC decoder or it refuses the configuration.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maac_new(rate: *mut c_int, channels: *mut c_int, asc: *const u8, asc_len: c_int) -> *mut Aac {
    // SAFETY: the caller's two ints and `asc_len` bytes at `asc`.
    let (rate, channels, asc) = unsafe {
        let asc = if asc.is_null() || !(1..=64).contains(&asc_len) { &[][..] } else { std::slice::from_raw_parts(asc, asc_len as usize) };
        (&mut *rate, &mut *channels, asc)
    };
    let config = configure(asc, rate, channels);
    // SAFETY: the NDK's calls in their documented order, with NUL-terminated keys.
    unsafe {
        let codec = AMediaCodec_createDecoderByType(MIME.as_ptr());
        if codec.is_null() {
            log!("[RED] movie: the phone has no AAC decoder (audio/mp4a-latm), outputting silence");
            return std::ptr::null_mut();
        }
        let f = AMediaFormat_new();
        AMediaFormat_setString(f, c"mime".as_ptr(), MIME.as_ptr());
        AMediaFormat_setInt32(f, c"sample-rate".as_ptr(), *rate);
        AMediaFormat_setInt32(f, c"channel-count".as_ptr(), *channels);
        AMediaFormat_setInt32(f, c"is-adts".as_ptr(), 0);
        AMediaFormat_setInt32(f, c"pcm-encoding".as_ptr(), PCM_16);
        AMediaFormat_setBuffer(f, c"csd-0".as_ptr(), config.as_ptr().cast(), config.len());
        let mut status = AMediaCodec_configure(codec, f, std::ptr::null_mut(), std::ptr::null_mut(), 0);
        AMediaFormat_delete(f);
        if status == OK {
            status = AMediaCodec_start(codec);
        }
        if status != OK {
            log!("[RED] movie: AMediaCodec refuses the AAC configuration ({status}; {channels} channels {rate} Hz), outputting silence");
            AMediaCodec_delete(codec);
            return std::ptr::null_mut();
        }
        let mut name = std::ptr::null_mut();
        AMediaCodec_getName(codec, &mut name);
        log!(
            "[movie] AAC: {}, {channels} channels {rate} Hz, AudioSpecificConfig {} bytes (object type {})",
            if name.is_null() { "AMediaCodec".into() } else { CStr::from_ptr(name).to_string_lossy() },
            config.len(),
            config[0] >> 3
        );
        if !name.is_null() {
            AMediaCodec_releaseName(codec, name);
        }
        let n = *channels as usize;
        Box::into_raw(Box::new(Aac { codec, channels: n, rate: *rate, out_channels: n, encoding: PCM_16, fifo: VecDeque::new(), warned: false }))
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn maac_free(m: *mut Aac) {
    if !m.is_null() {
        // SAFETY: from maac_new, freed once.
        drop(unsafe { Box::from_raw(m) });
    }
}

impl Aac {
    /// One output buffer into the FIFO, in the track's channel count.
    fn keep(&mut self, data: &[u8]) {
        let samples: Vec<i16> = if self.encoding == PCM_FLOAT {
            data.chunks_exact(4).map(|b| (f32::from_le_bytes([b[0], b[1], b[2], b[3]]) * 32767.0).clamp(-32768.0, 32767.0) as i16).collect()
        } else {
            data.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect()
        };
        let whole = &samples[..samples.len() / self.out_channels * self.out_channels];
        if self.out_channels == self.channels {
            self.fifo.extend(whole);
        } else {
            let mut mapped = Vec::new();
            channel_map(whole, self.out_channels, self.channels, &mut mapped);
            self.fifo.extend(mapped);
        }
    }

    fn format_changed(&mut self) {
        // SAFETY: the codec's own output format, deleted here.
        unsafe {
            let f = AMediaCodec_getOutputFormat(self.codec);
            let mut v = 0;
            if AMediaFormat_getInt32(f, c"channel-count".as_ptr(), &mut v) && (1..=8).contains(&v) {
                self.out_channels = v as usize;
            }
            if AMediaFormat_getInt32(f, c"pcm-encoding".as_ptr(), &mut v) {
                self.encoding = if v == PCM_FLOAT { PCM_FLOAT } else { PCM_16 };
            }
            if AMediaFormat_getInt32(f, c"sample-rate".as_ptr(), &mut v) && v != self.rate && !std::mem::replace(&mut self.warned, true) {
                log!("[RED] movie: the AAC decoder outputs {v} Hz for a {} Hz track (SBR); played as it comes", self.rate);
            }
            if self.out_channels != self.channels {
                log!("[movie] AAC: the decoder outputs {} channels for a {}-channel track: mapped", self.out_channels, self.channels);
            }
            AMediaFormat_delete(f);
        }
    }

    fn drain(&mut self, mut wait_us: i64) {
        loop {
            let mut info = BufferInfo::default();
            // SAFETY: a running codec and a local.
            let i = unsafe { AMediaCodec_dequeueOutputBuffer(self.codec, &mut info, wait_us) };
            wait_us = 0;
            match i {
                FORMAT_CHANGED => self.format_changed(),
                BUFFERS_CHANGED => {}
                i if i < 0 => return,
                i => {
                    let mut size = 0;
                    // SAFETY: the dequeued buffer, read within its size and released after.
                    unsafe {
                        let b = AMediaCodec_getOutputBuffer(self.codec, i as usize, &mut size);
                        let (at, len) = (info.offset.max(0) as usize, info.size.max(0) as usize);
                        if !b.is_null() && len > 0 && at + len <= size {
                            self.keep(std::slice::from_raw_parts(b.add(at), len));
                        }
                        AMediaCodec_releaseOutputBuffer(self.codec, i as usize, false);
                    }
                }
            }
        }
    }

    fn feed(&mut self, frame: &[u8], pts_us: i64) {
        // SAFETY: a running codec; the input buffer is written within its size.
        unsafe {
            let mut i = AMediaCodec_dequeueInputBuffer(self.codec, 20_000);
            if i < 0 {
                self.drain(0);
                i = AMediaCodec_dequeueInputBuffer(self.codec, 50_000);
            }
            if i < 0 {
                if !std::mem::replace(&mut self.warned, true) {
                    log!("[RED] movie: the AAC decoder takes no input (first case): a frame is dropped");
                }
                return;
            }
            let mut cap = 0;
            let b = AMediaCodec_getInputBuffer(self.codec, i as usize, &mut cap);
            let k = if !b.is_null() && frame.len() <= cap { frame.len() } else { 0 };
            if k > 0 {
                std::ptr::copy_nonoverlapping(frame.as_ptr(), b, k);
            }
            AMediaCodec_queueInputBuffer(self.codec, i as usize, 0, k, pts_us.max(0) as u64, 0);
        }
    }
}

/// One AAC frame in; PCM16 interleaved in the track's channel count out, at most `max` values. Returns
/// the values written: 0 while the decoder is priming. Samples beyond `max` wait for the next call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maac_decode(m: *mut Aac, frame: *const u8, len: c_int, pts_us: i64, out: *mut i16, max: c_int) -> c_int {
    // SAFETY: a decoder from maac_new, used by one thread; `len` bytes at `frame`, `max` values at `out`.
    unsafe {
        let m = &mut *m;
        if len > 0 {
            m.feed(std::slice::from_raw_parts(frame, len as usize), pts_us);
        }
        m.drain(if m.fifo.is_empty() { 5000 } else { 0 });
        let v = m.fifo.len().min(max.max(0) as usize) / m.channels * m.channels;
        for (i, s) in m.fifo.drain(..v).enumerate() {
            out.add(i).write(s);
        }
        v as c_int
    }
}
