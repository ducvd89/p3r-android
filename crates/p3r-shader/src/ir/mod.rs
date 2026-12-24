//! `IntermediateRepresentation/`: one arena per translation holding every `Operand`, node (`INode`) and `BasicBlock`. A C# reference is a
//! small `Copy` id; two references are the same object exactly when the ids are equal. Nothing is ever freed: an operation taken out of its
//! list still exists, as in the C#, and use lists may name it.

mod block;
mod cfg;
pub mod dump;
mod node;
mod operand;

pub use block::{Block, Function};
pub use cfg::ControlFlowGraph;
pub use node::{Node, NodeKind, TextureData};
pub use operand::Operand;

use std::num::NonZeroU32;

macro_rules! arena_id {
    ($name:ident) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(NonZeroU32);

        impl $name {
            /// The position in the arena, from 0 in order of creation: for side tables.
            pub fn index(self) -> usize {
                self.0.get() as usize - 1
            }

            /// The id of the arena's next element when it holds `len`.
            fn next(len: usize) -> Self {
                // A shader makes far fewer than 2^32 of anything.
                Self(NonZeroU32::new((len as u32).wrapping_add(1)).unwrap_or(NonZeroU32::MIN))
            }
        }
    };
}
arena_id!(OperandId);
arena_id!(OpId);
arena_id!(BlockId);

#[derive(Default)]
pub struct Ir {
    operands: Vec<Operand>,
    nodes: Vec<Node>,
    blocks: Vec<Block>,
    comments: Vec<String>,
}

macro_rules! arena_index {
    ($id:ty, $item:ty, $field:ident) => {
        impl std::ops::Index<$id> for Ir {
            type Output = $item;
            fn index(&self, id: $id) -> &$item {
                &self.$field[id.index()]
            }
        }

        impl std::ops::IndexMut<$id> for Ir {
            fn index_mut(&mut self, id: $id) -> &mut $item {
                &mut self.$field[id.index()]
            }
        }
    };
}
arena_index!(OperandId, Operand, operands);
arena_index!(OpId, Node, nodes);
arena_index!(BlockId, Block, blocks);

impl Ir {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn operand_count(&self) -> usize {
        self.operands.len()
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    pub fn block_count(&self) -> usize {
        self.blocks.len()
    }
}
