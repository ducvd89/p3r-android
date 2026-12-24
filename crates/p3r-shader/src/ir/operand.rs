//! `Operand` and `OperandHelper`.

use super::{Ir, OpId, OperandId};
use crate::net_map::NetSet;
use crate::types::{OperandType, Register, RegisterType, ir_consts};

const CBUF_SLOT_BITS: u32 = 5;
const CBUF_SLOT_LSB: u32 = 32 - CBUF_SLOT_BITS;
const CBUF_SLOT_MASK: i32 = (1 << CBUF_SLOT_BITS) - 1;

pub struct Operand {
    kind: OperandType,
    value: i32,
    /// `AsgOp`.
    pub asg_op: Option<OpId>,
    // `UseOps`; allocated on the first use, as most operands are constants and registers.
    uses: Option<Box<NetSet<OpId>>>,
}

impl Operand {
    /// `Type`.
    pub fn kind(&self) -> OperandType {
        self.kind
    }

    pub fn value(&self) -> i32 {
        self.value
    }

    pub fn is_local(&self) -> bool {
        self.kind == OperandType::LocalVariable
    }

    pub fn cbuf_slot(&self) -> i32 {
        (self.value >> CBUF_SLOT_LSB) & CBUF_SLOT_MASK
    }

    pub fn cbuf_offset(&self) -> i32 {
        self.value & !(CBUF_SLOT_MASK << CBUF_SLOT_LSB)
    }

    /// `GetRegister`. Only for a register operand; another one reads as a flag or whatever its bits say, as in the C#.
    pub fn register(&self) -> Register {
        let kind = RegisterType::from_value(self.value >> 24).unwrap_or(RegisterType::Flag);
        Register::new(self.value & 0xff_ffff, kind)
    }

    pub fn as_float(&self) -> f32 {
        f32::from_bits(self.value as u32)
    }

    pub fn use_count(&self) -> usize {
        self.uses.as_ref().map_or(0, |u| u.len())
    }

    /// `UseOps.Contains`.
    pub fn is_used_by(&self, op: OpId) -> bool {
        self.uses.as_ref().is_some_and(|u| u.contains(&op))
    }

    /// `UseOps` in the C#'s enumeration order.
    pub fn use_ops(&self) -> impl Iterator<Item = OpId> + '_ {
        self.uses.iter().flat_map(|u| u.iter().copied())
    }
}

impl Ir {
    pub fn new_operand(&mut self, kind: OperandType, value: i32) -> OperandId {
        let id = OperandId::next(self.operands.len());
        self.operands.push(Operand {
            kind,
            value,
            asg_op: None,
            uses: None,
        });
        id
    }

    pub fn argument(&mut self, value: i32) -> OperandId {
        self.new_operand(OperandType::Argument, value)
    }

    pub fn cbuf(&mut self, slot: i32, offset: i32) -> OperandId {
        self.new_operand(
            OperandType::ConstantBuffer,
            (slot << CBUF_SLOT_LSB) | offset,
        )
    }

    /// `Const`.
    pub fn constant(&mut self, value: i32) -> OperandId {
        self.new_operand(OperandType::Constant, value)
    }

    pub fn const_f(&mut self, value: f32) -> OperandId {
        self.constant(value.to_bits() as i32)
    }

    pub fn label(&mut self) -> OperandId {
        self.new_operand(OperandType::Label, 0)
    }

    pub fn local(&mut self) -> OperandId {
        self.new_operand(OperandType::LocalVariable, 0)
    }

    pub fn undef(&mut self) -> OperandId {
        self.new_operand(OperandType::Undefined, 0)
    }

    /// `Register(index, type)`: the zero registers and true predicates come out as constants.
    pub fn register(&mut self, index: i32, kind: RegisterType) -> OperandId {
        self.register_of(Register::new(index, kind))
    }

    pub fn register_of(&mut self, register: Register) -> OperandId {
        if register.is_rz() || register.is_urz() {
            return self.constant(0);
        }
        if register.is_pt() || register.is_upt() {
            return self.constant(ir_consts::TRUE);
        }
        let value = (register.kind.value() << 24) | register.index;
        self.new_operand(OperandType::Register, value)
    }

    /// `operand.UseOps.Add(op)`.
    pub fn add_use(&mut self, operand: OperandId, op: OpId) -> bool {
        self[operand]
            .uses
            .get_or_insert_with(Default::default)
            .insert(op)
    }

    /// `operand.UseOps.Remove(op)`: false when it was not there.
    pub fn remove_use(&mut self, operand: OperandId, op: OpId) -> bool {
        self[operand].uses.as_mut().is_some_and(|u| u.remove(&op))
    }

    /// `UseOps.ToArray()`.
    pub fn uses(&self, operand: OperandId) -> Vec<OpId> {
        self[operand].use_ops().collect()
    }

    pub(super) fn add_use_if_local(&mut self, operand: OperandId, op: OpId) {
        if self[operand].is_local() {
            self.add_use(operand, op);
        }
    }

    pub(super) fn remove_use_if_local(&mut self, operand: OperandId, op: OpId) {
        if self[operand].is_local() {
            self.remove_use(operand, op);
        }
    }

    pub(super) fn set_asg_op_if_local(&mut self, operand: OperandId, op: Option<OpId>) {
        if self[operand].is_local() {
            self[operand].asg_op = op;
        }
    }
}
