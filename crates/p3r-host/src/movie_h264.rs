//! H.264 on the phone's `video/avc` decoder (AMediaCodec), ByteBuffer output asked as NV12.
//!
//! One access unit goes in per packet; pictures come out in presentation order. Every method belongs
//! to the movie decoder's own thread.

use crate::color::{Chroma, Layout, Matrix};
use crate::h264::{self, Colour, ParamSets};
use crate::{env, profile};
use std::collections::VecDeque;
use std::ffi::{c_char, CStr};
use std::ptr::{self, NonNull};

#[repr(C)]
struct AMediaCodec {
    _opaque: [u8; 0],
}
#[repr(C)]
struct AMediaFormat {
    _opaque: [u8; 0],
}
#[repr(C)]
#[derive(Default)]
struct BufferInfo {
    offset: i32,
    size: i32,
    pts_us: i64,
    flags: u32,
}

const OUTPUT_FORMAT_CHANGED: isize = -2;
const OUTPUT_BUFFERS_CHANGED: isize = -3;
const END_OF_STREAM: u32 = 4;

// libmediandk
unsafe extern "C" {
    fn AMediaCodec_createDecoderByType(mime: *const c_char) -> *mut AMediaCodec;
    fn AMediaCodec_configure(c: *mut AMediaCodec, f: *const AMediaFormat, surface: *mut u8, crypto: *mut u8, flags: u32) -> i32;
    fn AMediaCodec_start(c: *mut AMediaCodec) -> i32;
    fn AMediaCodec_stop(c: *mut AMediaCodec) -> i32;
    fn AMediaCodec_flush(c: *mut AMediaCodec) -> i32;
    fn AMediaCodec_delete(c: *mut AMediaCodec) -> i32;
    fn AMediaCodec_getName(c: *mut AMediaCodec, name: *mut *mut c_char) -> i32;
    fn AMediaCodec_releaseName(c: *mut AMediaCodec, name: *mut c_char);
    fn AMediaCodec_dequeueInputBuffer(c: *mut AMediaCodec, timeout_us: i64) -> isize;
    fn AMediaCodec_getInputBuffer(c: *mut AMediaCodec, i: usize, size: *mut usize) -> *mut u8;
    fn AMediaCodec_queueInputBuffer(c: *mut AMediaCodec, i: usize, off: i64, size: usize, time: u64, flags: u32) -> i32;
    fn AMediaCodec_dequeueOutputBuffer(c: *mut AMediaCodec, info: *mut BufferInfo, timeout_us: i64) -> isize;
    fn AMediaCodec_getOutputBuffer(c: *mut AMediaCodec, i: usize, size: *mut usize) -> *mut u8;
    fn AMediaCodec_releaseOutputBuffer(c: *mut AMediaCodec, i: usize, render: bool) -> i32;
    fn AMediaCodec_getOutputFormat(c: *mut AMediaCodec) -> *mut AMediaFormat;

    fn AMediaFormat_new() -> *mut AMediaFormat;
    fn AMediaFormat_delete(f: *mut AMediaFormat) -> i32;
    fn AMediaFormat_setString(f: *mut AMediaFormat, name: *const c_char, value: *const c_char);
    fn AMediaFormat_setInt32(f: *mut AMediaFormat, name: *const c_char, value: i32);
    fn AMediaFormat_setBuffer(f: *mut AMediaFormat, name: *const c_char, data: *const u8, size: usize);
    fn AMediaFormat_getInt32(f: *mut AMediaFormat, name: *const c_char, out: *mut i32) -> bool;
    fn AMediaFormat_getRect(f: *mut AMediaFormat, name: *const c_char, l: *mut i32, t: *mut i32, r: *mut i32, b: *mut i32) -> bool;
    static AMEDIAFORMAT_KEY_DISPLAY_CROP: *const c_char;
}

struct Codec(NonNull<AMediaCodec>);

impl Codec {
    fn ptr(&self) -> *mut AMediaCodec {
        self.0.as_ptr()
    }
}

