//! `Translation/HelperFunctionManager.cs`: the functions later passes call. It owns the translation's function list, whose first entries
//! are the shader's own functions (`set_function`); every other one is appended, so an id is a position in it.
//!
//! Left out, as no shader of this game reaches them: the double conversions and the HMMA helper (asking for them is an error).

use std::collections::HashMap;

use crate::error::{Result, fail};
use crate::ir::{ControlFlowGraph, Function, Ir, OpId, OperandId};
use crate::types::{
    HelperFunctionName, Instruction as I, IoVariable, ShaderStage, StorageKind, SupportBufferField,
};

pub const SHARED_FENCE_NAME: &str = "dmsh_tg_fence";

pub struct HelperFunctionManager {
    // `None`: an own function not translated yet.
    functions: Vec<Option<Function>>,
    // Only looked up.
    function_ids: HashMap<i32, i32>,
    stage: ShaderStage,
    own_function_count: usize,
}

impl HelperFunctionManager {
    /// `own_function_count` is the number of the shader's own functions (main and its subroutines).
    pub fn new(own_function_count: usize, stage: ShaderStage) -> Self {
        Self {
            functions: (0..own_function_count).map(|_| None).collect(),
            function_ids: HashMap::new(),
            stage,
            own_function_count,
        }
    }

    pub fn own_function_count(&self) -> usize {
        self.own_function_count
    }

    /// The translator's `funcs[i] = new Function(...)`.
    pub fn set_function(&mut self, id: usize, function: Function) -> Result<()> {
        let Some(slot) = self.functions.get_mut(id) else {
            fail!("no function {id}");
        };
        *slot = Some(function);
        Ok(())
    }

    /// `GetFunction`: `None` for an own function not translated yet, and for no function.
    pub fn get_function(&self, id: i32) -> Option<&Function> {
        self.functions.get(usize::try_from(id).ok()?)?.as_ref()
    }

    /// The list so far.
    pub fn functions(&self) -> &[Option<Function>] {
        &self.functions
    }

    /// The finished list, for the passes after the last function.
    pub fn into_functions(self) -> Result<Vec<Function>> {
        let mut out = Vec::with_capacity(self.functions.len());
        for function in self.functions {
            let Some(function) = function else {
                fail!("a function was not translated");
            };
            out.push(function);
        }
        Ok(out)
    }

    pub fn add_function(&mut self, function: Function) -> i32 {
        let id = self.functions.len() as i32;
        self.functions.push(Some(function));
        id
    }

    fn cached(
        &mut self,
        key: i32,
        generate: impl FnOnce(&mut Self) -> Result<Function>,
    ) -> Result<i32> {
        if let Some(&id) = self.function_ids.get(&key) {
            return Ok(id);
        }
        let function = generate(self)?;
        let id = self.add_function(function);
        self.function_ids.insert(key, id);
        Ok(id)
    }

    /// `GetOrCreateFunctionId(functionName)`.
    pub fn get_or_create_function_id(
        &mut self,
        ir: &mut Ir,
        name: HelperFunctionName,
    ) -> Result<i32> {
        self.cached(name.value(), |hfm| match name {
            HelperFunctionName::TexelFetchScale => texel_fetch_scale(ir, hfm.stage),
            HelperFunctionName::TextureSizeUnscale => texture_size_unscale(ir, hfm.stage),
            HelperFunctionName::SharedFence => shared_fence(ir),
            _ => fail!("Invalid function name {}", name.name()),
        })
    }

    /// `GetOrCreateFunctionId(functionName, id)`: the helpers of one shared memory.
    pub fn get_or_create_memory_function_id(
        &mut self,
        ir: &mut Ir,
        name: HelperFunctionName,
        memory_id: i32,
    ) -> Result<i32> {
        self.cached(name.value() | (memory_id << 16), |_| match name {
            HelperFunctionName::SharedAtomicMaxS32 => shared_atomic_signed(ir, memory_id, false),
            HelperFunctionName::SharedAtomicMinS32 => shared_atomic_signed(ir, memory_id, true),
            HelperFunctionName::SharedStore8 => shared_store(ir, memory_id, 8),
            HelperFunctionName::SharedStore16 => shared_store(ir, memory_id, 16),
            _ => fail!("Invalid function name {}", name.name()),
        })
    }

