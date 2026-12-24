//! `Translation/Transforms/`: the lowering passes after `Optimizer`, in `TransformPasses.RunPass`'s order, and `SharedMemoryFence`.
//!
//! Left out, unreached by this game: `TensorPass` (no HMMA), `VertexToCompute` and `GeometryToCompute` (no geometry as compute),
//! `VectorComponentSelect` (the host has no vector indexing bug), `SharedAtomicSignedCas` (GLSL and MSL only).

pub mod draw_parameters;
mod fence;
pub mod force_precise;
pub mod shared_store;
pub mod shuffle;
pub mod texture;
pub mod to_array;

pub use fence::run_pass as shared_memory_fence;

use crate::accessor::Accessor;
use crate::error::Result;
use crate::helpers::HelperFunctionManager;
use crate::ir::{BlockId, Ir, OpId};
use crate::resources::ResourceManager;
use crate::types::{FeatureFlags, ShaderStage};

/// `TransformContext`. The target is always SPIR-V for Vulkan.
pub struct TransformContext<'c, 'a> {
    pub ir: &'c mut Ir,
    pub hfm: &'c mut HelperFunctionManager,
    pub blocks: &'c [BlockId],
    pub resource_manager: &'c mut ResourceManager<'a>,
    pub accessor: &'c Accessor<'a>,
    pub stage: ShaderStage,
    pub used_features: &'c mut FeatureFlags,
}

/// A pass at one operation: it gives the node the walk goes on from.
pub type Pass = fn(&mut TransformContext, OpId) -> Result<OpId>;

/// One pass of `TransformPasses` alone, over every operation.
pub fn run(context: &mut TransformContext, pass: Pass) -> Result<()> {
    for &block in context.blocks {
        let mut node = context.ir[block].first();
        while let Some(mut op) = node {
            if !context.ir[op].is_phi() {
                op = pass(context, op)?;
            }
            node = context.ir[op].next();
        }
    }
    Ok(())
}

/// `TransformPasses.RunPass`.
pub fn run_pass(context: &mut TransformContext) -> Result<()> {
    if context.stage == ShaderStage::Vertex {
        run(context, draw_parameters::run_pass)?;
    }
    if context.stage == ShaderStage::Fragment && context.accessor.query_host_reduced_precision() {
        run(context, force_precise::run_pass)?;
    }
    run(context, texture::run_pass)?;
    if context.stage == ShaderStage::Compute
        && context.used_features.has_flag(FeatureFlags::SharedMemory)
    {
        run(context, shared_store::run_pass)?;
    }
    if context.used_features.has_flag(FeatureFlags::Shuffle) {
        run(context, shuffle::run_pass)?;
    }
    Ok(())
}
