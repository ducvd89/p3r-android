//! Integer, logic, moves, constants, system values and votes: the second half of `InstEmitAmpereAlu.cs`, `Lop3Expression` and the
//! parts of the Maxwell emitters those call. (Row T9.)

mod arith;
mod bits;
mod constant;
mod moves;

pub use arith::*;
pub use bits::*;
pub use constant::*;
pub use moves::*;

use crate::decode::has_uniform_guard;
use crate::emit::common::a_op;
use crate::emit::context::EmitterContext;

/// `AUniform`: the uniform-datapath forms use uniform registers and predicates.
fn a_uniform(context: &EmitterContext) -> bool {
    has_uniform_guard(a_op(context).opcode())
}
