//! Guest storage → image (`vka_tex.c` 2764-2906 and 1262-1330): every level and layer deswizzled
//! (block-linear) or copied by rows (LINEAR, pitch `d.stride`) into scratch memory, then one copy per
//! piece. Large block-linear uploads deswizzle on helper threads; the copies are recorded after all of
//! them, in the same order.
//!
//! Every function is called with the cache's lock held.

use super::cache::Cache;
use super::registry::TexObj;
use super::sys;
use super::tracked;
use crate::gfx::tex_layout::{TexDesc, TARGET_3D, TARGET_BUFFER, FLAGS_LINEAR};
use crate::gfx::vka::tex::Fmt;
pub use crate::gfx::vka::tex::Img;
use crate::gfx::vk::*;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicPtr, AtomicU32, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};

/// The upload counters the statistics line reads (`g_rows_up`, `g_tb_full`, `g_tb_sent`,
/// `g_tb_retired`, `g_gw_over`, `g_edge_skips`), under the cache's lock.
#[derive(Default)]
pub struct Counts {
    /// Bytes of partial row re-uploads.
    pub rows_up: u64,
    pub tb_full: u64,
    pub tb_sent: u64,
    pub tb_retired: u64,
    /// Uploads that applied pending GPU writes.
    pub gw_over: u64,
    pub edge_skips: u64,
    /// `DM_VK_UP_TRACE`: uploads since the last line by target, format, size and whether it was the first.
    pub sorts: std::collections::HashMap<(u32, u32, u64, bool), (u32, u64)>,
    /// Images opened so far (`tracked::open_clean`), their checks, the bytes hashed for them, the counter
    /// ticks that took, and the checks that found a change.
    pub opened: u64,
    pub open_checks: u64,
    pub open_scans: u64,
    pub open_bytes: u64,
    pub open_ticks: u64,
    pub open_changed: u64,
}

/// `g_up_ns` and `g_up_bytes`: read without the lock.
static UP_NS: AtomicU64 = AtomicU64::new(0);
static UP_BYTES: AtomicU64 = AtomicU64::new(0);

/// `mtl_upload_ns_take`.
pub fn ns_take() -> u64 {
    UP_NS.swap(0, Ordering::Relaxed)
}

/// `mtl_upload_bytes`.
pub fn bytes() -> u64 {
    UP_BYTES.load(Ordering::Relaxed)
}

/// The bytes a band upload copied, added without the lock (`g_up_bytes`).
pub fn add_bytes(n: u64) {
    UP_BYTES.fetch_add(n, Ordering::Relaxed);
}

/// `upload`: a zero-shared image gets memory of its own. Time and
/// bytes added after it.
pub fn upload(c: &mut Cache, im: *mut Img, t: &TexObj, cb: VkCommandBuffer) {
    super::trace::vol(im, "upload from game memory");
    // SAFETY: im is a live image.
    if unsafe { (*im).m.z() } {
        super::own::own(c, im, cb);
    }
    let t0 = sys::now_ns();
    let nb = upload_whole(c, im, t, cb);
    super::own_mips::from_storage(c, im, t, cb);
    UP_NS.fetch_add(sys::now_ns().wrapping_sub(t0), Ordering::Relaxed);
    UP_BYTES.fetch_add(nb, Ordering::Relaxed);
}

