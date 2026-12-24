//! `Translation/EmitterContext.cs`: the list of operations one function is emitted into, its block labels, and what runs before a
//! return. Vertex-as-compute and transform feedback emulation are not ported (this translator is never asked for them).

use std::collections::HashMap;

use super::resources::Resources;
use crate::accessor::Accessor;
use crate::decode::{Block, DecodedProgram, InstOp};
use crate::defs::ShaderDefinitions;
use crate::error::{Result, fail};
use crate::ir::{Ir, OpId, OperandId};
use crate::types::{
    AlphaTestOp, FeatureFlags, InputTopology, Instruction, IoVariable, Register, RegisterType,
    SUPPORT_BUFFER_BINDING, ShaderStage, StorageKind, SupportBufferField, TranslationFlags,
};

/// The part of `TranslatorContext` the emitters use. `AttributeUsage` and the used features are in the `DecodedProgram`.
pub struct TranslatorContext<'a> {
    pub accessor: &'a Accessor<'a>,
    pub flags: TranslationFlags,
    pub definitions: ShaderDefinitions,
    pub layer_output_written: bool,
    pub layer_output_attribute: i32,
    /// For tests only: an emitter that is not ported does nothing, and its instruction's address is noted in `skipped`, so that the
    /// other instructions' operations can still be compared.
    pub skip_unsupported: bool,
    pub skipped: Vec<u64>,
}

impl<'a> TranslatorContext<'a> {
    pub fn new(
        accessor: &'a Accessor<'a>,
        flags: TranslationFlags,
        definitions: ShaderDefinitions,
    ) -> Self {
        Self {
            accessor,
            flags,
            definitions,
            layer_output_written: false,
            layer_output_attribute: 0,
            skip_unsupported: false,
            skipped: Vec::new(),
        }
    }

    pub fn stage(&self) -> ShaderStage {
        self.definitions.stage
    }

    pub fn set_layer_output_attribute(&mut self, attr: i32) {
        self.layer_output_written = true;
        self.layer_output_attribute = attr;
    }

    pub fn get_depth_register(&self) -> i32 {
        let targets = (0..8)
            .filter(|rt| self.definitions.omap_targets & (0xf << (rt * 4)) != 0)
            .count() as i32;
        targets * 4 + 1
    }
}

/// An operand argument of an instruction method: an operand, or one made on the spot (`C` for `Const`, `F` for `ConstF`, `Cb` for
/// `Cbuf`, a `Register` for `Register()`), so that a call can be written as in the C# without borrowing the context twice.
pub trait Arg {
    fn arg(self, ir: &mut Ir) -> OperandId;
}

#[derive(Clone, Copy, Debug)]
pub struct C(pub i32);

#[derive(Clone, Copy, Debug)]
pub struct F(pub f32);

#[derive(Clone, Copy, Debug)]
pub struct Cb(pub i32, pub i32);

impl Arg for OperandId {
    fn arg(self, _ir: &mut Ir) -> OperandId {
        self
    }
}

impl Arg for C {
    fn arg(self, ir: &mut Ir) -> OperandId {
        ir.constant(self.0)
    }
}

impl Arg for F {
    fn arg(self, ir: &mut Ir) -> OperandId {
        ir.const_f(self.0)
    }
}

impl Arg for Cb {
    fn arg(self, ir: &mut Ir) -> OperandId {
        ir.cbuf(self.0, self.1)
    }
}

impl Arg for Register {
    fn arg(self, ir: &mut Ir) -> OperandId {
        ir.register_of(self)
    }
}

#[derive(Clone, Copy)]
struct BrxTarget {
    selector: OperandId,
    expected_value: i32,
    next_target_address: u64,
}

struct BlockLabel {
    label: OperandId,
    brx_target: Option<BrxTarget>,
}

pub struct EmitterContext<'c, 'a> {
    pub ir: &'c mut Ir,
    /// `TranslatorContext`.
    pub tc: &'c mut TranslatorContext<'a>,
    pub resources: &'c mut dyn Resources,
    pub program: &'c DecodedProgram,
    pub is_non_main: bool,
    /// `CurrBlock`: the function's index in `program.functions` and the block's index in it.
    pub curr_function: usize,
    pub curr_block: usize,
    pub curr_op: InstOp,
    /// The last `GlobalVectorGroup` handed out; 0 is no vector access.
    pub global_vector_groups: i32,
    operations: Vec<OpId>,
    // Only looked up.
    labels: HashMap<u64, BlockLabel>,
}

