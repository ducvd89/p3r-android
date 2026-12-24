//! `Translator.EmitShader` for Ampere: functions by id, block by block, with the writes of scoreboarded instructions deferred.

use std::collections::HashSet;

use super::context::{C, EmitterContext, F, TranslatorContext};
use super::emit;
use super::resources::Resources;
use crate::decode::{Block, DecodedProgram, InstProps, has_uniform_guard, opcodes};
use crate::defs::attribute_consts;
use crate::error::{Error, Result, fail};
use crate::ir::{Ir, OpId, OperandId};
use crate::types::{
    Instruction, IoVariable, OperandType, Register, RegisterType, ShaderStage, StorageKind,
    TranslationFlags, register_consts,
};

/// `EmitShader`: one list of operations per function, appended to `functions`, which after an error also holds what the failing
/// function had. Returns `initializationOperations`.
pub fn emit_shader(
    tc: &mut TranslatorContext<'_>,
    ir: &mut Ir,
    resources: &mut dyn Resources,
    program: &mut DecodedProgram,
    initialize_outputs: bool,
    functions: &mut Vec<Vec<OpId>>,
) -> Result<usize> {
    let mut initialization_operations = 0;

    let mut order: Vec<usize> = (0..program.functions.len())
        .filter(|&i| !program.functions[i].is_compiler_generated())
        .collect();
    order.sort_by_key(|&i| program.functions[i].address);
    for index in order {
        program.add_function_and_set_id(index);
    }

    let program: &DecodedProgram = program;
    for id in 0..program.functions_with_id_count() {
        let Some(function) = program.function_by_id(id as i32) else {
            fail!("no function {id}");
        };
        let mut context = EmitterContext::new(ir, tc, resources, program, function, id != 0);

        if initialize_outputs && id == 0 {
            emit_outputs_initialization(&mut context)?;
            initialization_operations = context.operations_count();
        }

        let mut result = Ok(());
        for (index, block) in program.functions[function].blocks.iter().enumerate() {
            context.curr_block = index;
            context.enter_block(block.address);
            result = emit_ops_ampere(&mut context, block);
            if result.is_err() {
                break;
            }
        }
        functions.push(context.get_operations());
        result?;
    }

    Ok(initialization_operations)
}

fn emit_outputs_initialization(context: &mut EmitterContext) -> Result<()> {
    let stage = context.tc.stage();
    // Compute has no output attributes.
    if stage == ShaderStage::Compute {
        return Ok(());
    }
    let accessor = context.tc.accessor;

    if stage == ShaderStage::Fragment {
        // The last stage: outputs only need a value with dual source blending.
        if accessor
            .query_graphics_state()
            .map_err(Error)?
            .dual_source_blend_enable
        {
            for i in 0..4 {
                let one = context.constant(1);
                let component = context.constant(i);
                context.store_io(
                    StorageKind::Output,
                    IoVariable::FragmentOutputColor,
                    None,
                    &[one, component],
                    F(0.0),
                );
            }
        }
        return Ok(());
    }

    if stage == ShaderStage::Vertex {
        initialize_vertex_outputs(context);
    }

    // An emulated passthrough geometry shader draws its primitive unless it writes a viewport mask of 0: until then, all viewports.
    if stage == ShaderStage::Geometry
        && context.tc.definitions.gp_passthrough
        && context.uses_viewport_mask()
        && !accessor.query_host_supports_geometry_shader_passthrough()
        && accessor.query_host_supports_viewport_mask()
    {
        let zero = context.constant(0);
        context.store_io(
            StorageKind::Output,
            IoVariable::ViewportMask,
            None,
            &[zero],
            C(-1),
        );
    }

    let usage = &context.program.attribute_usage;
    let mut used = usage.next_input_attributes_components;
    while used != 0 {
        let index = used.trailing_zeros() as i32;
        let vec_index = index / 4;
        used &= !(1u128 << index);

        // Passthrough attributes are not initialized.
        if usage.passthrough_attributes & 1i32.wrapping_shl(vec_index as u32) != 0 {
            continue;
        }
        initialize_output_component(context, vec_index, index & 3, false);
    }

    if let Some(per_patch) = &usage.next_used_input_attributes_per_patch {
        let mut locations: Vec<i32> = per_patch.iter().copied().collect();
        locations.sort_unstable();
        for location in locations {
            initialize_output(context, location, true);
        }
    }

    if usage.next_uses_fixed_func_attributes {
        let start = if accessor.query_host_supports_layer_vertex_tessellation() {
            0
        } else {
            1
        };
        for i in start..start + 5 + attribute_consts::TEX_COORD_COUNT {
            let index = usage.free_user_attribute(true, i);
            if index < 0 {
                break;
            }
            initialize_output(context, index, false);
        }
    }
    Ok(())
}

/// 1 for w, else 0.
fn default_component(c: i32) -> F {
    F(if c == 3 { 1.0 } else { 0.0 })
}

