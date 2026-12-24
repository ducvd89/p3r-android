//! Memory, attributes, interpolation, output: the non-texture part of `InstEmitAmpereMem.cs`. (Row T10.)

use super::common::*;
use super::context::{C, EmitterContext};
use super::enums::{AtomOp, AtomSize, IpaOp, LsSize, LsSize2};
use crate::decode::{AmpereOp, opcodes};
use crate::error::{Result, fail};
use crate::ir::OperandId;
use crate::types::{RegisterType, StorageKind, register_consts};

const RZ: i32 = register_consts::REGISTER_ZERO_INDEX;

/// IPA Rd, a[addr] (0x326) or a[URa + addr] (0x526): addr 64..72 in words, sample location 76..78, frequency 78..80.
pub fn a_ipa(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let addr = x.bits(64, 72) << 2;

    // At an offset (location 2): the offset word is in the second source register.
    let at = (x.bits(76, 78) == 2).then(|| context.register(x.bits(32, 40), RegisterType::Gpr));

    let idx_address = (x.opcode() == opcodes::IPA_IDX).then(|| {
        let ur = context.register(x.bits(24, 30), RegisterType::Uniform);
        context.iadd(ur, C(addr))
    });

    let ipa_op = if x.bits(78, 80) == 1 {
        IpaOp::Constant
    } else {
        IpaOp::Pass
    };
    emit_ipa(context, idx_address, addr, ipa_op, RZ, false, x.rd(), at)
}

/// OUT: Rd = the new output handle, Ra the old; 78..80 emit (1), cut (2) or both.
pub fn a_out(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let kind = x.bits(78, 80);
    if kind != 0 {
        emit_out(context, kind & 1 != 0, kind & 2 != 0);
    }
    if x.rd() < RZ {
        let dest = context.register(x.rd(), RegisterType::Gpr);
        let value = a_gpr(context, x.ra());
        context.copy_to(dest, value);
    }
    Ok(())
}

pub fn a_lepc(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    if x.rd() < RZ {
        let dest = context.register(x.rd(), RegisterType::Gpr);
        let address = context.curr_op.address as i32;
        context.copy_to(dest, C(address));
    }
    if x.rd() + 1 < RZ {
        let dest = context.register(x.rd() + 1, RegisterType::Gpr);
        context.copy_to(dest, C(0));
    }
    Ok(())
}

/// ALD Rd, a[Ra + addr], vtx: addr 40..50, count - 1 74..76, patch 76, physical 77, output 79.
pub fn a_ald(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    if !x.bit(77) && x.ra() != RZ {
        return Err(a_fail(
            context,
            "ALD with an offset register and an address",
        ));
    }
    emit_ald(
        context,
        x.rd(),
        x.ra(),
        x.rb(),
        x.bits(40, 50),
        x.bits(74, 76),
        x.bit(76),
        x.bit(79),
        x.bit(77),
    )
}

/// AST a[Ra + addr], data (32..40), vtx (64..72).
pub fn a_ast(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    if !x.bit(77) && x.ra() != RZ {
        return Err(a_fail(
            context,
            "AST with an offset register and an address",
        ));
    }
    emit_ast(
        context,
        x.ra(),
        x.rb(),
        x.bits(40, 50),
        x.bits(74, 76),
        x.bit(76),
        x.bit(77),
    )
}

// ---- global memory

/// The 64-bit address of a global access: Ra plus a uniform register pair in the uniform form (bit 91), plus the signed offset.
fn a_global_address(
    context: &mut EmitterContext,
    x: AmpereOp,
    ra_pair_bit: u32,
    ur_lo: u32,
    extra_offset: i32,
    desc_bit: u32,
) -> (OperandId, OperandId) {
    let uniform_form = x.bit(91);
    let ra_pair = x.bit(if uniform_form { ra_pair_bit } else { 72 });
    let offset = (x.signed_field(40, 64) as i32).wrapping_add(extra_offset);

    let mut lo = context.register(x.ra(), RegisterType::Gpr);
    let mut hi = if ra_pair && x.ra() != RZ {
        context.register(x.ra() + 1, RegisterType::Gpr)
    } else {
        context.constant(0)
    };

    // desc[URb][Ra.64] (desc_bit): URb is a memory descriptor, not part of the address.
    if uniform_form && !x.bit(desc_bit) {
        let ur = x.bits(ur_lo, ur_lo + 6);
        if ur != register_consts::UNIFORM_ZERO_INDEX {
            let u_lo = context.register(ur, RegisterType::Uniform);
            let u_hi = if x.bit(72) {
                context.register(ur + 1, RegisterType::Uniform)
            } else {
                context.constant(0)
            };
            let sum = context.iadd(u_lo, lo);
            let below = context.icompare_less_unsigned(sum, u_lo);
            let carry = context.conditional_select(below, C(1), C(0));
            let high = context.iadd(u_hi, hi);
            hi = context.iadd(high, carry);
            lo = sum;
        }
    }

    if offset != 0 {
        let sum = context.iadd(lo, C(offset));
        let carry = if offset > 0 {
            let below = context.icompare_less_unsigned(sum, lo);
            context.conditional_select(below, C(1), C(0))
        } else {
            let above = context.icompare_greater_unsigned(sum, lo);
            context.conditional_select(above, C(-1), C(0))
        };
        hi = context.iadd(hi, carry);
        lo = sum;
    }

    (lo, hi)
}