impl<'c, 'a> EmitterContext<'c, 'a> {
    pub fn new(
        ir: &'c mut Ir,
        tc: &'c mut TranslatorContext<'a>,
        resources: &'c mut dyn Resources,
        program: &'c DecodedProgram,
        curr_function: usize,
        is_non_main: bool,
    ) -> Self {
        let mut context = Self {
            ir,
            tc,
            resources,
            program,
            is_non_main,
            curr_function,
            curr_block: 0,
            curr_op: InstOp::default(),
            global_vector_groups: 0,
            operations: Vec::new(),
            labels: HashMap::new(),
        };
        context.emit_start();
        context
    }

    fn emit_start(&mut self) {
        if self.tc.flags.has_flag(TranslationFlags::VertexA) {
            return;
        }
        // Vulkan requires the point size to be always written for points.
        if self.tc.stage() == ShaderStage::Vertex {
            let size = F(self.tc.definitions.point_size());
            self.store_io(StorageKind::Output, IoVariable::PointSize, None, &[], size);
        }
    }

    pub fn curr_block(&self) -> &'c Block {
        &self.program.functions[self.curr_function].blocks[self.curr_block]
    }

    pub fn operations_count(&self) -> usize {
        self.operations.len()
    }

    // ---- operands

    pub fn arg(&mut self, value: impl Arg) -> OperandId {
        value.arg(self.ir)
    }

    pub fn constant(&mut self, value: i32) -> OperandId {
        self.ir.constant(value)
    }

    pub fn const_f(&mut self, value: f32) -> OperandId {
        self.ir.const_f(value)
    }

    pub fn local(&mut self) -> OperandId {
        self.ir.local()
    }

    pub fn label(&mut self) -> OperandId {
        self.ir.label()
    }

    pub fn register(&mut self, index: i32, kind: RegisterType) -> OperandId {
        self.ir.register(index, kind)
    }

    pub fn cbuf(&mut self, slot: i32, offset: i32) -> OperandId {
        self.ir.cbuf(slot, offset)
    }

    // ---- operations

    /// `Add(inst, dest, sources)`.
    pub fn add(
        &mut self,
        inst: Instruction,
        dest: Option<OperandId>,
        sources: &[OperandId],
    ) -> Option<OperandId> {
        let op = self.ir.new_op(inst, dest, sources);
        self.operations.push(op);
        dest
    }

    /// `Add(inst, storageKind, dest, sources)`.
    pub fn add_storage(
        &mut self,
        inst: Instruction,
        storage_kind: StorageKind,
        dest: Option<OperandId>,
        sources: &[OperandId],
    ) -> Option<OperandId> {
        let op = self.ir.new_op_storage(inst, storage_kind, dest, sources);
        self.operations.push(op);
        dest
    }

    /// `Add(operation)`.
    pub fn add_op(&mut self, op: OpId) {
        self.operations.push(op);
    }

    /// An operation with a new local as its result.
    pub fn value(&mut self, inst: Instruction, sources: &[OperandId]) -> OperandId {
        let dest = self.local();
        self.add(inst, Some(dest), sources);
        dest
    }

    pub fn value_storage(
        &mut self,
        inst: Instruction,
        storage_kind: StorageKind,
        sources: &[OperandId],
    ) -> OperandId {
        let dest = self.local();
        self.add_storage(inst, storage_kind, Some(dest), sources);
        dest
    }

    /// `new Operation(inst, index, dest, a)` with a new local.
    pub fn value_index(&mut self, inst: Instruction, index: i32, source: OperandId) -> OperandId {
        let dest = self.local();
        let op = self.ir.new_op_index(inst, index, Some(dest), &[source]);
        self.operations.push(op);
        dest
    }

    pub fn get_operation(&self, index: usize) -> OpId {
        self.operations[index]
    }

    pub fn insert_operation(&mut self, index: usize, op: OpId) {
        self.operations.insert(index, op);
    }

    pub fn get_operations(self) -> Vec<OpId> {
        self.operations
    }

    // ---- labels

    pub fn mark_label(&mut self, label: OperandId) {
        self.add(Instruction::MarkLabel, Some(label), &[]);
    }

    fn ensure_block_label(&mut self, address: u64) -> &mut BlockLabel {
        let ir = &mut *self.ir;
        self.labels.entry(address).or_insert_with(|| BlockLabel {
            label: ir.label(),
            brx_target: None,
        })
    }

    pub fn get_label(&mut self, address: u64) -> OperandId {
        self.ensure_block_label(address).label
    }

    pub fn set_brx_target(
        &mut self,
        address: u64,
        selector: OperandId,
        target_value: i32,
        next_target_address: u64,
    ) {
        self.ensure_block_label(address).brx_target = Some(BrxTarget {
            selector,
            expected_value: target_value,
            next_target_address,
        });
    }

    pub fn enter_block(&mut self, address: u64) {
        let block_label = self.ensure_block_label(address);
        let (label, brx_target) = (block_label.label, block_label.brx_target);
        self.mark_label(label);
        if let Some(target) = brx_target {
            let next = self.get_label(target.next_target_address);
            let equal = self.icompare_equal(target.selector, C(target.expected_value));
            self.branch_if_false(next, equal);
        }
    }

    // ---- translator context

    pub fn uses_viewport_mask(&self) -> bool {
        self.program
            .used_features
            .has_flag(FeatureFlags::ViewportMask)
    }

    pub fn uses_direct_cbe(&self) -> bool {
        self.program.used_features.has_flag(FeatureFlags::DirectCbe)
    }

    // ---- returns

    fn load_position(&mut self, storage_kind: StorageKind, component: i32) -> OperandId {
        let c = self.constant(component);
        self.load_io(storage_kind, IoVariable::Position, None, &[c])
    }

    fn store_position(&mut self, component: i32, value: OperandId) {
        let c = self.constant(component);
        self.store_io(StorageKind::Output, IoVariable::Position, None, &[c], value);
    }

    fn support(&mut self, field: SupportBufferField, index: i32) -> OperandId {
        self.load_binding2(
            StorageKind::ConstantBuffer,
            SUPPORT_BUFFER_BINDING,
            C(field.value()),
            C(index),
        )
    }

    fn uses_depth_mode_emulation(&self) -> bool {
        self.tc.definitions.depth_mode()
            && !self.tc.accessor.query_host_supports_depth_clip_control()
    }

    /// `PrepareForVertexReturn()`.
    pub fn prepare_for_vertex_return(&mut self) {
        if self.tc.definitions.viewport_transform_disable() {
            let x = self.load_position(StorageKind::Output, 0);
            let y = self.load_position(StorageKind::Output, 1);
            let x_scale = self.support(SupportBufferField::ViewportInverse, 0);
            let y_scale = self.support(SupportBufferField::ViewportInverse, 1);
            let negative_one = self.const_f(-1.0);
            let fp32 = Instruction::FP32;
            let value = self.fp_fused_multiply_add(x, x_scale, negative_one, fp32);
            self.store_position(0, value);
            let value = self.fp_fused_multiply_add(y, y_scale, negative_one, fp32);
            self.store_position(1, value);
        }
        if self.uses_depth_mode_emulation() {
            let z = self.load_position(StorageKind::Output, 2);
            let w = self.load_position(StorageKind::Output, 3);
            let half_w = self.fp_multiply(w, F(0.5), Instruction::FP32);
            let value = self.fp_fused_multiply_add(z, F(0.5), half_w, Instruction::FP32);
            self.store_position(2, value);
        }
    }

    /// `PrepareForVertexReturn(out oldXLocal, out oldYLocal, out oldZLocal)`.
    pub fn prepare_for_vertex_return_locals(&mut self) -> [Option<OperandId>; 3] {
        let mut old = [None; 3];
        let save = |context: &mut Self, component| {
            let local = context.local();
            let value = context.load_position(StorageKind::Output, component);
            context.copy_to(local, value);
            local
        };
        if self.tc.definitions.viewport_transform_disable() {
            old[0] = Some(save(self, 0));
            old[1] = Some(save(self, 1));
        }
        if self.uses_depth_mode_emulation() {
            old[2] = Some(save(self, 2));
        }
        self.prepare_for_vertex_return();
        old
    }

    pub fn prepare_for_return(&mut self) -> Result<bool> {
        if self.is_non_main {
            return Ok(true);
        }
        let stage = self.tc.stage();
        if self.tc.definitions.last_in_vertex_pipeline
            && (stage == ShaderStage::Vertex || stage == ShaderStage::TessellationEvaluation)
            && !self.tc.flags.intersects(TranslationFlags::VertexA)
        {
            self.prepare_for_vertex_return();
        } else if stage == ShaderStage::Geometry {
            if self.tc.definitions.gp_passthrough
                && !self
                    .tc
                    .accessor
                    .query_host_supports_geometry_shader_passthrough()
            {
                self.emulate_passthrough();
            }
        } else if stage == ShaderStage::Fragment && !self.prepare_fragment_return()? {
            return Ok(false);
        }
        Ok(true)
    }

    fn write_position_output(&mut self, prim_index: i32) {
        let values = [0, 1, 2, 3].map(|component| {
            let prim = self.constant(prim_index);
            let c = self.constant(component);
            self.load_io(StorageKind::Input, IoVariable::Position, Some(prim), &[c])
        });
        for (component, value) in values.into_iter().enumerate() {
            self.store_position(component as i32, value);
        }
    }

    fn write_user_defined_output(&mut self, index: i32, prim_index: i32) {
        let values = [0, 1, 2, 3].map(|component| {
            let i = self.constant(index);
            let prim = self.constant(prim_index);
            let c = self.constant(component);
            self.load_io(
                StorageKind::Input,
                IoVariable::UserDefined,
                Some(i),
                &[prim, c],
            )
        });
        for (component, value) in values.into_iter().enumerate() {
            let i = self.constant(index);
            let c = self.constant(component as i32);
            self.store_io(
                StorageKind::Output,
                IoVariable::UserDefined,
                None,
                &[i, c],
                value,
            );
        }
    }

    fn emulate_passthrough(&mut self) {
        let topology = self.tc.definitions.input_topology();
        let (start, end, step) = match topology {
            InputTopology::LinesAdjacency => (1, 3, 1),
            InputTopology::TrianglesAdjacency => (0, 6, 2),
            _ => (0, topology.input_vertex_count_no_adjacency(), 1),
        };
        // A primitive whose viewport mask is 0 goes to no viewport: the hardware drops it.
        let mut culled = None;
        if self.uses_viewport_mask() && self.tc.accessor.query_host_supports_viewport_mask() {
            let label = self.label();
            let zero = self.constant(0);
            let mask = self.load_io(StorageKind::Output, IoVariable::ViewportMask, None, &[zero]);
            let is_zero = self.icompare_equal(mask, C(0));
            self.branch_if_true(label, is_zero);
            culled = Some(label);
        }
        let mut prim_index = start;
        while prim_index < end {
            self.write_position_output(prim_index);
            let usage = &self.program.attribute_usage;
            let mut attributes = if self.tc.accessor.query_geometry_input_fixed() {
                !usage.used_output_attributes
            } else {
                usage.passthrough_attributes
            };
            while attributes != 0 {
                let index = attributes.trailing_zeros() as i32;
                self.write_user_defined_output(index, prim_index);
                attributes &= !(1i32.wrapping_shl(index as u32));
            }
            self.emit_vertex();
            prim_index += step;
        }
        self.end_primitive();
        if let Some(culled) = culled {
            self.mark_label(culled);
        }
    }

    /// The fragment part of `PrepareForReturn`: false when the alpha test never passes.
    fn prepare_fragment_return(&mut self) -> Result<bool> {
        self.generate_alpha_to_coverage_dither_discard();
        let supports_bgra = self.tc.accessor.query_host_supports_bgra_format();
        if self.tc.definitions.omap_depth {
            let src = self.register(self.tc.get_depth_register(), RegisterType::Gpr);
            self.store_io(
                StorageKind::Output,
                IoVariable::FragmentOutputDepth,
                None,
                &[],
                src,
            );
        }
        let alpha_test = self.tc.definitions.alpha_test_compare();
        if alpha_test != AlphaTestOp::Always {
            if alpha_test == AlphaTestOp::Never {
                self.discard();
            } else if self.tc.definitions.omap_targets & 8 != 0 {
                let comparator = match alpha_test {
                    AlphaTestOp::Equal => Instruction::CompareEqual,
                    AlphaTestOp::Greater => Instruction::CompareGreater,
                    AlphaTestOp::GreaterOrEqual => Instruction::CompareGreaterOrEqual,
                    AlphaTestOp::Less => Instruction::CompareLess,
                    AlphaTestOp::LessOrEqual => Instruction::CompareLessOrEqual,
                    AlphaTestOp::NotEqual => Instruction::CompareNotEqual,
                    _ => fail!("Invalid alpha test operation \"{}\".", alpha_test.name()),
                };
                let alpha = self.register(3, RegisterType::Gpr);
                let reference = self.const_f(self.tc.definitions.alpha_test_reference());
                let pass = self.value(Instruction::FP32 | comparator, &[alpha, reference]);
                let pass_label = self.label();
                self.branch_if_true(pass_label, pass);
                self.discard();
                self.mark_label(pass_label);
            }
        }
        // Nothing to output if the alpha test always fails.
        if alpha_test == AlphaTestOp::Never {
            return Ok(false);
        }
        let omap = self.tc.definitions.omap_targets;
        let mut reg_index_base = 0;
        for rt in 0..8 {
            for component in 0..4 {
                if omap & (1i32.wrapping_shl((rt * 4 + component) as u32)) == 0 {
                    continue;
                }
                let src = self.register(reg_index_base + component, RegisterType::Gpr);
                // B <-> R swap for BGRA formats.
                if !supports_bgra && (component == 0 || component == 2) {
                    let is_bgra = self.support(SupportBufferField::FragmentIsBgra, rt);
                    let label_is_bgra = self.label();
                    let label_end = self.label();
                    self.branch_if_true(label_is_bgra, is_bgra);
                    self.store_color(rt, component, src);
                    self.branch(label_end);
                    self.mark_label(label_is_bgra);
                    self.store_color(rt, 2 - component, src);
                    self.mark_label(label_end);
                } else {
                    self.store_color(rt, component, src);
                }
            }
            if omap & (0xf << (rt * 4)) != 0 {
                reg_index_base += 4;
            }
        }
        Ok(true)
    }

    fn store_color(&mut self, rt: i32, component: i32, value: OperandId) {
        let rt = self.constant(rt);
        let component = self.constant(component);
        self.store_io(
            StorageKind::Output,
            IoVariable::FragmentOutputColor,
            None,
            &[rt, component],
            value,
        );
    }

    fn generate_alpha_to_coverage_dither_discard(&mut self) {
        if !self.tc.definitions.alpha_to_coverage_dither_enable()
            || self.tc.definitions.omap_targets & 8 == 0
        {
            return;
        }
        // 11 11 11 10 10 10 10 00
        // 11 01 01 01 01 00 00 00
        let dither_mask = self.constant(0xfbb9_9110_u32 as i32);
        let [frag_x, frag_y] = [0, 1].map(|component| {
            let c = self.constant(component);
            self.load_io(StorageKind::Input, IoVariable::FragmentCoord, None, &[c])
        });
        let converted = self.fp32_convert_to_u32(frag_x);
        let x = self.bitwise_and(converted, C(1));
        let converted = self.fp32_convert_to_u32(frag_y);
        let y = self.bitwise_and(converted, C(1));
        let shifted = self.shift_left(y, C(1));
        let xy = self.bitwise_or(x, shifted);

        let alpha = self.register(3, RegisterType::Gpr);
        let saturated = self.fp_saturate(alpha, Instruction::FP32);
        let scaled = self.fp_multiply(saturated, F(8.0), Instruction::FP32);
        let converted = self.fp32_convert_to_u32(scaled);
        let quantized = self.iminimum_u32(converted, C(7));
        let shifted = self.shift_left(quantized, C(2));
        let shift = self.bitwise_or(shifted, xy);
        let shifted = self.shift_right_u32(dither_mask, shift);
        let opaque = self.bitwise_and(shifted, C(1));

        let end = self.label();
        self.branch_if_true(end, opaque);
        self.discard();
        self.mark_label(end);
    }
}