/// `upload_`: the whole texture, or its rows when it is a buffer texture. Returns the bytes copied.
pub fn upload_whole(c: &mut Cache, im: *mut Img, t: &TexObj, cb: VkCommandBuffer) -> u64 {
    // SAFETY: im is a live image.
    let (f, d) = (unsafe { &(*im).f }, &t.d);
    if d.target == TARGET_BUFFER {
        let mut nb = 0u64;
        tracked::tbuf_rows_copy(im, t, cb, 0, unsafe { (*im).h }, &mut nb);
        super::refresh::uploaded(c, im);
        return nb;
    }
    if unsafe { (*im).vpool }.is_null() {
        if let Some(nb) = parallel(im, t, cb) {
            return nb;
        }
    }
    let linear = unsafe { (*im).is_video != 0 } || d.flags & FLAGS_LINEAR != 0;
    let is3d = d.target == TARGET_3D;
    if f.kind >= 3 {
        sys::red_once("up-depth", &format!("depth / stencil textures are not uploaded from guest memory yet (format {:#x})", d.format));
        return 0;
    }
    if linear && (unsafe { (*im).levels } > 1 || unsafe { (*im).layers } > 1 || is3d) {
        sys::red_once(
            "up-linear",
            &format!("linear texture with levels or layers (format {:#x} {}x{}): only level 0 uploaded", d.format, d.width, d.height),
        );
    }
    let mut bytes = 0u64;
    // A sparse pool's texture: gathered from its page table by bands, unmapped ones as zero texels.
    if !unsafe { (*im).vpool }.is_null() {
        if unsafe { (*im).vbind } == 0 {
            super::paged::parts(c, im, cb, 0, 0, true, false);
        }
        return bytes;
    }
    let src = t.mem;
    let levels = if linear { 1 } else { unsafe { (*im).levels } };
    let layers = if linear { 1 } else { unsafe { (*im).layers } };
    let mut cb = cb;
    for lv in 0..levels {
        // SAFETY: im is a live image.
        let (w, h, z, bx, by, pitch, piece) = unsafe { geo(im, f, lv, is3d) };
        for ly in 0..layers {
            let Some(s) = sys::scratch(piece as u64, 16) else {
                return 0; // as the C: the bytes already copied are not counted
            };
            if linear {
                let st = if unsafe { (*im).d.stride } != 0 {
                    (unsafe { (*im).d.stride }) as usize
                } else if d.stride != 0 {
                    d.stride as usize
                } else {
                    pitch
                };
                // SAFETY: the scratch is of piece bytes and the storage of at least by * st.
                unsafe {
                    for y in 0..by {
                        std::ptr::copy_nonoverlapping(src.add((y as usize).wrapping_mul(st)), s.ptr.add((y as usize).wrapping_mul(pitch)), pitch);
                    }
                }
            } else if sys::deswizzle(std::ptr::from_ref(d).cast(), lv + unsafe { (*im).base }, ly, src.cast(), s.ptr.cast(), pitch) {
                sys::red_once(
                    "up-deswizzle",
                    &format!("texture serial {} format {:#x} target {}: no CPU deswizzle", t.serial, d.format, d.target),
                );
                return 0;
            }
            let r = VkBufferImageCopy {
                bufferOffset: s.off,
                bufferRowLength: bx.wrapping_mul(u32::from(f.bw)),
                bufferImageHeight: by.wrapping_mul(u32::from(f.bh)),
                imageSubresource: VkImageSubresourceLayers { aspectMask: unsafe { (*im).aspect }, mipLevel: lv, baseArrayLayer: ly, layerCount: 1 },
                imageOffset: VkOffset3D { x: 0, y: 0, z: 0 },
                imageExtent: VkExtent3D { width: w, height: h, depth: z },
            };
            sys::cmd_copy_to_image(cb, s.buf, unsafe { (*im).img }, std::slice::from_ref(&r));
            bytes = bytes.wrapping_add(piece);
            cb = sys::up_point(cb);
            if cb.0 == 0 {
                return bytes;
            }
        }
    }
    if sys::counted("up-whole", 4) {
        sys::log(&format!(
            "texture serial {} {}x{} format {:#x}: {} bytes uploaded from guest memory",
            t.serial,
            unsafe { (*im).w },
            unsafe { (*im).h },
            d.format,
            bytes
        ));
    }
    bytes
}

/// A level's geometry: its size, blocks a row, bytes a row and the piece's bytes.
///
/// # Safety
/// `im` is a live image.
unsafe fn geo(im: *mut Img, f: &Fmt, lv: u32, is3d: bool) -> (u32, u32, u32, u32, u32, usize, u64) {
    let w = dim(unsafe { (*im).w }, lv);
    let h = dim(unsafe { (*im).h }, lv);
    let z = if is3d { dim(unsafe { (*im).depth }, lv) } else { 1 };
    let bx = blocks(w, f.bw);
    let by = blocks(h, f.bh);
    let pitch = bx as usize * u32::from(f.bpb) as usize;
    (w, h, z, bx, by, pitch, pitch as u64 * by as u64 * z as u64)
}

