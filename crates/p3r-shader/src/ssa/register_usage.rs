//! `Translation/RegisterUsage.cs`: what a function reads and writes of the registers, turned into its arguments.

use crate::error::{Error, Result, fail};
use crate::ir::{BlockId, ControlFlowGraph, Ir, OpId};
use crate::types::{Instruction, OperandType, Register, RegisterType};

const GPR_MASKS: usize = 4;
const PRED_MASKS: usize = 1;
const FLAG_MASKS: usize = 1;
const UNIFORM_MASKS: usize = 2;
const TOTAL_MASKS: usize = GPR_MASKS + PRED_MASKS + FLAG_MASKS + UNIFORM_MASKS;

/// GPRs 0..3, predicates, flags, uniforms, uniform predicates.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
struct RegisterMask([u64; TOTAL_MASKS]);

impl RegisterMask {
    fn zip(self, other: Self, f: impl Fn(u64, u64) -> u64) -> Self {
        Self(std::array::from_fn(|i| f(self.0[i], other.0[i])))
    }
    fn and(self, o: Self) -> Self {
        self.zip(o, |a, b| a & b)
    }
    fn or(self, o: Self) -> Self {
        self.zip(o, |a, b| a | b)
    }
    fn and_not(self, o: Self) -> Self {
        self.zip(o, |a, b| a & !b)
    }
}

#[derive(Debug, Clone, Default)]
pub struct FunctionRegisterUsage {
    pub in_arguments: Vec<Register>,
    pub out_arguments: Vec<Register>,
}

fn mask_of(register: Register) -> Result<RegisterMask> {
    let mut mask = RegisterMask::default();
    let bit = 1u64.wrapping_shl(register.index as u32);
    let at = match register.kind {
        RegisterType::Gpr => {
            let word = (register.index >> 6) as usize;
            if word >= GPR_MASKS {
                fail!("register out of range");
            }
            word
        }
        RegisterType::Predicate => GPR_MASKS,
        RegisterType::Flag => GPR_MASKS + PRED_MASKS,
        RegisterType::Uniform => GPR_MASKS + PRED_MASKS + FLAG_MASKS,
        RegisterType::UniformPredicate => GPR_MASKS + PRED_MASKS + FLAG_MASKS + 1,
        RegisterType::Shadow => return Ok(mask),
    };
    mask.0[at] = bit;
    Ok(mask)
}

fn type_and_base_index(i: usize) -> (RegisterType, i32) {
    if i < GPR_MASKS {
        (RegisterType::Gpr, i as i32 * 64)
    } else if i == GPR_MASKS {
        (RegisterType::Predicate, 0)
    } else if i == GPR_MASKS + PRED_MASKS {
        (RegisterType::Flag, 0)
    } else if i == GPR_MASKS + PRED_MASKS + FLAG_MASKS {
        (RegisterType::Uniform, 0)
    } else {
        (RegisterType::UniformPredicate, 0)
    }
}

fn slot_of(ir: &Ir, block: BlockId, len: usize) -> Result<usize> {
    usize::try_from(ir[block].index)
        .ok()
        .filter(|&i| i < len)
        .ok_or_else(|| Error("block index out of range".into()))
}

/// `Exchange`: stores the value and says whether it differs.
fn exchange(masks: &mut [RegisterMask], index: usize, value: RegisterMask) -> bool {
    std::mem::replace(&mut masks[index], value) != value
}

fn ends_with_return(ir: &Ir, block: BlockId) -> bool {
    ir[block]
        .last()
        .is_some_and(|op| !ir[op].is_phi() && ir[op].inst() == Instruction::Return)
}