/// LDG Rd, [Ra + UR + offset]: size 73..76; the uniform form (0x981) loads only where its predicate (64..67, stored as 7 - P;
/// 67 inverts) holds, and is zero elsewhere.
pub fn a_ldg(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let size = LsSize(x.bits(73, 76));
    let count = get_vector_count(size);
    let storage_kind = get_storage_kind(size);

    let mut pred = None;
    if x.opcode() == 0x981 {
        let p = 7 - x.bits(64, 67);
        if p != register_consts::PREDICATE_TRUE_INDEX || x.bit(67) {
            let pr = context.register(p, RegisterType::Predicate);
            pred = Some(context.bitwise_not_if(pr, x.bit(67)));
        }
    }

    // The address is read once, before any result is written: the destination may be the address register.
    let mut addresses = Vec::new();
    for index in 0..count {
        let (lo, hi) = a_global_address(context, x, 90, 32, index * 4, 76);
        let lo = context.copy(lo);
        let hi = context.copy(hi);
        addresses.push((lo, hi));
    }

    let mut lbl_skip = None;
    if let Some(pred) = pred {
        for index in 0..count {
            if x.rd() + index >= RZ {
                break;
            }
            let dest = context.register(x.rd() + index, RegisterType::Gpr);
            context.copy_to(dest, C(0));
        }
        let label = context.label();
        context.branch_if_false(label, pred);
        lbl_skip = Some(label);
    }

    // The words of one LDG.64 / LDG.128 are marked as one access.
    let vector = count > 1 && storage_kind == StorageKind::GlobalMemory && x.rd() + count <= RZ;
    let group = if vector {
        context.global_vector_groups += 1;
        context.global_vector_groups
    } else {
        0
    };

    for (index, &(lo, hi)) in (0..).zip(&addresses) {
        if x.rd() + index >= RZ {
            break;
        }
        let value = context.load(storage_kind, lo, hi);
        if vector && let Some(load) = context.ir[value].asg_op {
            let node = &mut context.ir[load];
            node.global_vector_count = count;
            node.global_vector_word = index;
            node.global_vector_group = group;
        }
        let dest = context.register(x.rd() + index, RegisterType::Gpr);
        context.copy_to(dest, value);
    }

    if let Some(label) = lbl_skip {
        context.mark_label(label);
    }
    Ok(())
}

/// STG [Ra + UR + offset], Rb: UR at 64 in the uniform form (0x986).
pub fn a_stg(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let size = LsSize(x.bits(73, 76));
    if size > LsSize::B128 {
        return Err(a_fail(context, format_args!("STG size {size}")));
    }
    let count = get_vector_count(size);
    let storage_kind = get_storage_kind(size);

    for index in 0..count {
        let value = if x.rb() + index >= RZ {
            context.constant(0)
        } else {
            context.register(x.rb() + index, RegisterType::Gpr)
        };
        let (lo, hi) = a_global_address(context, x, 90, 64, index * 4, 76);
        context.store(storage_kind, lo, hi, value);
    }
    Ok(())
}

/// Rb, or zero for RZ.
fn a_rb_or_zero(context: &mut EmitterContext, x: AmpereOp) -> OperandId {
    a_gpr(context, x.rb())
}

fn is_small_inc_dec(x: AmpereOp, op: AtomOp) -> bool {
    (op == AtomOp::Inc || op == AtomOp::Dec) && matches!(x.bits(73, 75), 0 | 1)
}

/// The new value of CUDA's atomicInc / atomicDec from the old one.
fn a_inc_dec_next(
    context: &mut EmitterContext,
    op: AtomOp,
    cur: OperandId,
    value: OperandId,
) -> OperandId {
    if op == AtomOp::Inc {
        let wrap = context.icompare_greater_or_equal_unsigned(cur, value);
        let next = context.iadd(cur, C(1));
        context.conditional_select(wrap, C(0), next)
    } else {
        let zero = context.icompare_equal(cur, C(0));
        let above = context.icompare_greater_unsigned(cur, value);
        let wrap = context.bitwise_or(zero, above);
        let next = context.iadd(cur, C(-1));
        context.conditional_select(wrap, value, next)
    }
}

/// INC / DEC on global memory, a compare-and-swap loop; the old value.
fn a_global_inc_dec(
    context: &mut EmitterContext,
    op: AtomOp,
    lo: OperandId,
    hi: OperandId,
    value: OperandId,
) -> OperandId {
    let again = context.label();
    context.mark_label(again);
    let cur = context.load(StorageKind::GlobalMemory, lo, hi);
    let next = a_inc_dec_next(context, op, cur, value);
    let prev = context.atomic_compare_and_swap(StorageKind::GlobalMemory, lo, hi, cur, next);
    let same = context.icompare_equal(prev, cur);
    context.branch_if_false(again, same);
    cur
}

