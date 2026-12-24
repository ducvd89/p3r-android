//! `SharedMemoryFence`: a fence before every shared memory load that some path reaches from a shared memory store with no barrier in
//! between.

use std::collections::{HashMap, HashSet};

use crate::error::{Result, fail};
use crate::helpers::{HelperFunctionManager, SHARED_FENCE_NAME};
use crate::ir::{BlockId, Function, Ir, OpId};
use crate::types::{FeatureFlags, HelperFunctionName, Instruction, ShaderStage, StorageKind};

/// What a call does to the pending state.
#[derive(Clone, Copy)]
struct Summary {
    entry_read: bool,
    from_clean: bool,
    from_pending: bool,
}

impl Summary {
    const fn new(entry_read: bool, from_clean: bool, from_pending: bool) -> Self {
        Self {
            entry_read,
            from_clean,
            from_pending,
        }
    }
}

const TRANSPARENT: Summary = Summary::new(false, false, true);
const UNKNOWN: Summary = Summary::new(true, true, true);

struct Analysis<'a> {
    ir: &'a Ir,
    hfm: &'a HelperFunctionManager,
    // By function id; only looked up.
    summaries: HashMap<i32, Summary>,
}

/// `RunPass`, once every function is in `hfm` (the first `hfm.own_function_count()` ids are the shader's own).
pub fn run_pass(
    ir: &mut Ir,
    hfm: &mut HelperFunctionManager,
    stage: ShaderStage,
    used_features: FeatureFlags,
) -> Result<()> {
    if stage != ShaderStage::Compute || !used_features.has_flag(FeatureFlags::SharedMemory) {
        return Ok(());
    }
    let mut analysis = Analysis {
        ir,
        hfm,
        summaries: HashMap::new(),
    };
    let mut fenced = Vec::new();
    for id in 0..hfm.own_function_count() {
        if let Some(function) = hfm.get_function(id as i32)
            && !function.blocks.is_empty()
        {
            // Its fences as called with nothing pending: a caller fences before a call whose callee needs it.
            analysis.analyse(function, false, &mut fenced)?;
        }
    }
    if fenced.is_empty() {
        return Ok(());
    }
    let fence_id = hfm.get_or_create_function_id(ir, HelperFunctionName::SharedFence)?;
    for node in fenced {
        let id = ir.constant(fence_id);
        let call = ir.new_op(Instruction::Call, None, &[id]);
        ir.add_before(node, call);
    }
    Ok(())
}

impl Analysis<'_> {
    /// Runs over a function entered with the given pending state: whether a store is pending at any of its returns. `fenced`
    /// collects the nodes that need a fence before them.
    fn analyse(
        &mut self,
        function: &Function,
        entry: bool,
        fenced: &mut Vec<OpId>,
    ) -> Result<bool> {
        let ir = self.ir;
        let blocks = &function.blocks;
        let mut pending_in: HashMap<BlockId, bool> = blocks.iter().map(|&b| (b, false)).collect();
        let Some(&first) = blocks.first() else {
            fail!("a function with no blocks");
        };
        pending_in.insert(first, entry);

        let mut changed = true;
        while changed {
            changed = false;
            for &block in blocks {
                let mut unused = Vec::new();
                if !self.transfer(block, pending_in[&block], &mut unused)? {
                    continue;
                }
                for successor in [ir[block].next(), ir[block].branch()].into_iter().flatten() {
                    if let Some(pending) = pending_in.get_mut(&successor)
                        && !*pending
                    {
                        *pending = true;
                        changed = true;
                    }
                }
            }
        }

        let mut exit = false;
        for &block in blocks {
            let pending_out = self.transfer(block, pending_in[&block], fenced)?;
            if ir[block].next().is_none() && ir[block].branch().is_none() {
                exit |= pending_out;
            }
        }
        Ok(exit)
    }

    /// The pending state at the block's end from the one at its start.
    fn transfer(
        &mut self,
        block: BlockId,
        mut pending: bool,
        fenced: &mut Vec<OpId>,
    ) -> Result<bool> {
        let ir = self.ir;
        let mut node = ir[block].first();
        while let Some(op) = node {
            node = ir[op].next();
            if ir[op].is_phi() {
                continue;
            }
            let inst = ir[op].inst() & Instruction::Mask;
            let storage = ir[op].storage_kind;
            if matches!(
                inst,
                Instruction::Barrier
                    | Instruction::GroupMemoryBarrier
                    | Instruction::MemoryBarrier
                    | Instruction::SubgroupBarrier
            ) {
                pending = false;
            } else if inst == Instruction::Call {
                let callee = ir[ir[op].src(0)?].value();
                let summary = self.summarise(callee)?;
                if pending && summary.entry_read {
                    fenced.push(op);
                    pending = false;
                }
                pending = if pending {
                    summary.from_pending
                } else {
                    summary.from_clean
                };
            } else if inst == Instruction::MatrixLoad
                || (is_shared(storage) && (inst == Instruction::Load || inst.is_atomic()))
            {
                if pending {
                    fenced.push(op);
                }
                pending = inst.is_atomic(); // a load leaves nothing pending; an atomic stored
            } else if inst == Instruction::Store && is_shared(storage) {
                pending = true;
            }
        }
        Ok(pending)
    }

    fn summarise(&mut self, function_id: i32) -> Result<Summary> {
        let Some(callee) = self.hfm.get_function(function_id) else {
            return Ok(UNKNOWN);
        };
        if callee.blocks.is_empty() {
            return Ok(TRANSPARENT);
        }
        if let Some(&known) = self.summaries.get(&function_id) {
            return Ok(known);
        }
        let summary = if callee.name == SHARED_FENCE_NAME {
            Summary::new(false, false, false)
        } else if callee.name.starts_with("dmsh_shared_store") {
            Summary::new(false, true, true)
        } else if callee.name.starts_with("dmsh_hmma") {
            Summary::new(true, false, false)
        } else {
            self.summaries.insert(function_id, UNKNOWN); // a call cycle meets the conservative answer
            let (mut clean, mut dirty) = (Vec::new(), Vec::new());
            let from_clean = self.analyse(callee, false, &mut clean)?;
            let from_pending = self.analyse(callee, true, &mut dirty)?;
            let count = |v: &[OpId]| v.iter().collect::<HashSet<_>>().len();
            Summary::new(count(&dirty) > count(&clean), from_clean, from_pending)
        };
        self.summaries.insert(function_id, summary);
        Ok(summary)
    }
}

fn is_shared(kind: StorageKind) -> bool {
    matches!(
        kind,
        StorageKind::SharedMemory | StorageKind::SharedMemory8 | StorageKind::SharedMemory16
    )
}
