//! `EmitterContextInsts`: one method per IR instruction, with the C#'s names and argument order.
//!
//! Where the C# overloads a name, the second form has a suffix: `copy_to(d, a)`; `..._if(a, flag)` (the forms with a bool);
//! `..._binding(storage, binding, ..)` (the forms with `int binding`); `load_io` / `store_io` (the forms with an `IoVariable`; the number
//! is how many operands follow it). Default arguments are written out (`fp_type`).

use super::context::{Arg, EmitterContext};
use crate::ir::OperandId;
use crate::types::{Instruction as I, SamplerType, SetBindingPair, TextureFlags, TextureFormat};

impl EmitterContext<'_, '_> {
    pub fn ballot(&mut self, a: impl Arg, index: i32) -> OperandId {
        let a = self.arg(a);
        self.value_index(I::Ballot, index, a)
    }

    pub fn barrier(&mut self) {
        self.add(I::Barrier, None, &[]);
    }

    pub fn subgroup_barrier(&mut self) {
        self.add(I::SubgroupBarrier, None, &[]);
    }

    pub fn bit_count(&mut self, a: impl Arg) -> OperandId {
        let sources = [self.arg(a)];
        self.value(I::BitCount, &sources)
    }

    pub fn bitfield_extract_s32(&mut self, a: impl Arg, b: impl Arg, c: impl Arg) -> OperandId {
        let sources = [self.arg(a), self.arg(b), self.arg(c)];
        self.value(I::BitfieldExtractS32, &sources)
    }

    pub fn bitfield_extract_u32(&mut self, a: impl Arg, b: impl Arg, c: impl Arg) -> OperandId {
        let sources = [self.arg(a), self.arg(b), self.arg(c)];
        self.value(I::BitfieldExtractU32, &sources)
    }

    pub fn bitfield_insert(
        &mut self,
        a: impl Arg,
        b: impl Arg,
        c: impl Arg,
        d: impl Arg,
    ) -> OperandId {
        let sources = [self.arg(a), self.arg(b), self.arg(c), self.arg(d)];
        self.value(I::BitfieldInsert, &sources)
    }

    pub fn bitfield_reverse(&mut self, a: impl Arg) -> OperandId {
        let sources = [self.arg(a)];
        self.value(I::BitfieldReverse, &sources)
    }

