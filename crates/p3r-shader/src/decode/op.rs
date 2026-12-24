//! The fields of a 128-bit instruction (AmpereOp.cs) and registers.

/// Bit positions follow Mesa NAK's SM70 encoder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AmpereOp {
    pub lo: u64,
    pub hi: u64,
}

impl AmpereOp {
    pub fn new(lo: u64, hi: u64) -> Self {
        Self { lo, hi }
    }

    /// Bits [lo, hi), at most 64 wide.
    pub fn field(self, lo: u32, hi: u32) -> u64 {
        let v = (u128::from(self.hi) << 64) | u128::from(self.lo);
        let n = hi - lo;
        let mask = if n >= 64 {
            u128::from(u64::MAX)
        } else {
            (1u128 << n) - 1
        };
        ((v >> lo) & mask) as u64
    }

    pub fn bits(self, lo: u32, hi: u32) -> i32 {
        self.field(lo, hi) as i32
    }

    pub fn bit(self, n: u32) -> bool {
        self.field(n, n + 1) != 0
    }

    pub fn signed_field(self, lo: u32, hi: u32) -> i64 {
        let n = hi - lo;
        ((self.field(lo, hi) << (64 - n)) as i64) >> (64 - n)
    }

    pub fn opcode(self) -> u16 {
        (self.lo & 0xfff) as u16
    }

    /// ALU operand form: 1 R-R, 2 R-imm (C slot), 3 R-cbuf (C slot), 4 imm, 5 cbuf, 6 UR, 7 UR (C slot).
    pub fn form(self) -> i32 {
        self.bits(9, 12)
    }

    pub fn pred(self) -> i32 {
        self.bits(12, 15)
    }

    pub fn pred_inv(self) -> bool {
        self.bit(15)
    }

    pub fn rd(self) -> i32 {
        self.bits(16, 24)
    }

    pub fn ra(self) -> i32 {
        self.bits(24, 32)
    }

    pub fn rb(self) -> i32 {
        self.bits(32, 40)
    }

    pub fn rc(self) -> i32 {
        self.bits(64, 72)
    }

    pub fn imm32(self) -> u32 {
        (self.lo >> 32) as u32
    }

    /// Of branches: a signed word offset at 34..82, relative to the next instruction.
    pub fn branch_offset(self) -> i64 {
        self.signed_field(34, 82).wrapping_mul(4)
    }
}

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum RegisterType {
    Flag = 0,
    Gpr = 1,
    Predicate = 2,
    /// UR0-UR62 (UR63 reads as zero).
    Uniform = 3,
    /// UP0-UP6 (UP7 reads as true).
    UniformPredicate = 4,
    /// The frontend's deferred register writes, within one block.
    Shadow = 5,
}

pub mod register_consts {
    pub const GPRS_COUNT: i32 = 255;
    pub const PREDS_COUNT: i32 = 7;
    pub const FLAGS_COUNT: i32 = 4;
    pub const UNIFORMS_COUNT: i32 = 63;
    pub const UNIFORM_PREDS_COUNT: i32 = 7;
    pub const SHADOWS_COUNT: i32 = 256;
    pub const TOTAL_COUNT: i32 = GPRS_COUNT
        + PREDS_COUNT
        + FLAGS_COUNT
        + UNIFORMS_COUNT
        + UNIFORM_PREDS_COUNT
        + SHADOWS_COUNT;

    pub const REGISTER_ZERO_INDEX: i32 = GPRS_COUNT;
    pub const PREDICATE_TRUE_INDEX: i32 = PREDS_COUNT;
    pub const UNIFORM_ZERO_INDEX: i32 = UNIFORMS_COUNT;
    pub const UNIFORM_PREDICATE_TRUE_INDEX: i32 = UNIFORM_PREDS_COUNT;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub struct Register {
    pub index: i32,
    pub kind: RegisterType,
}

impl Register {
    pub fn new(index: i32, kind: RegisterType) -> Self {
        Self { index, kind }
    }

    pub fn is_rz(self) -> bool {
        self.kind == RegisterType::Gpr && self.index == register_consts::REGISTER_ZERO_INDEX
    }

    pub fn is_pt(self) -> bool {
        self.kind == RegisterType::Predicate && self.index == register_consts::PREDICATE_TRUE_INDEX
    }

    pub fn is_urz(self) -> bool {
        self.kind == RegisterType::Uniform && self.index == register_consts::UNIFORM_ZERO_INDEX
    }

    pub fn is_upt(self) -> bool {
        self.kind == RegisterType::UniformPredicate
            && self.index == register_consts::UNIFORM_PREDICATE_TRUE_INDEX
    }

    /// The C#'s `GetHashCode`.
    pub fn hash_code(self) -> i32 {
        i32::from(self.index as u16) | (i32::from(self.kind as u16) << 16)
    }
}
