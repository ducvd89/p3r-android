//! A compute program's shared memory past the device's limit: one buffer for the process, reused by every
//! such dispatch (each ends with a barrier, so the next finds it free). A dispatch binds slices for as many
//! workgroups as it has, or as the buffer holds; workgroup w takes slice w mod the slices bound. More
//! workgroups than slices run in parts, so no two that may run at once share a slice.

use crate::gfx::shader::plan::SHARED_MAX;
use crate::gfx::shader::types::{Shader, Span};
use crate::gfx::vk::*;
use crate::{vlog, vred};

const KIND_SHARED_SPILL: u8 = 22;
const WANT: u64 = 16 << 20;

pub trait Api {
    /// Host memory that lives as long as the process.
    fn static_alloc(&mut self, n: u64, align: u64) -> Option<Span>;
}

/// Valid as zero bytes.
pub struct Spill {
    buf: Span,
    cap: u64,
    /// The range the current dispatch binds, set by the dispatch.
    pub range: u64,
    failed: bool,
}

/// The bytes of one workgroup's slice; 0: the shader spills nothing.
///
/// # Safety
/// `cs` is a made shader: its entry and its `bind_count` records are readable.
pub unsafe fn bytes(cs: *const Shader) -> u32 {
    // SAFETY: the caller's contract.
    unsafe {
        let (n, b) = ((*(*cs).e).bind_count, (*cs).b);
        for i in 0..usize::from(n) {
            let r = &*b.add(i);
            if r.kind == KIND_SHARED_SPILL {
                return r.bytes;
            }
        }
    }
    0
}

impl Spill {
    /// `spill_buf`: whether the buffer holds a slice of `slice` bytes; it is made at the first call, and
    /// a failure is not tried again.
    pub fn buf(&mut self, api: &mut impl Api, slice: u32, max_range: u32, sb_align: u64) -> bool {
        if self.buf.buf.is_null() && !self.failed {
            let lim = u64::from(max_range);
            let mut cap = WANT;
            if lim != 0 && cap > lim {
                cap = lim;
            }
            // at least one slice of any program the build moves
            cap = cap.max(u64::from(SHARED_MAX) * 2);
            let s = if lim != 0 && cap > lim { None } else { api.static_alloc(cap, sb_align) };
            let Some(s) = s else {
                self.failed = true;
                vred!("no shared memory spill buffer of {cap} bytes");
                return false;
            };
            self.buf = s;
            self.cap = cap;
            vlog!(
                "shared memory spill buffer: {} KiB ({} slices of the first program's {slice} bytes)",
                cap >> 10,
                cap.checked_div(u64::from(slice)).unwrap_or(0)
            );
        }
        !self.buf.buf.is_null() && self.cap >= u64::from(slice)
    }

    /// The buffer's size.
    pub fn cap(&self) -> u64 {
        self.cap
    }

    /// The descriptor of the spill binding: a compute stage with a range set.
    pub fn desc(&self, st: usize) -> Option<VkDescriptorBufferInfo> {
        (st == 5 && self.range != 0 && !self.buf.buf.is_null()).then_some(VkDescriptorBufferInfo { buffer: self.buf.buf, offset: self.buf.off, range: self.range })
    }
}

