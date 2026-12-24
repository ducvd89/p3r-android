//! `Translator.CreateContext` and `TranslatorContext.Translate`, and the driver around them (`dmsh_xlate`'s `Main`): one job and its
//! code to the SPIR-V module and `res.json`.
//!
//! Left out, as no job of this game reaches them (an error where one could): vertex and geometry as compute, the two-context
//! `Translate`, the passthrough shaders, transform feedback emulation, task and mesh programs, Metal, GLSL, Maxwell code, the
//! FP64-to-FP32 retry and `VertexCounterLowering` (no module declares FP64; no shader has that code).

use std::panic::{AssertUnwindSafe, catch_unwind};

use crate::accessor::{Accessor, Bindings, translate_job, translation_flags};
use crate::ast::SharedSpillInfo;
use crate::ast::build::make_structured_program;
use crate::decode::decode_shader;
use crate::defs::HostCapabilities;
use crate::emit::{TranslatorContext, emit_shader};
use crate::error::{Error, Result, fail};
use crate::helpers::HelperFunctionManager;
use crate::ir::{BlockId, ControlFlowGraph, Function, Ir};
use crate::job::{self, Job};
use crate::library::sha256;
use crate::opt::{self, OptimizerPasses};
use crate::resources::{ResourceManager, ResourceReservations, ShaderProgramInfo, program_resources};
use crate::spirv::{CodeGenParameters, generate};
use crate::ssa;
use crate::transform::{self, TransformContext};
use crate::types::{FeatureFlags, ShaderStage, TargetApi, TargetLanguage, TranslationFlags};

/// The code whose visibility counter `VertexCounterLowering` rewrites.
const COUNTER_CODE_HASH: [u8; 32] = [
    0xf5, 0xf4, 0xd2, 0x31, 0x49, 0x56, 0x5a, 0xcd, 0x85, 0x2f, 0x6b, 0x70, 0x91, 0xf6, 0x4c,
    0xc8, 0xcb, 0x3a, 0xa0, 0x19, 0xcc, 0xb3, 0x3b, 0xa3, 0xf8, 0x8c, 0xed, 0x62, 0xc6, 0xd1,
    0xff, 0x7b,
];

/// Names this translator and its sources: it changes when the output could.
pub fn id() -> String {
    format!("p3r-shader {}", env!("P3R_SHADER_SOURCE_ID"))
}

struct Program {
    words: Vec<u32>,
    resources: job::Resources,
}

impl Bindings for Program {
    fn textures(&self) -> &[job::Texture] {
        &self.resources.textures
    }

    fn images(&self) -> &[job::Texture] {
        &self.resources.images
    }
}

/// The module and the text of `res.json` for `job`, whose machine code is `code`. It is an error where the C# throws.
pub fn translate(job: &Job, code: &[u8]) -> Result<(Vec<u8>, Vec<u8>)> {
    // A safety net only: an input that reaches a panic is still an error to the caller.
    catch_unwind(AssertUnwindSafe(|| drive(job, code))).unwrap_or_else(|panic| {
        let text = panic
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| panic.downcast_ref::<&str>().copied())
            .unwrap_or("unknown");
        Err(Error(format!("translator panic: {text}")))
    })
}

/// `Main` for one job.
fn drive(job: &Job, code: &[u8]) -> Result<(Vec<u8>, Vec<u8>)> {
    let (program, _) = translate_job(job, code, |accessor| translate_program(job, accessor))?;

    if uses_float64(&program.words) {
        fail!("unsupported: the module declares FP64 (the DoubleToFloat retry)");
    }
    if job.stage == "vs" && sha256::digest(code) == COUNTER_CODE_HASH {
        fail!("unsupported: the visibility counter shader (VertexCounterLowering)");
    }

    let spirv = program.words.iter().flat_map(|w| w.to_le_bytes()).collect();
    Ok((spirv, program.resources.write().into_bytes()))
}