/// `w >> lv`, at least one texel.
fn dim(w: u32, lv: u32) -> u32 {
    w.checked_shr(lv).unwrap_or(0).max(1)
}

/// A block's width or height in texels, at least one.
fn blocks(n: u32, per: u8) -> u32 {
    let per = u32::from(per).max(1);
    n.wrapping_add(per - 1) / per
}

// ---------- the helper threads ----------

/// `up_part`: one run of block rows of one piece.
struct Part {
    d: *const TexDesc,
    src: *const u8,
    dst: *mut u8,
    pitch: usize,
    lv: u32,
    ly: u32,
    y0: u32,
    y1: u32,
    /// Its piece's flag: set when the piece could not be deswizzled.
    bad: *const AtomicI32,
}

/// `UP.mu` and `UP.gen`: a new batch wakes the helpers.
static MU: Mutex<u64> = Mutex::new(0);
static CV: Condvar = Condvar::new();
static DONE_CV: Condvar = Condvar::new();
static P: AtomicPtr<Part> = AtomicPtr::new(std::ptr::null_mut());
static N: AtomicU32 = AtomicU32::new(0);
/// The batch's number (upper half) and the next part to take (lower half), claimed together.
///
/// The C claims `next` alone. A helper that read `next` and `n` in one batch and was then held up until the
/// next, shorter batch had handed out its last part would claim the part after it, past the list's end. With
/// the batch's number in the same word its claim fails.
static NEXT: AtomicU64 = AtomicU64::new(0);
static DONE: AtomicU32 = AtomicU32::new(0);
static FAIL: AtomicBool = AtomicBool::new(false);
/// One parallel upload at a time (another thread's upload runs on its own thread), and `UP.nth`: the
/// helpers made so far.
static ONE: Mutex<u32> = Mutex::new(0);
/// `DM_VK_UPLOAD_MT`: helper threads.
const WANT: u32 = 3;
/// `DM_VK_UPLOAD_MT_MIN`: uploads of at least this many bytes.
const MIN_BYTES: u64 = 256 << 10;

/// Deswizzle one part; a failure marks its piece.
///
/// # Safety
/// The part's pointers are live, and no other thread writes its rows.
unsafe fn run_part(q: &Part) -> bool {
    let bad = sys::deswizzle_rows(q.d, q.lv, q.ly, q.src.cast(), q.dst.cast(), q.pitch, q.y0, q.y1);
    if bad {
        // SAFETY: the flags outlive the parts.
        unsafe { (*q.bad).store(1, Ordering::SeqCst) };
    }
    bad
}

/// `up_run`: take parts until none is left.
///
/// A batch is set up as: the list, the new number with part 0, then `N`; `N` is 0 between two batches. So a
/// claim that succeeds is of a batch that is not finished, and [`up_parallel`] does not return (and its list
/// does not go) before every claimed part is counted in `DONE`.
fn up_run() {
    loop {
        let at = NEXT.load(Ordering::SeqCst);
        let n = N.load(Ordering::SeqCst);
        let i = at as u32;
        if i >= n {
            return;
        }
        if NEXT.compare_exchange(at, at + 1, Ordering::SeqCst, Ordering::SeqCst).is_err() {
            continue;
        }
        // SAFETY: part i of the batch being run is this thread's alone until it is counted below.
        if unsafe { run_part(&*P.load(Ordering::SeqCst).add(i as usize)) } {
            FAIL.store(true, Ordering::SeqCst);
        }
        if DONE.fetch_add(1, Ordering::SeqCst) + 1 == n {
            let _g = MU.lock().unwrap_or_else(|e| e.into_inner());
            DONE_CV.notify_all();
        }
    }
}

/// `up_main`: a helper thread.
fn up_main() {
    sys::fp_host();
    let mut seen = 0u64;
    loop {
        {
            let mut g = MU.lock().unwrap_or_else(|e| e.into_inner());
            while *g == seen {
                g = CV.wait(g).unwrap_or_else(|e| e.into_inner());
            }
            seen = *g;
        }
        up_run();
    }
}

