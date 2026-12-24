// Rust cannot name a C thread-local. These give it the address on the calling thread.
// dm_host_work was defined by dm/gfx/nvn/hle_nvn.c, which is gone; it goes with the C readers.
#include "hle.h"
__thread _Atomic int dm_host_work;
_Atomic int *dm_host_work_ptr(void) { return &dm_host_work; }