    pub fn bitwise_and(&mut self, a: impl Arg, b: impl Arg) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(I::BitwiseAnd, &sources)
    }

    pub fn bitwise_exclusive_or(&mut self, a: impl Arg, b: impl Arg) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(I::BitwiseExclusiveOr, &sources)
    }

    pub fn bitwise_not_if(&mut self, a: impl Arg, invert: bool) -> OperandId {
        let a = self.arg(a);
        if invert { self.bitwise_not(a) } else { a }
    }

    pub fn bitwise_not(&mut self, a: impl Arg) -> OperandId {
        let sources = [self.arg(a)];
        self.value(I::BitwiseNot, &sources)
    }

    pub fn bitwise_or(&mut self, a: impl Arg, b: impl Arg) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(I::BitwiseOr, &sources)
    }

    pub fn branch(&mut self, d: OperandId) {
        self.add(I::Branch, Some(d), &[]);
    }

    pub fn branch_if_false(&mut self, d: OperandId, a: impl Arg) {
        let a = self.arg(a);
        self.add(I::BranchIfFalse, Some(d), &[a]);
    }

    pub fn branch_if_true(&mut self, d: OperandId, a: impl Arg) {
        let a = self.arg(a);
        self.add(I::BranchIfTrue, Some(d), &[a]);
    }

    pub fn call(&mut self, func_id: i32, returns: bool, args: &[OperandId]) -> Option<OperandId> {
        let mut sources = vec![self.constant(func_id)];
        sources.extend_from_slice(args);
        let dest = returns.then(|| self.local());
        self.add(I::Call, dest, &sources)
    }

    pub fn conditional_select(&mut self, a: impl Arg, b: impl Arg, c: impl Arg) -> OperandId {
        let sources = [self.arg(a), self.arg(b), self.arg(c)];
        self.value(I::ConditionalSelect, &sources)
    }

    pub fn copy(&mut self, a: impl Arg) -> OperandId {
        let sources = [self.arg(a)];
        self.value(I::Copy, &sources)
    }

    /// `Copy(d, a)`: nothing when `d` is a constant (the zero register).
    pub fn copy_to(&mut self, d: impl Arg, a: impl Arg) {
        let d = self.arg(d);
        if self.ir[d].kind() == crate::types::OperandType::Constant {
            return;
        }
        let a = self.arg(a);
        self.add(I::Copy, Some(d), &[a]);
    }

    pub fn discard(&mut self) {
        self.add(I::Discard, None, &[]);
    }

    pub fn emit_vertex(&mut self) {
        self.add(I::EmitVertex, None, &[]);
    }

    pub fn end_primitive(&mut self) {
        self.add(I::EndPrimitive, None, &[]);
    }

    pub fn find_lsb(&mut self, a: impl Arg) -> OperandId {
        let sources = [self.arg(a)];
        self.value(I::FindLSB, &sources)
    }

    pub fn find_msb_s32(&mut self, a: impl Arg) -> OperandId {
        let sources = [self.arg(a)];
        self.value(I::FindMSBS32, &sources)
    }

    pub fn find_msb_u32(&mut self, a: impl Arg) -> OperandId {
        let sources = [self.arg(a)];
        self.value(I::FindMSBU32, &sources)
    }

    pub fn fp32_convert_to_fp64(&mut self, a: impl Arg) -> OperandId {
        let sources = [self.arg(a)];
        self.value(I::ConvertFP32ToFP64, &sources)
    }

    pub fn fp64_convert_to_fp32(&mut self, a: impl Arg) -> OperandId {
        let sources = [self.arg(a)];
        self.value(I::ConvertFP64ToFP32, &sources)
    }

    pub fn fp_abs_neg(&mut self, a: impl Arg, abs: bool, neg: bool, fp_type: I) -> OperandId {
        let a = self.fp_absolute_if(a, abs, fp_type);
        self.fp_negate_if(a, neg, fp_type)
    }

    pub fn fp_absolute_if(&mut self, a: impl Arg, abs: bool, fp_type: I) -> OperandId {
        let a = self.arg(a);
        if abs { self.fp_absolute(a, fp_type) } else { a }
    }

    pub fn fp_absolute(&mut self, a: impl Arg, fp_type: I) -> OperandId {
        let sources = [self.arg(a)];
        self.value(fp_type | I::Absolute, &sources)
    }

    pub fn fp_add(&mut self, a: impl Arg, b: impl Arg, fp_type: I) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(fp_type | I::Add, &sources)
    }

    pub fn fp_ceiling(&mut self, a: impl Arg, fp_type: I) -> OperandId {
        let sources = [self.arg(a)];
        self.value(fp_type | I::Ceiling, &sources)
    }

    pub fn fp_compare_equal(&mut self, a: impl Arg, b: impl Arg, fp_type: I) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(fp_type | I::CompareEqual, &sources)
    }

    pub fn fp_compare_less(&mut self, a: impl Arg, b: impl Arg, fp_type: I) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(fp_type | I::CompareLess, &sources)
    }

    pub fn fp32_convert_to_s32(&mut self, a: impl Arg) -> OperandId {
        let sources = [self.arg(a)];
        self.value(I::ConvertFP32ToS32, &sources)
    }

    pub fn fp32_convert_to_u32(&mut self, a: impl Arg) -> OperandId {
        let sources = [self.arg(a)];
        self.value(I::ConvertFP32ToU32, &sources)
    }

    pub fn fp64_convert_to_s32(&mut self, a: impl Arg) -> OperandId {
        let sources = [self.arg(a)];
        self.value(I::ConvertFP64ToS32, &sources)
    }

    pub fn fp64_convert_to_u32(&mut self, a: impl Arg) -> OperandId {
        let sources = [self.arg(a)];
        self.value(I::ConvertFP64ToU32, &sources)
    }

    pub fn fp_cosine(&mut self, a: impl Arg) -> OperandId {
        let sources = [self.arg(a)];
        self.value(I::FP32 | I::Cosine, &sources)
    }

    pub fn fp_divide(&mut self, a: impl Arg, b: impl Arg, fp_type: I) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(fp_type | I::Divide, &sources)
    }

    pub fn fp_exponent_b2(&mut self, a: impl Arg) -> OperandId {
        let sources = [self.arg(a)];
        self.value(I::FP32 | I::ExponentB2, &sources)
    }

    pub fn fp_floor(&mut self, a: impl Arg, fp_type: I) -> OperandId {
        let sources = [self.arg(a)];
        self.value(fp_type | I::Floor, &sources)
    }

    pub fn fp_fused_multiply_add(
        &mut self,
        a: impl Arg,
        b: impl Arg,
        c: impl Arg,
        fp_type: I,
    ) -> OperandId {
        let sources = [self.arg(a), self.arg(b), self.arg(c)];
        self.value(fp_type | I::FusedMultiplyAdd, &sources)
    }

    pub fn fp_logarithm_b2(&mut self, a: impl Arg) -> OperandId {
        let sources = [self.arg(a)];
        self.value(I::FP32 | I::LogarithmB2, &sources)
    }

    pub fn fp_maximum(&mut self, a: impl Arg, b: impl Arg, fp_type: I) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(fp_type | I::Maximum, &sources)
    }

    pub fn fp_minimum(&mut self, a: impl Arg, b: impl Arg, fp_type: I) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(fp_type | I::Minimum, &sources)
    }

    pub fn fp_modulo(&mut self, a: impl Arg, b: impl Arg, fp_type: I) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(fp_type | I::Modulo, &sources)
    }

    pub fn fp_multiply(&mut self, a: impl Arg, b: impl Arg, fp_type: I) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(fp_type | I::Multiply, &sources)
    }

    pub fn fp_negate_if(&mut self, a: impl Arg, neg: bool, fp_type: I) -> OperandId {
        let a = self.arg(a);
        if neg { self.fp_negate(a, fp_type) } else { a }
    }

    pub fn fp_negate(&mut self, a: impl Arg, fp_type: I) -> OperandId {
        let sources = [self.arg(a)];
        self.value(fp_type | I::Negate, &sources)
    }

    pub fn fp_reciprocal(&mut self, a: impl Arg, fp_type: I) -> OperandId {
        let one = if fp_type == I::FP64 {
            self.pack_double_2x32_value(1.0)
        } else {
            self.const_f(1.0)
        };
        self.fp_divide(one, a, fp_type)
    }

    pub fn fp_reciprocal_square_root(&mut self, a: impl Arg, fp_type: I) -> OperandId {
        let sources = [self.arg(a)];
        self.value(fp_type | I::ReciprocalSquareRoot, &sources)
    }

    pub fn fp_round(&mut self, a: impl Arg, fp_type: I) -> OperandId {
        let sources = [self.arg(a)];
        self.value(fp_type | I::Round, &sources)
    }

    pub fn fp_saturate_if(&mut self, a: impl Arg, sat: bool, fp_type: I) -> OperandId {
        let a = self.arg(a);
        if sat { self.fp_saturate(a, fp_type) } else { a }
    }

    pub fn fp_saturate(&mut self, a: impl Arg, fp_type: I) -> OperandId {
        let a = self.arg(a);
        let (low, high) = if fp_type == I::FP64 {
            let low = self.pack_double_2x32_value(0.0);
            (low, self.pack_double_2x32_value(1.0))
        } else {
            (self.const_f(0.0), self.const_f(1.0))
        };
        self.value(fp_type | I::Clamp, &[a, low, high])
    }

    pub fn fp_sine(&mut self, a: impl Arg) -> OperandId {
        let sources = [self.arg(a)];
        self.value(I::FP32 | I::Sine, &sources)
    }

    pub fn fp_square_root(&mut self, a: impl Arg) -> OperandId {
        let sources = [self.arg(a)];
        self.value(I::FP32 | I::SquareRoot, &sources)
    }

    pub fn fp_subtract(&mut self, a: impl Arg, b: impl Arg, fp_type: I) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(fp_type | I::Subtract, &sources)
    }

    pub fn fp_truncate(&mut self, a: impl Arg, fp_type: I) -> OperandId {
        let sources = [self.arg(a)];
        self.value(fp_type | I::Truncate, &sources)
    }

    pub fn fp_swizzle_add(&mut self, a: impl Arg, b: impl Arg, mask: i32) -> OperandId {
        let sources = [self.arg(a), self.arg(b), self.constant(mask)];
        self.value(I::SwizzleAdd, &sources)
    }

    pub fn fsi_begin(&mut self) {
        self.add(I::FSIBegin, None, &[]);
    }

    pub fn fsi_end(&mut self) {
        self.add(I::FSIEnd, None, &[]);
    }

    pub fn group_memory_barrier(&mut self) {
        self.add(I::GroupMemoryBarrier, None, &[]);
    }

    pub fn iabs_neg(&mut self, a: impl Arg, abs: bool, neg: bool) -> OperandId {
        let a = self.iabsolute_if(a, abs);
        self.inegate_if(a, neg)
    }

    pub fn iabsolute_if(&mut self, a: impl Arg, abs: bool) -> OperandId {
        let a = self.arg(a);
        if abs { self.iabsolute(a) } else { a }
    }

    pub fn iabsolute(&mut self, a: impl Arg) -> OperandId {
        let sources = [self.arg(a)];
        self.value(I::Absolute, &sources)
    }

    pub fn iadd(&mut self, a: impl Arg, b: impl Arg) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(I::Add, &sources)
    }

    pub fn iclamp_s32(&mut self, a: impl Arg, b: impl Arg, c: impl Arg) -> OperandId {
        let sources = [self.arg(a), self.arg(b), self.arg(c)];
        self.value(I::Clamp, &sources)
    }

    pub fn iclamp_u32(&mut self, a: impl Arg, b: impl Arg, c: impl Arg) -> OperandId {
        let sources = [self.arg(a), self.arg(b), self.arg(c)];
        self.value(I::ClampU32, &sources)
    }

    pub fn icompare_equal(&mut self, a: impl Arg, b: impl Arg) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(I::CompareEqual, &sources)
    }

    pub fn icompare_greater(&mut self, a: impl Arg, b: impl Arg) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(I::CompareGreater, &sources)
    }

    pub fn icompare_greater_or_equal(&mut self, a: impl Arg, b: impl Arg) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(I::CompareGreaterOrEqual, &sources)
    }

    pub fn icompare_greater_or_equal_unsigned(&mut self, a: impl Arg, b: impl Arg) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(I::CompareGreaterOrEqualU32, &sources)
    }

    pub fn icompare_greater_unsigned(&mut self, a: impl Arg, b: impl Arg) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(I::CompareGreaterU32, &sources)
    }

    pub fn icompare_less(&mut self, a: impl Arg, b: impl Arg) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(I::CompareLess, &sources)
    }

    pub fn icompare_less_or_equal(&mut self, a: impl Arg, b: impl Arg) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(I::CompareLessOrEqual, &sources)
    }

    pub fn icompare_less_or_equal_unsigned(&mut self, a: impl Arg, b: impl Arg) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(I::CompareLessOrEqualU32, &sources)
    }

    pub fn icompare_less_unsigned(&mut self, a: impl Arg, b: impl Arg) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(I::CompareLessU32, &sources)
    }

    pub fn icompare_not_equal(&mut self, a: impl Arg, b: impl Arg) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(I::CompareNotEqual, &sources)
    }

    pub fn iconvert_s32_to_fp32(&mut self, a: impl Arg) -> OperandId {
        let sources = [self.arg(a)];
        self.value(I::ConvertS32ToFP32, &sources)
    }

    pub fn iconvert_s32_to_fp64(&mut self, a: impl Arg) -> OperandId {
        let sources = [self.arg(a)];
        self.value(I::ConvertS32ToFP64, &sources)
    }

    pub fn iconvert_u32_to_fp32(&mut self, a: impl Arg) -> OperandId {
        let sources = [self.arg(a)];
        self.value(I::ConvertU32ToFP32, &sources)
    }

    pub fn iconvert_u32_to_fp64(&mut self, a: impl Arg) -> OperandId {
        let sources = [self.arg(a)];
        self.value(I::ConvertU32ToFP64, &sources)
    }

    pub fn imaximum_s32(&mut self, a: impl Arg, b: impl Arg) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(I::Maximum, &sources)
    }

    pub fn imaximum_u32(&mut self, a: impl Arg, b: impl Arg) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(I::MaximumU32, &sources)
    }

    pub fn iminimum_s32(&mut self, a: impl Arg, b: impl Arg) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(I::Minimum, &sources)
    }

    pub fn iminimum_u32(&mut self, a: impl Arg, b: impl Arg) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(I::MinimumU32, &sources)
    }

    pub fn imultiply(&mut self, a: impl Arg, b: impl Arg) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(I::Multiply, &sources)
    }

    pub fn inegate_if(&mut self, a: impl Arg, neg: bool) -> OperandId {
        let a = self.arg(a);
        if neg { self.inegate(a) } else { a }
    }

    pub fn inegate(&mut self, a: impl Arg) -> OperandId {
        let sources = [self.arg(a)];
        self.value(I::Negate, &sources)
    }

    pub fn isubtract(&mut self, a: impl Arg, b: impl Arg) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(I::Subtract, &sources)
    }

    pub fn is_nan(&mut self, a: impl Arg, fp_type: I) -> OperandId {
        let sources = [self.arg(a)];
        self.value(fp_type | I::IsNan, &sources)
    }

    pub fn memory_barrier(&mut self) {
        self.add(I::MemoryBarrier, None, &[]);
    }

    pub fn multiply_high_s32(&mut self, a: impl Arg, b: impl Arg) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(I::MultiplyHighS32, &sources)
    }

    pub fn multiply_high_u32(&mut self, a: impl Arg, b: impl Arg) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(I::MultiplyHighU32, &sources)
    }

    pub fn pack_double_2x32_value(&mut self, value: f64) -> OperandId {
        let bits = value.to_bits() as i64;
        let sources = [
            self.constant(bits as i32),
            self.constant((bits >> 32) as i32),
        ];
        self.value(I::PackDouble2x32, &sources)
    }

    pub fn pack_double_2x32(&mut self, a: impl Arg, b: impl Arg) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(I::PackDouble2x32, &sources)
    }

    pub fn pack_half_2x16(&mut self, a: impl Arg, b: impl Arg) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(I::PackHalf2x16, &sources)
    }

    pub fn r#return(&mut self) {
        self.add(I::Return, None, &[]);
    }

    pub fn return_value(&mut self, return_value: impl Arg) {
        let value = self.arg(return_value);
        self.add(I::Return, None, &[value]);
    }

    pub fn shift_left(&mut self, a: impl Arg, b: impl Arg) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(I::ShiftLeft, &sources)
    }

    pub fn shift_right_s32(&mut self, a: impl Arg, b: impl Arg) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(I::ShiftRightS32, &sources)
    }

    pub fn shift_right_u32(&mut self, a: impl Arg, b: impl Arg) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(I::ShiftRightU32, &sources)
    }

    pub fn shuffle(&mut self, a: impl Arg, b: impl Arg) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(I::Shuffle, &sources)
    }

    pub fn shuffle_down(&mut self, a: impl Arg, b: impl Arg) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(I::ShuffleDown, &sources)
    }

    pub fn shuffle_up(&mut self, a: impl Arg, b: impl Arg) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(I::ShuffleUp, &sources)
    }

    pub fn shuffle_xor(&mut self, a: impl Arg, b: impl Arg) -> OperandId {
        let sources = [self.arg(a), self.arg(b)];
        self.value(I::ShuffleXor, &sources)
    }

    pub fn unpack_double_2x32_high(&mut self, a: impl Arg) -> OperandId {
        let a = self.arg(a);
        self.value_index(I::UnpackDouble2x32, 1, a)
    }

    pub fn unpack_half_2x16_high(&mut self, a: impl Arg) -> OperandId {
        let a = self.arg(a);
        self.value_index(I::UnpackHalf2x16, 1, a)
    }

    pub fn unpack_double_2x32_low(&mut self, a: impl Arg) -> OperandId {
        let a = self.arg(a);
        self.value_index(I::UnpackDouble2x32, 0, a)
    }

    pub fn unpack_half_2x16_low(&mut self, a: impl Arg) -> OperandId {
        let a = self.arg(a);
        self.value_index(I::UnpackHalf2x16, 0, a)
    }

    pub fn vote_all(&mut self, a: impl Arg) -> OperandId {
        let sources = [self.arg(a)];
        self.value(I::VoteAll, &sources)
    }

    pub fn vote_all_equal(&mut self, a: impl Arg) -> OperandId {
        let sources = [self.arg(a)];
        self.value(I::VoteAllEqual, &sources)
    }

    pub fn vote_any(&mut self, a: impl Arg) -> OperandId {
        let sources = [self.arg(a)];
        self.value(I::VoteAny, &sources)
    }

    // ---- textures and images

    #[allow(clippy::too_many_arguments)]
    fn texture(
        &mut self,
        inst: I,
        kind: SamplerType,
        format: TextureFormat,
        flags: TextureFlags,
        set_and_binding: SetBindingPair,
        comp_index: i32,
        dests: &[Option<OperandId>],
        sources: &[OperandId],
    ) {
        let op = self.ir.new_texture_op(
            inst,
            kind,
            format,
            flags,
            set_and_binding.set_index,
            set_and_binding.binding,
            comp_index,
            dests,
            sources,
        );
        self.add_op(op);
    }

    pub fn image_atomic(
        &mut self,
        kind: SamplerType,
        format: TextureFormat,
        flags: TextureFlags,
        set_and_binding: SetBindingPair,
        sources: &[OperandId],
    ) -> OperandId {
        let dest = self.local();
        self.texture(
            I::ImageAtomic,
            kind,
            format,
            flags,
            set_and_binding,
            0,
            &[Some(dest)],
            sources,
        );
        dest
    }

    #[allow(clippy::too_many_arguments)]
    pub fn image_load(
        &mut self,
        kind: SamplerType,
        format: TextureFormat,
        flags: TextureFlags,
        set_and_binding: SetBindingPair,
        comp_mask: i32,
        dests: &[Option<OperandId>],
        sources: &[OperandId],
    ) {
        self.texture(
            I::ImageLoad,
            kind,
            format,
            flags,
            set_and_binding,
            comp_mask,
            dests,
            sources,
        );
    }

    pub fn image_store(
        &mut self,
        kind: SamplerType,
        format: TextureFormat,
        flags: TextureFlags,
        set_and_binding: SetBindingPair,
        sources: &[OperandId],
    ) {
        self.texture(
            I::ImageStore,
            kind,
            format,
            flags,
            set_and_binding,
            0,
            &[],
            sources,
        );
    }

    pub fn lod(
        &mut self,
        kind: SamplerType,
        flags: TextureFlags,
        set_and_binding: SetBindingPair,
        comp_index: i32,
        sources: &[OperandId],
    ) -> OperandId {
        let dest = self.local();
        self.texture(
            I::Lod,
            kind,
            TextureFormat::Unknown,
            flags,
            set_and_binding,
            comp_index,
            &[Some(dest)],
            sources,
        );
        dest
    }

    #[allow(clippy::too_many_arguments)]
    pub fn texture_sample(
        &mut self,
        kind: SamplerType,
        flags: TextureFlags,
        set_and_binding: SetBindingPair,
        comp_mask: i32,
        dests: &[Option<OperandId>],
        sources: &[OperandId],
    ) {
        self.texture(
            I::TextureSample,
            kind,
            TextureFormat::Unknown,
            flags,
            set_and_binding,
            comp_mask,
            dests,
            sources,
        );
    }

    pub fn texture_query_samples(
        &mut self,
        kind: SamplerType,
        flags: TextureFlags,
        set_and_binding: SetBindingPair,
        sources: &[OperandId],
    ) -> OperandId {
        let dest = self.local();
        self.texture(
            I::TextureQuerySamples,
            kind,
            TextureFormat::Unknown,
            flags,
            set_and_binding,
            0,
            &[Some(dest)],
            sources,
        );
        dest
    }

    pub fn texture_query_size(
        &mut self,
        kind: SamplerType,
        flags: TextureFlags,
        set_and_binding: SetBindingPair,
        comp_index: i32,
        sources: &[OperandId],
    ) -> OperandId {
        let dest = self.local();
        self.texture(
            I::TextureQuerySize,
            kind,
            TextureFormat::Unknown,
            flags,
            set_and_binding,
            comp_index,
            &[Some(dest)],
            sources,
        );
        dest
    }
}
