//! `AmpereTable` of InstEmitAmpere.cs and the `Register*` functions it calls, resolved (a later registration replaces an earlier one).
//! Emitters keep the C# method names, which dump A writes.

use super::{InstEmitter as E, InstName as N, InstProps};

macro_rules! names {
    ($(#[$m:meta])* $type:ident: $($(#[$vm:meta])* $v:ident),* $(,)?) => {
        $(#[$m])*
        #[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
        pub enum $type {
            $($(#[$vm])* $v),*
        }

        impl $type {
            pub const ALL: &[$type] = &[$($type::$v),*];

            /// The C#'s name of it.
            pub fn name(self) -> &'static str {
                match self {
                    $($type::$v => stringify!($v)),*
                }
            }
        }
    };
}

names!(
    #[derive(Default)]
    #[allow(non_camel_case_types)]
    InstName:
    #[default] Invalid, Al2p, Ald, Ast, Atom, AtomCas, Atoms, AtomsCas, B2r, Bar, Bfe, Bfi, Bpt, Bra, Brk, Brx, Cal, Cctl, Cctll, Cctlt, Cont, Cset, Csetp, Cs2r, Dadd, Depbar, Dfma, Dmnmx, Dmul, Dset, Dsetp, Exit, F2f, F2i, Fadd, Fadd32i, Fchk, Fcmp, Ffma, Ffma32i, Flo, Fmnmx, Fmul, Fmul32i, Fset, Fsetp, Fswzadd, Getcrsptr, Getlmembase, Hadd2, Hadd232i, Hfma2, Hmul2, Hmul232i, Hset2, Hsetp2, I2f, I2i, Iadd, Iadd32i, Iadd3, Icmp, Ide, Idp, Imad, Imad32i, Imadsp, Imnmx, Imul, Imul32i, Ipa, Isberd, Iscadd, Iscadd32i, Iset, Isetp, Jcal, Jmp, Jmx, Kil, Ld, Ldc, Ldg, Ldl, Lds, Lea, LeaHi, Lepc, Longjmp, Lop, Lop3, Lop32i, Membar, Mov, Mov32i, Mufu, Nop, Out, P2r, Pbk, Pcnt, Pexit, Pixld, Plongjmp, Popc, Pret, Prmt, Pset, Psetp, R2b, R2p, Ram, Red, Ret, Rro, Rtt, S2r, Sam, Sel, Setcrsptr, Setlmembase, Shf, Shf_2, Shf_3, Shf_4, Shfl, Shl, Shr, Ssy, St, Stg, Stl, Stp, Sts, SuatomB, Suatom, SuatomB2, SuatomCasB, SuatomCas, SuldDB, SuldD, SuldB, Suld, SuredB, Sured, SustDB, SustD, SustB, Sust, Sync, Tex, TexB, Texs, TexsF16, Tld, TldB, Tlds, TldsF16, Tld4, Tld4B, Tld4s, Tld4sF16, Tmml, TmmlB, Txa, Txd, TxdB, Txq, TxqB, Vabsdiff, Vabsdiff4, Vadd, Vmad, Vmnmx, Vote, Votevtg, Vset, Vsetp, Vshl, Vshr, Xmad
);

names!(
    /// The `InstEmit` method of an instruction.
    InstEmitter:
    AUnsupported, ABra, ABrx, AExit, AKill, ARet, ACall, ANop, AErrbar, AUMov, AUp2ur, ACs2r, AS2r, APixelCovered, AR2ur, AUldc, ALdc, ALdcBindless, AFswzadd, AR2p, AP2r, APlop3, AGuardCull, AVote, AShfl, AIpa, ALdTram, AAld, AAst, ALdg, AAtoms, AStg, ARed, AAtomg, AAtomgCas, ALdLocalShared, AStLocalShared, AAtomsCas, AMembar, ATex, ATxq, ASurface, ASuatom, ASuatomCas, ASured, ABar, AHmma, ALdsm, AMovm, AMatch, ARedux, AStageMemory, ALepc, AFadd, AFmul, AFfma, AFmnmx, AFset, AFsetp, AFsel, AMufu, AF2i, AI2f, AF2i64, AI2f64, AI2fp, AF2ip, AFrnd, AF2f, AF2fp, AHadd2, AHmul2, AHfma2, AMov, ASel, AIsetp, AIadd3, AImad, AImadWide, AImadHi, ALop3, AShf, ALea, AImnmx, AIabs, APrmt, APopc, AFlo, ABrev, ASgxt, ABmsk, AHsetp2, AHset2, AHmnmx2, AOut
);

#[derive(Clone, Copy, Debug)]
pub struct Entry {
    pub name: InstName,
    pub emitter: InstEmitter,
    pub props: InstProps,
    /// A uniform-datapath instruction: its guard (12..15) names a uniform predicate.
    pub uniform_guard: bool,
    pub writes_rd: bool,
}

const fn e(
    name: N,
    emitter: E,
    props: InstProps,
    uniform_guard: bool,
    writes_rd: bool,
) -> Option<Entry> {
    Some(Entry {
        name,
        emitter,
        props,
        uniform_guard,
        writes_rd,
    })
}

const NONE: InstProps = InstProps::NONE;
const BRA: InstProps = InstProps::BRA;
const TEX: InstProps = InstProps::TEX;

/// By the whole 12-bit opcode.
pub(super) fn exact(opcode: u16) -> Option<Entry> {
    match opcode {
        0x203 => e(N::P2r, E::AP2r, NONE, false, true),
        0x204 => e(N::R2p, E::AR2p, NONE, false, false),
        0x23a => e(N::Mov, E::AMovm, NONE, false, true),
        0x23c => e(N::Hfma2, E::AHmma, NONE, false, true),
        0x321 => e(N::Ald, E::AAld, NONE, false, true),
        0x322 => e(N::Ast, E::AAst, NONE, false, false),
        0x326 => e(N::Ipa, E::AIpa, NONE, false, true),
        0x34e => e(N::Lepc, E::ALepc, NONE, false, true),
        0x357 => e(N::Nop, E::ANop, NONE, false, false),
        0x361 => e(N::Tex, E::ATex, TEX, false, true),
        0x364 => e(N::Tld4, E::ATex, TEX, false, true),
        0x367 => e(N::Tld, E::ATex, TEX, false, true),
        0x36a => e(N::Tmml, E::ATex, TEX, false, true),
        0x36d => e(N::Txd, E::ATex, TEX, false, true),
        0x370 => e(N::Txq, E::ATxq, TEX, false, true),
        0x381 => e(N::Ldg, E::ALdg, NONE, false, true),
        0x386 => e(N::Stg, E::AStg, NONE, false, false),
        0x387 => e(N::Stl, E::AStLocalShared, NONE, false, false),
        0x388 => e(N::Sts, E::AStLocalShared, NONE, false, false),
        0x389 => e(N::Shfl, E::AShfl, NONE, false, true),
        0x38c => e(N::Atoms, E::AAtoms, NONE, false, true),
        0x38d => e(N::Atoms, E::AAtomsCas, NONE, false, true),
        0x394 => e(N::Suatom, E::ASuatom, NONE, false, true),
        0x396 => e(N::Suatom, E::ASuatomCas, NONE, false, true),
        0x3a0 => e(N::Sured, E::ASured, NONE, false, false),
        0x3a1 => e(N::Vote, E::AMatch, NONE, false, true),
        0x3a8 => e(N::Atom, E::AAtomg, NONE, false, true),
        0x3a9 => e(N::Atom, E::AAtomgCas, NONE, false, true),
        0x3ad => e(N::Ipa, E::ALdTram, NONE, false, true),
        0x3c2 => e(N::Mov, E::AR2ur, NONE, false, true),
        0x3c4 => e(N::Vote, E::ARedux, NONE, false, false),
        0x526 => e(N::Ipa, E::AIpa, NONE, false, true),
        0x582 => e(N::Ldc, E::ALdcBindless, NONE, false, true),
        0x589 => e(N::Shfl, E::AShfl, NONE, false, true),
        0x593 => e(N::Suatom, E::ASuatom, NONE, false, true),
        0x595 => e(N::Suatom, E::ASuatomCas, NONE, false, true),
        0x59f => e(N::Sured, E::ASured, NONE, false, false),
        0x803 => e(N::P2r, E::AP2r, NONE, false, true),
        0x804 => e(N::R2p, E::AR2p, NONE, false, false),
        0x805 => e(N::Cs2r, E::ACs2r, NONE, false, true),
        0x806 => e(N::Vote, E::AVote, NONE, false, true),
        0x80d => e(N::Isetp, E::AGuardCull, NONE, false, false),
        0x81c => e(N::Psetp, E::APlop3, NONE, false, false),
        0x822 => e(N::Fswzadd, E::AFswzadd, NONE, false, true),
        0x83b => e(N::Lds, E::ALdsm, NONE, false, true),
        0x882 => e(N::Mov, E::AUMov, NONE, true, true),
        0x883 => e(N::P2r, E::AUp2ur, NONE, true, true),
        0x886 => e(N::Vote, E::AVote, NONE, false, true),
        0x89c => e(N::Psetp, E::APlop3, NONE, true, false),
        0x918 => e(N::Nop, E::ANop, NONE, false, false),
        0x919 => e(N::S2r, E::AS2r, NONE, false, true),
        0x91a => e(N::Nop, E::ANop, NONE, false, false),
        0x923 => e(N::Isberd, E::AStageMemory, NONE, false, true),
        0x925 => e(N::Pixld, E::APixelCovered, NONE, false, true),
        0x927 => e(N::Sts, E::AStageMemory, NONE, false, false),
        0x941 => e(N::Nop, E::ANop, NONE, false, false),
        0x942 => e(N::Nop, E::ANop, NONE, false, false),
        0x944 => e(N::Cal, E::ACall, BRA, false, false),
        0x945 => e(N::Nop, E::ANop, NONE, false, false),
        0x946 => e(N::Nop, E::ANop, NONE, false, false),
        0x947 => e(N::Bra, E::ABra, BRA, false, false),
        0x948 => e(N::Nop, E::ANop, NONE, false, false),
        0x949 => e(N::Brx, E::ABrx, BRA, false, false),
        0x94d => e(N::Exit, E::AExit, BRA, false, false),
        0x950 => e(N::Ret, E::ARet, BRA, false, false),
        0x957 => e(N::Nop, E::ANop, NONE, false, false),
        0x958 => e(N::Brx, E::ABrx, BRA, false, false),
        0x95b => e(N::Kil, E::AKill, BRA, false, false),
        0x981 => e(N::Ldg, E::ALdg, NONE, false, true),
        0x983 => e(N::Ldl, E::ALdLocalShared, NONE, false, true),
        0x984 => e(N::Lds, E::ALdLocalShared, NONE, false, true),
        0x986 => e(N::Stg, E::AStg, NONE, false, false),
        0x987 => e(N::Stl, E::AStLocalShared, NONE, false, false),
        0x988 => e(N::Sts, E::AStLocalShared, NONE, false, false),
        0x989 => e(N::Shfl, E::AShfl, NONE, false, true),
        0x98e => e(N::Red, E::ARed, NONE, false, false),
        0x992 => e(N::Membar, E::AMembar, NONE, false, false),
        0x998 => e(N::Suld, E::ASurface, NONE, false, true),
        0x99a => e(N::Suld, E::ASurface, NONE, false, true),
        0x99c => e(N::Sust, E::ASurface, NONE, false, false),
        0x99e => e(N::Sust, E::ASurface, NONE, false, false),
        0x9a8 => e(N::Atom, E::AAtomg, NONE, false, true),
        0x9ab => e(N::Membar, E::AErrbar, NONE, false, false),
        0x9c3 => e(N::S2r, E::AS2r, NONE, true, true),
        0xab9 => e(N::Ldc, E::AUldc, NONE, true, true),
        0xabb => e(N::Ldc, E::AUldc, NONE, true, true),
        0xb1d => e(N::Bar, E::ABar, NONE, false, false),
        0xb60 => e(N::Tex, E::ATex, TEX, false, true),
        0xb63 => e(N::Tld4, E::ATex, TEX, false, true),
        0xb66 => e(N::Tld, E::ATex, TEX, false, true),
        0xb69 => e(N::Tmml, E::ATex, TEX, false, true),
        0xb6c => e(N::Txd, E::ATex, TEX, false, true),
        0xb6f => e(N::Txq, E::ATxq, TEX, false, true),
        0xb82 => e(N::Ldc, E::ALdc, NONE, false, true),
        0xb97 => e(N::Suld, E::ASurface, NONE, false, true),
        0xb99 => e(N::Suld, E::ASurface, NONE, false, true),
        0xb9b => e(N::Sust, E::ASurface, NONE, false, false),
        0xb9d => e(N::Sust, E::ASurface, NONE, false, false),
        0xc82 => e(N::Mov, E::AUMov, NONE, true, true),
        0xf55 => e(N::Nop, E::ANop, NONE, false, false),
        0xf56 => e(N::Nop, E::ANop, NONE, false, false),
        0xf60 => e(N::Tex, E::ATex, TEX, false, true),
        0xf63 => e(N::Tld4, E::ATex, TEX, false, true),
        0xf66 => e(N::Tld, E::ATex, TEX, false, true),
        0xf69 => e(N::Tmml, E::ATex, TEX, false, true),
        0xf6c => e(N::Txd, E::ATex, TEX, false, true),
        0xf6f => e(N::Txq, E::ATxq, TEX, false, true),
        0xf89 => e(N::Shfl, E::AShfl, NONE, false, true),
        0xf8c => e(N::Atoms, E::AAtoms, NONE, false, true),
        _ => None,
    }
}

/// ALU instructions by their 9-bit opcode (bits 9..11 are the operand form).
pub(super) fn alu(opcode: u16) -> Option<Entry> {
    match opcode {
        0x002 => e(N::Mov, E::AMov, NONE, false, true),
        0x007 => e(N::Sel, E::ASel, NONE, false, true),
        0x008 => e(N::Sel, E::AFsel, NONE, false, true),
        0x009 => e(N::Fmnmx, E::AFmnmx, NONE, false, true),
        0x00a => e(N::Fset, E::AFset, NONE, false, true),
        0x00b => e(N::Fsetp, E::AFsetp, NONE, false, false),
        0x00c => e(N::Isetp, E::AIsetp, NONE, false, false),
        0x010 => e(N::Iadd3, E::AIadd3, NONE, false, true),
        0x011 => e(N::Lea, E::ALea, NONE, false, true),
        0x012 => e(N::Lop3, E::ALop3, NONE, false, true),
        0x013 => e(N::I2i, E::AIabs, NONE, false, true),
        0x016 => e(N::Prmt, E::APrmt, NONE, false, true),
        0x017 => e(N::Imnmx, E::AImnmx, NONE, false, true),
        0x019 => e(N::Shf, E::AShf, NONE, false, true),
        0x01a => e(N::Bfe, E::ASgxt, NONE, false, true),
        0x01b => e(N::Bfe, E::ABmsk, NONE, false, true),
        0x020 => e(N::Fmul, E::AFmul, NONE, false, true),
        0x021 => e(N::Fadd, E::AFadd, NONE, false, true),
        0x023 => e(N::Ffma, E::AFfma, NONE, false, true),
        0x024 => e(N::Imad, E::AImad, NONE, false, true),
        0x025 => e(N::Imad, E::AImadWide, NONE, false, true),
        0x027 => e(N::Imad, E::AImadHi, NONE, false, true),
        0x030 => e(N::Hadd2, E::AHadd2, NONE, false, true),
        0x031 => e(N::Hfma2, E::AHfma2, NONE, false, true),
        0x032 => e(N::Hmul2, E::AHmul2, NONE, false, true),
        0x033 => e(N::Hset2, E::AHset2, NONE, false, true),
        0x034 => e(N::Hsetp2, E::AHsetp2, NONE, false, false),
        0x03e => e(N::F2f, E::AF2fp, NONE, false, true),
        0x040 => e(N::Hadd2, E::AHmnmx2, NONE, false, true),
        0x043 => e(N::F2i, E::AF2ip, NONE, false, true),
        0x045 => e(N::I2f, E::AI2fp, NONE, false, true),
        0x085 => e(N::Imnmx, E::AImnmx, NONE, true, true),
        0x087 => e(N::Sel, E::ASel, NONE, true, true),
        0x08c => e(N::Isetp, E::AIsetp, NONE, true, false),
        0x090 => e(N::Iadd3, E::AIadd3, NONE, true, true),
        0x091 => e(N::Lea, E::ALea, NONE, true, true),
        0x092 => e(N::Lop3, E::ALop3, NONE, true, true),
        0x096 => e(N::Prmt, E::APrmt, NONE, true, true),
        0x099 => e(N::Shf, E::AShf, NONE, true, true),
        0x09a => e(N::Bfe, E::ASgxt, NONE, true, true),
        0x0a4 => e(N::Imad, E::AImad, NONE, true, true),
        0x0a5 => e(N::Imad, E::AImadWide, NONE, true, true),
        0x0bd => e(N::Flo, E::AFlo, NONE, true, true),
        0x0be => e(N::Flo, E::ABrev, NONE, true, true),
        0x0bf => e(N::Popc, E::APopc, NONE, true, true),
        0x100 => e(N::Flo, E::AFlo, NONE, false, true),
        0x101 => e(N::Flo, E::ABrev, NONE, false, true),
        0x104 => e(N::F2f, E::AF2f, NONE, false, true),
        0x105 => e(N::F2i, E::AF2i, NONE, false, true),
        0x106 => e(N::I2f, E::AI2f, NONE, false, true),
        0x107 => e(N::F2f, E::AFrnd, NONE, false, true),
        0x108 => e(N::Mufu, E::AMufu, NONE, false, true),
        0x109 => e(N::Popc, E::APopc, NONE, false, true),
        0x111 => e(N::F2i, E::AF2i64, NONE, false, true),
        0x112 => e(N::I2f, E::AI2f64, NONE, false, true),
        0x124 => e(N::Out, E::AOut, NONE, false, true),
        _ => None,
    }
}