impl Drop for Codec {
    fn drop(&mut self) {
        // SAFETY: a codec this object owns, deleted once.
        unsafe {
            AMediaCodec_stop(self.ptr());
            AMediaCodec_delete(self.ptr());
        }
    }
}

struct Format(*mut AMediaFormat);

impl Format {
    fn set(&self, name: &CStr, v: i32) {
        // SAFETY: a live format.
        unsafe { AMediaFormat_setInt32(self.0, name.as_ptr(), v) }
    }
    fn get(&self, name: &CStr) -> Option<i32> {
        let mut v = 0;
        // SAFETY: a live format and a local to write to.
        unsafe { AMediaFormat_getInt32(self.0, name.as_ptr(), &mut v) }.then_some(v)
    }
}

impl Drop for Format {
    fn drop(&mut self) {
        // SAFETY: a format this object owns.
        unsafe { AMediaFormat_delete(self.0) };
    }
}

/// A decoded picture: tight NV12 with even sides.
pub struct Picture {
    pub nv12: Vec<u8>,
    pub width: usize,
    pub height: usize,
    pub pts: i64,
}

const PICTURES_MAX: usize = 16;
/// Packets in the decoder without a picture out before `decode` waits for one.
const PENDING_MAX: u32 = 8;
/// A decoder that ignores low latency keeps a picture back however long a packet waits for it: after
/// this many waits, packets stop waiting.
const WAIT_MISSES_MAX: u32 = 3;

/// Logs once per flag.
macro_rules! once {
    ($flag:expr, $($t:tt)*) => {
        if !std::mem::replace(&mut $flag, true) {
            log!($($t)*);
        }
    };
}

pub struct H264 {
    ps: ParamSets,
    codec: Option<Codec>,
    name: String,
    layout: Layout,
    matrix: Matrix,
    pictures: VecDeque<Picture>,
    pending: u32,
    eos_sent: bool,
    eos_done: bool,
    in_order: bool,
    wait_misses: u32,
    au: Vec<u8>,
    said_error: bool,
    said_format: bool,
}

impl H264 {
    pub fn new() -> Self {
        Self {
            ps: ParamSets::default(),
            codec: None,
            name: String::new(),
            layout: Layout { chroma: None, stride: 0, slice: 0, left: 0, top: 0, width: 0, height: 0 },
            matrix: Matrix { bt709: true, full: false },
            pictures: VecDeque::new(),
            pending: 0,
            eos_sent: false,
            eos_done: false,
            in_order: false,
            wait_misses: 0,
            au: Vec::new(),
            said_error: false,
            said_format: false,
        }
    }

    /// Parameter sets from `Configure`'s codec-specific data.
    pub fn add_params(&mut self, blob: &[u8]) {
        if !self.ps.keep_all(blob) {
            once!(self.said_error, "[RED] movie: an AVC parameter set is too long");
        }
    }

    /// The colour space the stream declares.
    pub fn colour(&self) -> Option<Colour> {
        h264::sps_info(&self.ps.sps).colour
    }

    /// The matrix of the pictures for the conversion to RGBA, as the decoder reports it.
    pub fn matrix(&self) -> Matrix {
        self.matrix
    }