fn initialize_vertex_outputs(context: &mut EmitterContext) {
    for c in 0..4 {
        let component = context.constant(c);
        context.store_io(
            StorageKind::Output,
            IoVariable::Position,
            None,
            &[component],
            default_component(c),
        );
    }
    if context.program.clip_distances_written != 0 {
        for i in 0..8 {
            let index = context.constant(i);
            context.store_io(
                StorageKind::Output,
                IoVariable::ClipDistance,
                None,
                &[index],
                F(0.0),
            );
        }
    }
}

fn initialize_output(context: &mut EmitterContext, location: i32, per_patch: bool) {
    for c in 0..4 {
        initialize_output_component(context, location, c, per_patch);
    }
}

fn initialize_output_component(
    context: &mut EmitterContext,
    location: i32,
    c: i32,
    per_patch: bool,
) {
    let storage_kind = if per_patch {
        StorageKind::OutputPerPatch
    } else {
        StorageKind::Output
    };
    let per_invocation = context.tc.stage() == ShaderStage::TessellationControl && !per_patch;
    let invocation_id = |context: &mut EmitterContext| {
        context.load_io(StorageKind::Input, IoVariable::InvocationId, None, &[])
    };

    if context.tc.definitions.oa_indexing {
        let id = per_invocation.then(|| invocation_id(context));
        let index = context.constant(location * 4 + c);
        context.store_io(
            storage_kind,
            IoVariable::UserDefined,
            id,
            &[index],
            default_component(c),
        );
    } else if per_invocation {
        let id = invocation_id(context);
        let location = context.constant(location);
        let component = context.constant(c);
        context.store_io(
            storage_kind,
            IoVariable::UserDefined,
            None,
            &[location, id, component],
            default_component(c),
        );
    } else {
        let location = context.constant(location);
        let component = context.constant(c);
        context.store_io(
            storage_kind,
            IoVariable::UserDefined,
            None,
            &[location, component],
            default_component(c),
        );
    }
}

/// A write waiting for its scoreboard barrier.
#[derive(Clone, Copy)]
struct Pending {
    register: Register,
    value: OperandId,
    guard: Option<OperandId>,
}

/// The shadow registers: how many were handed out, and the free ones.
#[derive(Default)]
struct Shadows {
    count: i32,
    free: Vec<i32>,
}

impl Shadows {
    fn take(&mut self) -> Result<i32> {
        if let Some(index) = self.free.pop() {
            return Ok(index);
        }
        if self.count == register_consts::SHADOWS_COUNT {
            fail!("Ampere: more deferred register writes pending at once than shadow registers");
        }
        self.count += 1;
        Ok(self.count - 1)
    }

    fn release(&mut self, context: &EmitterContext, operand: OperandId) {
        self.free.push(context.ir[operand].register().index);
    }
}

type Barriers = [Vec<Pending>; 7];

fn commit(context: &mut EmitterContext, pending: &mut Vec<Pending>, shadows: &mut Shadows) {
    for write in std::mem::take(pending) {
        if let Some(guard) = write.guard {
            let skip = context.label();
            let taken = context.icompare_not_equal(guard, C(0));
            context.branch_if_false(skip, taken);
            context.copy_to(write.register, write.value);
            context.mark_label(skip);
            shadows.release(context, guard);
        } else {
            context.copy_to(write.register, write.value);
        }
        shadows.release(context, write.value);
    }
}

// The guard is bits 12..15 (a uniform predicate on the uniform datapath); BRA evaluates its guard with its condition itself.
// An instruction that sets a write barrier (bits 110..113; 7 = none) writes its registers when the result arrives, and later
// instructions that do not wait on that barrier (bits 116..122) read the old values. Its writes go to shadows, copied to the registers
// before the first instruction that waits, at DEPBAR, and at the end of the block.
fn emit_ops_ampere(context: &mut EmitterContext, block: &Block) -> Result<()> {
    let mut pending: Barriers = Default::default();
    let mut shadows = Shadows::default();
    let debug = context.tc.flags.has_flag(TranslationFlags::DebugMode);

    for (op_index, &op) in block.op_codes.iter().enumerate() {
        let a = op.ampere();
        let wait = a.bits(116, 122);
        let write_barrier = a.bits(110, 113) as usize;
        let is_bra = op.props.has(InstProps::BRA);

        for (b, list) in pending.iter_mut().enumerate().take(6) {
            if wait & (1 << b) != 0 {
                commit(context, list, &mut shadows);
            }
        }
        if a.opcode() == 0x91a || is_bra {
            for list in &mut pending {
                commit(context, list, &mut shadows);
            }
        }

        if debug {
            let comment = context.ir.new_comment(format!(
                "0x{:06X}: 0x{:016X}{:016X} {}",
                op.address,
                op.hi,
                op.lo,
                op.name.name()
            ));
            context.add_op(comment);
        }

        if a.pred() == register_consts::PREDICATE_TRUE_INDEX && a.pred_inv() {
            continue;
        }

        let op_start = context.operations_count();
        let mut pred_skip = None;
        let mut guard_pred = None;

        if a.pred() != register_consts::PREDICATE_TRUE_INDEX && a.opcode() != opcodes::BRA {
            // The next block only when nothing waits for the end of this one's commits.
            let to_next = op_index == block.op_codes.len() - 1
                && block.has_next()
                && write_barrier >= 6
                && pending.iter().all(Vec::is_empty);
            let label = if to_next {
                let Some(&next) = block.successors.first() else {
                    fail!("the block at 0x{:x} has no successor", block.address);
                };
                let function = &context.program.functions[context.curr_function];
                context.get_label(function.block(next).address)
            } else {
                let label = context.label();
                pred_skip = Some(label);
                label
            };

            let kind = if has_uniform_guard(a.opcode()) {
                RegisterType::UniformPredicate
            } else {
                RegisterType::Predicate
            };
            let pred = context.register(a.pred(), kind);
            guard_pred = Some(pred);

            if a.pred_inv() {
                context.branch_if_true(label, pred);
            } else {
                context.branch_if_false(label, pred);
            }
        }

        context.curr_op = op;

        if let Some(emitter) = op.emitter {
            match emit(context, op, emitter) {
                Err(e) if context.tc.skip_unsupported && e.0.starts_with("unsupported: ") => {
                    context.tc.skipped.push(op.address);
                }
                result => result?,
            }
        }

        if let Some(label) = pred_skip {
            context.mark_label(label);
        }

        if write_barrier < 6 && !is_bra {
            let guard = guard_pred.map(|pred| (pred, a.pred_inv()));
            defer_ampere_writes(
                context,
                op_start,
                &mut pending,
                write_barrier,
                &mut shadows,
                guard,
            )?;
        }
    }

    for list in &mut pending {
        commit(context, list, &mut shadows);
    }
    Ok(())
}

