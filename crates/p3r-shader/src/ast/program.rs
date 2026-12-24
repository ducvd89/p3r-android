//! `StructuredFunction`, `StructuredProgramInfo` and `IoDefinition`.

use super::AstId;
use crate::error::{Error, Result};
use crate::net_map::NetSet;
use crate::types::{AggregateType, HelperFunctionsMask, IoVariable, StorageKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct IoDefinition {
    pub storage_kind: StorageKind,
    pub io_variable: IoVariable,
    pub location: i32,
    pub component: i32,
}

impl IoDefinition {
    pub fn new(
        storage_kind: StorageKind,
        io_variable: IoVariable,
        location: i32,
        component: i32,
    ) -> Self {
        Self {
            storage_kind,
            io_variable,
            location,
            component,
        }
    }
}

pub struct StructuredFunction {
    pub main_block: AstId,
    pub name: String,
    pub return_type: AggregateType,
    pub in_arguments: Vec<AggregateType>,
    pub out_arguments: Vec<AggregateType>,
    /// Local variables (`AstOperand`s).
    pub locals: NetSet<AstId>,
}

impl StructuredFunction {
    pub fn new(
        main_block: AstId,
        name: String,
        return_type: AggregateType,
        in_arguments: Vec<AggregateType>,
        out_arguments: Vec<AggregateType>,
    ) -> Self {
        Self {
            main_block,
            name,
            return_type,
            in_arguments,
            out_arguments,
            locals: NetSet::new(),
        }
    }

    pub fn argument_type(&self, index: usize) -> Result<AggregateType> {
        let kind = match index.checked_sub(self.in_arguments.len()) {
            Some(out) => self.out_arguments.get(out),
            None => self.in_arguments.get(index),
        };
        kind.copied()
            .ok_or_else(|| Error(format!("no argument {index}")))
    }
}

#[derive(Default)]
pub struct StructuredProgramInfo {
    pub functions: Vec<StructuredFunction>,
    pub io_definitions: NetSet<IoDefinition>,
    pub helper_functions_mask: HelperFunctionsMask,
}
