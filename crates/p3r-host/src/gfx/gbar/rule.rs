//! Which Vulkan barrier keeps NVN's ordering between compute dispatches (`vka_gbar.h`).
//!
//! NVN orders the work before a game barrier against the work after it. A full barrier for each one costs
//! several µs of Adreno time, so a game barrier taken outside a draw pass is left pending while every
//! command since the last full barrier is a dispatch or state, and the command recorded next decides it:
//! * a dispatch: compute to compute (with indirect-command reads when asked for, or when the dispatch is
//!   indirect). All dispatches before it came after the last full barrier, so it covers them;
//! * other GPU work: compute writes to everything later, before that work. Work before the last full
//!   barrier is ordered already, so a source scope of compute alone is complete;
//! * a full barrier: covers it.
//!
//! After a narrow barrier the compute work is still owed to later non-compute work in the same stretch, so
//! the first such command settles too; an indirect dispatch the narrow barrier did not cover indirect
//! reads for gets that alone. Pending or owed only while every command since the last full barrier is a
//! dispatch or state.

use crate::gfx::vk::*;

/// `NVN_BARRIER_ORDER_INDIRECT_DATA_BIT`.
const ORDER_INDIRECT_DATA: u32 = 0x8;

/// What was recorded since the last barrier.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Since {
    None,
    Compute,
    /// Other work, or not known.
    Other,
}

/// The command about to be recorded.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cmd {
    Dispatch,
    DispatchIndirect,
    Work,
    /// A full barrier.
    Full,
}

/// The barrier to record before it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Barrier {
    /// Compute writes to the next dispatches, and to their indirect group counts when `indirect`.
    Narrow { indirect: bool },
    /// Compute writes to indirect-command reads.
    Indirect,
    /// Compute writes to every later command.
    Settle,
}

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Stats {
    /// Game barriers recorded full, made compute-to-compute, merged.
    pub full: u64,
    pub narrow: u64,
    pub merged: u64,
    /// Settle barriers for a pending and for an owed one; indirect ones.
    pub settled: u64,
    pub owed: u64,
    pub indirect: u64,
}

impl std::ops::Sub for Stats {
    type Output = Stats;
    fn sub(self, o: Stats) -> Stats {
        Stats {
            full: self.full - o.full,
            narrow: self.narrow - o.narrow,
            merged: self.merged - o.merged,
            settled: self.settled - o.settled,
            owed: self.owed - o.owed,
            indirect: self.indirect - o.indirect,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct State {
    pub since: Since,
    /// A game barrier is pending, with these NVN bits.
    pend: Option<u32>,
    /// A narrow barrier was recorded and later non-compute work still needs one; `true` inside: it
    /// covered indirect reads.
    owed: Option<bool>,
}

impl State {
    /// A new command buffer: what came before is not known until its first full barrier.
    pub const fn new() -> State {
        State { since: Since::Other, pend: None, owed: None }
    }

    /// A game barrier outside a draw pass. `false`: the caller records a full barrier now.
    pub fn game(&mut self, bits: u32, s: &mut Stats) -> bool {
        if self.since == Since::Other {
            s.full += 1;
            return false;
        }
        match &mut self.pend {
            Some(b) => {
                *b |= bits;
                s.merged += 1;
            }
            // nothing recorded since the barrier before it
            None if self.since == Since::None => s.merged += 1,
            None => self.pend = Some(bits),
        }
        true
    }

    pub fn command(&mut self, cmd: Cmd, s: &mut Stats) -> Option<Barrier> {
        match cmd {
            Cmd::Full => {
                *self = State { since: Since::None, pend: None, owed: None };
                None
            }
            Cmd::Dispatch | Cmd::DispatchIndirect => {
                let indirect = cmd == Cmd::DispatchIndirect;
                let mut r = None;
                if let Some(bits) = self.pend.take() {
                    let indirect = indirect || bits & ORDER_INDIRECT_DATA != 0;
                    self.owed = Some(indirect);
                    self.since = Since::None;
                    s.narrow += 1;
                    r = Some(Barrier::Narrow { indirect });
                } else if indirect && self.owed == Some(false) {
                    self.owed = Some(true);
                    s.indirect += 1;
                    r = Some(Barrier::Indirect);
                }
                if self.since == Since::None {
                    self.since = Since::Compute;
                }
                r
            }
            Cmd::Work => {
                let mut r = None;
                if self.pend.is_some() || self.owed.is_some() {
                    r = Some(Barrier::Settle);
                    if self.pend.is_some() {
                        s.settled += 1;
                    } else {
                        s.owed += 1;
                    }
                    self.pend = None;
                    self.owed = None;
                }
                self.since = Since::Other;
                r
            }
        }
    }
}

impl Default for State {
    fn default() -> Self {
        Self::new()
    }
}

/// A pipeline barrier another part records, as this state sees it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Host {
    /// Work of its own.
    Work,
    /// It covers whatever is pending.
    Full,
    /// Work of its own, after which nothing since it is unordered.
    SinceNone,
}

/// `others`: it has buffer or image barriers too.
pub fn host_barrier(src: u32, dst: u32, src_access: u32, dst_access: u32, others: bool) -> Host {
    let rw = VK_ACCESS_MEMORY_READ_BIT | VK_ACCESS_MEMORY_WRITE_BIT;
    if dst != VK_PIPELINE_STAGE_ALL_COMMANDS_BIT || dst_access & rw != rw || src_access == 0 {
        return Host::Work;
    }
    // every write, or compute's: compute writes are all a pending game barrier orders
    if (src == VK_PIPELINE_STAGE_ALL_COMMANDS_BIT && src_access & VK_ACCESS_MEMORY_WRITE_BIT != 0)
        || (src & VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT != 0 && src_access & VK_ACCESS_SHADER_WRITE_BIT != 0)
    {
        return Host::Full;
    }
    if others { Host::Work } else { Host::SinceNone }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_game_barrier_between_dispatches_is_narrow_then_settled() {
        let (mut g, mut s) = (State::new(), Stats::default());
        assert!(!g.game(1, &mut s)); // not known yet
        assert_eq!(g.command(Cmd::Full, &mut s), None);
        assert_eq!(g.command(Cmd::Dispatch, &mut s), None);
        assert!(g.game(1, &mut s));
        assert!(g.game(2, &mut s));
        assert_eq!(g.command(Cmd::Dispatch, &mut s), Some(Barrier::Narrow { indirect: false }));
        assert_eq!(g.command(Cmd::DispatchIndirect, &mut s), Some(Barrier::Indirect));
        assert_eq!(g.command(Cmd::DispatchIndirect, &mut s), None);
        assert_eq!(g.command(Cmd::Work, &mut s), Some(Barrier::Settle));
        assert_eq!(g.command(Cmd::Work, &mut s), None);
        assert_eq!(s, Stats { full: 1, narrow: 1, merged: 1, owed: 1, indirect: 1, settled: 0 });
    }
}