/// `spill_dispatch`'s parts, each `[base x, y, z, count x, y, z]`, none with more than `ns` workgroups and
/// each a contiguous run of linear indices. `ns` is never 0: the dispatch raises it to 1. The caller
/// records a barrier between two parts and none before the first.
pub fn parts(x: u32, y: u32, z: u32, ns: u64) -> impl Iterator<Item = [u32; 6]> {
    let ns = ns.max(1);
    let xy = u64::from(x) * u64::from(y);
    let none = xy == 0 || z == 0;
    // the axis that is cut, and how many of it a part takes
    let (axis, step) = if none {
        (2, 1)
    } else if xy <= ns {
        (2, ns / xy)
    } else if u64::from(x) <= ns {
        (1, ns / u64::from(x))
    } else {
        (0, ns)
    };
    let step = step.min(u64::from(u32::MAX)) as u32;
    let len = [x, y, z];
    // the axes above the cut one are walked one at a time
    let outer_z = if none {
        0
    } else if axis == 2 {
        1
    } else {
        z
    };
    let outer_y = if axis == 0 { y } else { 1 };
    (0..outer_z).flat_map(move |zz| {
        (0..outer_y).flat_map(move |yy| {
            (0..len[axis]).step_by(step as usize).map(move |at| {
                let n = step.min(len[axis] - at);
                match axis {
                    2 => [0, 0, at, x, y, n],
                    1 => [0, at, zz, x, n, 1],
                    _ => [at, yy, zz, n, 1, 1],
                }
            })
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::draw::Draw;
    use crate::gfx::shader_lib::{Bind, Entry};

    #[test]
    fn every_workgroup_runs_once_and_no_part_is_too_large() {
        for x in 1..=6u32 {
            for y in 1..=6u32 {
                for z in 1..=6u32 {
                    for ns in 1..=40u64 {
                        let mut seen = vec![0; (x * y * z) as usize];
                        for [bx, by, bz, cx, cy, cz] in parts(x, y, z, ns) {
                            assert!(u64::from(cx * cy * cz) <= ns && cx * cy * cz > 0);
                            assert!(bx + cx <= x && by + cy <= y && bz + cz <= z);
                            let first = bx + x * (by + y * bz);
                            let mut n = 0;
                            for k in bz..bz + cz {
                                for j in by..by + cy {
                                    for i in bx..bx + cx {
                                        // a contiguous run of linear indices
                                        assert_eq!(i + x * (j + y * k), first + n);
                                        seen[(i + x * (j + y * k)) as usize] += 1;
                                        n += 1;
                                    }
                                }
                            }
                        }
                        assert!(seen.iter().all(|&c| c == 1), "{x} {y} {z} {ns}");
                    }
                }
            }
        }
    }

    #[test]
    fn the_parts_are_the_c_s() {
        let v = |x, y, z, ns| parts(x, y, z, ns).collect::<Vec<_>>();
        assert_eq!(v(2, 2, 5, 9), [[0, 0, 0, 2, 2, 2], [0, 0, 2, 2, 2, 2], [0, 0, 4, 2, 2, 1]]);
        assert_eq!(v(3, 4, 2, 7), [[0, 0, 0, 3, 2, 1], [0, 2, 0, 3, 2, 1], [0, 0, 1, 3, 2, 1], [0, 2, 1, 3, 2, 1]]);
        assert_eq!(v(5, 1, 2, 3), [[0, 0, 0, 3, 1, 1], [3, 0, 0, 2, 1, 1], [0, 0, 1, 3, 1, 1], [3, 0, 1, 2, 1, 1]]);
        assert!(v(0, 1, 1, 1).is_empty() && v(1, 1, 0, 1).is_empty());
    }

    #[test]
    fn the_slice_size_is_the_spill_record_s() {
        // SAFETY: integers, valid as zero bytes.
        let mut e: Box<Entry> = Box::new(unsafe { std::mem::zeroed() });
        // SAFETY: the same.
        let mut b: [Bind; 3] = unsafe { std::mem::zeroed() };
        b[1].kind = 22;
        b[1].bytes = 40000;
        b[2].kind = 22;
        b[2].bytes = 1;
        let mut s = Shader::blank(1, std::ptr::null());
        e.bind_count = 3;
        s.e = &*e;
        s.b = b.as_ptr();
        // SAFETY: three records.
        assert_eq!(unsafe { bytes(&s) }, 40000);
        e.bind_count = 1;
        s.e = &*e;
        // SAFETY: one record.
        assert_eq!(unsafe { bytes(&s) }, 0);
    }

    struct Fake {
        asked: Vec<u64>,
        fail: bool,
    }

    impl Api for Fake {
        fn static_alloc(&mut self, n: u64, _a: u64) -> Option<Span> {
            self.asked.push(n);
            (!self.fail).then_some(Span { buf: VkBuffer(3), ptr: std::ptr::null_mut(), off: 8 })
        }
    }

    #[test]
    fn the_buffer_is_tried_once() {
        let mut f = Fake { asked: vec![], fail: true };
        let mut d = Draw::boxed();
        let s = &mut d.guest.spill;
        assert!(!s.buf(&mut f, 100, 0, 16));
        f.fail = false;
        assert!(!s.buf(&mut f, 100, 0, 16));
        assert_eq!(f.asked, [16 << 20]);
        assert!(s.desc(5).is_none());
    }

    #[test]
    fn the_buffer_s_size_and_descriptor() {
        let mut f = Fake { asked: vec![], fail: false };
        let mut d = Draw::boxed();
        let s = &mut d.guest.spill;
        assert!(s.buf(&mut f, 100, 1 << 20, 16));
        assert!(s.buf(&mut f, 1 << 20, 1 << 20, 16));
        assert!(!s.buf(&mut f, (1 << 20) + 1, 1 << 20, 16));
        assert_eq!((f.asked.clone(), s.cap()), (vec![1 << 20], 1 << 20));
        assert!(s.desc(5).is_none());
        s.range = 200;
        assert_eq!(s.desc(5).map(|d| (d.buffer.0, d.offset, d.range)), Some((3, 8, 200)));
        assert!(s.desc(0).is_none());
        // a limit under two slices of the largest moved program: no buffer
        let mut d = Draw::boxed();
        f.asked.clear();
        assert!(!d.guest.spill.buf(&mut f, 100, 1000, 16));
        assert!(f.asked.is_empty());
    }
}
