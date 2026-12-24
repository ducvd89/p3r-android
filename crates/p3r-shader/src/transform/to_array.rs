//! `BindlessToArray.RunPass`: a handle loaded from the handle table at a computed index becomes an indexed access. (`RunPassOgl` is
//! for OpenGL.)

use crate::accessor::Accessor;
use crate::error::{Result, fail};
use crate::ir::{BlockId, Ir, OpId, OperandId};
use crate::opt::bindless::utils::{asg_operation, find_last_operation};
use crate::resources::ResourceManager;
use crate::types::{
    Instruction, OperandType, StorageKind, TextureFlags, TextureHandleType, texture_handle,
};

const NVN_TEXTURE_BUFFER_INDEX: i32 = 2;
/// 1 and 0 elements are not considered arrays.
pub const MINIMUM_ARRAY_LENGTH: i32 = 2;
/// The records one array of handles read by record reaches.
const RECORD_ARRAY_LENGTH: i32 = 256;

pub fn run_pass(
    ir: &mut Ir,
    block: BlockId,
    resource_manager: &mut ResourceManager,
    accessor: &Accessor,
) -> Result<()> {
    let mut node = ir[block].first();
    while let Some(op) = node {
        convert(ir, block, op, resource_manager, accessor)?;
        node = ir[op].next();
    }
    Ok(())
}

fn constant(ir: &Ir, operand: OperandId) -> Option<i32> {
    (ir[operand].kind() == OperandType::Constant).then(|| ir[operand].value())
}

fn convert(
    ir: &mut Ir,
    block: BlockId,
    node: OpId,
    rm: &mut ResourceManager,
    accessor: &Accessor,
) -> Result<()> {
    let Some(&tex) = ir[node].texture() else {
        return Ok(());
    };
    if !tex.flags.intersects(TextureFlags::Bindless) {
        return Ok(());
    }
    let handle = find_last_operation(ir, ir[node].src(0)?, block, true)?;
    let Some(mut handle_op) = asg_operation(ir, handle) else {
        return Ok(());
    };

    let mut secondary = None;
    if ir[handle_op].inst() == Instruction::BitwiseOr {
        let src0 = find_last_operation(ir, ir[handle_op].src(0)?, block, true)?;
        let src1 = find_last_operation(ir, ir[handle_op].src(1)?, block, true)?;
        let (op0, op1) = (asg_operation(ir, src0), asg_operation(ir, src1));
        let is_cbuf = |id: OperandId| ir[id].kind() == OperandType::ConstantBuffer;
        if let (true, Some(op1)) = (is_cbuf(src0), op1) {
            handle_op = op1;
            secondary = Some((ir[src0].cbuf_slot(), ir[src0].cbuf_offset()));
        } else if let (Some(op0), true) = (op0, is_cbuf(src1)) {
            handle_op = op0;
            secondary = Some((ir[src1].cbuf_slot(), ir[src1].cbuf_offset()));
        }
    }

    if ir[handle_op].inst() != Instruction::Load
        || ir[handle_op].storage_kind != StorageKind::ConstantBuffer
        || ir[handle_op].sources_count() != 4
    {
        return Ok(());
    }
    let Some(binding) = constant(ir, ir[handle_op].src(0)?) else {
        return Ok(());
    };
    let Some(mut table_slot) = rm.try_get_constant_buffer_slot(binding) else {
        return Ok(());
    };
    // Field 0.
    if constant(ir, ir[handle_op].src(1)?) != Some(0) {
        return Ok(());
    }
    let vec_index = ir[handle_op].src(2)?;
    let elem_index = ir[handle_op].src(3)?;
    if !ir[vec_index].is_local() || !ir[elem_index].is_local() {
        return Ok(());
    }

    let layout = (table_slot == 0)
        .then(|| accessor.query_ampere_compute_c0_layout())
        .flatten();
    // NVN2 compute's indexed sampled-texture handles are in its own c0: the array is the c2 table.
    let native_compute = layout.filter(|_| !ir[node].inst().is_image());
    if native_compute.is_some() {
        table_slot = NVN_TEXTURE_BUFFER_INDEX;
    }

    let (cbuf_slot, handle_index) = match secondary {
        Some((slot, offset)) => (
            texture_handle::pack_slots(table_slot, slot),
            texture_handle::pack_offsets(0, offset, TextureHandleType::SeparateSamplerHandle),
        ),
        None => (table_slot, 0),
    };
    let length =
        MINIMUM_ARRAY_LENGTH.max(accessor.query_texture_array_length_from_buffer(table_slot));

    if native_compute.is_none() && secondary.is_none() {
        // Handles in the records of a table: the array is indexed by record.
        if let Some((address, offset)) = try_array_base(ir, vec_index)?
            && let Some(shift) = asg_operation(ir, address)
            && ir[shift].inst() == Instruction::ShiftLeft
            && let Some(bits) = constant(ir, ir[shift].src(1)?)
            && (4..=15).contains(&bits)
            && offset / 4 <= 0x3fff
        {
            let record_words = (1 << bits) / 4;
            turn_into_array(
                ir,
                rm,
                node,
                cbuf_slot,
                texture_handle::pack_offsets(
                    offset / 4,
                    record_words,
                    TextureHandleType::CombinedSamplerRecords,
                ),
                RECORD_ARRAY_LENGTH,
            )?;
            let record = ir[shift].src(0)?;
            let minimum = push(ir, node, Instruction::MinimumU32, |ir| {
                vec![record, ir.constant(RECORD_ARRAY_LENGTH - 1)]
            });
            ir.set_source(node, 0, Some(minimum))?;
            return Ok(());
        }
        // Handles past a constant base beyond the array's length: the array starts at the base.
        if let Some((table_index, offset)) = try_array_base(ir, vec_index)?
            && offset / 8 >= length
        {
            turn_into_array(ir, rm, node, cbuf_slot, offset / 4, length)?;
            let element = ir.local();
            let element_min = ir.local();
            let three = ir.constant(3);
            let shift = ir.new_op(
                Instruction::ShiftRightU32,
                Some(element),
                &[table_index, three],
            );
            ir.add_before(node, shift);
            let last = ir.constant(length - 1);
            let minimum = ir.new_op(Instruction::MinimumU32, Some(element_min), &[element, last]);
            ir.add_before(node, minimum);
            ir.set_source(node, 0, Some(element_min))?;
            return Ok(());
        }
    }

    turn_into_array(ir, rm, node, cbuf_slot, handle_index, length)?;

    let shifted_vec = push(ir, node, Instruction::ShiftLeft, |ir| {
        vec![vec_index, ir.constant(1)]
    });
    let shifted_elem = push(ir, node, Instruction::ShiftRightU32, |ir| {
        vec![elem_index, ir.constant(1)]
    });
    let mut index = push(ir, node, Instruction::Add, |_| {
        vec![shifted_vec, shifted_elem]
    });

    if let Some(layout) = native_compute {
        // As AMapC0: push blocks, then 16-byte uniform/storage descriptors, then 8-byte combined and separate texture handles.
        // The C# reads a second push block only from a layout longer than the job's 7 numbers.
        let push0 = (layout[4] + 15) & !15;
        let combined_base = 0x10 + push0 + 0x10 * (layout[0] + layout[1]);
        let separate_base = combined_base + 8 * layout[2];
        let combined = push(ir, node, Instruction::Add, |ir| {
            vec![index, ir.constant((0x20 - combined_base) / 8)]
        });
        let separate = push(ir, node, Instruction::Add, |ir| {
            vec![index, ir.constant((0x168 - separate_base) / 8)]
        });
        let before = push(ir, node, Instruction::CompareLessU32, |ir| {
            vec![index, ir.constant(separate_base / 8)]
        });
        index = push(ir, node, Instruction::ConditionalSelect, |_| {
            vec![before, combined, separate]
        });
    }
    let minimum = push(ir, node, Instruction::MinimumU32, |ir| {
        vec![index, ir.constant(length - 1)]
    });
    ir.set_source(node, 0, Some(minimum))
}

