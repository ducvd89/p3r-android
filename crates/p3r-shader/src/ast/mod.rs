//! `StructuredIr/`'s types: the tree (`Ast` arena), the structured program and what the code generator reads about resources. Like the IR,
//! one arena per translation, `Copy` ids, and nothing freed.

mod block;
pub mod build;
pub mod context;
pub mod dump;
pub mod goto;
mod info;
pub mod loop_exit;
mod node;
pub mod optimizer;
pub mod phi_functions;
mod program;
mod properties;
mod visitor;

pub use info::{get_dest_var_type, get_src_var_type, get_var_type, is_unary};
pub use node::{Ast, AstAssignment, AstBlock, AstId, AstKind, AstNode, AstOperand, AstOperation};
pub use program::{IoDefinition, StructuredFunction, StructuredProgramInfo};
pub use properties::{
    BufferDefinition, MemoryDefinition, ShaderProperties, SharedSpillInfo, StructureField,
    StructureType, TextureDefinition,
};
pub use visitor::{AstBlockVisitor, Visit};