fn uses_float64(words: &[u32]) -> bool {
    let mut i = 5;
    while i + 3 <= words.len() {
        let word = words[i];
        if word & 0xffff == 22 && word >> 16 == 3 && words[i + 2] == 64 {
            return true;
        }
        i += (word >> 16).max(1) as usize;
    }
    false
}

/// `Translator.CreateContext` and `TranslatorContext.Translate(asCompute: false)`.
fn translate_program<'a>(job: &Job, accessor: &Accessor<'a>) -> Result<Program> {
    let flags = translation_flags(job);
    let mut decoded = decode_shader(accessor, flags).map_err(|e| Error(e.0))?;
    let stage = decoded.definitions.stage;

    // `CreateResourceManager`.
    let reservations = ResourceReservations::new(
        accessor,
        false,
        true,
        Some(crate::defs::IoUsage::new(FeatureFlags::None, 0, -1)),
        decoded.program.io_usage(),
    );
    let mut manager = ResourceManager::new(stage, accessor, Some(reservations));
    manager.set_uniform_bounds(flags.has_flag(TranslationFlags::MetalUniformBounds))?;
    manager.set_buffer_image_bias(flags.has_flag(TranslationFlags::MetalBufferImageBias))?;
    manager.set_storage_bounds(flags.has_flag(TranslationFlags::MetalStorageBounds))?;

    let mut used_features = decoded.program.used_features;
    manager.set_current_local_memory(
        decoded.local_memory_size,
        used_features.has_flag(FeatureFlags::LocalMemory),
    );
    if stage == ShaderStage::Compute {
        manager.set_current_shared_memory(
            accessor.query_compute_shared_memory_size(),
            used_features.has_flag(FeatureFlags::SharedMemory),
        );
    }

    let mut ir = Ir::default();
    let mut context = TranslatorContext::new(accessor, flags, decoded.definitions.clone());
    let mut code = Vec::new();
    emit_shader(
        &mut context,
        &mut ir,
        &mut manager,
        &mut decoded.program,
        true,
        &mut code,
    )?;
    let definitions = context.definitions;

    if stage == ShaderStage::Compute {
        spill_shared_memory(accessor, &mut manager)?;
    }

    let mut cfgs = Vec::with_capacity(code.len());
    let mut frus = Vec::with_capacity(code.len());
    for (i, operations) in code.iter().enumerate() {
        let cfg = ControlFlowGraph::create(&mut ir, operations)?;
        frus.push(match i {
            0 => None,
            _ => Some(ssa::register_usage::run_pass(&mut ir, &cfg)?),
        });
        cfgs.push(cfg);
    }

    let mut hfm = HelperFunctionManager::new(cfgs.len(), stage);
    for (i, cfg) in cfgs.iter().enumerate() {
        let (in_arguments_count, out_arguments_count) = match &frus[i] {
            Some(fru) => (fru.in_arguments.len() as i32, fru.out_arguments.len() as i32),
            None => (0, 0),
        };
        if !cfg.blocks.is_empty() {
            ssa::prepare(&mut ir, cfg, &frus)?;
            let mut passes = Passes {
                manager: &mut manager,
                hfm: &mut hfm,
                accessor,
            };
            opt::run_pass(&mut ir, &cfg.blocks, stage, &mut used_features, &mut passes)?;
            transform::run_pass(&mut TransformContext {
                ir: &mut ir,
                hfm: &mut hfm,
                blocks: &cfg.blocks,
                resource_manager: &mut manager,
                accessor,
                stage,
                used_features: &mut used_features,
            })?;
        }
        hfm.set_function(
            i,
            Function {
                blocks: cfg.blocks.clone(),
                name: format!("fun{i}"),
                returns_value: false,
                in_arguments_count,
                out_arguments_count,
            },
        )?;
    }

    transform::shared_memory_fence(&mut ir, &mut hfm, stage, used_features)?;
    let functions = hfm.into_functions()?;
    manager.unify_array_types(&mut ir, &functions)?;

    // `Generate`.
    let attribute_usage = &decoded.program.attribute_usage;
    let (tree, info) = make_structured_program(
        &mut ir,
        &functions,
        attribute_usage,
        &definitions,
        &mut manager,
    )?;
    let program_info = ShaderProgramInfo::new(
        &manager,
        &definitions,
        &definitions,
        used_features,
        decoded.program.clip_distances_written,
    );
    let words = generate(
        &tree,
        &info,
        CodeGenParameters {
            attribute_usage,
            definitions: &definitions,
            properties: &manager.properties,
            host_capabilities: HostCapabilities::new(accessor, flags),
            target_api: TargetApi::Vulkan,
        },
    )?;

    Ok(Program {
        words,
        resources: program_resources(&job.key, &job.stage, &program_info, accessor, 0),
    })
}

