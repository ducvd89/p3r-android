//! `CodeGen/Spirv`: the structured program to SPIR-V. The order in which types, constants, variables and values are asked of the
//! builder decides their ids, so every function keeps the C#'s argument evaluation order.

pub mod alu;
mod context;
mod declare;
mod generate;
pub mod io_map;
pub mod memory;
pub mod texture;

pub use context::{CodeGenContext, ImageDeclaration, SamplerDeclaration};
pub use generate::generate;

use crate::ast::ShaderProperties;
use crate::defs::{AttributeUsage, HostCapabilities, ShaderDefinitions};
use crate::error::{Error, Result};
use crate::spv::Id;
use crate::types::{AggregateType, TargetApi};

/// `CodeGenParameters` without the logger (the C#'s is only told of a removed barrier).
#[derive(Clone, Copy)]
pub struct CodeGenParameters<'a> {
    pub attribute_usage: &'a AttributeUsage,
    pub definitions: &'a ShaderDefinitions,
    pub properties: &'a ShaderProperties,
    pub host_capabilities: HostCapabilities,
    pub target_api: TargetApi,
}

#[derive(Clone, Copy)]
pub struct OperationResult {
    pub kind: AggregateType,
    value: Option<Id>,
}

impl OperationResult {
    /// `OperationResult.Invalid`: an instruction without a result.
    pub const INVALID: Self = Self {
        kind: AggregateType::Invalid,
        value: None,
    };

    pub fn new(kind: AggregateType, value: Id) -> Self {
        Self {
            kind,
            value: Some(value),
        }
    }

    /// The value; an error where the C# would use a null instruction.
    pub fn value(self) -> Result<Id> {
        self.value
            .ok_or_else(|| Error("an instruction without a result used as a value".into()))
    }
}