    pub fn get_or_create_shuffle_function_id(
        &mut self,
        ir: &mut Ir,
        name: HelperFunctionName,
        subgroup_size: i32,
    ) -> Result<i32> {
        self.cached(name.value(), |_| shuffle(ir, name, subgroup_size))
    }

    /// `GetBitOffset` (its context is the caller's: the two operations are returned to be added in this order).
    pub fn get_bit_offset(ir: &mut Ir, offset: OperandId) -> ([OpId; 2], OperandId) {
        let three = ir.constant(3);
        let masked = ir.local();
        let and = ir.new_op(I::BitwiseAnd, Some(masked), &[offset, three]);
        let three = ir.constant(3);
        let result = ir.local();
        let shift = ir.new_op(I::ShiftLeft, Some(result), &[masked, three]);
        ([and, shift], result)
    }
}

/// The part of `EmitterContext` the helpers use.
struct Emit<'a> {
    ir: &'a mut Ir,
    ops: Vec<OpId>,
}

impl Emit<'_> {
    fn new(ir: &mut Ir) -> Emit<'_> {
        Emit {
            ir,
            ops: Vec::new(),
        }
    }

    fn add(&mut self, inst: I, dest: Option<OperandId>, sources: &[OperandId]) {
        let op = self.ir.new_op(inst, dest, sources);
        self.ops.push(op);
    }

    /// An operation with a new local as its result.
    fn value(&mut self, inst: I, sources: &[OperandId]) -> OperandId {
        let dest = self.ir.local();
        self.add(inst, Some(dest), sources);
        dest
    }

    fn c(&mut self, value: i32) -> OperandId {
        self.ir.constant(value)
    }

    fn arg(&mut self, index: i32) -> OperandId {
        self.ir.argument(index)
    }

    /// `value(inst, a, Const(b))`.
    fn with_const(&mut self, inst: I, a: OperandId, b: i32) -> OperandId {
        let b = self.c(b);
        self.value(inst, &[a, b])
    }

    /// A load or atomic: `Const(binding)` first.
    fn memory(
        &mut self,
        inst: I,
        storage_kind: StorageKind,
        binding: i32,
        sources: &[OperandId],
    ) -> OperandId {
        let mut all = vec![self.c(binding)];
        all.extend_from_slice(sources);
        let dest = self.ir.local();
        let op = self.ir.new_op_storage(inst, storage_kind, Some(dest), &all);
        self.ops.push(op);
        dest
    }

    fn lane_id(&mut self) -> OperandId {
        self.memory(
            I::Load,
            StorageKind::Input,
            IoVariable::SubgroupLaneId.value(),
            &[],
        )
    }

    fn mark_label(&mut self, label: OperandId) {
        self.add(I::MarkLabel, Some(label), &[]);
    }

    fn return_value(&mut self, value: OperandId) {
        self.add(I::Return, None, &[value]);
    }

    fn finish(
        self,
        name: impl Into<String>,
        returns_value: bool,
        in_arguments_count: i32,
        out_arguments_count: i32,
    ) -> Result<Function> {
        let cfg = ControlFlowGraph::create(self.ir, &self.ops)?;
        Ok(Function {
            blocks: cfg.blocks,
            name: name.into(),
            returns_value,
            in_arguments_count,
            out_arguments_count,
        })
    }
}

fn shared_atomic_signed(ir: &mut Ir, memory_id: i32, is_min: bool) -> Result<Function> {
    let mut e = Emit::new(ir);
    let word_offset = e.arg(0);
    let value = e.arg(1);
    let inst = if is_min { I::Minimum } else { I::Maximum };
    let result = cas_loop(&mut e, word_offset, memory_id, |e, mem| {
        e.value(inst, &[mem, value])
    });
    e.return_value(result);
    let name = if is_min { "Min" } else { "Max" };
    e.finish(format!("SharedAtomic{name}_{memory_id}"), true, 2, 0)
}

fn shared_store(ir: &mut Ir, memory_id: i32, bit_size: i32) -> Result<Function> {
    let mut e = Emit::new(ir);
    let offset = e.arg(0);
    let value = e.arg(1);
    let word_offset = e.with_const(I::ShiftRightU32, offset, 2);
    let (ops, bit_offset) = HelperFunctionManager::get_bit_offset(e.ir, offset);
    e.ops.extend(ops);
    cas_loop(&mut e, word_offset, memory_id, |e, mem| {
        let size = e.c(bit_size);
        e.value(I::BitfieldInsert, &[mem, value, bit_offset, size])
    });
    e.add(I::Return, None, &[]);
    e.finish(
        format!("dmsh_shared_store{bit_size}_{memory_id}"),
        false,
        2,
        0,
    )
}