/// `TranslatorContext.SpillSharedMemory`.
fn spill_shared_memory(accessor: &Accessor, manager: &mut ResourceManager) -> Result<()> {
    let max = accessor.query_host_compute_shared_memory_max();
    let id = manager.shared_memory_id;
    if max <= 0 || id < 0 {
        return Ok(());
    }
    let Some(main) = manager.properties.shared_memories.get(&id) else {
        fail!("no shared memory {id}");
    };
    let words = main.array_length;
    let total = manager
        .properties
        .shared_memories
        .values()
        .fold(0i32, |total, m| {
            total.wrapping_add(m.array_length.wrapping_mul(4))
        });
    if total <= max {
        return Ok(());
    }
    let Some(binding) = manager.try_get_storage_buffer_binding(
        opt::g2s::GMEM_MAP_CB_SLOT,
        opt::g2s::SHARED_SPILL_CB_OFFSET,
        true,
    ) else {
        fail!(
            "Shared memory of {total} bytes is over the host's {max} and no storage buffer binding is left for it."
        );
    };
    manager.properties.shared_spill = Some(SharedSpillInfo {
        memory_id: id,
        binding,
        words,
    });
    let slice = words.wrapping_mul(4);
    accessor.record_shared_spill(slice, total.wrapping_sub(slice));
    accessor.log(&format!(
        "shared memory of {slice} bytes moved to a storage buffer slice per workgroup ({total} bytes in all, the host's limit {max})"
    ));
    Ok(())
}

struct Passes<'c, 'a> {
    manager: &'c mut ResourceManager<'a>,
    hfm: &'c mut HelperFunctionManager,
    accessor: &'c Accessor<'a>,
}

impl OptimizerPasses for Passes<'_, '_> {
    fn try_get_constant_buffer_slot(&self, binding: i32) -> Option<i32> {
        self.manager.try_get_constant_buffer_slot(binding)
    }

    fn global_to_storage(
        &mut self,
        ir: &mut Ir,
        blocks: &[BlockId],
        _used_features: &mut FeatureFlags,
    ) -> Result<()> {
        opt::g2s::run_pass(
            ir,
            self.hfm,
            blocks,
            self.manager,
            self.accessor,
            TargetLanguage::Spirv,
            true,
        )
    }

    fn forward_local_handles(&mut self, ir: &mut Ir, blocks: &[BlockId]) -> Result<()> {
        opt::bindless::forward_local_handles(ir, blocks, self.manager, self.hfm, self.accessor)
    }

    fn bindless_to_array(&mut self, ir: &mut Ir, block: BlockId) -> Result<()> {
        transform::to_array::run_pass(ir, block, self.manager, self.accessor)
    }

    fn bindless_elimination(
        &mut self,
        ir: &mut Ir,
        block: BlockId,
        defer_several: bool,
    ) -> Result<()> {
        opt::bindless::run_pass(ir, block, self.manager, self.accessor, defer_several)
    }
}
