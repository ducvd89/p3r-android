//! The Ampere emitters, and `Translator.EmitShader`'s walk of a decoded program.

pub mod ampere_flow;
pub mod attribute_map;
pub mod common;
pub mod context;
pub mod enums;
pub mod float;
mod insts;
mod insts_memory;
pub mod int;
pub mod mem;
pub mod resources;
pub mod surface;
pub mod tex;
mod walk;

pub use context::{C, Cb, EmitterContext, F, TranslatorContext};
pub use resources::{Resources, TextureBindingRequest};
pub use walk::emit_shader;

use crate::decode::{InstEmitter, InstOp};
use crate::error::{Error, Result};

/// The error of an emitter that is not ported.
pub fn unsupported(name: &str) -> Result<()> {
    Err(Error(format!("unsupported: {name}")))
}

/// `AUnsupported`.
fn a_unsupported(op: InstOp) -> Result<()> {
    let x = op.ampere();
    Err(Error(format!(
        "Ampere instruction {:03x} at 0x{:x} ({:016x}{:016x}) is not implemented",
        x.opcode(),
        op.address,
        x.hi,
        x.lo
    )))
}

/// `op.Emitter(context)`; `op` is `context.curr_op`.
pub fn emit(context: &mut EmitterContext, op: InstOp, emitter: InstEmitter) -> Result<()> {
    use InstEmitter as E;
    match emitter {
        E::AUnsupported => a_unsupported(op),
        E::ANop => common::a_nop(context),
        E::ARedux => common::a_redux(context),
        E::AStageMemory => common::a_stage_memory(context),
        E::ABra => ampere_flow::a_bra(context),
        E::ABrx => ampere_flow::a_brx(context),
        E::ACall => ampere_flow::a_call(context),
        E::AExit => ampere_flow::a_exit(context),
        E::AKill => ampere_flow::a_kill(context),
        E::ARet => ampere_flow::a_ret(context),
        E::AF2fp => float::a_f2fp(context),
        E::AF2i => float::a_f2i(context),
        E::AFadd => float::a_fadd(context),
        E::AFfma => float::a_ffma(context),
        E::AFmnmx => float::a_fmnmx(context),
        E::AFmul => float::a_fmul(context),
        E::AFrnd => float::a_frnd(context),
        E::AFsel => float::a_fsel(context),
        E::AFset => float::a_fset(context),
        E::AFsetp => float::a_fsetp(context),
        E::AHadd2 => float::a_hadd2(context),
        E::AHsetp2 => float::a_hsetp2(context),
        E::AI2f => float::a_i2f(context),
        E::AI2fp => float::a_i2fp(context),
        E::AMufu => float::a_mufu(context),
        E::ABrev => int::a_brev(context),
        E::ACs2r => int::a_cs2r(context),
        E::AFlo => int::a_flo(context),
        E::AFswzadd => int::a_fswzadd(context),
        E::AIabs => int::a_iabs(context),
        E::AIadd3 => int::a_iadd3(context),
        E::AImad => int::a_imad(context),
        E::AImadHi => int::a_imad_hi(context),
        E::AImadWide => int::a_imad_wide(context),
        E::AImnmx => int::a_imnmx(context),
        E::AIsetp => int::a_isetp(context),
        E::ALdc => int::a_ldc(context),
        E::ALea => int::a_lea(context),
        E::ALop3 => int::a_lop3(context),
        E::AMov => int::a_mov(context),
        E::AP2r => int::a_p2r(context),
        E::APixelCovered => int::a_pixel_covered(context),
        E::APlop3 => int::a_plop3(context),
        E::APopc => int::a_popc(context),
        E::APrmt => int::a_prmt(context),
        E::AR2p => int::a_r2p(context),
        E::AR2ur => int::a_r2ur(context),
        E::AS2r => int::a_s2r(context),
        E::ASel => int::a_sel(context),
        E::AShf => int::a_shf(context),
        E::AShfl => int::a_shfl(context),
        E::AUMov => int::a_umov(context),
        E::AUldc => int::a_uldc(context),
        E::AVote => int::a_vote(context),
        E::AAld => mem::a_ald(context),
        E::AAst => mem::a_ast(context),
        E::AAtomg => mem::a_atomg(context),
        E::AAtoms => mem::a_atoms(context),
        E::AIpa => mem::a_ipa(context),
        E::ALdLocalShared => mem::a_ld_local_shared(context),
        E::ALdg => mem::a_ldg(context),
        E::ALepc => mem::a_lepc(context),
        E::AOut => mem::a_out(context),
        E::AStLocalShared => mem::a_st_local_shared(context),
        E::AStg => mem::a_stg(context),
        E::ABar => tex::a_bar(context),
        E::ASuatom => tex::a_suatom(context),
        E::ASured => tex::a_sured(context),
        E::ASurface => tex::a_surface(context),
        E::ATex => tex::a_tex(context),
        E::ATxq => tex::a_txq(context),
        // Registered by the C#, met by none of this game's shaders.
        E::AAtomgCas
        | E::AAtomsCas
        | E::ABmsk
        | E::AErrbar
        | E::AF2f
        | E::AF2i64
        | E::AF2ip
        | E::AGuardCull
        | E::AHfma2
        | E::AHmma
        | E::AHmnmx2
        | E::AHmul2
        | E::AHset2
        | E::AI2f64
        | E::ALdTram
        | E::ALdcBindless
        | E::ALdsm
        | E::AMatch
        | E::AMembar
        | E::AMovm
        | E::ARed
        | E::ASgxt
        | E::ASuatomCas
        | E::AUp2ur => unsupported(emitter.name()),
    }
}