    fn open(&mut self) -> bool {
        self.codec = None;
        (self.pending, self.eos_sent, self.eos_done) = (0, false, false);
        if self.ps.sps.is_empty() || self.ps.pps.is_empty() {
            once!(self.said_error, "[RED] movie: AVC has no SPS / PPS, no pictures");
            return false;
        }
        let info = h264::sps_info(&self.ps.sps);
        let (w, h) = info.size.unwrap_or_else(|| {
            once!(self.said_error, "[RED] movie: AVC SPS size not readable, configuring 1920x1080");
            (1920, 1080)
        });
        // SAFETY: a constant string.
        let Some(c) = NonNull::new(unsafe { AMediaCodec_createDecoderByType(c"video/avc".as_ptr()) }) else {
            once!(self.said_error, "[RED] movie: the phone has no H.264 decoder (video/avc), no pictures");
            return false;
        };
        let codec = Codec(c);
        // SAFETY: AMediaFormat_new has no preconditions.
        let f = Format(unsafe { AMediaFormat_new() });
        let csd = |set: &[u8]| [&[0, 0, 0, 1][..], set].concat();
        let (sps, pps) = (csd(&self.ps.sps), csd(&self.ps.pps));
        // SAFETY: live format; the buffers are copied by the call.
        unsafe {
            AMediaFormat_setString(f.0, c"mime".as_ptr(), c"video/avc".as_ptr());
            AMediaFormat_setBuffer(f.0, c"csd-0".as_ptr(), sps.as_ptr(), sps.len());
            AMediaFormat_setBuffer(f.0, c"csd-1".as_ptr(), pps.as_ptr(), pps.len());
        }
        f.set(c"width", w as i32);
        f.set(c"height", h as i32);
        f.set(c"color-format", 21); // YUV420SemiPlanar: NV12 in the ByteBuffer
        f.set(c"max-input-size", (w * h * 3 / 2).max(1 << 20) as i32);
        // A stream whose output order is its decode order: each picture comes out as soon as it is
        // decoded, as on the Switch. Without this a phone decoder keeps the last ones back.
        let low = env::on("DM_AVC_LOW_LATENCY", profile::AVC_LOW_LATENCY);
        self.in_order = low && info.in_order;
        self.wait_misses = 0;
        if self.in_order {
            f.set(c"low-latency", 1);
        }
        // SAFETY: a new codec and a live format.
        let mut st = unsafe { AMediaCodec_configure(codec.ptr(), f.0, ptr::null_mut(), ptr::null_mut(), 0) };
        if st == 0 {
            // SAFETY: configured.
            st = unsafe { AMediaCodec_start(codec.ptr()) };
        }
        if st != 0 {
            once!(self.said_error, "[RED] movie: AMediaCodec refuses the AVC configuration ({st}, {w}x{h}), no pictures");
            return false;
        }
        let mut name: *mut c_char = ptr::null_mut();
        // SAFETY: the name is copied and released.
        unsafe {
            AMediaCodec_getName(codec.ptr(), &mut name);
            self.name = "AMediaCodec".into();
            if !name.is_null() {
                self.name = CStr::from_ptr(name).to_string_lossy().into_owned();
                AMediaCodec_releaseName(codec.ptr(), name);
            }
        }
        self.codec = Some(codec);
        self.layout = Layout { chroma: Some(Chroma::Uv), stride: w, slice: h, left: 0, top: 0, width: w, height: h };
        self.matrix = Matrix { bt709: h >= 720, full: false };
        log!(
            "[movie] AVC: {} decoding {w}x{h}, profile {}{}",
            self.name,
            info.profile,
            if self.in_order { ", output order = decode order: low latency" } else { "" }
        );
        self.ps.dirty = false;
        true
    }

    fn output_format(&mut self) {
        let Some(c) = &self.codec else { return };
        // SAFETY: a started codec; the format is ours to delete.
        let f = Format(unsafe { AMediaCodec_getOutputFormat(c.ptr()) });
        let w = f.get(c"width").unwrap_or(self.layout.width as i32);
        let h = f.get(c"height").unwrap_or(self.layout.height as i32);
        let cf = f.get(c"color-format").unwrap_or(21);
        let stride = f.get(c"stride").filter(|&s| s >= w).unwrap_or(w);
        let slice = f.get(c"slice-height").filter(|&s| s >= h).unwrap_or(h);
        let (mut l, mut t, mut r, mut b) = (0, 0, w - 1, h - 1);
        // SAFETY: a live format and four locals; the key is a constant of libmediandk.
        if !unsafe { AMediaFormat_getRect(f.0, AMEDIAFORMAT_KEY_DISPLAY_CROP, &mut l, &mut t, &mut r, &mut b) } {
            l = f.get(c"crop-left").unwrap_or(l);
            t = f.get(c"crop-top").unwrap_or(t);
            r = f.get(c"crop-right").unwrap_or(r);
            b = f.get(c"crop-bottom").unwrap_or(b);
        }
        if l < 0 || t < 0 || r < l || b < t || r >= stride || b >= slice {
            (l, t, r, b) = (0, 0, w - 1, h - 1);
        }
        let px = |v: i32| v.max(0) as usize;
        self.layout = Layout {
            chroma: Chroma::of(cf),
            stride: px(stride),
            slice: px(slice),
            left: px(l),
            top: px(t),
            width: px(r - l + 1),
            height: px(b - t + 1),
        };
        // COLOR_STANDARD_BT709 is 1, COLOR_RANGE_FULL is 1.
        let bt709 = f.get(c"color-standard").map_or(self.layout.height >= 720, |v| v == 1);
        self.matrix = Matrix { bt709, full: f.get(c"color-range") == Some(1) };
        if self.layout.chroma.is_none() {
            once!(self.said_format, "[RED] movie: {} outputs colour format {cf:#x}, which the host cannot read: no pictures", self.name);
        }
        log!(
            "[movie] AVC output: {w}x{h} (crop {l},{t} {}x{}), stride {stride}, slice height {slice}, colour format {cf:#x}, {} {} range",
            self.layout.width,
            self.layout.height,
            if bt709 { "BT.709" } else { "BT.601" },
            if self.matrix.full { "full" } else { "limited" }
        );
    }