/// `up_parallel`: `Some(a part failed)` = done in parallel; `None` = not here, the caller does the parts.
fn up_parallel(p: &mut [Part]) -> Option<bool> {
    let n = p.len() as u32;
    if n < 2 {
        return None;
    }
    let mut nth = match ONE.try_lock() {
        Ok(g) => g,
        Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return None,
    };
    while *nth < WANT {
        if std::thread::Builder::new().name("vk-upload".into()).spawn(up_main).is_err() {
            break;
        }
        *nth += 1;
    }
    if *nth == 0 {
        return None;
    }
    {
        let mut g = MU.lock().unwrap_or_else(|e| e.into_inner());
        FAIL.store(false, Ordering::SeqCst);
        DONE.store(0, Ordering::SeqCst);
        P.store(p.as_mut_ptr(), Ordering::SeqCst);
        *g += 1;
        NEXT.store(*g << 32, Ordering::SeqCst);
        N.store(n, Ordering::SeqCst);
        CV.notify_all();
    }
    up_run(); // this thread takes parts too
    let mut g = MU.lock().unwrap_or_else(|e| e.into_inner());
    while DONE.load(Ordering::SeqCst) < n {
        g = DONE_CV.wait(g).unwrap_or_else(|e| e.into_inner());
    }
    N.store(0, Ordering::SeqCst);
    // read while `ONE` is still held: another upload would clear it
    Some(FAIL.load(Ordering::SeqCst))
}

/// A piece of a parallel upload: its scratch span and its geometry.
struct Piece {
    s: sys::Span,
    lv: u32,
    ly: u32,
    w: u32,
    h: u32,
    z: u32,
    bx: u32,
    by: u32,
    pitch: usize,
}

