//! The SDK's video decoders under `movie::Decoder` (`nn::codec`) and their sync point events
//! (`nn::syncpt`). Only the SDK's movie module binds them, from the decoder the host replaces
//! (`movie`), so nothing decodes through them. The SDK's own would call a service the host does not
//! run, so each is answered with a failure.

use crate::hle::{ForceEntry, NnResult, RES_FAIL, RES_OK};
use std::ffi::c_void;

macro_rules! answer {
    ($f:ident, $($sym:literal),+ $(,)?) => {
        $(const _: () = {
            #[used]
            #[unsafe(link_section = "swforce")]
            static E: ForceEntry =
                ForceEntry { name: $sym.as_ptr(), f: $f as *const c_void, why: c"no video decoder outside movie::Decoder".as_ptr() };
        };)+
    };
}

extern "C" fn succeed() -> NnResult {
    RES_OK
}

/// Also stands for the functions that return nothing.
extern "C" fn fail() -> NnResult {
    RES_FAIL
}

/// False, and the null handle.
extern "C" fn nothing() -> u32 {
    0
}

/// `VideoDecoderImagePreference`, returned in memory.
#[repr(C)]
struct Preference([u32; 6]);

extern "C" fn no_preference() -> Preference {
    Preference([0; 6])
}

answer!(
    succeed,
    c"_ZN2nn5codec5video10InitializeEv",
    c"_ZN2nn5codec5video8FinalizeEv",
);
answer!(
    no_preference,
    c"_ZN2nn5codec25MakeDecodeImagePreferenceEttNS0_24VideoDecoderOutputFormatENS0_9CodecModeE",
    c"_ZN2nn5codec3sdk34MakeDecodeImagePreferenceForCompatEttNS0_24VideoDecoderOutputFormatENS0_9CodecModeE",
);
answer!(
    nothing,
    c"_ZN2nn5codec36GetDecoderImagePoolNativeImageHandleEPKNS0_25VideoDecoderImagePoolTypeEj",
    c"_ZN2nn6syncpt3sdk21TryWaitSyncPointEventEPKNS1_18SyncPointEventTypeE",
);
answer!(
    fail,
    c"_ZN2nn5codec14StopAv1DecoderEPNS0_14Av1DecoderTypeE",
    c"_ZN2nn5codec14StopVp8DecoderEPNS0_14Vp8DecoderTypeE",
    c"_ZN2nn5codec14StopVp9DecoderEPNS0_14Vp9DecoderTypeE",
    c"_ZN2nn5codec15FlushAv1DecoderEPNS0_14Av1DecoderTypeE",
    c"_ZN2nn5codec15FlushVp8DecoderEPNS0_14Vp8DecoderTypeE",
    c"_ZN2nn5codec15FlushVp9DecoderEPNS0_14Vp9DecoderTypeE",
    c"_ZN2nn5codec15StartAv1DecoderEPNS0_14Av1DecoderTypeE",
    c"_ZN2nn5codec15StartVp8DecoderEPNS0_14Vp8DecoderTypeE",
    c"_ZN2nn5codec15StartVp9DecoderEPNS0_14Vp9DecoderTypeE",
    c"_ZN2nn5codec15StopH264DecoderEPNS0_15H264DecoderTypeE",
    c"_ZN2nn5codec16FlushH264DecoderEPNS0_15H264DecoderTypeE",
    c"_ZN2nn5codec16StartH264DecoderEPNS0_15H264DecoderTypeE",
    c"_ZN2nn5codec18FinalizeAv1DecoderEPNS0_14Av1DecoderTypeE",
    c"_ZN2nn5codec18FinalizeVp8DecoderEPNS0_14Vp8DecoderTypeE",
    c"_ZN2nn5codec18FinalizeVp9DecoderEPNS0_14Vp9DecoderTypeE",
    c"_ZN2nn5codec19FinalizeH264DecoderEPNS0_15H264DecoderTypeE",
    c"_ZN2nn5codec20InitializeAv1DecoderEPNS0_14Av1DecoderTypeEPvmmttjNS0_23VideoDecoderInputFormatENS0_24VideoDecoderOutputFormatE",
    c"_ZN2nn5codec20InitializeAv1DecoderEPNS0_14Av1DecoderTypeEmmttjNS0_23VideoDecoderInputFormatENS0_24VideoDecoderOutputFormatE",
    c"_ZN2nn5codec20InitializeVp8DecoderEPNS0_14Vp8DecoderTypeEPvmmttjNS0_23VideoDecoderInputFormatENS0_24VideoDecoderOutputFormatE",
    c"_ZN2nn5codec20InitializeVp8DecoderEPNS0_14Vp8DecoderTypeEmmttjNS0_23VideoDecoderInputFormatENS0_24VideoDecoderOutputFormatE",
    c"_ZN2nn5codec20InitializeVp9DecoderEPNS0_14Vp9DecoderTypeEPvmmttjNS0_23VideoDecoderInputFormatENS0_24VideoDecoderOutputFormatE",
    c"_ZN2nn5codec20InitializeVp9DecoderEPNS0_14Vp9DecoderTypeEmmttjNS0_23VideoDecoderInputFormatENS0_24VideoDecoderOutputFormatE",
    c"_ZN2nn5codec21InitializeH264DecoderEPNS0_15H264DecoderTypeEPvmmttjNS0_23VideoDecoderInputFormatENS0_24VideoDecoderOutputFormatEPKvm",
    c"_ZN2nn5codec21InitializeH264DecoderEPNS0_15H264DecoderTypeEmmttjNS0_23VideoDecoderInputFormatENS0_24VideoDecoderOutputFormatEPKvm",
    c"_ZN2nn5codec24FinalizeDecoderImagePoolEPNS0_25VideoDecoderImagePoolTypeE",
    c"_ZN2nn5codec24RegisterAv1DecoderBufferEPNS0_14Av1DecoderTypeEjPNS0_25VideoDecoderImagePoolTypeEj",
    c"_ZN2nn5codec24RegisterVp8DecoderBufferEPNS0_14Vp8DecoderTypeEjPNS0_25VideoDecoderImagePoolTypeEj",
    c"_ZN2nn5codec24RegisterVp9DecoderBufferEPNS0_14Vp9DecoderTypeEjPNS0_25VideoDecoderImagePoolTypeEj",
    c"_ZN2nn5codec25RegisterH264DecoderBufferEPNS0_15H264DecoderTypeEjPNS0_25VideoDecoderImagePoolTypeEj",
    c"_ZN2nn5codec26InitializeDecoderImagePoolEPNS0_25VideoDecoderImagePoolTypeEPvmRKNS0_27VideoDecoderImagePreferenceEjNS0_9CodecModeE",
    c"_ZN2nn5codec26ReadDecoderOutputImageNv12EPKNS0_25VideoDecoderImagePoolTypeEjttttPvmmS4_mm",
    c"_ZN2nn5codec27SubmitAv1DecoderInputBufferEPmPNS0_14Av1DecoderTypeEPKvmNS_8TimeSpanEb",
    c"_ZN2nn5codec27SubmitVp8DecoderInputBufferEPmPNS0_14Vp8DecoderTypeEPKvmNS_8TimeSpanEb",
    c"_ZN2nn5codec27SubmitVp9DecoderInputBufferEPmPNS0_14Vp9DecoderTypeEPKvmNS_8TimeSpanEb",
    c"_ZN2nn5codec28SubmitH264DecoderInputBufferEPmPNS0_15H264DecoderTypeEPKvmNS_8TimeSpanEb",
    c"_ZN2nn5codec29AcquireAv1DecoderOutputBufferEPjPNS_2gs16NativeSyncHandleEPNS0_14Av1DecoderTypeE",
    c"_ZN2nn5codec29AcquireVp8DecoderOutputBufferEPjPNS_2gs16NativeSyncHandleEPNS0_14Vp8DecoderTypeE",
    c"_ZN2nn5codec29AcquireVp9DecoderOutputBufferEPjPNS_2gs16NativeSyncHandleEPNS0_14Vp9DecoderTypeE",
    c"_ZN2nn5codec29CalculateAv1DecoderWorkBufferEPmS1_mtt",
    c"_ZN2nn5codec29CalculateVp8DecoderWorkBufferEPmS1_mtt",
    c"_ZN2nn5codec29CalculateVp9DecoderWorkBufferEPmS1_mtt",
    c"_ZN2nn5codec29ReleaseAv1DecoderOutputBufferEPNS0_14Av1DecoderTypeEjNS_2gs16NativeSyncHandleE",
    c"_ZN2nn5codec29ReleaseVp8DecoderOutputBufferEPNS0_14Vp8DecoderTypeEjNS_2gs16NativeSyncHandleE",
    c"_ZN2nn5codec29ReleaseVp9DecoderOutputBufferEPNS0_14Vp9DecoderTypeEjNS_2gs16NativeSyncHandleE",
    c"_ZN2nn5codec30AcquireH264DecoderOutputBufferEPjPNS_2gs16NativeSyncHandleEPNS0_15H264DecoderTypeE",
    c"_ZN2nn5codec30CalculateH264DecoderWorkBufferEPmS1_mtt",
    c"_ZN2nn5codec30ReleaseH264DecoderOutputBufferEPNS0_15H264DecoderTypeEjNS_2gs16NativeSyncHandleE",
    c"_ZN2nn5codec31CalculateDecoderImagePoolBufferEPmS1_RKNS0_27VideoDecoderImagePreferenceEj",
    c"_ZN2nn5codec33GetAv1DecoderSubmissionReadyEventEPPNS_2os15SystemEventTypeEPNS0_14Av1DecoderTypeE",
    c"_ZN2nn5codec33GetVp8DecoderSubmissionReadyEventEPPNS_2os15SystemEventTypeEPNS0_14Vp8DecoderTypeE",
    c"_ZN2nn5codec33GetVp9DecoderSubmissionReadyEventEPPNS_2os15SystemEventTypeEPNS0_14Vp9DecoderTypeE",
    c"_ZN2nn5codec34GetH264DecoderSubmissionReadyEventEPPNS_2os15SystemEventTypeEPNS0_15H264DecoderTypeE",
    c"_ZN2nn5codec35GetAv1DecoderOutputBufferPropertiesEPtS1_S1_S1_PNS_5movie10ColorSpaceEPNS_8TimeSpanEPbPNS0_14Av1DecoderTypeEj",
    c"_ZN2nn5codec35GetVp8DecoderOutputBufferPropertiesEPtS1_S1_S1_PNS_5movie10ColorSpaceEPNS_8TimeSpanEPbPNS0_14Vp8DecoderTypeEj",
    c"_ZN2nn5codec35GetVp9DecoderOutputBufferPropertiesEPtS1_S1_S1_PNS_5movie10ColorSpaceEPNS_8TimeSpanEPbPNS0_14Vp9DecoderTypeEj",
    c"_ZN2nn5codec36GetH264DecoderOutputBufferPropertiesEPtS1_S1_S1_PNS_5movie10ColorSpaceEPNS_8TimeSpanEPbPNS0_15H264DecoderTypeEj",
    c"_ZN2nn6syncpt3sdk20CancelSyncPointEventEPNS1_18SyncPointEventTypeE",
    c"_ZN2nn6syncpt3sdk20CreateSyncPointEventEPNS1_18SyncPointEventTypeE",
    c"_ZN2nn6syncpt3sdk21DestroySyncPointEventEPNS1_18SyncPointEventTypeE",
    c"_ZN2nn6syncpt3sdk21RequestSyncPointEventEPNS1_18SyncPointEventTypeERKNS1_15SyncPointHandleE",
    c"_ZN2nn6syncpt3sdk25InitializeMultiWaitHolderEPNS_2os19MultiWaitHolderTypeEPNS1_18SyncPointEventTypeE",
);
