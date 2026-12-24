//! Static texel buffers: a read-only range that neither the CPU nor the GPU has written for some
//! submissions is viewed where it is instead of being copied for each submission.

use super::texel::Api;
use super::ubq::Ubq;
use super::unplaced::hex;
use crate::gfx::tbuf::rules::{State, Table};
use crate::vlog;

/// The table's entries, and the most of them used.
pub const CAP: u32 = 8192;
pub const MAX: u32 = 7168;
/// The notes of the three changes share one limit.
const NOTES: u32 = 24;

/// The watched ranges and what became of them.
pub struct Watch {
    pub table: Table,
    /// Bindings viewed in place.
    pub placed: u64,
    /// Ranges found static, sent back to copies, found refilled.
    pub found_static: u64,
    pub back: u64,
    pub refilled: u64,
    /// GPU writes seen over watched ranges.
    pub gpu_writes: u64,
    notes: u32,
}

/// The stamp is taken before the protection, so a write between them counts.
fn protect(api: &mut impl Api, addr: u64, n: u64) -> u64 {
    let stamp = api.dirty_now();
    api.dirty_protect(addr, n);
    stamp
}

impl Watch {
    pub fn new() -> Watch {
        Watch { table: Table::new(CAP, MAX), placed: 0, found_static: 0, back: 0, refilled: 0, gpu_writes: 0, notes: 0 }
    }

    /// `tbuf_static`, for a binding of `[addr, addr + n)` in submission `sub`: true = view it in place.
    pub fn is_static(&mut self, api: &mut impl Api, ub: &Ubq, sub: u64, addr: u64, n: u64) -> bool {
        let Some((e, fresh)) = self.table.get(addr, n, sub) else { return false };
        // GPU writes are looked for at every binding (the dirty tracker sees none of them): those recorded
        // since the last one, and inline updates still deferred in the open pass.
        let gs = api.gw_seq();
        if fresh {
            e.gseq = gs;
            e.stamp = protect(api, e.addr, e.n);
            return false;
        }
        let gpu = api.gw_since(addr, n, e.gseq) || (!ub.is_empty() && ub.overlaps(addr, n));
        e.gseq = gs;
        if gpu {
            self.gpu_writes += 1;
        }
        let was = e.state;
        // The CPU's writes are asked once a submission.
        let wrote = e.sub != sub && api.dirty_since(addr, n, e.stamp);
        let (place, again) = e.step(sub, wrote, gpu);
        if again {
            e.stamp = protect(api, e.addr, e.n);
        }
        if e.state != was {
            let what = if e.state == State::Static {
                self.found_static += 1;
                "has not been written by the CPU or the GPU for 8 submissions: viewed in place"
            } else if was == State::Static {
                self.back += 1;
                if gpu {
                    "was written by the GPU after it was found static: copied again for good"
                } else {
                    "was written by the CPU after it was found static: copied again for good"
                }
            } else {
                self.refilled += 1;
                "is refilled: copied for good, no longer watched"
            };
            let (a, len) = (e.addr, e.n);
            let said = self.notes;
            self.notes = self.notes.saturating_add(1);
            if said < NOTES {
                vlog!("tbuf static: frame {}: the texel buffer at {} ({len} bytes) {what} (DM_VK_TBUF_STATIC)", api.frame(), hex(a));
            }
        }
        if place {
            self.placed += 1;
        }
        place
    }
}
