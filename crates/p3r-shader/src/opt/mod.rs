//! `Translation/Optimizations/`: `Optimizer.RunPass` with its own passes (constant folding, simplification, branch elimination).
//! The passes of other files (GlobalToStorage, BindlessElimination, BindlessToArray) plug in through [`OptimizerPasses`].
//!
//! Left out: `XmadOptimizer` and `DoubleToFloat` (neither rewrites anything for this game's shaders), `DirectCbeWrites` (hull shaders
//! only; an error).

pub mod g2s;
pub mod bindless;
pub mod branch_elimination;
pub mod constant_folding;
mod optimizer;
pub mod simplification;

pub use optimizer::{eliminate_multiply_by_fragment_coord_w, remove_node, run_optimization_passes};

use crate::error::{Result, fail};
use crate::ir::{BlockId, Ir};
use crate::types::{FeatureFlags, ShaderStage};

/// What the optimizer calls that lives elsewhere. The implementor holds the `ResourceManager`, the `HelperFunctionManager` and the
/// accessor. Every call is made once per function, `blocks` being `ControlFlowGraph.Blocks`, in the C#'s order.
pub trait OptimizerPasses {
    /// `ResourceManager.TryGetConstantBufferSlot`.
    fn try_get_constant_buffer_slot(&self, binding: i32) -> Option<i32>;

    /// `GlobalToStorage.RunPass` (it may add used features).
    fn global_to_storage(
        &mut self,
        ir: &mut Ir,
        blocks: &[BlockId],
        used_features: &mut FeatureFlags,
    ) -> Result<()>;

    /// `BindlessElimination.ForwardLocalHandles`.
    fn forward_local_handles(&mut self, ir: &mut Ir, blocks: &[BlockId]) -> Result<()>;

    /// `BindlessToArray.RunPass` (the Vulkan one, not `RunPassOgl`).
    fn bindless_to_array(&mut self, ir: &mut Ir, block: BlockId) -> Result<()>;

    /// `BindlessElimination.RunPass` with `metalHost: false`.
    fn bindless_elimination(
        &mut self,
        ir: &mut Ir,
        block: BlockId,
        defer_several: bool,
    ) -> Result<()>;
}

/// `Optimizer.RunPass`.
pub fn run_pass(
    ir: &mut Ir,
    blocks: &[BlockId],
    stage: ShaderStage,
    used_features: &mut FeatureFlags,
    passes: &mut dyn OptimizerPasses,
) -> Result<()> {
    run_optimization_passes(ir, blocks, &|b| passes.try_get_constant_buffer_slot(b))?;

    if used_features.has_flag(FeatureFlags::DirectCbe) {
        fail!("unsupported: direct circular buffer writes");
    }

    // TODO of the C#: some of these are not optimizations.
    passes.global_to_storage(ir, blocks, used_features)?;
    passes.forward_local_handles(ir, blocks)?;

    // Patterns looked for once.
    for &block in blocks {
        passes.bindless_to_array(ir, block)?;
        passes.bindless_elimination(ir, block, true)?;
        if stage == ShaderStage::Fragment {
            eliminate_multiply_by_fragment_coord_w(ir, block)?;
        }
    }

    // The reads whose handle merges several handles, once every other read has registered its texture.
    for &block in blocks {
        passes.bindless_elimination(ir, block, false)?;
    }

    // Once more, for what the passes above made removable.
    run_optimization_passes(ir, blocks, &|b| passes.try_get_constant_buffer_slot(b))
}