fn cas_loop(
    e: &mut Emit,
    word_offset: OperandId,
    memory_id: i32,
    op: impl FnOnce(&mut Emit, OperandId) -> OperandId,
) -> OperandId {
    let loop_head = e.ir.label();
    let old_value = e.ir.local();
    let loaded = e.memory(
        I::Load,
        StorageKind::SharedMemory,
        memory_id,
        &[word_offset],
    );
    e.add(I::Copy, Some(old_value), &[loaded]);

    e.mark_label(loop_head);
    let new_value = op(e, old_value);
    let result = e.memory(
        I::AtomicCompareAndSwap,
        StorageKind::SharedMemory,
        memory_id,
        &[word_offset, old_value, new_value],
    );
    let failed = e.value(I::CompareNotEqual, &[result, old_value]);
    e.add(I::Copy, Some(old_value), &[result]);
    e.add(I::BranchIfTrue, Some(loop_head), &[failed]);
    old_value
}

fn shared_fence(ir: &mut Ir) -> Result<Function> {
    let mut e = Emit::new(ir);
    e.add(I::GroupMemoryBarrier, None, &[]);
    e.add(I::Return, None, &[]);
    e.finish(SHARED_FENCE_NAME, false, 0, 0)
}

/// `GenerateShuffle`, `...Down`, `...Up`, `...Xor`.
fn shuffle(ir: &mut Ir, name: HelperFunctionName, subgroup_size: i32) -> Result<Function> {
    use HelperFunctionName as N;
    if !matches!(
        name,
        N::Shuffle | N::ShuffleDown | N::ShuffleUp | N::ShuffleXor
    ) {
        fail!("Invalid function name {}", name.name());
    }
    let mut e = Emit::new(ir);
    let value = e.arg(0);
    let index = e.arg(1);
    let mask = e.arg(2);

    let lane_id = |e: &mut Emit| {
        let id = e.lane_id();
        if subgroup_size <= 32 {
            id
        } else {
            e.with_const(I::BitwiseAnd, id, 0x1f)
        }
    };
    let segment = |e: &mut Emit| {
        let shifted = e.with_const(I::ShiftRightU32, mask, 8);
        e.with_const(I::BitwiseAnd, shifted, 0x1f)
    };
    // The last lane of the segment, from the clamp and the segment mask.
    let last_lane = |e: &mut Emit, clamp, segment_mask, min| {
        let not = e.value(I::BitwiseNot, &[segment_mask]);
        let and = e.value(I::BitwiseAnd, &[clamp, not]);
        e.value(I::BitwiseOr, &[and, min])
    };

    let (source_lane, valid) = if name == N::ShuffleUp {
        let segment_mask = segment(&mut e);
        let lane = lane_id(&mut e);
        let min = e.value(I::BitwiseAnd, &[lane, segment_mask]);
        let source = e.value(I::Subtract, &[lane, index]);
        let valid = e.value(I::CompareGreaterOrEqual, &[source, min]);
        (source, valid)
    } else {
        let clamp = e.with_const(I::BitwiseAnd, mask, 0x1f);
        let segment_mask = segment(&mut e);
        let lane = lane_id(&mut e);
        let min = e.value(I::BitwiseAnd, &[lane, segment_mask]);
        let max = last_lane(&mut e, clamp, segment_mask, min);
        let source = match name {
            N::Shuffle => {
                let not = e.value(I::BitwiseNot, &[segment_mask]);
                let high = e.value(I::BitwiseAnd, &[index, not]);
                e.value(I::BitwiseOr, &[high, min])
            }
            N::ShuffleDown => e.value(I::Add, &[lane, index]),
            _ => e.value(I::BitwiseExclusiveOr, &[lane, index]),
        };
        let valid = e.value(I::CompareLessOrEqualU32, &[source, max]);
        (source, valid)
    };

    let out = e.arg(3);
    e.add(I::Copy, Some(out), &[valid]);

    let shuffle_index = if subgroup_size <= 32 {
        source_lane
    } else {
        let lane = e.lane_id();
        let high = e.with_const(I::BitwiseAnd, lane, 0x60);
        e.value(I::BitwiseOr, &[high, source_lane])
    };
    let result = e.value(I::Shuffle, &[value, shuffle_index]);
    let selected = e.value(I::ConditionalSelect, &[valid, result, value]);
    e.return_value(selected);
    e.finish(name.name(), true, 3, 1)
}

