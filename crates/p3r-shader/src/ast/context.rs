//! `StructuredProgramContext` and `GotoStatement`: the tree as it grows block by block.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use super::{Ast, AstId, IoDefinition, StructuredFunction, StructuredProgramInfo};
use crate::defs::{AttributeUsage, ShaderDefinitions};
use crate::error::{Error, Result, fail};
use crate::ir::{BlockId, Ir, OpId, OperandId};
use crate::resources::ResourceManager;
use crate::types::{
    AggregateType, AstBlockType, Instruction, IoVariable, OperandType, StorageKind, ir_consts,
};

/// What of `ResourceManager` the structurizer calls, in the C#'s names.
pub trait StructureResources {
    fn get_constant_buffer_binding(&mut self, slot: i32) -> Result<i32>;
    fn set_used_constant_buffer_binding(&mut self, binding: i32);
    fn note_uniform_read(&mut self, binding: i32, fixed_offset: bool, word: i32);
    fn note_buffer_resource(&mut self, is_image: bool, set_index: i32, binding: i32);
}

impl StructureResources for ResourceManager<'_> {
    fn get_constant_buffer_binding(&mut self, slot: i32) -> Result<i32> {
        ResourceManager::get_constant_buffer_binding(self, slot)
    }

    fn set_used_constant_buffer_binding(&mut self, binding: i32) {
        ResourceManager::set_used_constant_buffer_binding(self, binding);
    }

    fn note_uniform_read(&mut self, binding: i32, fixed_offset: bool, word: i32) {
        ResourceManager::note_uniform_read(self, binding, fixed_offset, word);
    }

    fn note_buffer_resource(&mut self, is_image: bool, set_index: i32, binding: i32) {
        ResourceManager::note_buffer_resource(self, is_image, set_index, binding);
    }
}

#[derive(Clone, Copy)]
pub struct GotoStatement {
    pub goto: AstId,
    /// The `AstAssignment` whose destination is the condition.
    pub label: AstId,
    pub is_loop: bool,
}

pub struct StructuredProgramContext<'a> {
    pub ast: Ast,
    // All only looked up, never iterated.
    loop_tails: HashSet<BlockId>,
    block_stack: Vec<(AstId, i32, i32)>,
    locals_map: HashMap<OperandId, AstId>,
    goto_temp_asgs: HashMap<i32, AstId>,
    gotos: Vec<GotoStatement>,
    curr_block: Option<AstId>,
    curr_end_index: i32,
    loop_end_index: i32,
    current_function: Option<StructuredFunction>,
    pub info: StructuredProgramInfo,
    pub definitions: &'a ShaderDefinitions,
    pub resource_manager: &'a mut dyn StructureResources,
}

impl<'a> StructuredProgramContext<'a> {
    pub fn new(
        attribute_usage: &AttributeUsage,
        definitions: &'a ShaderDefinitions,
        resource_manager: &'a mut dyn StructureResources,
    ) -> Self {
        let mut info = StructuredProgramInfo::default();

        if definitions.gp_passthrough {
            let mut passthrough_attributes = attribute_usage.passthrough_attributes;
            while passthrough_attributes != 0 {
                let index = passthrough_attributes.trailing_zeros() as i32;
                info.io_definitions.insert(IoDefinition::new(
                    StorageKind::Input,
                    IoVariable::UserDefined,
                    index,
                    0,
                ));
                passthrough_attributes &= !(1i32 << index);
            }

            for variable in [
                IoVariable::Position,
                IoVariable::PointSize,
                IoVariable::ClipDistance,
            ] {
                info.io_definitions
                    .insert(IoDefinition::new(StorageKind::Input, variable, 0, 0));
            }
        }

        Self {
            ast: Ast::new(),
            loop_tails: HashSet::new(),
            block_stack: Vec::new(),
            locals_map: HashMap::new(),
            goto_temp_asgs: HashMap::new(),
            gotos: Vec::new(),
            curr_block: None,
            curr_end_index: 0,
            loop_end_index: 0,
            current_function: None,
            info,
            definitions,
            resource_manager,
        }
    }

    pub fn enter_function(
        &mut self,
        blocks_count: usize,
        name: String,
        return_type: AggregateType,
        in_arguments: Vec<AggregateType>,
        out_arguments: Vec<AggregateType>,
    ) {
        self.loop_tails.clear();
        self.block_stack.clear();
        self.locals_map.clear();
        self.goto_temp_asgs.clear();
        self.gotos.clear();

        let main = self.ast.block(AstBlockType::Main, None);
        self.curr_block = Some(main);
        self.curr_end_index = blocks_count as i32;
        self.loop_end_index = blocks_count as i32;
        self.current_function = Some(StructuredFunction::new(
            main,
            name,
            return_type,
            in_arguments,
            out_arguments,
        ));
    }

