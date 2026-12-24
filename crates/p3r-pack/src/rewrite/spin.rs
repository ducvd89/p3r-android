//! Spin waits: the loop is copied into the patch area with a gate on its way round, so that the host
//! can yield there, and the original back-edges enter the copy.
//!
//! Every word of a loop is read from the module as the file has it: the back-edge an earlier region
//! patched must not be seen.

use super::asm;
use super::plan::Spin;
use super::sites::{Emitter, word_at};
use crate::input::{Error, Result};
use std::collections::BTreeMap;

/// A word of the copy left open until everything it can aim at is placed. `branch` is the loop's
/// address of a branch, `None` for the `b` that stands for falling through to `target`.
struct Open {
    at: usize,
    branch: Option<i64>,
    target: i64,
}

/// Emits one region's copy and gate. `put` receives the words that change in the module. Returns the
/// back-edges, ascending.
pub fn emit(
    e: &mut Emitter,
    spin: &Spin,
    image: &[u8],
    mut put: impl FnMut(u32, u32),
) -> Result<Vec<u32>> {
    let head = i64::from(spin.head);
    let mut copy = BTreeMap::new();
    let mut open = Vec::new();
    let mut back_edges = Vec::new();
    for (i, &node) in spin.nodes.iter().enumerate() {
        let a = i64::from(node);
        let w = word_at(image, a)?;
        copy.insert(a, e.here());
        if asm::is_branch(w) {
            let target = asm::branch_target(w, a)?;
            if target == head {
                back_edges.push(node);
            }
            open.push(Open {
                at: e.patch.len(),
                branch: Some(a),
                target,
            });
            e.emit(&[0]);
        } else if asm::is_pc_bound(w) {
            return Err(Error(format!(
                "spin wait {head:#x}: the instruction at {a:#x} cannot be copied"
            )));
        } else {
            e.emit(&[w]);
        }
        // a `b` never falls through; anything else needs a `b` when the next word is not copied next
        let follows = spin
            .nodes
            .get(i + 1)
            .is_some_and(|&n| i64::from(n) == a + 4);
        if !asm::is_b(w) && !follows {
            open.push(Open {
                at: e.patch.len(),
                branch: None,
                target: a + 4,
            });
            e.emit(&[0]);
        }
    }
    let entry = copy[&head];
    let pause = e.here();
    e.gate("spin", 0, spin.head)?;
    e.jump(entry)?;
    // one `b target` for each target outside, placed when first asked for: a conditional branch needs a
    // `b` within its reach
    let mut exits = BTreeMap::new();
    for Open { at, branch, target } in open {
        let pc = e.base + at as i64;
        let w = match branch {
            None => asm::b(pc, *copy.get(&target).unwrap_or(&target))?,
            Some(a) => {
                let old = word_at(image, a)?;
                let to = if target == head {
                    pause
                } else if let Some(&c) = copy.get(&target) {
                    c
                } else if asm::is_b(old) {
                    target
                } else if let Some(&x) = exits.get(&target) {
                    x
                } else {
                    let x = e.here();
                    e.jump(target)?;
                    exits.insert(target, x);
                    x
                };
                asm::rebranch(old, pc, to)?
            }
        };
        e.set(at, w);
    }
    for &node in &back_edges {
        let a = i64::from(node);
        let w = word_at(image, a)?;
        if asm::is_b(w) {
            put(node, asm::b(a, entry)?);
        } else {
            let start = e.here();
            let moved = asm::rebranch(w, start, entry)?;
            e.emit(&[moved]);
            e.jump(a + 4)?;
            put(node, asm::b(a, start)?);
        }
    }
    Ok(back_edges)
}