/// A new operation before `node` with a new local as its result.
fn push(
    ir: &mut Ir,
    node: OpId,
    inst: Instruction,
    sources: impl FnOnce(&mut Ir) -> Vec<OperandId>,
) -> OperandId {
    let sources = sources(ir);
    let dest = ir.local();
    let op = ir.new_op(inst, Some(dest), &sources);
    ir.add_before(node, op);
    dest
}

/// The vector index of a constant buffer load whose address is (index + a constant byte offset) >> 2 >> 2.
fn try_array_base(ir: &Ir, vec_index: OperandId) -> Result<Option<(OperandId, i32)>> {
    fn shift_by_2(ir: &Ir, operand: OperandId) -> Result<Option<OperandId>> {
        if let Some(op) = asg_operation(ir, operand)
            && ir[op].inst() == Instruction::ShiftRightU32
            && constant(ir, ir[op].src(1)?) == Some(2)
        {
            return Ok(Some(ir[op].src(0)?));
        }
        Ok(None)
    }
    let Some(mut word) = shift_by_2(ir, vec_index)? else {
        return Ok(None);
    };
    if let Some(plus) = asg_operation(ir, word)
        && ir[plus].inst() == Instruction::Add
        && constant(ir, ir[plus].src(1)?) == Some(0)
    {
        word = ir[plus].src(0)?;
    }
    let Some(address) = shift_by_2(ir, word)? else {
        return Ok(None);
    };
    let Some(add) = asg_operation(ir, address) else {
        return Ok(None);
    };
    if ir[add].inst() != Instruction::Add {
        return Ok(None);
    }
    let Some(offset) = constant(ir, ir[add].src(1)?) else {
        return Ok(None);
    };
    if offset > 0 && (offset & 7) == 0 {
        Ok(Some((ir[add].src(0)?, offset)))
    } else {
        Ok(None)
    }
}

fn turn_into_array(
    ir: &mut Ir,
    rm: &mut ResourceManager,
    node: OpId,
    cbuf_slot: i32,
    handle_index: i32,
    length: i32,
) -> Result<()> {
    let Some(&tex) = ir[node].texture() else {
        fail!("not a texture operation");
    };
    let pair = rm.get_texture_or_image_binding(
        ir[node].inst(),
        tex.sampler_type,
        tex.format,
        tex.flags & !TextureFlags::Bindless,
        cbuf_slot,
        handle_index,
        length,
        false,
    )?;
    ir.turn_into_array(node, pair, None)
}
