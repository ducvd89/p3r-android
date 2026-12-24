//! Network management (`nifm`), SSL, local wireless (`ldn`), the server directory and the IR camera.

use crate::hle::{NnResult, RES_FAIL, RES_OK};
use crate::hle_force;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};

macro_rules! out_zero {
    ($($why:literal, $sym:literal $name:ident($($a:ident: $t:ty),*) -> $out:ident: $ot:ty = $result:expr;)+) => {$(
        hle_force!($sym, $why, fn $name($($a: $t,)* $out: *mut $ot) -> NnResult {
            // SAFETY: NULL or the game's out parameter.
            unsafe { if !$out.is_null() { $out.write(0) } };
            $result
        });
    )+};
}

// ---------- nifm: no network ----------

answer! { c"nifm: nothing to connect to"; NnResult = RES_OK;
    c"_ZN2nn4nifm10InitializeEv" nifm_initialize
}
// A request is handed to the service and is "on hold" until evaluated: here for exactly the first query,
// then settled as unavailable. A game may submit from one thread and rely on the first query finding it
// on hold, and may poll thousands of times before it gives up and submits again.
static ON_HOLD: AtomicU32 = AtomicU32::new(0);
hle_force!(c"_ZN2nn4nifm20SubmitNetworkRequestEv", c"on hold for the first query", fn submit() {
    ON_HOLD.store(1, SeqCst);
});
hle_force!(c"_ZN2nn4nifm20CancelNetworkRequestEv", c"drops the pending request", fn cancel() {
    ON_HOLD.store(0, SeqCst);
});
hle_force!(c"_ZN2nn4nifm22IsNetworkRequestOnHoldEv", c"on hold for the first query", fn on_hold() -> u32 {
    u32::from(ON_HOLD.try_update(SeqCst, SeqCst, |h| h.checked_sub(1)).is_ok())
});
answer! { c"nifm: nothing submitted";
    c"_ZN2nn4nifm27SubmitNetworkRequestAndWaitEv" submit_and_wait
}
// Both bool: unavailable, and no system network screen resolved the error.
answer! { c"offline"; u32 = 0;
    c"_ZN2nn4nifm18IsNetworkAvailableEv" available
    c"_ZN2nn4nifm31HandleNetworkRequestErrorResultEv" handle_error
}
out_zero! {
    c"offline: no address", c"_ZN2nn4nifm26GetCurrentPrimaryIpAddressEPNS_6socket6InAddrE" primary_address() -> a: u32 = RES_FAIL;
}
answer! { c"offline: no proxy"; NnResult = RES_FAIL;
    c"_ZN2nn4nifm22GetCurrentProxySettingEPNS0_12ProxySettingE" proxy
}

// ---------- ssl: the library counts its users and a context can be made; nothing connects ----------

const SSL_NOT_INITIALIZED: NnResult = 0xca7b;
const SSL_ALREADY_INITIALIZED: NnResult = 0x1927b;
static SSL_USERS: AtomicU32 = AtomicU32::new(0);

