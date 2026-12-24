//! `Translation/Dominance.cs`, `Ssa.cs`, `RegisterUsage.cs`: from the functions' control flow graphs to SSA form. For each function the
//! C#'s order is: `ControlFlowGraph::create` (all functions), `register_usage::run_pass` (functions 1 and up), then per function
//! `prepare` (call fix-up, dominators, frontiers, renaming).

pub mod dominance;
pub mod register_usage;
pub mod rename;

use crate::error::Result;
use crate::ir::{ControlFlowGraph, Ir};
pub use register_usage::FunctionRegisterUsage;

/// The part of `TranslatorContext.Translate` between the graphs and the optimizer, for one function. `frus` has an entry for every
/// function of the shader, `None` for the first one (the C#'s default struct).
pub fn prepare(
    ir: &mut Ir,
    cfg: &ControlFlowGraph,
    frus: &[Option<FunctionRegisterUsage>],
) -> Result<()> {
    if cfg.blocks.is_empty() {
        return Ok(());
    }
    register_usage::fixup_calls(ir, &cfg.blocks, frus)?;
    dominance::find_dominators(ir, cfg)?;
    dominance::find_dominance_frontiers(ir, &cfg.blocks)?;
    rename::rename(ir, &cfg.blocks)
}
