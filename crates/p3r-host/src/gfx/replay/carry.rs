//! The effects of commits without a signal (`vka_exec.c`'s `carry_t`, `g_carry`, `carry_take`).
//!
//! A part cut at a GPU wait, or a submission replayed while a lower fence is parked, commits without
//! signalling the timeline. Its completion effects cannot run then: the signal that covers their fence has
//! not been reached. They wait here, in the order they were recorded, and go with the first signal that
//! covers their fence — so they land only after their GPU work.
//!
//! At most [`NCARRY`] of them. The list is taken as a whole, in order: the carried ones at or below the
//! signal first, then this commit's.

use super::post::Post;

/// Commits whose effects are kept.
pub const NCARRY: usize = 64;

/// One commit's effects, kept until a signal covers its fence.
struct Entry {
    fence: u64,
    ops: Vec<Post>,
}

#[derive(Default)]
pub struct Carry {
    v: Vec<Entry>,
}

impl Carry {
    /// `const` so the replay can put it in a static.
    pub const fn new() -> Carry {
        Carry { v: Vec::new() }
    }

    /// `carry_take`: what runs now, or `None` when the list is carried to a later signal.
    ///
    /// Without a signal the list is kept and nothing runs. With one, the carried lists at or below it are
    /// taken out first, in order, and this commit's comes last; the ones above it stay.
    pub fn take(&mut self, fence: u64, signal: u64, ops: Vec<Post>) -> Option<Vec<Post>> {
        if signal == 0 {
            if self.v.len() < NCARRY {
                self.v.push(Entry { fence, ops });
                return None;
            }
            crate::vred_once!(
                "completion effects of more than {} unsignalled commits: dropped (events and counter reports not written)",
                NCARRY
            );
            return None;
        }
        let carried: usize = self.v.iter().filter(|e| e.fence <= signal).map(|e| e.ops.len()).sum();
        if carried == 0 {
            return Some(ops);
        }
        let mut all = Vec::with_capacity(carried + ops.len());
        let mut k = 0;
        for i in 0..self.v.len() {
            if self.v[i].fence <= signal {
                all.append(&mut self.v[i].ops);
            } else {
                // Kept, in order: moved down over the ones taken.
                self.v[k] = Entry { fence: self.v[i].fence, ops: std::mem::take(&mut self.v[i].ops) };
                k += 1;
            }
        }
        self.v.truncate(k);
        all.extend(ops);
        Some(all)
    }

    /// How many commits are waiting.
    pub fn len(&self) -> usize {
        self.v.len()
    }

    pub fn is_empty(&self) -> bool {
        self.v.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ops(n: u64) -> Vec<Post> {
        (0..n).map(|i| Post::Span { frame: i }).collect()
    }

    #[test]
    fn without_a_signal_the_list_is_kept_and_nothing_runs() {
        let mut c = Carry::new();
        assert!(c.take(3, 0, ops(2)).is_none());
        assert_eq!(c.len(), 1);
        assert!(c.take(4, 0, ops(1)).is_none());
        assert_eq!(c.len(), 2);
    }

    #[test]
    fn at_its_limit_the_sixty_fifth_is_dropped() {
        let mut c = Carry::new();
        for i in 1..=NCARRY as u64 {
            assert!(c.take(i, 0, ops(1)).is_none());
        }
        assert_eq!(c.len(), NCARRY);
        // the next one is dropped, and its list with it
        assert!(c.take(NCARRY as u64 + 1, 0, ops(3)).is_none());
        assert_eq!(c.len(), NCARRY);
    }

    #[test]
    fn a_signal_takes_the_carried_lists_at_or_below_it_first_and_then_its_own() {
        let mut c = Carry::new();
        c.take(3, 0, ops(2));
        c.take(9, 0, ops(1));
        c.take(5, 0, ops(3));
        // the signal covers 3 and 5, not 9
        let all = c.take(20, 6, ops(1)).unwrap();
        assert_eq!(all, vec![Post::Span { frame: 0 }, Post::Span { frame: 1 }, Post::Span { frame: 0 }, Post::Span { frame: 1 }, Post::Span { frame: 2 }, Post::Span { frame: 0 }]);
        // the one above it is kept, in order
        assert_eq!(c.len(), 1);
        assert_eq!(c.v[0].fence, 9);
    }

    #[test]
    fn a_signal_that_covers_nothing_leaves_the_list_alone() {
        let mut c = Carry::new();
        c.take(9, 0, ops(1));
        let all = c.take(20, 1, ops(2)).unwrap();
        assert_eq!(all, ops(2));
        assert_eq!(c.len(), 1);
    }

    #[test]
    fn a_carried_list_of_no_posts_is_left_where_it_is() {
        let mut c = Carry::new();
        c.take(3, 0, Vec::new());
        // nothing carried has a post, so the total is this commit's and the list is returned as it is
        let all = c.take(20, 4, Vec::new()).unwrap();
        assert!(all.is_empty());
        assert_eq!(c.len(), 1);
        // once one of them has posts the empty one goes with them
        c.take(4, 0, ops(1));
        let all = c.take(20, 5, Vec::new()).unwrap();
        assert_eq!(all, ops(1));
        assert!(c.is_empty());
    }
}