pub fn run_pass(ir: &mut Ir, cfg: &ControlFlowGraph) -> Result<FunctionRegisterUsage> {
    let count = cfg.blocks.len();
    let mut local_inputs = vec![RegisterMask::default(); count];
    let mut local_outputs = vec![RegisterMask::default(); count];

    // What each block reads before writing, and writes.
    for &block in &cfg.blocks {
        let slot = slot_of(ir, block, count)?;
        for op in ir.ops(block) {
            for index in 0..ir[op].sources_count() {
                let source = ir[op].src(index)?;
                if ir[source].kind() != OperandType::Register {
                    continue;
                }
                let mask = mask_of(ir[source].register())?;
                local_inputs[slot] = local_inputs[slot].or(mask.and_not(local_outputs[slot]));
            }
            for index in 0..ir[op].dests_count() {
                if let Some(dest) = ir[op].get_dest(index)
                    && ir[dest].kind() == OperandType::Register
                {
                    local_outputs[slot] = local_outputs[slot].or(mask_of(ir[dest].register())?);
                }
            }
        }
    }

    // Across blocks.
    let mut global_cmn_outputs = vec![RegisterMask::default(); count];
    let mut global_inputs = vec![RegisterMask::default(); count];
    let mut global_outputs = vec![RegisterMask::default(); count];
    let mut all_outputs = RegisterMask::default();
    // The C# leaves the uniform words empty here.
    let mut all_cmn_outputs = RegisterMask([!0, !0, !0, !0, !0, !0, 0, 0]);
    let mut first_pass = true;

    loop {
        let mut modified = false;

        for &block in cfg.post_order_blocks.iter().rev() {
            let slot = slot_of(ir, block, count)?;
            if !ir[block].predecessors.is_empty() {
                let first = slot_of(ir, ir[block].predecessors[0], count)?;
                let mut cmn_outputs = local_outputs[first].or(global_cmn_outputs[first]);
                let mut outputs = global_outputs[first];
                for p in 1..ir[block].predecessors.len() {
                    let predecessor = slot_of(ir, ir[block].predecessors[p], count)?;
                    cmn_outputs = cmn_outputs
                        .and(local_outputs[predecessor].or(global_cmn_outputs[predecessor]));
                    outputs = outputs.or(global_outputs[predecessor]);
                }
                global_inputs[slot] = global_inputs[slot].or(outputs.and_not(cmn_outputs));
                if !first_pass {
                    cmn_outputs = cmn_outputs.and(global_cmn_outputs[slot]);
                }
                if ends_with_return(ir, block) {
                    all_cmn_outputs = all_cmn_outputs.and(cmn_outputs.or(local_outputs[slot]));
                }
                if exchange(&mut global_cmn_outputs, slot, cmn_outputs) {
                    modified = true;
                }
                outputs = outputs.or(local_outputs[slot]);
                let value = global_outputs[slot].or(outputs);
                if exchange(&mut global_outputs, slot, value) {
                    all_outputs = all_outputs.or(outputs);
                    modified = true;
                }
            } else if exchange(&mut global_outputs, slot, local_outputs[slot]) {
                all_outputs = all_outputs.or(local_outputs[slot]);
                modified = true;
            }
        }

        for &block in &cfg.post_order_blocks {
            let slot = slot_of(ir, block, count)?;
            let mut inputs = local_inputs[slot];
            if let Some(next) = ir[block].next() {
                inputs = inputs.or(global_inputs[slot_of(ir, next, count)?]);
            }
            if let Some(branch) = ir[block].branch() {
                inputs = inputs.or(global_inputs[slot_of(ir, branch, count)?]);
            }
            inputs = inputs.and_not(global_cmn_outputs[slot]);
            let value = global_inputs[slot].or(inputs);
            if exchange(&mut global_inputs, slot, value) {
                modified = true;
            }
        }

        first_pass = false;
        if !modified {
            break;
        }
    }

    // The loads and stores of the arguments.
    let mut usage = FunctionRegisterUsage::default();
    for &block in &cfg.blocks {
        let slot = slot_of(ir, block, count)?;
        // The only block without predecessors is the entry.
        if ir[block].predecessors.is_empty() {
            let inputs = global_inputs[slot].or(all_outputs.and_not(all_cmn_outputs));
            load_locals(ir, block, inputs, &mut usage.in_arguments);
        }
        if ends_with_return(ir, block) {
            let in_count = usage.in_arguments.len();
            store_locals(ir, block, all_outputs, in_count, &mut usage.out_arguments)?;
        }
    }
    Ok(usage)
}

fn registers(masks: RegisterMask) -> impl Iterator<Item = Register> {
    (0..TOTAL_MASKS).flat_map(move |i| {
        let (kind, base) = type_and_base_index(i);
        let mask = masks.0[i];
        (0..64)
            .filter(move |bit| mask & (1u64 << bit) != 0)
            .map(move |bit| Register::new(base + bit, kind))
    })
}

fn load_locals(ir: &mut Ir, block: BlockId, masks: RegisterMask, in_arguments: &mut Vec<Register>) {
    let fill = in_arguments.is_empty();
    let mut node: Option<OpId> = None;
    for (arg_index, register) in registers(masks).enumerate() {
        if fill {
            in_arguments.push(register);
        }
        let dest = ir.register_of(register);
        let source = ir.argument(arg_index as i32);
        let op = ir.new_op(Instruction::Copy, Some(dest), &[source]);
        node = Some(match node {
            None => ir.add_first(block, op),
            Some(node) => ir.add_after(node, op),
        });
    }
}

fn store_locals(
    ir: &mut Ir,
    block: BlockId,
    masks: RegisterMask,
    in_arguments_count: usize,
    out_arguments: &mut Vec<Register>,
) -> Result<()> {
    let fill = out_arguments.is_empty();
    let mut node: Option<OpId> = None;
    for (arg_index, register) in (in_arguments_count..).zip(registers(masks)) {
        if fill {
            out_arguments.push(register);
        }
        let dest = ir.argument(arg_index as i32);
        let source = ir.register_of(register);
        let op = ir.new_op(Instruction::Copy, Some(dest), &[source]);
        node = Some(match node {
            None => {
                let Some(last) = ir[block].last() else {
                    fail!("an empty return block");
                };
                ir.add_before(last, op)
            }
            Some(node) => ir.add_after(node, op),
        });
    }
    Ok(())
}

pub fn fixup_calls(
    ir: &mut Ir,
    blocks: &[BlockId],
    frus: &[Option<FunctionRegisterUsage>],
) -> Result<()> {
    for &block in blocks {
        for op in ir.ops(block) {
            if ir[op].is_phi() || ir[op].inst() != Instruction::Call {
                continue;
            }
            let function = ir[op].src(0)?;
            let fru = usize::try_from(ir[function].value())
                .ok()
                .and_then(|i| frus.get(i))
                .and_then(Option::as_ref);
            let Some(fru) = fru else {
                fail!("a call of an unknown function");
            };
            let in_regs: Vec<_> = fru
                .in_arguments
                .iter()
                .map(|&r| ir.register_of(r))
                .collect();
            ir.append_sources(op, &in_regs);
            // The first destination stays null.
            let mut out_regs = vec![None];
            for &r in &fru.out_arguments {
                out_regs.push(Some(ir.register_of(r)));
            }
            ir.append_dests(op, &out_regs);
        }
    }
    Ok(())
}