fn ssl_init() -> NnResult {
    if SSL_USERS.fetch_add(1, SeqCst) == 0 { RES_OK } else { SSL_ALREADY_INITIALIZED }
}
fn ssl_fini() -> NnResult {
    if SSL_USERS.try_update(SeqCst, SeqCst, |n| n.checked_sub(1)).is_ok() { RES_OK } else { SSL_NOT_INITIALIZED }
}
answer! { c"one more user of the ssl library"; NnResult = ssl_init();
    c"nnsslInitialize" c_ssl_initialize
    c"_ZN2nn3ssl10InitializeEv" ssl_initialize
}
answer! { c"one user fewer"; NnResult = ssl_fini();
    c"nnsslFinalize" c_ssl_finalize
    c"_ZN2nn3ssl8FinalizeEv" ssl_finalize
}
// A context is a session of the local service: it needs no network.
answer! { c"a context connects to nothing"; NnResult = RES_OK;
    c"_ZN2nn3ssl7Context6CreateENS1_10SslVersionE" context_create
    c"_ZN2nn3ssl7Context7DestroyEv" context_destroy
}
answer! { c"ssl service: fails"; NnResult = RES_FAIL;
    c"_ZN2nn3ssl10Connection6CreateEPNS0_7ContextE" cn_create
    c"_ZN2nn3ssl10Connection7DestroyEv" cn_destroy
    c"_ZN2nn3ssl10Connection11DoHandshakeEv" cn_handshake
    c"_ZN2nn3ssl10Connection11SetHostNameEPKcj" cn_host
    c"_ZN2nn3ssl10Connection9SetIoModeENS1_6IoModeE" cn_io_mode
    c"_ZN2nn3ssl10Connection19SetSessionCacheModeENS1_16SessionCacheModeE" cn_cache
    c"_ZN2nn3ssl10Connection19SetSocketDescriptorEi" cn_socket
    c"_ZN2nn3ssl10Connection4PollEPNS1_9PollEventES3_j" cn_poll
    c"nnsslConnectionCreate" c_cn_create
    c"nnsslConnectionDestroy" c_cn_destroy
    c"nnsslConnectionDoHandshakeWithCertBuffer" c_cn_handshake
    c"nnsslConnectionGetConnectionId" c_cn_id
    c"nnsslConnectionGetNextAlpnProto" c_cn_alpn
    c"nnsslConnectionGetVerifyCertError" c_cn_verify_error
    c"nnsslConnectionPeek" c_cn_peek
    c"nnsslConnectionPending" c_cn_pending
    c"nnsslConnectionRead" c_cn_read
    c"nnsslConnectionSetHostName" c_cn_host
    c"nnsslConnectionSetIoMode" c_cn_io_mode
    c"nnsslConnectionSetNextAlpnProto" c_cn_set_alpn
    c"nnsslConnectionSetOption" c_cn_option
    c"nnsslConnectionSetSessionCacheMode" c_cn_cache
    c"nnsslConnectionSetSocketDescriptor" c_cn_socket
    c"nnsslConnectionSetVerifyOption" c_cn_verify_option
    c"nnsslConnectionWrite" c_cn_write
    c"nnsslContextDestroy" c_context_destroy
    c"nnsslContextGetContextId" c_context_id
}
out_zero! {
    c"ssl: no certificates", c"_ZN2nn3ssl14BuiltInManager28GetBuiltInCertificateBufSizeEPjPNS0_15CaCertificateIdEj" cert_size() -> size: u32 = RES_FAIL;
    c"ssl: nothing read", c"_ZN2nn3ssl10Connection4PeekEPcPij" cn_peek(_this: *mut c_void, _buf: *mut u8) -> n: i32 = RES_FAIL;
    c"ssl: no import", c"_ZN2nn3ssl7Context15ImportClientPkiEPmPKcS4_jj" import_client(_this: *mut c_void) -> id: u64 = RES_FAIL;
    c"ssl: no import", c"_ZN2nn3ssl7Context15ImportServerPkiEPmPKcjNS0_17CertificateFormatE" import_server(_this: *mut c_void) -> id: u64 = RES_FAIL;
    c"ssl: no import", c"_ZN2nn3ssl7Context9ImportCrlEPmPKcj" import_crl(_this: *mut c_void) -> id: u64 = RES_FAIL;
}
hle_force!(c"_ZN2nn3ssl10Connection18GetVerifyCertErrorEPNS_6ResultE", c"ssl: the error is the failure", fn verify_error(_this: *mut c_void, out: *mut NnResult) -> NnResult {
    // SAFETY: NULL or the game's result.
    unsafe { if !out.is_null() { out.write(RES_FAIL) } };
    RES_FAIL
});
hle_force!(c"_ZN2nn3ssl14BuiltInManager22GetBuiltInCertificatesEPPNS0_26BuiltInCertificateInfoBaseEPhjPNS0_15CaCertificateIdEj", c"ssl: no certificates", fn certificates(out: *mut *const c_void) -> NnResult {
    // SAFETY: NULL or the game's pointer.
    unsafe { if !out.is_null() { out.write(std::ptr::null()) } };
    RES_FAIL
});

// ---------- ldn: no local wireless ----------

answer! { c"no local wireless"; NnResult = RES_FAIL;
    c"_ZN2nn3ldn10InitializeEv" ldn_initialize
    c"_ZN2nn3ldn11OpenStationEv" open_station
    c"_ZN2nn3ldn12CloseStationEv" close_station
    c"_ZN2nn3ldn15OpenAccessPointEv" open_access_point
    c"_ZN2nn3ldn16CloseAccessPointEv" close_access_point
    c"_ZN2nn3ldn14DestroyNetworkEv" destroy_network
    c"_ZN2nn3ldn13CreateNetworkERKNS0_13NetworkConfigERKNS0_14SecurityConfigERKNS0_10UserConfigE" create_network
    c"_ZN2nn3ldn7ConnectERKNS0_11NetworkInfoERKNS0_14SecurityConfigERKNS0_10UserConfigEiNS0_13ConnectOptionE" ldn_connect
    c"_ZN2nn3ldn16SetAdvertiseDataEPKvm" advertise
}
answer! { c"no local wireless";
    c"_ZN2nn3ldn8FinalizeEv" ldn_finalize
}
answer! { c"state: none"; i32 = 0;
    c"_ZN2nn3ldn8GetStateEv" ldn_state
}
out_zero! {
    c"scan: none found", c"_ZN2nn3ldn4ScanEPNS0_11NetworkInfoEPiiRKNS0_10ScanFilterEi" scan(_info: *mut c_void) -> n: i32 = RES_FAIL;
}
hle_force!(c"_ZN2nn3ldn14GetIpv4AddressEPNS0_11Ipv4AddressEPNS0_10SubnetMaskE", c"no local wireless", fn ldn_address(address: *mut u32, mask: *mut u32) -> NnResult {
    // SAFETY: NULL or the game's out parameters.
    unsafe {
        if !address.is_null() {
            address.write(0);
        }
        if !mask.is_null() {
            mask.write(0);
        }
    }
    RES_FAIL
});

// ---------- nsd, irsensor ----------

hle_force!(c"_ZN2nn3nsd24GetEnvironmentIdentifierEPNS0_21EnvironmentIdentifierE", c"retail: lp1", fn environment(out: *mut [u8; 8]) {
    // SAFETY: the game's identifier.
    unsafe { out.write(*b"lp1\0\0\0\0\0") };
});
answer! { c"retail"; u32 = 1;
    c"_ZN2nn3nsd35GetApplicationServerEnvironmentTypeEv" environment_type
}
answer! { c"no server names"; NnResult = RES_FAIL;
    c"_ZN2nn3nsd9ResolveExEPNS0_4FqdnERKS1_" resolve
    c"_ZN2nn8irsensor15RunHandAnalysisERKNS0_14IrCameraHandleERKNS0_18HandAnalysisConfigE" hand_analysis
}
