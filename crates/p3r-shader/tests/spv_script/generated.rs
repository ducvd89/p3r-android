//! Made by the generator kept beside the C# reference; do not edit.

use super::Args;
use p3r_shader::spv::*;

#[rustfmt::skip]
pub fn generated(m: &mut Module, c: &str, a: &mut Args) -> bool {
    match c {
        "ImageTexelPointer" => { let v = a.ids::<4>(); let h = m.image_texel_pointer(v[0], v[1], v[2], v[3]); a.push(h) }
        "SampledImage" => { let v = a.ids::<3>(); let h = m.sampled_image(v[0], v[1], v[2]); a.push(h) }
        "Image" => { let v = a.ids::<2>(); let h = m.image(v[0], v[1]); a.push(h) }
        "ImageQuerySizeLod" => { let v = a.ids::<3>(); let h = m.image_query_size_lod(v[0], v[1], v[2]); a.push(h) }
        "ImageQuerySize" => { let v = a.ids::<2>(); let h = m.image_query_size(v[0], v[1]); a.push(h) }
        "ImageQueryLod" => { let v = a.ids::<3>(); let h = m.image_query_lod(v[0], v[1], v[2]); a.push(h) }
        "ImageQueryLevels" => { let v = a.ids::<2>(); let h = m.image_query_levels(v[0], v[1]); a.push(h) }
        "ImageQuerySamples" => { let v = a.ids::<2>(); let h = m.image_query_samples(v[0], v[1]); a.push(h) }
        "ConvertFToU" => { let v = a.ids::<2>(); let h = m.convert_f_to_u(v[0], v[1]); a.push(h) }
        "ConvertFToS" => { let v = a.ids::<2>(); let h = m.convert_f_to_s(v[0], v[1]); a.push(h) }
        "ConvertSToF" => { let v = a.ids::<2>(); let h = m.convert_s_to_f(v[0], v[1]); a.push(h) }
        "ConvertUToF" => { let v = a.ids::<2>(); let h = m.convert_u_to_f(v[0], v[1]); a.push(h) }
        "FConvert" => { let v = a.ids::<2>(); let h = m.f_convert(v[0], v[1]); a.push(h) }
        "ConvertUToPtr" => { let v = a.ids::<2>(); let h = m.convert_u_to_ptr(v[0], v[1]); a.push(h) }
        "Bitcast" => { let v = a.ids::<2>(); let h = m.bitcast(v[0], v[1]); a.push(h) }
        "VectorExtractDynamic" => { let v = a.ids::<3>(); let h = m.vector_extract_dynamic(v[0], v[1], v[2]); a.push(h) }
        "SNegate" => { let v = a.ids::<2>(); let h = m.s_negate(v[0], v[1]); a.push(h) }
        "FNegate" => { let v = a.ids::<2>(); let h = m.f_negate(v[0], v[1]); a.push(h) }
        "IAdd" => { let v = a.ids::<3>(); let h = m.iadd(v[0], v[1], v[2]); a.push(h) }
        "FAdd" => { let v = a.ids::<3>(); let h = m.fadd(v[0], v[1], v[2]); a.push(h) }
        "ISub" => { let v = a.ids::<3>(); let h = m.isub(v[0], v[1], v[2]); a.push(h) }
        "FSub" => { let v = a.ids::<3>(); let h = m.fsub(v[0], v[1], v[2]); a.push(h) }
        "IMul" => { let v = a.ids::<3>(); let h = m.imul(v[0], v[1], v[2]); a.push(h) }
        "FMul" => { let v = a.ids::<3>(); let h = m.fmul(v[0], v[1], v[2]); a.push(h) }
        "UDiv" => { let v = a.ids::<3>(); let h = m.udiv(v[0], v[1], v[2]); a.push(h) }
        "SDiv" => { let v = a.ids::<3>(); let h = m.sdiv(v[0], v[1], v[2]); a.push(h) }
        "FDiv" => { let v = a.ids::<3>(); let h = m.fdiv(v[0], v[1], v[2]); a.push(h) }
        "UMod" => { let v = a.ids::<3>(); let h = m.umod(v[0], v[1], v[2]); a.push(h) }
        "FMod" => { let v = a.ids::<3>(); let h = m.fmod(v[0], v[1], v[2]); a.push(h) }
        "UMulExtended" => { let v = a.ids::<3>(); let h = m.umul_extended(v[0], v[1], v[2]); a.push(h) }
        "SMulExtended" => { let v = a.ids::<3>(); let h = m.smul_extended(v[0], v[1], v[2]); a.push(h) }
        "ShiftRightLogical" => { let v = a.ids::<3>(); let h = m.shift_right_logical(v[0], v[1], v[2]); a.push(h) }
        "ShiftRightArithmetic" => { let v = a.ids::<3>(); let h = m.shift_right_arithmetic(v[0], v[1], v[2]); a.push(h) }
        "ShiftLeftLogical" => { let v = a.ids::<3>(); let h = m.shift_left_logical(v[0], v[1], v[2]); a.push(h) }
        "BitwiseOr" => { let v = a.ids::<3>(); let h = m.bitwise_or(v[0], v[1], v[2]); a.push(h) }
        "BitwiseXor" => { let v = a.ids::<3>(); let h = m.bitwise_xor(v[0], v[1], v[2]); a.push(h) }
        "BitwiseAnd" => { let v = a.ids::<3>(); let h = m.bitwise_and(v[0], v[1], v[2]); a.push(h) }
        "Not" => { let v = a.ids::<2>(); let h = m.not(v[0], v[1]); a.push(h) }
        "BitFieldInsert" => { let v = a.ids::<5>(); let h = m.bit_field_insert(v[0], v[1], v[2], v[3], v[4]); a.push(h) }
        "BitFieldSExtract" => { let v = a.ids::<4>(); let h = m.bit_field_s_extract(v[0], v[1], v[2], v[3]); a.push(h) }
        "BitFieldUExtract" => { let v = a.ids::<4>(); let h = m.bit_field_u_extract(v[0], v[1], v[2], v[3]); a.push(h) }
        "BitReverse" => { let v = a.ids::<2>(); let h = m.bit_reverse(v[0], v[1]); a.push(h) }
        "BitCount" => { let v = a.ids::<2>(); let h = m.bit_count(v[0], v[1]); a.push(h) }
        "All" => { let v = a.ids::<2>(); let h = m.all(v[0], v[1]); a.push(h) }
        "IsNan" => { let v = a.ids::<2>(); let h = m.is_nan(v[0], v[1]); a.push(h) }
        "LogicalNotEqual" => { let v = a.ids::<3>(); let h = m.logical_not_equal(v[0], v[1], v[2]); a.push(h) }
        "LogicalOr" => { let v = a.ids::<3>(); let h = m.logical_or(v[0], v[1], v[2]); a.push(h) }
        "LogicalAnd" => { let v = a.ids::<3>(); let h = m.logical_and(v[0], v[1], v[2]); a.push(h) }
        "LogicalNot" => { let v = a.ids::<2>(); let h = m.logical_not(v[0], v[1]); a.push(h) }
        "Select" => { let v = a.ids::<4>(); let h = m.select(v[0], v[1], v[2], v[3]); a.push(h) }
        "IEqual" => { let v = a.ids::<3>(); let h = m.iequal(v[0], v[1], v[2]); a.push(h) }
        "INotEqual" => { let v = a.ids::<3>(); let h = m.inot_equal(v[0], v[1], v[2]); a.push(h) }
        "UGreaterThan" => { let v = a.ids::<3>(); let h = m.ugreater_than(v[0], v[1], v[2]); a.push(h) }
        "SGreaterThan" => { let v = a.ids::<3>(); let h = m.sgreater_than(v[0], v[1], v[2]); a.push(h) }
        "UGreaterThanEqual" => { let v = a.ids::<3>(); let h = m.ugreater_than_equal(v[0], v[1], v[2]); a.push(h) }
        "SGreaterThanEqual" => { let v = a.ids::<3>(); let h = m.sgreater_than_equal(v[0], v[1], v[2]); a.push(h) }
        "ULessThan" => { let v = a.ids::<3>(); let h = m.uless_than(v[0], v[1], v[2]); a.push(h) }
        "SLessThan" => { let v = a.ids::<3>(); let h = m.sless_than(v[0], v[1], v[2]); a.push(h) }
        "ULessThanEqual" => { let v = a.ids::<3>(); let h = m.uless_than_equal(v[0], v[1], v[2]); a.push(h) }
        "SLessThanEqual" => { let v = a.ids::<3>(); let h = m.sless_than_equal(v[0], v[1], v[2]); a.push(h) }
        "FOrdEqual" => { let v = a.ids::<3>(); let h = m.ford_equal(v[0], v[1], v[2]); a.push(h) }
        "FOrdNotEqual" => { let v = a.ids::<3>(); let h = m.ford_not_equal(v[0], v[1], v[2]); a.push(h) }
        "FOrdLessThan" => { let v = a.ids::<3>(); let h = m.ford_less_than(v[0], v[1], v[2]); a.push(h) }
        "FOrdGreaterThan" => { let v = a.ids::<3>(); let h = m.ford_greater_than(v[0], v[1], v[2]); a.push(h) }
        "FOrdLessThanEqual" => { let v = a.ids::<3>(); let h = m.ford_less_than_equal(v[0], v[1], v[2]); a.push(h) }
        "FOrdGreaterThanEqual" => { let v = a.ids::<3>(); let h = m.ford_greater_than_equal(v[0], v[1], v[2]); a.push(h) }
        "DPdx" => { let v = a.ids::<2>(); let h = m.dpdx(v[0], v[1]); a.push(h) }
        "DPdy" => { let v = a.ids::<2>(); let h = m.dpdy(v[0], v[1]); a.push(h) }
        "AtomicExchange" => { let v = a.ids::<5>(); let h = m.atomic_exchange(v[0], v[1], v[2], v[3], v[4]); a.push(h) }
        "AtomicCompareExchange" => { let v = a.ids::<7>(); let h = m.atomic_compare_exchange(v[0], v[1], v[2], v[3], v[4], v[5], v[6]); a.push(h) }
        "AtomicIIncrement" => { let v = a.ids::<4>(); let h = m.atomic_iincrement(v[0], v[1], v[2], v[3]); a.push(h) }
        "AtomicIDecrement" => { let v = a.ids::<4>(); let h = m.atomic_idecrement(v[0], v[1], v[2], v[3]); a.push(h) }
        "AtomicIAdd" => { let v = a.ids::<5>(); let h = m.atomic_iadd(v[0], v[1], v[2], v[3], v[4]); a.push(h) }
        "AtomicSMin" => { let v = a.ids::<5>(); let h = m.atomic_smin(v[0], v[1], v[2], v[3], v[4]); a.push(h) }
        "AtomicUMin" => { let v = a.ids::<5>(); let h = m.atomic_umin(v[0], v[1], v[2], v[3], v[4]); a.push(h) }
        "AtomicSMax" => { let v = a.ids::<5>(); let h = m.atomic_smax(v[0], v[1], v[2], v[3], v[4]); a.push(h) }
        "AtomicUMax" => { let v = a.ids::<5>(); let h = m.atomic_umax(v[0], v[1], v[2], v[3], v[4]); a.push(h) }
        "AtomicAnd" => { let v = a.ids::<5>(); let h = m.atomic_and(v[0], v[1], v[2], v[3], v[4]); a.push(h) }
        "AtomicOr" => { let v = a.ids::<5>(); let h = m.atomic_or(v[0], v[1], v[2], v[3], v[4]); a.push(h) }
        "AtomicXor" => { let v = a.ids::<5>(); let h = m.atomic_xor(v[0], v[1], v[2], v[3], v[4]); a.push(h) }
        "GroupNonUniformAll" => { let v = a.ids::<3>(); let h = m.group_non_uniform_all(v[0], v[1], v[2]); a.push(h) }
        "GroupNonUniformAny" => { let v = a.ids::<3>(); let h = m.group_non_uniform_any(v[0], v[1], v[2]); a.push(h) }
        "GroupNonUniformAllEqual" => { let v = a.ids::<3>(); let h = m.group_non_uniform_all_equal(v[0], v[1], v[2]); a.push(h) }
        "GroupNonUniformBallot" => { let v = a.ids::<3>(); let h = m.group_non_uniform_ballot(v[0], v[1], v[2]); a.push(h) }
        "GroupNonUniformShuffle" => { let v = a.ids::<4>(); let h = m.group_non_uniform_shuffle(v[0], v[1], v[2], v[3]); a.push(h) }
        "GroupNonUniformShuffleXor" => { let v = a.ids::<4>(); let h = m.group_non_uniform_shuffle_xor(v[0], v[1], v[2], v[3]); a.push(h) }
        "GroupNonUniformShuffleUp" => { let v = a.ids::<4>(); let h = m.group_non_uniform_shuffle_up(v[0], v[1], v[2], v[3]); a.push(h) }
        "GroupNonUniformShuffleDown" => { let v = a.ids::<4>(); let h = m.group_non_uniform_shuffle_down(v[0], v[1], v[2], v[3]); a.push(h) }
        "GlslRoundEven" => { let v = a.ids::<2>(); let h = m.glsl_round_even(v[0], v[1]); a.push(h) }
        "GlslTrunc" => { let v = a.ids::<2>(); let h = m.glsl_trunc(v[0], v[1]); a.push(h) }
        "GlslFAbs" => { let v = a.ids::<2>(); let h = m.glsl_f_abs(v[0], v[1]); a.push(h) }
        "GlslSAbs" => { let v = a.ids::<2>(); let h = m.glsl_s_abs(v[0], v[1]); a.push(h) }
        "GlslFloor" => { let v = a.ids::<2>(); let h = m.glsl_floor(v[0], v[1]); a.push(h) }
        "GlslCeil" => { let v = a.ids::<2>(); let h = m.glsl_ceil(v[0], v[1]); a.push(h) }
        "GlslSin" => { let v = a.ids::<2>(); let h = m.glsl_sin(v[0], v[1]); a.push(h) }
        "GlslCos" => { let v = a.ids::<2>(); let h = m.glsl_cos(v[0], v[1]); a.push(h) }
        "GlslExp2" => { let v = a.ids::<2>(); let h = m.glsl_exp2(v[0], v[1]); a.push(h) }
        "GlslLog2" => { let v = a.ids::<2>(); let h = m.glsl_log2(v[0], v[1]); a.push(h) }
        "GlslSqrt" => { let v = a.ids::<2>(); let h = m.glsl_sqrt(v[0], v[1]); a.push(h) }
        "GlslInverseSqrt" => { let v = a.ids::<2>(); let h = m.glsl_inverse_sqrt(v[0], v[1]); a.push(h) }
        "GlslFMin" => { let v = a.ids::<3>(); let h = m.glsl_f_min(v[0], v[1], v[2]); a.push(h) }
        "GlslUMin" => { let v = a.ids::<3>(); let h = m.glsl_u_min(v[0], v[1], v[2]); a.push(h) }
        "GlslSMin" => { let v = a.ids::<3>(); let h = m.glsl_s_min(v[0], v[1], v[2]); a.push(h) }
        "GlslFMax" => { let v = a.ids::<3>(); let h = m.glsl_f_max(v[0], v[1], v[2]); a.push(h) }
        "GlslUMax" => { let v = a.ids::<3>(); let h = m.glsl_u_max(v[0], v[1], v[2]); a.push(h) }
        "GlslSMax" => { let v = a.ids::<3>(); let h = m.glsl_s_max(v[0], v[1], v[2]); a.push(h) }
        "GlslFClamp" => { let v = a.ids::<4>(); let h = m.glsl_f_clamp(v[0], v[1], v[2], v[3]); a.push(h) }
        "GlslUClamp" => { let v = a.ids::<4>(); let h = m.glsl_u_clamp(v[0], v[1], v[2], v[3]); a.push(h) }
        "GlslSClamp" => { let v = a.ids::<4>(); let h = m.glsl_s_clamp(v[0], v[1], v[2], v[3]); a.push(h) }
        "GlslFma" => { let v = a.ids::<4>(); let h = m.glsl_fma(v[0], v[1], v[2], v[3]); a.push(h) }
        "GlslPackHalf2x16" => { let v = a.ids::<2>(); let h = m.glsl_pack_half2x16(v[0], v[1]); a.push(h) }
        "GlslPackDouble2x32" => { let v = a.ids::<2>(); let h = m.glsl_pack_double2x32(v[0], v[1]); a.push(h) }
        "GlslUnpackHalf2x16" => { let v = a.ids::<2>(); let h = m.glsl_unpack_half2x16(v[0], v[1]); a.push(h) }
        "GlslUnpackDouble2x32" => { let v = a.ids::<2>(); let h = m.glsl_unpack_double2x32(v[0], v[1]); a.push(h) }
        "GlslFindILsb" => { let v = a.ids::<2>(); let h = m.glsl_find_i_lsb(v[0], v[1]); a.push(h) }
        "GlslFindSMsb" => { let v = a.ids::<2>(); let h = m.glsl_find_s_msb(v[0], v[1]); a.push(h) }
        "GlslFindUMsb" => { let v = a.ids::<2>(); let h = m.glsl_find_u_msb(v[0], v[1]); a.push(h) }
        "Branch" => { let v = a.ids::<1>(); m.branch(v[0]) }
        "BranchConditional" => { let v = a.ids::<3>(); m.branch_conditional(v[0], v[1], v[2]) }
        "Kill" => { let _v = a.ids::<0>(); m.kill() }
        "Return" => { let _v = a.ids::<0>(); m.ret() }
        "ReturnValue" => { let v = a.ids::<1>(); m.return_value(v[0]) }
        "FunctionEnd" => { let _v = a.ids::<0>(); m.function_end() }
        "EmitVertex" => { let _v = a.ids::<0>(); m.emit_vertex() }
        "EndPrimitive" => { let _v = a.ids::<0>(); m.end_primitive() }
        "ControlBarrier" => { let v = a.ids::<3>(); m.control_barrier(v[0], v[1], v[2]) }
        "MemoryBarrier" => { let v = a.ids::<2>(); m.memory_barrier(v[0], v[1]) }
        "BeginInvocationInterlockEXT" => { let _v = a.ids::<0>(); m.begin_invocation_interlock() }
        "EndInvocationInterlockEXT" => { let _v = a.ids::<0>(); m.end_invocation_interlock() }
        "ImageSampleImplicitLod" => { let v = a.ids::<3>(); let k = a.num(); let l = a.list(); let h = m.image_sample_implicit_lod(v[0], v[1], v[2], ImageOperands(k), &l); a.push(h) }
        "ImageSampleExplicitLod" => { let v = a.ids::<3>(); let k = a.num(); let l = a.list(); let h = m.image_sample_explicit_lod(v[0], v[1], v[2], ImageOperands(k), &l); a.push(h) }
        "ImageSampleDrefImplicitLod" => { let v = a.ids::<4>(); let k = a.num(); let l = a.list(); let h = m.image_sample_dref_implicit_lod(v[0], v[1], v[2], v[3], ImageOperands(k), &l); a.push(h) }
        "ImageSampleDrefExplicitLod" => { let v = a.ids::<4>(); let k = a.num(); let l = a.list(); let h = m.image_sample_dref_explicit_lod(v[0], v[1], v[2], v[3], ImageOperands(k), &l); a.push(h) }
        "ImageFetch" => { let v = a.ids::<3>(); let k = a.num(); let l = a.list(); let h = m.image_fetch(v[0], v[1], v[2], ImageOperands(k), &l); a.push(h) }
        "ImageGather" => { let v = a.ids::<4>(); let k = a.num(); let l = a.list(); let h = m.image_gather(v[0], v[1], v[2], v[3], ImageOperands(k), &l); a.push(h) }
        "ImageDrefGather" => { let v = a.ids::<4>(); let k = a.num(); let l = a.list(); let h = m.image_dref_gather(v[0], v[1], v[2], v[3], ImageOperands(k), &l); a.push(h) }
        "ImageRead" => { let v = a.ids::<3>(); let k = a.num(); let l = a.list(); let h = m.image_read(v[0], v[1], v[2], ImageOperands(k), &l); a.push(h) }
        _ => return false,
    }
    true
}
