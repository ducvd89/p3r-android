// The layouts crates/p3r-host/src/gfx/framegen/bloodframe.rs declares, against Bloodframe's own header.
//   . ./env.sh; $LLVM_BIN/clang --target=aarch64-linux-android33 -fsyntax-only -I <bloodframe>/android tools/bb_abi_check.c
#include <stddef.h>
#include "bb_lsfg.h"
#define AT(t, f, n) _Static_assert(offsetof(t, f) == (n), #t "." #f)
_Static_assert(sizeof(BbLsfgConfig) == 72, "config");
AT(BbLsfgConfig, vk_get_instance_proc_addr, 0); AT(BbLsfgConfig, dll_path, 8); AT(BbLsfgConfig, device_uuid, 16); AT(BbLsfgConfig, driver_uuid, 32);
AT(BbLsfgConfig, flow_scale, 48); AT(BbLsfgConfig, performance, 52); AT(BbLsfgConfig, generation_count, 56); AT(BbLsfgConfig, shared_format, 60);
AT(BbLsfgConfig, hdr, 64); AT(BbLsfgConfig, fp16, 68);
_Static_assert(sizeof(BbLsfgConfigV2) == 96, "config2");
AT(BbLsfgConfigV2, version, 4); AT(BbLsfgConfigV2, backend, 8); AT(BbLsfgConfigV2, reserved, 12); AT(BbLsfgConfigV2, config, 16); AT(BbLsfgConfigV2, model_path, 88);
_Static_assert(sizeof(BbLsfgInfo) == 32, "info");
AT(BbLsfgInfo, output_ahb_usage, 8); AT(BbLsfgInfo, sync_fd_ok, 16); AT(BbLsfgInfo, input_copy, 20); AT(BbLsfgInfo, output_copy, 24);
_Static_assert(sizeof(BbLsfgPresent) == 20, "present");
AT(BbLsfgPresent, batch_complete_fd, 12); AT(BbLsfgPresent, gpu_synced, 16);
_Static_assert(BB_LSFG_CONFIG_VERSION == 2 && BB_LSFG_BACKEND_MAKO_EXPERIMENTAL == 1 && BB_LSFG_BACKEND_LSFG4 == 2, "constants");