/// ATOMG Rd, [Ra + UR + offset], Rb: operation 87..91; the uniform form keeps Ra's pair bit at 70.
pub fn a_atomg(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let (lo, hi) = a_global_address(context, x, 70, 64, 0, 71);
    let op = AtomOp(x.bits(87, 91));
    let value = a_rb_or_zero(context, x);

    let res = if is_small_inc_dec(x, op) {
        a_global_inc_dec(context, op, lo, hi, value)
    } else {
        let size = AtomSize(x.bits(73, 76));
        emit_atomic_op(context, StorageKind::GlobalMemory, op, size, lo, hi, value)
    };
    a_set(context, x, res, false);
    Ok(())
}

// ---- local and shared memory

/// A shared or local address register's stride, bits 78..79: it counts elements of 1, 4, 8 or 16 bytes.
fn a_stride(context: &mut EmitterContext, x: AmpereOp, ra: OperandId) -> OperandId {
    let stride = x.bits(78, 80);
    if stride == 0 {
        ra
    } else {
        context.shift_left(ra, C(stride + 1))
    }
}

/// The 32-bit address of a local / shared access: Ra by its stride, plus the uniform register (at `ur_lo` in the uniform form).
fn a_local_address(context: &mut EmitterContext, x: AmpereOp, ur_lo: u32) -> OperandId {
    let ra = context.register(x.ra(), RegisterType::Gpr);
    let mut addr = if x.ra() == RZ {
        context.constant(0)
    } else {
        a_stride(context, x, ra)
    };
    if x.bit(91) && x.bits(ur_lo, ur_lo + 6) != register_consts::UNIFORM_ZERO_INDEX {
        let ur = context.register(x.bits(ur_lo, ur_lo + 6), RegisterType::Uniform);
        addr = context.iadd(addr, ur);
    }
    addr
}

/// LDL / LDS Rd, [Ra + UR + offset]: UR at 32, size 73..76, offset 40..64.
pub fn a_ld_local_shared(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let kind = if x.opcode() == opcodes::LDL {
        StorageKind::LocalMemory
    } else {
        StorageKind::SharedMemory
    };
    let addr = a_local_address(context, x, 32);
    let size = LsSize2(x.bits(73, 76));
    emit_load(
        context,
        kind,
        size,
        addr,
        x.rd(),
        x.signed_field(40, 64) as i32,
    );
    Ok(())
}

/// STL / STS [Ra + UR + offset], Rb: UR at 64.
pub fn a_st_local_shared(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    let kind = if matches!(x.opcode(), 0x387 | 0x987) {
        StorageKind::LocalMemory
    } else {
        StorageKind::SharedMemory
    };
    let addr = a_local_address(context, x, 64);
    let size = LsSize2(x.bits(73, 76));
    emit_store(
        context,
        kind,
        size,
        addr,
        x.rb(),
        x.signed_field(40, 64) as i32,
    );
    Ok(())
}

/// ATOMS Rd, [Ra + offset], Rb: an atomic on shared memory.
pub fn a_atoms(context: &mut EmitterContext) -> Result<()> {
    let x = a_op(context);
    // 0xf8c, ATOMS.POPC.INC: an increment by 1 with no source register, the operation field 10.
    let one = x.opcode() == 0xf8c;
    let refused = if one {
        x.bits(87, 91) != 10 || !x.bit(91) || x.rd() != RZ
    } else {
        x.bit(91)
    };
    if refused {
        fail!("{}", a_fail(context, "ATOMS with a uniform register"));
    }

    let address = a_local_address(context, x, 64);
    let address = context.iadd(address, C(x.signed_field(40, 64) as i32));
    let offset = context.shift_right_u32(address, C(2));
    let id = context.resources.shared_memory_id();
    let id = context.constant(id);
    let size = AtomSize(x.bits(73, 76));

    if one {
        let value = context.constant(1);
        emit_atomic_op(
            context,
            StorageKind::SharedMemory,
            AtomOp::Add,
            size,
            id,
            offset,
            value,
        );
        return Ok(());
    }

    let value = a_rb_or_zero(context, x);
    let op = AtomOp(x.bits(87, 91));

    // INC and DEC: a compare-and-swap loop, Rd the old value.
    if is_small_inc_dec(x, op) {
        let again = context.label();
        context.mark_label(again);
        let cur = context.load(StorageKind::SharedMemory, id, offset);
        let next = a_inc_dec_next(context, op, cur, value);
        let prev =
            context.atomic_compare_and_swap(StorageKind::SharedMemory, id, offset, cur, next);
        let same = context.icompare_equal(prev, cur);
        context.branch_if_false(again, same);
        a_set(context, x, cur, false);
        return Ok(());
    }

    let res = emit_atomic_op(
        context,
        StorageKind::SharedMemory,
        op,
        size,
        id,
        offset,
        value,
    );
    a_set(context, x, res, false);
    Ok(())
}