/// The registers written by the operations from `op_start` on become shadow registers (every use in the range too), each first set to
/// the register's value.
fn defer_ampere_writes(
    context: &mut EmitterContext,
    op_start: usize,
    pending: &mut Barriers,
    barrier: usize,
    shadows: &mut Shadows,
    guard: Option<(OperandId, bool)>,
) -> Result<()> {
    let end = context.operations_count();
    // The C#'s dictionary, never removed from: insertion order.
    let mut locals: Vec<(Register, OperandId)> = Vec::new();
    let mut seen = HashSet::new();

    for i in op_start..end {
        let op = context.get_operation(i);
        for d in 0..context.ir[op].dests_count() {
            let Some(dest) = context.ir[op].get_dest(d) else {
                continue;
            };
            if context.ir[dest].kind() != OperandType::Register {
                continue;
            }
            let register = context.ir[dest].register();
            if seen.insert((register.index, register.kind.value())) {
                let index = shadows.take()?;
                let local = context.register(index, RegisterType::Shadow);
                locals.push((register, local));
            }
        }
    }

    if locals.is_empty() {
        return Ok(());
    }

    let local_of = |context: &EmitterContext, operand: Option<OperandId>| {
        let operand = operand?;
        if context.ir[operand].kind() != OperandType::Register {
            return None;
        }
        let register = context.ir[operand].register();
        locals.iter().find(|l| l.0 == register).map(|l| l.1)
    };

    for i in op_start..end {
        let op = context.get_operation(i);
        for d in 0..context.ir[op].dests_count() {
            if let Some(local) = local_of(context, context.ir[op].get_dest(d)) {
                context.ir.set_dest(op, d, Some(local))?;
            }
        }
        for s in 0..context.ir[op].sources_count() {
            if let Some(local) = local_of(context, context.ir[op].get_source(s)) {
                context.ir.set_source(op, s, Some(local))?;
            }
        }
    }

    let mut at = op_start;
    for &(register, local) in &locals {
        let current = context.arg(register);
        let copy = context
            .ir
            .new_op(Instruction::Copy, Some(local), &[current]);
        context.insert_operation(at, copy);
        at += 1;

        let mut kept = None;
        if let Some((guard_pred, guard_inv)) = guard {
            // The guard as it is at issue, as a nonzero word, not 1: a denormal could be flushed.
            let index = shadows.take()?;
            let shadow = context.register(index, RegisterType::Shadow);
            let if_true = context.constant(if guard_inv { 0 } else { 0x3f80_0000 });
            let if_false = context.constant(if guard_inv { 0x3f80_0000 } else { 0 });
            let select = context.ir.new_op(
                Instruction::ConditionalSelect,
                Some(shadow),
                &[guard_pred, if_true, if_false],
            );
            context.insert_operation(at, select);
            at += 1;
            kept = Some(shadow);
        } else {
            // Written again before the earlier deferred write landed: the later write wins. A guarded later write may not happen.
            for list in pending.iter_mut() {
                for write in list.iter().filter(|w| w.register == register) {
                    shadows.release(context, write.value);
                    if let Some(guard) = write.guard {
                        shadows.release(context, guard);
                    }
                }
                list.retain(|w| w.register != register);
            }
        }

        pending[barrier].push(Pending {
            register,
            value: local,
            guard: kept,
        });
    }
    Ok(())
}