    fn keep_picture(&mut self, buf: &[u8], pts: i64) {
        if self.layout.chroma.is_none() {
            return;
        }
        let Some(nv12) = self.layout.to_nv12(buf) else {
            once!(
                self.said_format,
                "[RED] movie: {} gave a {}-byte picture, smaller than its format (stride {}, slice height {})",
                self.name,
                buf.len(),
                self.layout.stride,
                self.layout.slice
            );
            return;
        };
        let (width, height) = self.layout.frame_size();
        if self.pictures.len() == PICTURES_MAX {
            once!(self.said_error, "[RED] movie: AVC picture queue full, dropping the oldest picture");
            self.pictures.pop_front();
        }
        self.pictures.push_back(Picture { nv12, width, height, pts });
    }

    /// Takes every picture that is ready, waiting up to `wait_us` for the first.
    fn drain(&mut self, mut wait_us: i64) {
        loop {
            let Some(c) = self.codec.as_ref().map(Codec::ptr) else { return };
            let mut info = BufferInfo::default();
            // SAFETY: a started codec and a local to write to.
            let i = unsafe { AMediaCodec_dequeueOutputBuffer(c, &mut info, wait_us) };
            match i {
                OUTPUT_FORMAT_CHANGED => {
                    self.output_format();
                    continue;
                }
                OUTPUT_BUFFERS_CHANGED => continue,
                i if i < 0 => {
                    if i < OUTPUT_BUFFERS_CHANGED {
                        once!(self.said_error, "[RED] movie: {} failed while giving pictures ({i})", self.name);
                    }
                    return;
                }
                _ => {}
            }
            wait_us = 0;
            let i = i as usize;
            let mut size = 0;
            // SAFETY: `i` was just dequeued.
            let b = unsafe { AMediaCodec_getOutputBuffer(c, i, &mut size) };
            let (off, len) = (info.offset.max(0) as usize, info.size.max(0) as usize);
            if !b.is_null() && len > 0 && off + len <= size {
                // SAFETY: inside the buffer, which is ours until it is released below.
                let data = unsafe { std::slice::from_raw_parts(b.add(off), len) };
                self.keep_picture(data, info.pts_us);
                self.pending = self.pending.saturating_sub(1);
            }
            self.eos_done |= info.flags & END_OF_STREAM != 0;
            // SAFETY: `i` was dequeued and is released once.
            unsafe { AMediaCodec_releaseOutputBuffer(c, i, false) };
            if self.eos_done {
                return;
            }
        }
    }

    /// A free input buffer, taking pictures out meanwhile (a full decoder frees inputs only when its
    /// outputs are taken). About a second at most.
    fn input_slot(&mut self) -> Option<usize> {
        for _ in 0..50 {
            let c = self.codec.as_ref()?.ptr();
            // SAFETY: a started codec.
            let i = unsafe { AMediaCodec_dequeueInputBuffer(c, 10_000) };
            if i >= 0 {
                return Some(i as usize);
            }
            self.drain(10_000);
        }
        None
    }