    pub fn leave_function(&mut self) {
        if let Some(function) = self.current_function.take() {
            self.info.functions.push(function);
        }
    }

    pub fn current_function(&mut self) -> Result<&mut StructuredFunction> {
        self.current_function
            .as_mut()
            .ok_or_else(|| Error("no current function".into()))
    }

    fn current_block(&self) -> Result<AstId> {
        self.curr_block
            .ok_or_else(|| Error("no current block".into()))
    }

    pub fn enter_block(&mut self, ir: &Ir, block: BlockId) -> Result<()> {
        let index = ir[block].index;
        while self.curr_end_index == index {
            let Some((curr, end, loop_end)) = self.block_stack.pop() else {
                fail!("Stack empty.");
            };
            self.curr_block = Some(curr);
            self.curr_end_index = end;
            self.loop_end_index = loop_end;
        }

        if let Some(&goto_temp_asg) = self.goto_temp_asgs.get(&index) {
            self.add_goto_temp_reset(index, goto_temp_asg)?;
        }

        self.look_for_do_while_statements(ir, block)
    }

    pub fn leave_block(&mut self, ir: &Ir, block: BlockId, branch_op: OpId) -> Result<()> {
        self.look_for_if_statements(ir, block, branch_op)
    }

    fn look_for_do_while_statements(&mut self, ir: &Ir, block: BlockId) -> Result<()> {
        // A predecessor at or after the block indicates a loop.
        let mut done = false;
        let index = ir[block].index;

        let mut predecessors = ir[block].predecessors.clone();
        predecessors.sort_by_key(|&p| Reverse(ir[p].index));

        for predecessor in predecessors {
            // If not a loop, break.
            if ir[predecessor].index < index {
                break;
            }

            // A do-while only if the loop's end falls inside the current scope, else a goto.
            if ir[predecessor].index < self.curr_end_index && !done {
                let Some(branch_op) = ir[predecessor].last() else {
                    fail!("an empty loop tail");
                };
                let end = ir[predecessor].index + 1;
                let cond = self.get_branch_cond(ir, AstBlockType::DoWhile, branch_op)?;
                self.new_block(AstBlockType::DoWhile, cond, end)?;
                self.loop_tails.insert(predecessor);
                done = true;
            } else {
                // This block is the jump target of a loop that could not be made: reset the goto condition here.
                let asg = self.get_goto_temp_asg(index)?;
                self.add_goto_temp_reset(index, asg)?;
                break;
            }
        }
        Ok(())
    }

    fn look_for_if_statements(&mut self, ir: &Ir, block: BlockId, branch_op: OpId) -> Result<()> {
        let Some(branch) = ir[block].branch() else {
            return Ok(());
        };
        let branch_index = ir[branch].index;

        // An "if" only if the branch lands before the current block's end, or right at it when that is not a loop's end.
        let in_range = branch_index < self.curr_end_index
            || (branch_index == self.curr_end_index && branch_index < self.loop_end_index);

        let is_loop = branch_index <= ir[block].index;

        if in_range && !is_loop {
            let cond = self.get_branch_cond(ir, AstBlockType::If, branch_op)?;
            self.new_block(AstBlockType::If, cond, branch_index)?;
        } else if !self.loop_tails.contains(&block) {
            let goto_temp_asg = self.get_goto_temp_asg(branch_index)?;

            // DoWhile type: the condition is true for an unconditional branch.
            let cond = self.get_branch_cond(ir, AstBlockType::DoWhile, branch_op)?;

            let destination = self.destination(goto_temp_asg)?;
            let asg = self.ast.assignment(destination, cond);
            self.add_node(asg)?;

            let goto = self.ast.op(ir[branch_op].inst(), &[]);
            self.add_node(goto)?;

            self.gotos.push(GotoStatement {
                goto,
                label: goto_temp_asg,
                is_loop,
            });
        }
        Ok(())
    }

    fn destination(&self, assignment: AstId) -> Result<AstId> {
        self.ast
            .as_assignment(assignment)
            .map(|a| a.destination)
            .ok_or_else(|| Error("not an assignment".into()))
    }