/// `upload_mt`: the block-linear pieces of a texture of at least [`MIN_BYTES`] bytes, deswizzled in
/// parallel. `None` = the serial path does it.
pub fn parallel(im: *mut Img, t: &TexObj, cb: VkCommandBuffer) -> Option<u64> {
    // SAFETY: im is a live image.
    let f = unsafe { &(*im).f };
    let d = &t.d;
    let is3d = d.target == TARGET_3D;
    if unsafe { (*im).is_video != 0 } || d.flags & FLAGS_LINEAR != 0 || f.kind >= 3 {
        return None;
    }
    let levels = unsafe { (*im).levels };
    let layers = unsafe { (*im).layers };
    let npieces = levels.wrapping_mul(layers);
    let mut total = 0u64;
    for lv in 0..levels {
        // SAFETY: im is a live image.
        let (_, _, z, bx, by, _, _) = unsafe { geo(im, f, lv, is3d) };
        total = total.wrapping_add(bx as u64 * u32::from(f.bpb) as u64 * by as u64 * z as u64 * layers as u64);
    }
    if total < MIN_BYTES || npieces > 4096 {
        return None;
    }
    let mut pc: Vec<Piece> = Vec::with_capacity(npieces as usize);
    let bad: Vec<AtomicI32> = (0..npieces).map(|_| AtomicI32::new(0)).collect();
    let mut parts: Vec<Part> = Vec::new();
    'cut: for lv in 0..levels {
        // SAFETY: im is a live image.
        let (w, h, z, bx, by, pitch, piece) = unsafe { geo(im, f, lv, is3d) };
        // (the texture's level: image level lv is texture level lv + base, a soft texture's)
        let tl = lv + unsafe { (*im).base };
        if sys::deswizzle_block_rows(d, tl) != by as i32 {
            return None; // a shape the serial path reports
        }
        for ly in 0..layers {
            let Some(s) = sys::scratch(piece, 16) else {
                break 'cut; // as the serial path: the pieces before it are uploaded
            };
            // Runs of block rows of at least ~64 KB, all slices of a 3D level in each.
            let row = pitch * z as usize;
            let per = ((65536 + row - 1) / row).max(1) as u32;
            let mut y = 0u32;
            while y < by {
                parts.push(Part { d, src: t.mem, dst: s.ptr, pitch, lv: tl, ly, y0: y, y1: (y + per).min(by), bad: &bad[pc.len()] });
                y += per;
            }
            pc.push(Piece { s, lv, ly, w, h, z, bx, by, pitch });
        }
    }
    let fail = up_parallel(&mut parts).unwrap_or_else(|| {
        let mut fail = false;
        for p in &parts {
            // SAFETY: the parts' memory is live, and no helper has them.
            fail |= unsafe { run_part(p) };
        }
        fail
    });
    drop(parts);
    // A piece that could not be deswizzled ends the upload there, as on the serial path: the pieces
    // before it are copied, it and those after it are not.
    if fail {
        sys::red_once(
            "up-mt-deswizzle",
            &format!("texture serial {} format {:#x} target {}: no CPU deswizzle", t.serial, d.format, d.target),
        );
    }
    let mut bytes = 0u64;
    for (q, bad) in pc.iter().zip(&bad) {
        if bad.load(Ordering::SeqCst) != 0 {
            break;
        }
        let r = VkBufferImageCopy {
            bufferOffset: q.s.off,
            bufferRowLength: q.bx.wrapping_mul(u32::from(f.bw)),
            bufferImageHeight: q.by.wrapping_mul(u32::from(f.bh)),
            imageSubresource: VkImageSubresourceLayers { aspectMask: unsafe { (*im).aspect }, mipLevel: q.lv, baseArrayLayer: q.ly, layerCount: 1 },
            imageOffset: VkOffset3D { x: 0, y: 0, z: 0 },
            imageExtent: VkExtent3D { width: q.w, height: q.h, depth: q.z },
        };
        sys::cmd_copy_to_image(cb, q.s.buf, unsafe { (*im).img }, std::slice::from_ref(&r));
        bytes = bytes.wrapping_add(q.pitch as u64 * q.by as u64 * q.z as u64);
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::cache::Cache;
    use crate::gfx::tex_layout::{TexLayout, TARGET_2D};


    fn img() -> *mut Img {
        let im = Box::into_raw(Box::new(unsafe { std::mem::zeroed::<Img>() }));
        // SAFETY: im is the image under test.
        unsafe {
            (*im).f = Fmt { vk: 0, view: 0, kind: 0, srgb: 0, bpb: 1, bw: 1, bh: 1 };
            (*im).d = TexDesc { target: TARGET_2D, width: 64, height: 64, levels: 1, ..Default::default() };
            (*im).L = TexLayout { layer_size: 64 * 64, ..Default::default() };
            (*im).w = 64;
            (*im).h = 64;
            (*im).depth = 1;
            (*im).layers = 1;
            (*im).levels = 1;
            (*im).img = VkImage(7);
            (*im).aspect = VK_IMAGE_ASPECT_COLOR_BIT;
            (*im).serial = 11;
        }
        im
    }

    fn tex(mem: *mut u8) -> TexObj {
        TexObj { mem, ..Default::default() }
    }

    fn fresh() -> std::sync::MutexGuard<'static, Cache> {
        sys::set_scratch_fail_at(None);
        sys::set_up_point_null_at(None);
        sys::take();
        let mut c = super::super::cache::lock();
        *c = Cache::new();
        c
    }

    #[test]
    fn a_buffer_texture_goes_by_its_rows() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        let im = img();
        // SAFETY: im is the image under test.
        unsafe { (*im).d.target = TARGET_BUFFER };
        let mem = vec![0u8; 64 * 64];
        let t = tex(mem.as_ptr().cast_mut());
        let n = upload_whole(&mut c, im, &t, VkCommandBuffer(1));
        assert_eq!(n, 64 * 64);
        let ev = sys::take().0;
        assert_eq!(ev.iter().filter(|e| e.what == "copyimg").count(), 1);
    }

    #[test]
    fn a_depth_texture_is_not_uploaded() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        let im = img();
        // SAFETY: im is the image under test.
        unsafe { (*im).f.kind = 3 };
        let mem = vec![0u8; 64 * 64];
        let t = tex(mem.as_ptr().cast_mut());
        assert_eq!(upload_whole(&mut c, im, &t, VkCommandBuffer(1)), 0);
        assert!(sys::take().0.is_empty());
        assert!(sys::logs().iter().any(|(_, s)| s.contains("depth / stencil textures are not uploaded")));
    }

    #[test]
    fn a_sparse_pool_is_gathered_from_its_page_table() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        let im = img();
        let mem = vec![0u8; 64 * 64];
        let t = tex(mem.as_ptr().cast_mut());
        // SAFETY: im is the image under test.
        unsafe {
            (*im).vpool = mem.as_ptr().cast();
            (*im).vbind = 1; // a GPU-written one's content is the GPU's
        }
        assert_eq!(upload_whole(&mut c, im, &t, VkCommandBuffer(1)), 0);
        assert!(sys::take().0.is_empty());
        // SAFETY: im is the image under test.
        unsafe { (*im).vbind = 0 };
        upload_whole(&mut c, im, &t, VkCommandBuffer(1));
        assert!(sys::take().0.iter().any(|e| e.what == "copyimg"));
    }

    #[test]
    fn a_refused_scratch_at_the_first_piece_copies_nothing() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        let im = img();
        // SAFETY: im is the image under test.
        unsafe { (*im).levels = 2 };
        let mem = vec![0u8; 64 * 64 * 2];
        let t = tex(mem.as_ptr().cast_mut());
        sys::set_scratch_fail_at(Some(1));
        assert_eq!(upload_whole(&mut c, im, &t, VkCommandBuffer(1)), 0);
        assert!(sys::take().0.is_empty());
    }

    #[test]
    fn a_refused_scratch_at_the_second_piece_counts_nothing() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        let im = img();
        // SAFETY: im is the image under test.
        unsafe { (*im).levels = 2 };
        let mem = vec![0u8; 64 * 64 * 2];
        let t = tex(mem.as_ptr().cast_mut());
        sys::set_scratch_fail_at(Some(2));
        assert_eq!(upload_whole(&mut c, im, &t, VkCommandBuffer(1)), 0);
        let ev = sys::take().0;
        assert_eq!(ev.iter().filter(|e| e.what == "copyimg").count(), 1);
    }

    #[test]
    fn a_null_command_buffer_ends_the_upload_with_its_bytes() {
        let _g = crate::gfx::tex::sys::test_lock();
        let mut c = fresh();
        let im = img();
        // SAFETY: im is the image under test.
        unsafe { (*im).levels = 2 };
        let mem = vec![0u8; 64 * 64 * 2];
        let t = tex(mem.as_ptr().cast_mut());
        sys::set_up_point_null_at(Some(1));
        assert_eq!(upload_whole(&mut c, im, &t, VkCommandBuffer(1)), 4096);
        let ev = sys::take().0;
        assert_eq!(ev.iter().filter(|e| e.what == "copyimg").count(), 1);
    }

    #[test]
    fn the_helpers_deswizzle_every_part_as_the_serial_path_does() {
        let _g = crate::gfx::tex::sys::test_lock();
        // 200 batches of random sizes, each compared with the serial deswizzle, with a watchdog.
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let d2 = done.clone();
        let w = std::thread::spawn(move || {
            run_batches();
            d2.store(true, Ordering::Relaxed);
        });
        let mut waited = 0;
        while !done.load(Ordering::Relaxed) {
            std::thread::sleep(std::time::Duration::from_millis(50));
            waited += 50;
            assert!(waited < 20_000, "the helpers did not finish in 20 s");
        }
        w.join().unwrap();
    }

    fn run_batches() {
        let mut seed = 0x1234_5678_u64;
        let mut next = move || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            seed >> 33
        };
        for _ in 0..200 {
            let n = 1 + (next() % 40) as usize;
            let bad = AtomicI32::new(0);
            let mut dst: Vec<Vec<u8>> = (0..n).map(|_| vec![0xA5u8; 16 + (next() % 9000) as usize]).collect();
            let mut parts: Vec<Part> = dst
                .iter_mut()
                .map(|v| Part { d: std::ptr::null(), src: std::ptr::null(), dst: v.as_mut_ptr(), pitch: v.len(), lv: 0, ly: 0, y0: 3, y1: 4, bad: &bad })
                .collect();
            // (the stand-in writes the rows' bytes as zeros)
            assert_eq!(up_parallel(&mut parts), if n < 2 { None } else { Some(false) });
            if n >= 2 {
                assert!(dst.iter().all(|v| v.iter().all(|&b| b == 0)), "a part of a batch of {n} was left out");
            }
        }
    }
}