/// The load of `support_buffer.render_scale[index]`.
fn render_scale(e: &mut Emit, index: OperandId) -> OperandId {
    let field = e.c(SupportBufferField::RenderScale.value());
    e.memory(I::Load, StorageKind::ConstantBuffer, 0, &[field, index])
}

/// `GetScaleIndex`.
fn scale_index(e: &mut Emit, stage: ShaderStage, index: OperandId) -> OperandId {
    let index = if stage == ShaderStage::Vertex {
        let field = e.c(SupportBufferField::FragmentRenderScaleCount.value());
        let count = e.memory(I::Load, StorageKind::ConstantBuffer, 0, &[field]);
        e.value(I::Add, &[index, count])
    } else {
        index
    };
    let one = e.c(1);
    e.value(I::Add, &[one, index])
}

/// `if (scale == 1) return input;`
fn return_if_one(e: &mut Emit, scale: OperandId, input: OperandId) {
    let one = e.ir.const_f(1.0);
    let is_one = e.value(I::FP32 | I::CompareEqual, &[scale, one]);
    let not_one = e.ir.label();
    e.add(I::BranchIfFalse, Some(not_one), &[is_one]);
    e.return_value(input);
    e.mark_label(not_one);
}

fn texel_fetch_scale(ir: &mut Ir, stage: ShaderStage) -> Result<Function> {
    let mut e = Emit::new(ir);
    let input = e.arg(0);
    let sampler_index = e.arg(1);
    let index = scale_index(&mut e, stage, sampler_index);
    let scale = render_scale(&mut e, index);
    return_if_one(&mut e, scale, input);

    let in_arguments = if stage == ShaderStage::Fragment {
        let zero = e.ir.const_f(0.0);
        let negative = e.value(I::FP32 | I::CompareLess, &[scale, zero]);
        let not_negative = e.ir.label();
        e.add(I::BranchIfFalse, Some(not_negative), &[negative]);

        let negated = e.value(I::FP32 | I::Negate, &[scale]);
        let as_float = e.value(I::ConvertS32ToFP32, &[input]);
        let scaled = e.value(I::FP32 | I::Multiply, &[as_float, negated]);
        let coord = IoVariable::FragmentCoord.value();
        let zero = e.c(0);
        let x = e.memory(I::Load, StorageKind::Input, coord, &[zero]);
        let one = e.c(1);
        let y = e.memory(I::Load, StorageKind::Input, coord, &[one]);
        let which = e.arg(2);
        let frag_coord = e.value(I::ConditionalSelect, &[which, y, x]);
        let bias = e.value(I::FP32 | I::Modulo, &[frag_coord, negated]);
        let biased = e.value(I::FP32 | I::Add, &[scaled, bias]);
        let result = e.value(I::ConvertFP32ToS32, &[biased]);
        e.return_value(result);
        e.mark_label(not_negative);
        3
    } else {
        2
    };

    let as_float = e.value(I::ConvertS32ToFP32, &[input]);
    let scaled = e.value(I::FP32 | I::Multiply, &[as_float, scale]);
    let result = e.value(I::ConvertFP32ToS32, &[scaled]);
    e.return_value(result);
    e.finish("TexelFetchScale", true, in_arguments, 0)
}

fn texture_size_unscale(ir: &mut Ir, stage: ShaderStage) -> Result<Function> {
    let mut e = Emit::new(ir);
    let input = e.arg(0);
    let sampler_index = e.arg(1);
    let index = scale_index(&mut e, stage, sampler_index);
    let loaded = render_scale(&mut e, index);
    let scale = e.value(I::FP32 | I::Absolute, &[loaded]);
    return_if_one(&mut e, scale, input);

    let as_float = e.value(I::ConvertS32ToFP32, &[input]);
    let unscaled = e.value(I::FP32 | I::Divide, &[as_float, scale]);
    let result = e.value(I::ConvertFP32ToS32, &[unscaled]);
    e.return_value(result);
    e.finish("TextureSizeUnscale", true, 2, 0)
}