    fn get_goto_temp_asg(&mut self, index: i32) -> Result<AstId> {
        if let Some(&asg) = self.goto_temp_asgs.get(&index) {
            return Ok(asg);
        }

        let goto_temp = self.new_temp(AggregateType::Bool)?;
        let value = self.ast.constant(ir_consts::FALSE);
        let asg = self.ast.assignment(goto_temp, value);
        self.goto_temp_asgs.insert(index, asg);
        Ok(asg)
    }

    fn add_goto_temp_reset(&mut self, block_index: i32, goto_temp_asg: AstId) -> Result<()> {
        // Already added.
        if self.ast[goto_temp_asg].parent().is_some() {
            return Ok(());
        }

        self.add_node(goto_temp_asg)?;

        // Block 0 runs first anyway: the assignment above is enough.
        if block_index != 0 {
            let destination = self.destination(goto_temp_asg)?;
            let value = self.ast.constant(ir_consts::FALSE);
            let asg = self.ast.assignment(destination, value);
            let main = self.current_function()?.main_block;
            self.ast.add_first(main, asg)?;
        }
        Ok(())
    }

    fn new_block(&mut self, kind: AstBlockType, cond: AstId, end_index: i32) -> Result<()> {
        let child = self.ast.block(kind, Some(cond));
        self.add_node(child)?;

        self.block_stack.push((
            self.current_block()?,
            self.curr_end_index,
            self.loop_end_index,
        ));

        self.curr_block = Some(child);
        self.curr_end_index = end_index;

        if kind == AstBlockType::DoWhile {
            self.loop_end_index = end_index;
        }
        Ok(())
    }

    fn get_branch_cond(&mut self, ir: &Ir, kind: AstBlockType, branch_op: OpId) -> Result<AstId> {
        let inst = ir[branch_op].inst();
        if inst == Instruction::Branch {
            // Unconditional: for an if it's false (always jumped over), for a loop true.
            return Ok(self.ast.constant(if kind == AstBlockType::If {
                ir_consts::FALSE
            } else {
                ir_consts::TRUE
            }));
        }

        let source = ir[branch_op].src(0)?;
        let cond = self.get_operand(ir, source)?;

        let inv_inst = if kind == AstBlockType::If {
            Instruction::BranchIfTrue
        } else {
            Instruction::BranchIfFalse
        };

        Ok(if inst == inv_inst {
            self.ast.op(Instruction::LogicalNot, &[cond])
        } else {
            cond
        })
    }

    pub fn add_node(&mut self, node: AstId) -> Result<()> {
        let block = self.current_block()?;
        self.ast.add(block, node)
    }

    /// `GetGotos` (the list moves out).
    pub fn take_gotos(&mut self) -> Vec<GotoStatement> {
        std::mem::take(&mut self.gotos)
    }

    pub fn new_temp(&mut self, kind: AggregateType) -> Result<AstId> {
        let temp = self.ast.local(kind);
        self.current_function()?.locals.insert(temp);
        Ok(temp)
    }

    pub fn get_operand_or_cb_load(&mut self, ir: &Ir, operand: OperandId) -> Result<AstId> {
        if ir[operand].kind() != OperandType::ConstantBuffer {
            return self.get_operand(ir, operand);
        }

        let cbuf_slot = ir[operand].cbuf_slot();
        let cbuf_offset = ir[operand].cbuf_offset();

        let binding = self
            .resource_manager
            .get_constant_buffer_binding(cbuf_slot)?;
        let vec_index = cbuf_offset >> 2;
        let elem_index = cbuf_offset & 3;

        self.resource_manager
            .set_used_constant_buffer_binding(binding);
        self.resource_manager
            .note_uniform_read(binding, true, cbuf_offset);

        let sources = vec![
            self.ast.constant(binding),
            self.ast.constant(0),
            self.ast.constant(vec_index),
            self.ast.constant(elem_index),
        ];
        let count = sources.len();

        Ok(self.ast.operation(
            Instruction::Load,
            StorageKind::ConstantBuffer,
            false,
            sources,
            count,
        ))
    }

    /// `GetOperand` for an operand that is there (the C# gives null for null).
    pub fn get_operand(&mut self, ir: &Ir, operand: OperandId) -> Result<AstId> {
        if ir[operand].kind() != OperandType::LocalVariable {
            return Ok(self.ast.operand_from_ir(ir, operand));
        }

        if let Some(&local) = self.locals_map.get(&operand) {
            return Ok(local);
        }

        let local = self.ast.operand_from_ir(ir, operand);
        self.locals_map.insert(operand, local);
        self.current_function()?.locals.insert(local);
        Ok(local)
    }
}