    /// Decodes one packet: an access unit, Annex B or length-prefixed.
    pub fn decode(&mut self, packet: &[u8], pts: i64) {
        let picture = self.ps.access_unit(packet, &mut self.au);
        if self.au.is_empty() || ((self.ps.dirty || self.codec.is_none()) && !self.open()) {
            return;
        }
        if self.eos_sent {
            // Packets after the end of a stream without a seek: a new stream.
            self.flush_codec();
        }
        let Some(i) = self.input_slot() else {
            once!(self.said_error, "[RED] movie: {} takes no input: a packet is dropped", self.name);
            return;
        };
        let Some(c) = self.codec.as_ref().map(Codec::ptr) else { return };
        let mut cap = 0;
        // SAFETY: `i` was just dequeued.
        let b = unsafe { AMediaCodec_getInputBuffer(c, i, &mut cap) };
        if b.is_null() || self.au.len() > cap {
            // SAFETY: gives the buffer back, empty.
            unsafe { AMediaCodec_queueInputBuffer(c, i, 0, 0, 0, 0) };
            once!(self.said_error, "[RED] movie: AVC access unit of {} bytes, the input buffer has {cap}", self.au.len());
            return;
        }
        // SAFETY: the buffer holds `cap` bytes, at least the unit's length.
        let st = unsafe {
            ptr::copy_nonoverlapping(self.au.as_ptr(), b, self.au.len());
            AMediaCodec_queueInputBuffer(c, i, 0, self.au.len(), pts.max(0) as u64, 0)
        };
        if st != 0 {
            once!(self.said_error, "[RED] movie: AVC packet not queued ({st})");
            return;
        }
        self.pending += u32::from(picture);
        self.drain(if self.pictures.is_empty() { 8000 } else { 0 });
        for _ in 0..10 {
            if self.pending <= PENDING_MAX || !self.pictures.is_empty() {
                break;
            }
            self.drain(20_000);
        }
        // This packet's picture before returning, so the last packet's picture reaches the player too.
        if self.in_order && self.wait_misses < WAIT_MISSES_MAX && picture {
            for _ in 0..4 {
                if self.pending == 0 {
                    break;
                }
                self.drain(10_000);
            }
            if self.pending == 0 {
                self.wait_misses = 0;
            } else {
                self.wait_misses += 1;
                if self.wait_misses == WAIT_MISSES_MAX {
                    log!("[movie] AVC: {} keeps pictures back in low latency too: packets no longer wait for theirs", self.name);
                }
            }
        }
    }

    fn flush_codec(&mut self) {
        if let Some(c) = &self.codec {
            // SAFETY: a started codec. Its configured parameter sets are sent again by itself.
            unsafe { AMediaCodec_flush(c.ptr()) };
        }
        (self.pending, self.eos_sent, self.eos_done) = (0, false, false);
    }

    /// End of stream, so that every picture still inside the decoder comes out.
    fn end_of_stream(&mut self) {
        if self.codec.is_none() || self.eos_done {
            return;
        }
        if !self.eos_sent {
            let Some(i) = self.input_slot() else { return };
            let Some(c) = &self.codec else { return };
            // SAFETY: `i` was just dequeued.
            unsafe { AMediaCodec_queueInputBuffer(c.ptr(), i, 0, 0, 0, END_OF_STREAM) };
            self.eos_sent = true;
        }
        for _ in 0..50 {
            if self.eos_done || !self.pictures.is_empty() {
                break;
            }
            self.drain(20_000);
        }
    }

    /// The next picture in presentation order; with `flush`, the decoder is drained for it.
    pub fn take(&mut self, flush: bool) -> Option<Picture> {
        self.drain(0);
        if flush && self.pictures.is_empty() {
            self.end_of_stream();
        }
        self.pictures.pop_front()
    }

    /// A flush or seek: what the decoder holds belongs to the old position.
    pub fn drop_pictures(&mut self) {
        self.pictures.clear();
        if self.pending != 0 || self.eos_sent {
            self.flush_codec();
        }
        (self.pending, self.eos_sent, self.eos_done) = (0, false, false);
    }
}

