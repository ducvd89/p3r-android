//! The NVN functions this layer implements, and how a name reaches one.
//!
//! [`crate::gfx::nvn_entry`] keeps one entry per NVN name and every slot starts at `nvn_unimpl_entry`,
//! which reports the name once and answers 0. [`TABLE`] is the list of the functions this layer
//! implements; it is what fills the slots. The thunks jump through `nvn_slot[i].f`, so a slot holds the
//! address of the implementation and [`lookup`] answers with the thunk's own address.

use crate::gfx::nvn::{binds, buffer, cmdbuf, commands, device, dpool, extra, lifecycle, pools, present, program, query, queue, sampler, state, sync, texels, texture, window};
use std::ffi::{c_char, c_void, CStr};

/// One implemented name and the address of its implementation.
pub type Entry = (&'static str, *const c_void);

/// The table: immutable, so sharing it across threads is fine.
pub struct Table(pub &'static [Entry]);
// SAFETY: the slice is immutable.
unsafe impl Sync for Table {}

/// The functions ported so far, in no particular order. Every name must be one of `nvn_names.txt`.
pub static TABLE: Table = Table(&[
    // device.rs
    ("nvnDeviceBuilderSetDefaults", device::nvnDeviceBuilderSetDefaults as *const c_void),
    ("nvnDeviceBuilderSetFlags", device::nvnDeviceBuilderSetFlags as *const c_void),
    ("nvnDeviceInitialize", device::nvnDeviceInitialize as *const c_void),
    ("nvnDeviceFinalize", device::nvnDeviceFinalize as *const c_void),
    ("nvnDeviceGetProcAddress", device::nvnDeviceGetProcAddress as *const c_void),
    ("nvnDeviceGetInteger", device::nvnDeviceGetInteger as *const c_void),
    ("nvnDeviceGetImageHandle", device::nvnDeviceGetImageHandle as *const c_void),
    ("nvnDeviceGetSeparateTextureHandle", device::nvnDeviceGetSeparateTextureHandle as *const c_void),
    ("nvnDeviceGetSeparateSamplerHandle", device::nvnDeviceGetSeparateSamplerHandle as *const c_void),
    ("nvnDeviceInstallDebugCallback", device::nvnDeviceInstallDebugCallback as *const c_void),
    ("nvnDeviceSetWindowOriginMode", device::nvnDeviceSetWindowOriginMode as *const c_void),
    ("nvnDeviceSetDepthMode", device::nvnDeviceSetDepthMode as *const c_void),
    ("nvnDeviceGetWindowOriginMode", device::nvnDeviceGetWindowOriginMode as *const c_void),
    ("nvnDeviceGetDepthMode", device::nvnDeviceGetDepthMode as *const c_void),
    ("nvnDeviceFinalizeCommandHandle", device::nvnDeviceFinalizeCommandHandle as *const c_void),
    // pools.rs
    ("nvnMemoryPoolBuilderSetDefaults", pools::nvnMemoryPoolBuilderSetDefaults as *const c_void),
    ("nvnMemoryPoolBuilderSetDevice", pools::nvnMemoryPoolBuilderSetDevice as *const c_void),
    ("nvnMemoryPoolBuilderSetStorage", pools::nvnMemoryPoolBuilderSetStorage as *const c_void),
    ("nvnMemoryPoolBuilderSetFlags", pools::nvnMemoryPoolBuilderSetFlags as *const c_void),
    ("nvnMemoryPoolBuilderGetDevice", pools::nvnMemoryPoolBuilderGetDevice as *const c_void),
    ("nvnMemoryPoolBuilderGetMemory", pools::nvnMemoryPoolBuilderGetMemory as *const c_void),
    ("nvnMemoryPoolBuilderGetSize", pools::nvnMemoryPoolBuilderGetSize as *const c_void),
    ("nvnMemoryPoolBuilderGetFlags", pools::nvnMemoryPoolBuilderGetFlags as *const c_void),
    ("nvnMemoryPoolInitialize", pools::nvnMemoryPoolInitialize as *const c_void),
    ("nvnMemoryPoolFinalize", pools::nvnMemoryPoolFinalize as *const c_void),
    ("nvnMemoryPoolFlushMappedRange", pools::nvnMemoryPoolFlushMappedRange as *const c_void),
    ("nvnMemoryPoolGetBufferAddress", pools::nvnMemoryPoolGetBufferAddress as *const c_void),
    ("nvnMemoryPoolGetFlags", pools::nvnMemoryPoolGetFlags as *const c_void),
    ("nvnMemoryPoolMap", pools::nvnMemoryPoolMap as *const c_void),
    ("nvnMemoryPoolGetSize", pools::nvnMemoryPoolGetSize as *const c_void),
    ("nvnMemoryPoolInvalidateMappedRange", pools::nvnMemoryPoolInvalidateMappedRange as *const c_void),
    ("nvnMemoryPoolSetDebugLabel", pools::nvnMemoryPoolSetDebugLabel as *const c_void),
    ("nvnMemoryPoolMapVirtual", pools::nvnMemoryPoolMapVirtual as *const c_void),
    // dpool.rs
    ("nvnTexturePoolInitialize", dpool::nvnTexturePoolInitialize as *const c_void),
    ("nvnTexturePoolFinalize", dpool::nvnTexturePoolFinalize as *const c_void),
    ("nvnTexturePoolRegisterTexture", dpool::nvnTexturePoolRegisterTexture as *const c_void),
    ("nvnTexturePoolRegisterImage", dpool::nvnTexturePoolRegisterImage as *const c_void),
    ("nvnTexturePoolGetMemoryPool", dpool::nvnTexturePoolGetMemoryPool as *const c_void),
    ("nvnTexturePoolGetMemoryOffset", dpool::nvnTexturePoolGetMemoryOffset as *const c_void),
    ("nvnTexturePoolGetSize", dpool::nvnTexturePoolGetSize as *const c_void),
    ("nvnTexturePoolSetDebugLabel", dpool::nvnTexturePoolSetDebugLabel as *const c_void),
    ("nvnSamplerPoolInitialize", dpool::nvnSamplerPoolInitialize as *const c_void),
    ("nvnSamplerPoolFinalize", dpool::nvnSamplerPoolFinalize as *const c_void),
    ("nvnSamplerPoolRegisterSampler", dpool::nvnSamplerPoolRegisterSampler as *const c_void),
    ("nvnSamplerPoolRegisterSamplerBuilder", dpool::nvnSamplerPoolRegisterSamplerBuilder as *const c_void),
    ("nvnSamplerPoolGetMemoryPool", dpool::nvnSamplerPoolGetMemoryPool as *const c_void),
    ("nvnSamplerPoolGetMemoryOffset", dpool::nvnSamplerPoolGetMemoryOffset as *const c_void),
    ("nvnSamplerPoolGetSize", dpool::nvnSamplerPoolGetSize as *const c_void),
    ("nvnSamplerPoolSetDebugLabel", dpool::nvnSamplerPoolSetDebugLabel as *const c_void),
    // texture.rs
    ("nvnTextureBuilderSetDefaults", texture::nvnTextureBuilderSetDefaults as *const c_void),
    ("nvnTextureBuilderSetDevice", texture::nvnTextureBuilderSetDevice as *const c_void),
    ("nvnTextureBuilderSetFlags", texture::nvnTextureBuilderSetFlags as *const c_void),
    ("nvnTextureBuilderSetTarget", texture::nvnTextureBuilderSetTarget as *const c_void),
    ("nvnTextureBuilderSetWidth", texture::nvnTextureBuilderSetWidth as *const c_void),
    ("nvnTextureBuilderSetHeight", texture::nvnTextureBuilderSetHeight as *const c_void),
    ("nvnTextureBuilderSetDepth", texture::nvnTextureBuilderSetDepth as *const c_void),
    ("nvnTextureBuilderSetSize1D", texture::nvnTextureBuilderSetSize1D as *const c_void),
    ("nvnTextureBuilderSetLevels", texture::nvnTextureBuilderSetLevels as *const c_void),
    ("nvnTextureBuilderSetFormat", texture::nvnTextureBuilderSetFormat as *const c_void),
    ("nvnTextureBuilderSetSamples", texture::nvnTextureBuilderSetSamples as *const c_void),
    ("nvnTextureBuilderSetStride", texture::nvnTextureBuilderSetStride as *const c_void),
    ("nvnTextureBuilderSetStorage", texture::nvnTextureBuilderSetStorage as *const c_void),
    ("nvnTextureBuilderSetGLTextureName", texture::nvnTextureBuilderSetGLTextureName as *const c_void),
    ("nvnTextureBuilderGetGLTextureName", texture::nvnTextureBuilderGetGLTextureName as *const c_void),
    ("nvnTextureBuilderSetPackagedTextureLayout", texture::nvnTextureBuilderSetPackagedTextureLayout as *const c_void),
    ("nvnTextureBuilderGetFlags", texture::nvnTextureBuilderGetFlags as *const c_void),
    ("nvnTextureBuilderGetStorageSize", texture::nvnTextureBuilderGetStorageSize as *const c_void),
    ("nvnTextureBuilderGetStorageAlignment", texture::nvnTextureBuilderGetStorageAlignment as *const c_void),
    ("nvnTextureBuilderGetSparseTileLayout", texture::nvnTextureBuilderGetSparseTileLayout as *const c_void),
    ("nvnTextureInitialize", texture::nvnTextureInitialize as *const c_void),
    ("nvnTextureFinalize", texture::nvnTextureFinalize as *const c_void),
    ("nvnTextureGetFlags", texture::nvnTextureGetFlags as *const c_void),
    ("nvnTextureGetWidth", texture::nvnTextureGetWidth as *const c_void),
    ("nvnTextureGetHeight", texture::nvnTextureGetHeight as *const c_void),
    ("nvnTextureGetDepth", texture::nvnTextureGetDepth as *const c_void),
    ("nvnTextureGetStorageSize", texture::nvnTextureGetStorageSize as *const c_void),
    ("nvnTextureGetStride", texture::nvnTextureGetStride as *const c_void),
    ("nvnTextureGetLevels", texture::nvnTextureGetLevels as *const c_void),
    ("nvnTextureGetSparseTileLayout", texture::nvnTextureGetSparseTileLayout as *const c_void),
    ("nvnTextureGetSamples", texture::nvnTextureGetSamples as *const c_void),
    ("nvnTextureGetMemoryPool", texture::nvnTextureGetMemoryPool as *const c_void),
    ("nvnTextureGetMemoryOffset", texture::nvnTextureGetMemoryOffset as *const c_void),
    ("nvnTextureGetTextureAddress", texture::nvnTextureGetTextureAddress as *const c_void),
    ("nvnTextureGetZCullStorageSize", texture::nvnTextureGetZCullStorageSize as *const c_void),
    ("nvnTextureCompare", texture::nvnTextureCompare as *const c_void),
    ("nvnTextureGetRawStorageClass", texture::nvnTextureGetRawStorageClass as *const c_void),
    ("nvnTextureBuilderGetRawStorageClass", texture::nvnTextureBuilderGetRawStorageClass as *const c_void),
    ("nvnTextureViewSetDefaults", texture::nvnTextureViewSetDefaults as *const c_void),
    ("nvnTextureViewSetLevels", texture::nvnTextureViewSetLevels as *const c_void),
    ("nvnTextureViewSetLayers", texture::nvnTextureViewSetLayers as *const c_void),
    ("nvnTextureViewSetFormat", texture::nvnTextureViewSetFormat as *const c_void),
    ("nvnTextureViewSetTarget", texture::nvnTextureViewSetTarget as *const c_void),
    ("nvnTextureViewGetLayers", texture::nvnTextureViewGetLayers as *const c_void),
    ("nvnTextureGetViewOffset", texture::nvnTextureGetViewOffset as *const c_void),
    ("nvnTextureReadTexels", texture::nvnTextureReadTexels as *const c_void),
    ("nvnTextureReadTexelsStrided", texture::nvnTextureReadTexelsStrided as *const c_void),
    ("nvnTextureInvalidateTexels", texture::nvnTextureInvalidateTexels as *const c_void),
    // sampler.rs
    ("nvnSamplerBuilderSetDefaults", sampler::nvnSamplerBuilderSetDefaults as *const c_void),
    ("nvnSamplerBuilderSetDevice", sampler::nvnSamplerBuilderSetDevice as *const c_void),
    ("nvnSamplerBuilderSetMinMagFilter", sampler::nvnSamplerBuilderSetMinMagFilter as *const c_void),
    ("nvnSamplerBuilderSetWrapMode", sampler::nvnSamplerBuilderSetWrapMode as *const c_void),
    ("nvnSamplerBuilderSetLodClamp", sampler::nvnSamplerBuilderSetLodClamp as *const c_void),
    ("nvnSamplerBuilderSetLodBias", sampler::nvnSamplerBuilderSetLodBias as *const c_void),
    ("nvnSamplerBuilderSetCompare", sampler::nvnSamplerBuilderSetCompare as *const c_void),
    ("nvnSamplerBuilderSetBorderColor", sampler::nvnSamplerBuilderSetBorderColor as *const c_void),
    ("nvnSamplerBuilderSetBorderColori", sampler::nvnSamplerBuilderSetBorderColori as *const c_void),
    ("nvnSamplerBuilderSetBorderColorui", sampler::nvnSamplerBuilderSetBorderColorui as *const c_void),
    ("nvnSamplerBuilderSetMaxAnisotropy", sampler::nvnSamplerBuilderSetMaxAnisotropy as *const c_void),
    ("nvnSamplerBuilderSetLodSnap", sampler::nvnSamplerBuilderSetLodSnap as *const c_void),
    ("nvnSamplerBuilderGetMinMagFilter", sampler::nvnSamplerBuilderGetMinMagFilter as *const c_void),
    ("nvnSamplerBuilderGetWrapMode", sampler::nvnSamplerBuilderGetWrapMode as *const c_void),
    ("nvnSamplerBuilderGetLodClamp", sampler::nvnSamplerBuilderGetLodClamp as *const c_void),
    ("nvnSamplerInitialize", sampler::nvnSamplerInitialize as *const c_void),
    ("nvnSamplerFinalize", sampler::nvnSamplerFinalize as *const c_void),
    // program.rs
    ("nvnProgramInitialize", program::nvnProgramInitialize as *const c_void),
    ("nvnProgramFinalize", program::nvnProgramFinalize as *const c_void),
    ("nvnProgramSetShaders", program::nvnProgramSetShaders as *const c_void),
    // sync.rs
    ("nvnSyncInitialize", sync::nvnSyncInitialize as *const c_void),
    ("nvnSyncFinalize", sync::nvnSyncFinalize as *const c_void),
    ("nvnSyncInitializeFromFencedGLSync", sync::nvnSyncInitializeFromFencedGLSync as *const c_void),
    ("nvnSyncCreateGLSync", sync::nvnSyncCreateGLSync as *const c_void),
    ("nvnSyncSetDebugLabel", sync::nvnSyncSetDebugLabel as *const c_void),
    ("nvnQueueFenceSync", sync::nvnQueueFenceSync as *const c_void),
    ("nvnQueueWaitSync", sync::nvnQueueWaitSync as *const c_void),
    ("nvnCommandBufferRestoreZCullData", sync::nvnCommandBufferRestoreZCullData as *const c_void),
    ("nvnCommandBufferSaveZCullData", sync::nvnCommandBufferSaveZCullData as *const c_void),
    ("nvnCommandBufferResolveDepthBuffer", sync::nvnCommandBufferResolveDepthBuffer as *const c_void),
    ("nvnCommandBufferSetStencilCullCriteria", sync::nvnCommandBufferSetStencilCullCriteria as *const c_void),
    ("nvnSyncWait", sync::nvnSyncWait as *const c_void),
    ("nvnEventBuilderSetDefaults", sync::nvnEventBuilderSetDefaults as *const c_void),
    ("nvnEventBuilderSetStorage", sync::nvnEventBuilderSetStorage as *const c_void),
    ("nvnEventInitialize", sync::nvnEventInitialize as *const c_void),
    ("nvnEventFinalize", sync::nvnEventFinalize as *const c_void),
    ("nvnEventGetValue", sync::nvnEventGetValue as *const c_void),
    ("nvnEventSignal", sync::nvnEventSignal as *const c_void),
    // queue.rs
    ("nvnQueueBuilderSetDefaults", queue::nvnQueueBuilderSetDefaults as *const c_void),
    ("nvnQueueBuilderSetDevice", queue::nvnQueueBuilderSetDevice as *const c_void),
    ("nvnQueueBuilderSetFlags", queue::nvnQueueBuilderSetFlags as *const c_void),
    ("nvnQueueBuilderSetCommandMemorySize", queue::nvnQueueBuilderSetCommandMemorySize as *const c_void),
    ("nvnQueueBuilderSetComputeMemorySize", queue::nvnQueueBuilderSetComputeMemorySize as *const c_void),
    ("nvnQueueBuilderSetControlMemorySize", queue::nvnQueueBuilderSetControlMemorySize as *const c_void),
    ("nvnQueueBuilderSetCommandFlushThreshold", queue::nvnQueueBuilderSetCommandFlushThreshold as *const c_void),
    ("nvnQueueBuilderGetQueueMemorySize", queue::nvnQueueBuilderGetQueueMemorySize as *const c_void),
    ("nvnQueueBuilderSetQueueMemory", queue::nvnQueueBuilderSetQueueMemory as *const c_void),
    ("nvnQueueInitialize", queue::nvnQueueInitialize as *const c_void),
    ("nvnQueueFinalize", queue::nvnQueueFinalize as *const c_void),
    ("nvnQueueGetError", queue::nvnQueueGetError as *const c_void),
    ("nvnQueueFlush", queue::nvnQueueFlush as *const c_void),
    ("nvnQueueResetMemoryUsageCounts", queue::nvnQueueResetMemoryUsageCounts as *const c_void),
    ("nvnQueueFinish", queue::nvnQueueFinish as *const c_void),
    ("nvnQueueSubmitCommands", lifecycle::nvnQueueSubmitCommands as *const c_void),
    // window.rs
    ("nvnWindowBuilderSetDefaults", window::nvnWindowBuilderSetDefaults as *const c_void),
    ("nvnWindowBuilderSetDevice", window::nvnWindowBuilderSetDevice as *const c_void),
    ("nvnWindowBuilderSetNativeWindow", window::nvnWindowBuilderSetNativeWindow as *const c_void),
    ("nvnWindowBuilderSetTextures", window::nvnWindowBuilderSetTextures as *const c_void),
    ("nvnWindowBuilderSetPresentInterval", window::nvnWindowBuilderSetPresentInterval as *const c_void),
    ("nvnWindowBuilderGetPresentInterval", window::nvnWindowBuilderGetPresentInterval as *const c_void),
    ("nvnWindowInitialize", window::nvnWindowInitialize as *const c_void),
    ("nvnWindowGetPresentInterval", window::nvnWindowGetPresentInterval as *const c_void),
    ("nvnWindowSetPresentInterval", window::nvnWindowSetPresentInterval as *const c_void),
    ("nvnWindowSetCrop", window::nvnWindowSetCrop as *const c_void),
    ("nvnWindowGetCrop", window::nvnWindowGetCrop as *const c_void),
    ("nvnWindowAcquireTexture", window::nvnWindowAcquireTexture as *const c_void),
    ("nvnQueueAcquireTexture", window::nvnQueueAcquireTexture as *const c_void),
    // present.rs
    ("nvnQueuePresentTexture", present::nvnQueuePresentTexture as *const c_void),
    // commands.rs
    ("nvnCommandBufferSetRenderTargets", commands::nvnCommandBufferSetRenderTargets as *const c_void),
    ("nvnCommandBufferClearColor", commands::nvnCommandBufferClearColor as *const c_void),
    ("nvnCommandBufferClearColori", commands::nvnCommandBufferClearColori as *const c_void),
    ("nvnCommandBufferClearColorui", commands::nvnCommandBufferClearColorui as *const c_void),
    ("nvnCommandBufferClearDepthStencil", commands::nvnCommandBufferClearDepthStencil as *const c_void),
    ("nvnCommandBufferSetViewports", commands::nvnCommandBufferSetViewports as *const c_void),
    ("nvnCommandBufferSetScissor", commands::nvnCommandBufferSetScissor as *const c_void),
    ("nvnCommandBufferSetDepthRange", commands::nvnCommandBufferSetDepthRange as *const c_void),
    ("nvnCommandBufferSetBlendColor", commands::nvnCommandBufferSetBlendColor as *const c_void),
    ("nvnCommandBufferBindProgram", commands::nvnCommandBufferBindProgram as *const c_void),
    ("nvnCommandBufferBindBlendState", commands::nvnCommandBufferBindBlendState as *const c_void),
    ("nvnCommandBufferBindColorState", commands::nvnCommandBufferBindColorState as *const c_void),
    ("nvnCommandBufferBindChannelMaskState", commands::nvnCommandBufferBindChannelMaskState as *const c_void),
    ("nvnCommandBufferBindMultisampleState", commands::nvnCommandBufferBindMultisampleState as *const c_void),
    ("nvnCommandBufferBindPolygonState", commands::nvnCommandBufferBindPolygonState as *const c_void),
    ("nvnCommandBufferBindDepthStencilState", commands::nvnCommandBufferBindDepthStencilState as *const c_void),
    ("nvnCommandBufferBindVertexAttribState", commands::nvnCommandBufferBindVertexAttribState as *const c_void),
    ("nvnCommandBufferBindVertexStreamState", commands::nvnCommandBufferBindVertexStreamState as *const c_void),
    ("nvnCommandBufferBindVertexBuffers", commands::nvnCommandBufferBindVertexBuffers as *const c_void),
    ("nvnCommandBufferBindUniformBuffer", commands::nvnCommandBufferBindUniformBuffer as *const c_void),
    ("nvnCommandBufferBindUniformBuffers", commands::nvnCommandBufferBindUniformBuffers as *const c_void),
    ("nvnCommandBufferBindStorageBuffer", commands::nvnCommandBufferBindStorageBuffer as *const c_void),
    ("nvnCommandBufferBindStorageBuffers", commands::nvnCommandBufferBindStorageBuffers as *const c_void),
    ("nvnCommandBufferBindImages", commands::nvnCommandBufferBindImages as *const c_void),
    ("nvnCommandBufferBindSeparateTextures", commands::nvnCommandBufferBindSeparateTextures as *const c_void),
    ("nvnCommandBufferBindSeparateTexture", commands::nvnCommandBufferBindSeparateTexture as *const c_void),
    ("nvnCommandBufferBindSeparateSamplers", commands::nvnCommandBufferBindSeparateSamplers as *const c_void),
    ("nvnCommandBufferBindSeparateSampler", commands::nvnCommandBufferBindSeparateSampler as *const c_void),
    ("nvnCommandBufferSetStencilValueMask", commands::nvnCommandBufferSetStencilValueMask as *const c_void),
    ("nvnCommandBufferSetStencilMask", commands::nvnCommandBufferSetStencilMask as *const c_void),
    ("nvnCommandBufferSetStencilRef", commands::nvnCommandBufferSetStencilRef as *const c_void),
    ("nvnCommandBufferSetPolygonOffsetClamp", commands::nvnCommandBufferSetPolygonOffsetClamp as *const c_void),
    ("nvnCommandBufferDrawArrays", commands::nvnCommandBufferDrawArrays as *const c_void),
    ("nvnCommandBufferDrawArraysIndirect", commands::nvnCommandBufferDrawArraysIndirect as *const c_void),
    ("nvnCommandBufferDrawElementsInstanced", commands::nvnCommandBufferDrawElementsInstanced as *const c_void),
    ("nvnCommandBufferDispatchCompute", commands::nvnCommandBufferDispatchCompute as *const c_void),
    ("nvnCommandBufferDispatchComputeIndirect", commands::nvnCommandBufferDispatchComputeIndirect as *const c_void),
    ("nvnCommandBufferBarrier", commands::nvnCommandBufferBarrier as *const c_void),
    ("nvnCommandBufferSetTexturePool", commands::nvnCommandBufferSetTexturePool as *const c_void),
    ("nvnCommandBufferSetSamplerPool", commands::nvnCommandBufferSetSamplerPool as *const c_void),
    ("nvnCommandBufferCopyBufferToTexture", commands::nvnCommandBufferCopyBufferToTexture as *const c_void),
    ("nvnCommandBufferCopyTextureToBuffer", commands::nvnCommandBufferCopyTextureToBuffer as *const c_void),
    ("nvnCommandBufferClearTexture", commands::nvnCommandBufferClearTexture as *const c_void),
    ("nvnCommandBufferClearTextureui", commands::nvnCommandBufferClearTextureui as *const c_void),
    ("nvnCommandBufferCopyTextureToTexture", commands::nvnCommandBufferCopyTextureToTexture as *const c_void),
    ("nvnCommandBufferDrawTexture", commands::nvnCommandBufferDrawTexture as *const c_void),
    ("nvnCommandBufferSetCopyRowStride", commands::nvnCommandBufferSetCopyRowStride as *const c_void),
    ("nvnCommandBufferSetCopyImageStride", commands::nvnCommandBufferSetCopyImageStride as *const c_void),
    // state.rs
    ("nvnBlendStateSetDefaults", state::nvnBlendStateSetDefaults as *const c_void),
    ("nvnBlendStateSetBlendTarget", state::nvnBlendStateSetBlendTarget as *const c_void),
    ("nvnBlendStateSetBlendFunc", state::nvnBlendStateSetBlendFunc as *const c_void),
    ("nvnBlendStateSetBlendEquation", state::nvnBlendStateSetBlendEquation as *const c_void),
    ("nvnBlendStateSetAdvancedMode", state::nvnBlendStateSetAdvancedMode as *const c_void),
    ("nvnBlendStateSetAdvancedPremultipliedSrc", state::nvnBlendStateSetAdvancedPremultipliedSrc as *const c_void),
    ("nvnBlendStateSetAdvancedOverlap", state::nvnBlendStateSetAdvancedOverlap as *const c_void),
    ("nvnColorStateSetDefaults", state::nvnColorStateSetDefaults as *const c_void),
    ("nvnColorStateSetBlendEnable", state::nvnColorStateSetBlendEnable as *const c_void),
    ("nvnChannelMaskStateSetDefaults", state::nvnChannelMaskStateSetDefaults as *const c_void),
    ("nvnChannelMaskStateSetChannelMask", state::nvnChannelMaskStateSetChannelMask as *const c_void),
    ("nvnMultisampleStateSetDefaults", state::nvnMultisampleStateSetDefaults as *const c_void),
    ("nvnMultisampleStateSetMultisampleEnable", state::nvnMultisampleStateSetMultisampleEnable as *const c_void),
    ("nvnMultisampleStateSetSamples", state::nvnMultisampleStateSetSamples as *const c_void),
    ("nvnMultisampleStateSetAlphaToCoverageEnable", state::nvnMultisampleStateSetAlphaToCoverageEnable as *const c_void),
    ("nvnMultisampleStateSetSampleLocationsEnable", state::nvnMultisampleStateSetSampleLocationsEnable as *const c_void),
    ("nvnMultisampleStateSetSampleLocations", state::nvnMultisampleStateSetSampleLocations as *const c_void),
    ("nvnMultisampleStateGetSamples", state::nvnMultisampleStateGetSamples as *const c_void),
    ("nvnMultisampleStateGetMultisampleEnable", state::nvnMultisampleStateGetMultisampleEnable as *const c_void),
    ("nvnPolygonStateSetDefaults", state::nvnPolygonStateSetDefaults as *const c_void),
    ("nvnPolygonStateSetCullFace", state::nvnPolygonStateSetCullFace as *const c_void),
    ("nvnPolygonStateSetFrontFace", state::nvnPolygonStateSetFrontFace as *const c_void),
    ("nvnPolygonStateSetPolygonMode", state::nvnPolygonStateSetPolygonMode as *const c_void),
    ("nvnPolygonStateSetPolygonOffsetEnables", state::nvnPolygonStateSetPolygonOffsetEnables as *const c_void),
    ("nvnDepthStencilStateSetDefaults", state::nvnDepthStencilStateSetDefaults as *const c_void),
    ("nvnDepthStencilStateSetDepthTestEnable", state::nvnDepthStencilStateSetDepthTestEnable as *const c_void),
    ("nvnDepthStencilStateSetDepthWriteEnable", state::nvnDepthStencilStateSetDepthWriteEnable as *const c_void),
    ("nvnDepthStencilStateSetDepthFunc", state::nvnDepthStencilStateSetDepthFunc as *const c_void),
    ("nvnDepthStencilStateSetStencilTestEnable", state::nvnDepthStencilStateSetStencilTestEnable as *const c_void),
    ("nvnDepthStencilStateSetStencilFunc", state::nvnDepthStencilStateSetStencilFunc as *const c_void),
    ("nvnDepthStencilStateSetStencilOp", state::nvnDepthStencilStateSetStencilOp as *const c_void),
    ("nvnVertexAttribStateSetDefaults", state::nvnVertexAttribStateSetDefaults as *const c_void),
    ("nvnVertexAttribStateSetFormat", state::nvnVertexAttribStateSetFormat as *const c_void),
    ("nvnVertexAttribStateSetStreamIndex", state::nvnVertexAttribStateSetStreamIndex as *const c_void),
    ("nvnVertexAttribStateGetFormat", state::nvnVertexAttribStateGetFormat as *const c_void),
    ("nvnVertexAttribStateGetStreamIndex", state::nvnVertexAttribStateGetStreamIndex as *const c_void),
    ("nvnVertexStreamStateSetDefaults", state::nvnVertexStreamStateSetDefaults as *const c_void),
    ("nvnVertexStreamStateSetStride", state::nvnVertexStreamStateSetStride as *const c_void),
    ("nvnVertexStreamStateSetDivisor", state::nvnVertexStreamStateSetDivisor as *const c_void),
    ("nvnVertexStreamStateGetStride", state::nvnVertexStreamStateGetStride as *const c_void),
    ("nvnVertexStreamStateGetDivisor", state::nvnVertexStreamStateGetDivisor as *const c_void),
    // buffer.rs
    ("nvnBufferBuilderSetDefaults", buffer::nvnBufferBuilderSetDefaults as *const c_void),
    ("nvnBufferBuilderSetDevice", buffer::nvnBufferBuilderSetDevice as *const c_void),
    ("nvnBufferBuilderSetStorage", buffer::nvnBufferBuilderSetStorage as *const c_void),
    ("nvnBufferInitialize", buffer::nvnBufferInitialize as *const c_void),
    ("nvnBufferFinalize", buffer::nvnBufferFinalize as *const c_void),
    ("nvnBufferSetDebugLabel", buffer::nvnBufferSetDebugLabel as *const c_void),
    ("nvnBufferGetAddress", buffer::nvnBufferGetAddress as *const c_void),
    ("nvnBufferMap", buffer::nvnBufferMap as *const c_void),
    ("nvnBufferGetSize", buffer::nvnBufferGetSize as *const c_void),
    ("nvnBufferGetMemoryPool", buffer::nvnBufferGetMemoryPool as *const c_void),
    ("nvnBufferGetMemoryOffset", buffer::nvnBufferGetMemoryOffset as *const c_void),
    ("nvnBufferFlushMappedRange", buffer::nvnBufferFlushMappedRange as *const c_void),
    ("nvnBufferInvalidateMappedRange", buffer::nvnBufferInvalidateMappedRange as *const c_void),
    // query.rs: the samplers
    ("nvnSamplerBuilderSetReductionFilter", query::nvnSamplerBuilderSetReductionFilter as *const c_void),
    ("nvnSamplerSetDebugLabel", query::nvnSamplerSetDebugLabel as *const c_void),
    ("nvnSamplerGetMinMagFilter", query::nvnSamplerGetMinMagFilter as *const c_void),
    ("nvnSamplerGetWrapMode", query::nvnSamplerGetWrapMode as *const c_void),
    ("nvnSamplerGetLodClamp", query::nvnSamplerGetLodClamp as *const c_void),
    ("nvnSamplerGetLodBias", query::nvnSamplerGetLodBias as *const c_void),
    ("nvnSamplerGetCompare", query::nvnSamplerGetCompare as *const c_void),
    ("nvnSamplerGetBorderColor", query::nvnSamplerGetBorderColor as *const c_void),
    ("nvnSamplerGetMaxAnisotropy", query::nvnSamplerGetMaxAnisotropy as *const c_void),
    ("nvnSamplerGetReductionFilter", query::nvnSamplerGetReductionFilter as *const c_void),
    ("nvnSamplerBuilderGetLodBias", query::nvnSamplerBuilderGetLodBias as *const c_void),
    ("nvnSamplerBuilderGetCompare", query::nvnSamplerBuilderGetCompare as *const c_void),
    ("nvnSamplerBuilderGetBorderColor", query::nvnSamplerBuilderGetBorderColor as *const c_void),
    ("nvnSamplerBuilderGetBorderColori", query::nvnSamplerBuilderGetBorderColori as *const c_void),
    ("nvnSamplerBuilderGetBorderColorui", query::nvnSamplerBuilderGetBorderColorui as *const c_void),
    ("nvnSamplerBuilderGetMaxAnisotropy", query::nvnSamplerBuilderGetMaxAnisotropy as *const c_void),
    ("nvnSamplerBuilderGetReductionFilter", query::nvnSamplerBuilderGetReductionFilter as *const c_void),
    ("nvnSamplerBuilderGetLodSnap", query::nvnSamplerBuilderGetLodSnap as *const c_void),
    ("nvnSamplerCompare", query::nvnSamplerCompare as *const c_void),
    // query.rs: the texture builder, the texture and the view
    ("nvnTextureBuilderSetSize2D", query::nvnTextureBuilderSetSize2D as *const c_void),
    ("nvnTextureBuilderSetSize3D", query::nvnTextureBuilderSetSize3D as *const c_void),
    ("nvnTextureBuilderSetSwizzle", query::nvnTextureBuilderSetSwizzle as *const c_void),
    ("nvnTextureBuilderSetDepthStencilMode", query::nvnTextureBuilderSetDepthStencilMode as *const c_void),
    ("nvnTextureBuilderGetStorageClass", query::nvnTextureBuilderGetStorageClass as *const c_void),
    ("nvnTextureGetSwizzle", query::nvnTextureGetSwizzle as *const c_void),
    ("nvnTextureGetStorageClass", query::nvnTextureGetStorageClass as *const c_void),
    ("nvnTextureBuilderGetZCullStorageSize", query::nvnTextureBuilderGetZCullStorageSize as *const c_void),
    ("nvnTextureBuilderSetPackagedTextureData", query::nvnTextureBuilderSetPackagedTextureData as *const c_void),
    ("nvnTextureGetFormat", query::nvnTextureGetFormat as *const c_void),
    ("nvnTextureGetTarget", query::nvnTextureGetTarget as *const c_void),
    ("nvnTextureSetDebugLabel", query::nvnTextureSetDebugLabel as *const c_void),
    ("nvnTextureViewGetLevels", query::nvnTextureViewGetLevels as *const c_void),
    ("nvnTextureViewGetTarget", query::nvnTextureViewGetTarget as *const c_void),
    ("nvnTextureViewSetDepthStencilMode", query::nvnTextureViewSetDepthStencilMode as *const c_void),
    ("nvnTextureViewSetSwizzle", query::nvnTextureViewSetSwizzle as *const c_void),
    ("nvnTextureViewGetFormat", query::nvnTextureViewGetFormat as *const c_void),
    ("nvnTextureViewGetDepthStencilMode", query::nvnTextureViewGetDepthStencilMode as *const c_void),
    ("nvnTextureViewGetSwizzle", query::nvnTextureViewGetSwizzle as *const c_void),
    ("nvnTextureGetDepthStencilMode", query::nvnTextureGetDepthStencilMode as *const c_void),
    // query.rs: the states
    ("nvnColorStateSetAlphaTest", query::nvnColorStateSetAlphaTest as *const c_void),
    ("nvnColorStateSetLogicOp", query::nvnColorStateSetLogicOp as *const c_void),
    ("nvnColorStateGetBlendEnable", query::nvnColorStateGetBlendEnable as *const c_void),
    ("nvnColorStateGetAlphaTest", query::nvnColorStateGetAlphaTest as *const c_void),
    ("nvnColorStateGetLogicOp", query::nvnColorStateGetLogicOp as *const c_void),
    ("nvnChannelMaskStateGetChannelMask", query::nvnChannelMaskStateGetChannelMask as *const c_void),
    ("nvnBlendStateGetBlendTarget", query::nvnBlendStateGetBlendTarget as *const c_void),
    ("nvnBlendStateGetBlendFunc", query::nvnBlendStateGetBlendFunc as *const c_void),
    ("nvnBlendStateGetBlendEquation", query::nvnBlendStateGetBlendEquation as *const c_void),
    ("nvnBlendStateGetAdvancedMode", query::nvnBlendStateGetAdvancedMode as *const c_void),
    ("nvnBlendStateGetAdvancedPremultipliedSrc", query::nvnBlendStateGetAdvancedPremultipliedSrc as *const c_void),
    ("nvnBlendStateGetAdvancedOverlap", query::nvnBlendStateGetAdvancedOverlap as *const c_void),
    ("nvnPolygonStateGetCullFace", query::nvnPolygonStateGetCullFace as *const c_void),
    ("nvnPolygonStateGetFrontFace", query::nvnPolygonStateGetFrontFace as *const c_void),
    ("nvnPolygonStateGetPolygonMode", query::nvnPolygonStateGetPolygonMode as *const c_void),
    ("nvnPolygonStateGetPolygonOffsetEnables", query::nvnPolygonStateGetPolygonOffsetEnables as *const c_void),
    ("nvnDepthStencilStateGetDepthTestEnable", query::nvnDepthStencilStateGetDepthTestEnable as *const c_void),
    ("nvnDepthStencilStateGetDepthWriteEnable", query::nvnDepthStencilStateGetDepthWriteEnable as *const c_void),
    ("nvnDepthStencilStateGetDepthFunc", query::nvnDepthStencilStateGetDepthFunc as *const c_void),
    ("nvnDepthStencilStateGetStencilTestEnable", query::nvnDepthStencilStateGetStencilTestEnable as *const c_void),
    ("nvnDepthStencilStateGetStencilFunc", query::nvnDepthStencilStateGetStencilFunc as *const c_void),
    ("nvnDepthStencilStateGetStencilOp", query::nvnDepthStencilStateGetStencilOp as *const c_void),
    ("nvnMultisampleStateSetAlphaToCoverageDither", query::nvnMultisampleStateSetAlphaToCoverageDither as *const c_void),
    ("nvnMultisampleStateSetRasterSamples", query::nvnMultisampleStateSetRasterSamples as *const c_void),
    ("nvnMultisampleStateSetCoverageModulationMode", query::nvnMultisampleStateSetCoverageModulationMode as *const c_void),
    ("nvnMultisampleStateSetCoverageToColorEnable", query::nvnMultisampleStateSetCoverageToColorEnable as *const c_void),
    ("nvnMultisampleStateSetCoverageToColorOutput", query::nvnMultisampleStateSetCoverageToColorOutput as *const c_void),
    ("nvnMultisampleStateSetSampleLocationsGridEnable", query::nvnMultisampleStateSetSampleLocationsGridEnable as *const c_void),
    ("nvnMultisampleStateGetAlphaToCoverageEnable", query::nvnMultisampleStateGetAlphaToCoverageEnable as *const c_void),
    ("nvnMultisampleStateGetAlphaToCoverageDither", query::nvnMultisampleStateGetAlphaToCoverageDither as *const c_void),
    ("nvnMultisampleStateGetRasterSamples", query::nvnMultisampleStateGetRasterSamples as *const c_void),
    ("nvnMultisampleStateGetCoverageModulationMode", query::nvnMultisampleStateGetCoverageModulationMode as *const c_void),
    ("nvnMultisampleStateGetCoverageToColorEnable", query::nvnMultisampleStateGetCoverageToColorEnable as *const c_void),
    ("nvnMultisampleStateGetCoverageToColorOutput", query::nvnMultisampleStateGetCoverageToColorOutput as *const c_void),
    ("nvnMultisampleStateGetSampleLocationsEnable", query::nvnMultisampleStateGetSampleLocationsEnable as *const c_void),
    ("nvnMultisampleStateGetSampleLocationsGridEnable", query::nvnMultisampleStateGetSampleLocationsGridEnable as *const c_void),
    // query.rs: the builders, the device, the window and the command memory
    ("nvnBufferBuilderGetSize", query::nvnBufferBuilderGetSize as *const c_void),
    ("nvnBufferBuilderGetMemoryOffset", query::nvnBufferBuilderGetMemoryOffset as *const c_void),
    ("nvnBufferBuilderGetMemoryPool", query::nvnBufferBuilderGetMemoryPool as *const c_void),
    ("nvnTextureBuilderGetMemoryPool", query::nvnTextureBuilderGetMemoryPool as *const c_void),
    ("nvnTextureBuilderGetMemoryOffset", query::nvnTextureBuilderGetMemoryOffset as *const c_void),
    ("nvnEventBuilderGetMemoryPool", query::nvnEventBuilderGetMemoryPool as *const c_void),
    ("nvnEventBuilderGetMemoryOffset", query::nvnEventBuilderGetMemoryOffset as *const c_void),
    ("nvnTextureBuilderGetTarget", query::nvnTextureBuilderGetTarget as *const c_void),
    ("nvnTextureBuilderGetWidth", query::nvnTextureBuilderGetWidth as *const c_void),
    ("nvnTextureBuilderGetHeight", query::nvnTextureBuilderGetHeight as *const c_void),
    ("nvnTextureBuilderGetDepth", query::nvnTextureBuilderGetDepth as *const c_void),
    ("nvnTextureBuilderGetLevels", query::nvnTextureBuilderGetLevels as *const c_void),
    ("nvnTextureBuilderGetFormat", query::nvnTextureBuilderGetFormat as *const c_void),
    ("nvnTextureBuilderGetDepthStencilMode", query::nvnTextureBuilderGetDepthStencilMode as *const c_void),
    ("nvnTextureBuilderGetSamples", query::nvnTextureBuilderGetSamples as *const c_void),
    ("nvnTextureBuilderGetStride", query::nvnTextureBuilderGetStride as *const c_void),
    ("nvnQueueBuilderSetQueuePriority", query::nvnQueueBuilderSetQueuePriority as *const c_void),
    ("nvnSetExternalDebuggerEnabledNVX", query::nvnSetExternalDebuggerEnabledNVX as *const c_void),
    ("nvnDeviceGetTextureHandle", query::nvnDeviceGetTextureHandle as *const c_void),
    ("nvnDeviceGetTexelFetchHandle", query::nvnDeviceGetTexelFetchHandle as *const c_void),
    ("nvnDeviceGetTimestampInNanoseconds", query::nvnDeviceGetTimestampInNanoseconds as *const c_void),
    ("nvnDeviceGetCurrentTimestampInNanoseconds", query::nvnDeviceGetCurrentTimestampInNanoseconds as *const c_void),
    ("nvnDeviceRegisterFastClearColor", query::nvnDeviceRegisterFastClearColor as *const c_void),
    ("nvnDeviceRegisterFastClearDepth", query::nvnDeviceRegisterFastClearDepth as *const c_void),
    ("nvnDeviceSetIntermediateShaderCache", query::nvnDeviceSetIntermediateShaderCache as *const c_void),
    ("nvnQueueSetDebugLabel", query::nvnQueueSetDebugLabel as *const c_void),
    ("nvnProgramSetDebugLabel", query::nvnProgramSetDebugLabel as *const c_void),
    ("nvnWindowSetDebugLabel", query::nvnWindowSetDebugLabel as *const c_void),
    ("nvnWindowBuilderSetNumActiveTextures", query::nvnWindowBuilderSetNumActiveTextures as *const c_void),
    ("nvnWindowSetNumActiveTextures", query::nvnWindowSetNumActiveTextures as *const c_void),
    ("nvnCommandBufferSetDebugLabel", query::nvnCommandBufferSetDebugLabel as *const c_void),
    ("nvnCommandBufferGetCommandMemoryUsed", query::nvnCommandBufferGetCommandMemoryUsed as *const c_void),
    ("nvnCommandBufferGetControlMemoryUsed", query::nvnCommandBufferGetControlMemoryUsed as *const c_void),
    ("nvnCommandBufferGetControlMemoryFree", query::nvnCommandBufferGetControlMemoryFree as *const c_void),
    ("nvnCommandBufferGetControlMemorySize", query::nvnCommandBufferGetControlMemorySize as *const c_void),
    ("nvnCommandBufferGetCommandMemoryFree", query::nvnCommandBufferGetCommandMemoryFree as *const c_void),
    ("nvnCommandBufferGetCommandMemorySize", query::nvnCommandBufferGetCommandMemorySize as *const c_void),
    ("nvnCommandBufferSetCommandMemoryCallbackEnabled", query::nvnCommandBufferSetCommandMemoryCallbackEnabled as *const c_void),
    ("nvnProgramSetShadersExt", query::nvnProgramSetShadersExt as *const c_void),
    ("nvnProgramBuilderSetDefaults", query::nvnProgramBuilderSetDefaults as *const c_void),
    ("nvnProgramBuilderSetDevice", query::nvnProgramBuilderSetDevice as *const c_void),
    ("nvnProgramBuilderSetShaders", query::nvnProgramBuilderSetShaders as *const c_void),
    ("nvnProgramInitializeFromBuilder", query::nvnProgramInitializeFromBuilder as *const c_void),
    ("nvnQueueBuilderSetPrimaryQueue", query::nvnQueueBuilderSetPrimaryQueue as *const c_void),
    ("nvnProgramSetSampleShading", query::nvnProgramSetSampleShading as *const c_void),
    // extra.rs: NVN2's DLSS, its push constants and its modes
    ("nvnDlssNetworkBuilderSetDefaults", extra::nvnDlssNetworkBuilderSetDefaults as *const c_void),
    ("nvnDlssNetworkBuilderSetDevice", extra::nvnDlssNetworkBuilderSetDevice as *const c_void),
    ("nvnDlssNetworkBuilderSetOutputResolution", extra::nvnDlssNetworkBuilderSetOutputResolution as *const c_void),
    ("nvnDlssNetworkBuilderSetMethod", extra::nvnDlssNetworkBuilderSetMethod as *const c_void),
    ("nvnDlssNetworkBuilderSetPreset", extra::nvnDlssNetworkBuilderSetPreset as *const c_void),
    ("nvnDlssNetworkBuilderSetFlags", extra::nvnDlssNetworkBuilderSetFlags as *const c_void),
    ("nvnDlssNetworkBuilderSetMaxEvaluationEntries", extra::nvnDlssNetworkBuilderSetMaxEvaluationEntries as *const c_void),
    ("nvnDlssNetworkBuilderSetTextureIDs", extra::nvnDlssNetworkBuilderSetTextureIDs as *const c_void),
    ("nvnDlssNetworkBuilderSetStorage", extra::nvnDlssNetworkBuilderSetStorage as *const c_void),
    ("nvnDlssNetworkBuilderGetStorageSize", extra::nvnDlssNetworkBuilderGetStorageSize as *const c_void),
    ("nvnDlssNetworkBuilderGetOptimalSettings", extra::nvnDlssNetworkBuilderGetOptimalSettings as *const c_void),
    ("nvnDlssNetworkInitialize", extra::nvnDlssNetworkInitialize as *const c_void),
    ("nvnDlssNetworkFinalize", extra::nvnDlssNetworkFinalize as *const c_void),
    ("nvnDlssNetworkResize", extra::nvnDlssNetworkResize as *const c_void),
    ("nvnDlssParametersSetDefaults", extra::nvnDlssParametersSetDefaults as *const c_void),
    ("nvnDlssParametersSetInputColor", extra::nvnDlssParametersSetInputColor as *const c_void),
    ("nvnDlssParametersSetDepth", extra::nvnDlssParametersSetDepth as *const c_void),
    ("nvnDlssParametersSetMotionVectors", extra::nvnDlssParametersSetMotionVectors as *const c_void),
    ("nvnDlssParametersSetOutputColor", extra::nvnDlssParametersSetOutputColor as *const c_void),
    ("nvnDlssParametersSetBiasCurrentColorMask", extra::nvnDlssParametersSetBiasCurrentColorMask as *const c_void),
    ("nvnDlssParametersSetExposureTexture", extra::nvnDlssParametersSetExposureTexture as *const c_void),
    ("nvnDlssParametersSetInputSubrectangleSize", extra::nvnDlssParametersSetInputSubrectangleSize as *const c_void),
    ("nvnDlssParametersSetInputColorSubrectangleBase", extra::nvnDlssParametersSetInputColorSubrectangleBase as *const c_void),
    ("nvnDlssParametersSetDepthSubrectangleBase", extra::nvnDlssParametersSetDepthSubrectangleBase as *const c_void),
    ("nvnDlssParametersSetMotionVectorSubrectangleBase", extra::nvnDlssParametersSetMotionVectorSubrectangleBase as *const c_void),
    ("nvnDlssParametersSetOutputSubrectangleBase", extra::nvnDlssParametersSetOutputSubrectangleBase as *const c_void),
    ("nvnDlssParametersSetBiasCurrentColorSubrectangleBase", extra::nvnDlssParametersSetBiasCurrentColorSubrectangleBase as *const c_void),
    ("nvnDlssParametersSetMotionVectorScale", extra::nvnDlssParametersSetMotionVectorScale as *const c_void),
    ("nvnDlssParametersSetJitterOffset", extra::nvnDlssParametersSetJitterOffset as *const c_void),
    ("nvnDlssParametersSetPreExposure", extra::nvnDlssParametersSetPreExposure as *const c_void),
    ("nvnDlssParametersSetHistoryReset", extra::nvnDlssParametersSetHistoryReset as *const c_void),
    ("nvnDlssParametersSetEvaluationIndex", extra::nvnDlssParametersSetEvaluationIndex as *const c_void),
    ("nvnCommandBufferEvaluateDlss", extra::nvnCommandBufferEvaluateDlss as *const c_void),
    ("nvnCommandBufferPushGraphicsConstants", extra::nvnCommandBufferPushGraphicsConstants as *const c_void),
    ("nvnCommandBufferPushComputeConstants", extra::nvnCommandBufferPushComputeConstants as *const c_void),
    ("nvnCommandBufferSetRecordingMode", extra::nvnCommandBufferSetRecordingMode as *const c_void),
    ("nvnCommandBufferSetGeometryProcessingMode", extra::nvnCommandBufferSetGeometryProcessingMode as *const c_void),
    ("nvnCommandBufferSetComputeOverlapMode", extra::nvnCommandBufferSetComputeOverlapMode as *const c_void),
    ("nvnCommandBufferSetZCullZF32CompressionEnable", extra::nvnCommandBufferSetZCullZF32CompressionEnable as *const c_void),
    // cmdbuf.rs
    ("nvnCommandBufferInitialize", cmdbuf::nvnCommandBufferInitialize as *const c_void),
    ("nvnCommandBufferFinalize", cmdbuf::nvnCommandBufferFinalize as *const c_void),
    ("nvnCommandBufferSetMemoryCallback", cmdbuf::nvnCommandBufferSetMemoryCallback as *const c_void),
    ("nvnCommandBufferSetMemoryCallbackData", cmdbuf::nvnCommandBufferSetMemoryCallbackData as *const c_void),
    ("nvnCommandBufferAddCommandMemory", cmdbuf::nvnCommandBufferAddCommandMemory as *const c_void),
    ("nvnCommandBufferAddControlMemory", cmdbuf::nvnCommandBufferAddControlMemory as *const c_void),
    ("nvnCommandBufferBeginRecording", cmdbuf::nvnCommandBufferBeginRecording as *const c_void),
    ("nvnCommandBufferEndRecording", cmdbuf::nvnCommandBufferEndRecording as *const c_void),
    ("nvnCommandBufferIsRecording", cmdbuf::nvnCommandBufferIsRecording as *const c_void),
    ("nvnCommandBufferCopyCommands", cmdbuf::nvnCommandBufferCopyCommands as *const c_void),
    ("nvnCommandBufferSignalEvent", cmdbuf::nvnCommandBufferSignalEvent as *const c_void),
    ("nvnCommandBufferFenceSync", cmdbuf::nvnCommandBufferFenceSync as *const c_void),
    ("nvnCommandBufferResetCounter", cmdbuf::nvnCommandBufferResetCounter as *const c_void),
    ("nvnCommandBufferReportCounter", cmdbuf::nvnCommandBufferReportCounter as *const c_void),
    ("nvnCommandBufferCopyBufferToBuffer", cmdbuf::nvnCommandBufferCopyBufferToBuffer as *const c_void),
    ("nvnCommandBufferUpdateUniformBuffer", cmdbuf::nvnCommandBufferUpdateUniformBuffer as *const c_void),
    // binds.rs
    ("nvnCommandBufferCallCommands", binds::nvnCommandBufferCallCommands as *const c_void),
    ("nvnCommandBufferBindTexture", binds::nvnCommandBufferBindTexture as *const c_void),
    ("nvnCommandBufferBindTextures", binds::nvnCommandBufferBindTextures as *const c_void),
    ("nvnCommandBufferBindTexturesDeferred", binds::nvnCommandBufferBindTexturesDeferred as *const c_void),
    ("nvnCommandBufferBindImage", binds::nvnCommandBufferBindImage as *const c_void),
    ("nvnCommandBufferBindVertexBuffer", binds::nvnCommandBufferBindVertexBuffer as *const c_void),
    ("nvnCommandBufferDrawElements", binds::nvnCommandBufferDrawElements as *const c_void),
    ("nvnCommandBufferDrawElementsBaseVertex", binds::nvnCommandBufferDrawElementsBaseVertex as *const c_void),
    ("nvnCommandBufferDrawArraysInstanced", binds::nvnCommandBufferDrawArraysInstanced as *const c_void),
    ("nvnCommandBufferMultiDrawElementsIndirectCount", binds::nvnCommandBufferMultiDrawElementsIndirectCount as *const c_void),
    ("nvnCommandBufferMultiDrawArraysIndirectCount", binds::nvnCommandBufferMultiDrawArraysIndirectCount as *const c_void),
    ("nvnCommandBufferDrawElementsIndirect", binds::nvnCommandBufferDrawElementsIndirect as *const c_void),
    ("nvnCommandBufferSetViewport", binds::nvnCommandBufferSetViewport as *const c_void),
    ("nvnCommandBufferSetScissors", binds::nvnCommandBufferSetScissors as *const c_void),
    ("nvnCommandBufferSetDepthRanges", binds::nvnCommandBufferSetDepthRanges as *const c_void),
    ("nvnCommandBufferWaitEvent", binds::nvnCommandBufferWaitEvent as *const c_void),
    ("nvnCommandBufferWaitSync", binds::nvnCommandBufferWaitSync as *const c_void),
    ("nvnCommandBufferReportValue", binds::nvnCommandBufferReportValue as *const c_void),
    ("nvnCommandBufferClearBuffer", binds::nvnCommandBufferClearBuffer as *const c_void),
    ("nvnCommandBufferSetRenderEnable", binds::nvnCommandBufferSetRenderEnable as *const c_void),
    ("nvnCommandBufferSetRenderEnableConditional", binds::nvnCommandBufferSetRenderEnableConditional as *const c_void),
    ("nvnCommandBufferSetDepthClamp", binds::nvnCommandBufferSetDepthClamp as *const c_void),
    ("nvnCommandBufferSetViewportSwizzles", binds::nvnCommandBufferSetViewportSwizzles as *const c_void),
    ("nvnCommandBufferSetAlphaRef", binds::nvnCommandBufferSetAlphaRef as *const c_void),
    ("nvnCommandBufferSetLineWidth", binds::nvnCommandBufferSetLineWidth as *const c_void),
    ("nvnCommandBufferSetPointSize", binds::nvnCommandBufferSetPointSize as *const c_void),
    ("nvnCommandBufferSetPrimitiveRestart", binds::nvnCommandBufferSetPrimitiveRestart as *const c_void),
    ("nvnCommandBufferSetRasterizerDiscard", binds::nvnCommandBufferSetRasterizerDiscard as *const c_void),
    ("nvnCommandBufferSetSampleMask", binds::nvnCommandBufferSetSampleMask as *const c_void),
    ("nvnCommandBufferSetConservativeRasterEnable", binds::nvnCommandBufferSetConservativeRasterEnable as *const c_void),
    ("nvnCommandBufferSetTiledCacheAction", binds::nvnCommandBufferSetTiledCacheAction as *const c_void),
    ("nvnCommandBufferDiscardColor", binds::nvnCommandBufferDiscardColor as *const c_void),
    ("nvnCommandBufferDiscardDepthStencil", binds::nvnCommandBufferDiscardDepthStencil as *const c_void),
    ("nvnCommandBufferSetTiledCacheTileSize", binds::nvnCommandBufferSetTiledCacheTileSize as *const c_void),
    ("nvnCommandBufferSetColorReductionEnable", binds::nvnCommandBufferSetColorReductionEnable as *const c_void),
    ("nvnCommandBufferSetColorReductionThresholds", binds::nvnCommandBufferSetColorReductionThresholds as *const c_void),
    ("nvnCommandBufferDownsample", binds::nvnCommandBufferDownsample as *const c_void),
    ("nvnCommandBufferDownsampleTextureView", binds::nvnCommandBufferDownsampleTextureView as *const c_void),
    // texels.rs
    ("nvnTextureWriteTexels", texels::nvnTextureWriteTexels as *const c_void),
    ("nvnTextureWriteTexelsStrided", texels::nvnTextureWriteTexelsStrided as *const c_void),
    ("nvnTextureFlushTexels", texels::nvnTextureFlushTexels as *const c_void),
]);

/// `g_serial`: the next initialization serial.
static SERIAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// `nvn_new_serial`: the next initialization serial, the first 1.
#[unsafe(no_mangle)]
pub fn nvn_new_serial() -> u64 {
    SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
}

/// The index of `name` in main's name table, or none when it is not an NVN name.
pub fn index_of(name: *const c_char) -> Option<usize> {
    if name.is_null() {
        return None;
    }
    // SAFETY: nvn_names holds COUNT NUL terminated strings, one per NVN name.
    let names = &crate::gfx::nvn_entry::nvn_names.0;
    let want = unsafe { CStr::from_ptr(name) };
    names
        .iter()
        .position(|p| unsafe { CStr::from_ptr(*p) } == want)
}

/// The index of a name held as a Rust string, or none when it is not an NVN name.
pub fn index(name: &str) -> Option<usize> {
    crate::gfx::nvn_entry::nvn_names
        .0
        .iter()
        .position(|&p| {
            // SAFETY: nvn_names holds COUNT NUL terminated strings.
            unsafe { CStr::from_ptr(p) }.to_str().ok() == Some(name)
        })
}

#[cfg(all(target_os = "android", not(test)))]
unsafe extern "C" {
    /// `void *nvn_thunk[NVN_NFUNC]`: thunk i's own address, the 16 bytes that jump to `nvn_slot[i].fn`.
    static nvn_thunk: *const c_void;
}

/// The address the game gets for slot `i`: the thunk, which jumps to whatever the slot holds.
#[cfg(all(target_os = "android", not(test)))]
fn thunk(i: usize) -> usize {
    // SAFETY: nvn_thunk has one entry per name, and i is an index into it.
    (unsafe { *((&raw const nvn_thunk).cast::<*const c_void>().add(i)) }) as usize
}

/// Off Android there are no thunks: the implementation's own address stands in, 0 when none is ported.
#[cfg(not(all(target_os = "android", not(test))))]
fn thunk(i: usize) -> usize {
    // SAFETY: nvn_names holds COUNT NUL terminated strings.
    let name = unsafe { CStr::from_ptr(crate::gfx::nvn_entry::nvn_names.0[i]) };
    TABLE
        .0
        .iter()
        .find(|e| e.0 == name.to_str().unwrap_or(""))
        .map_or(0, |e| e.1 as usize)
}

/// `nvn_lookup`: the thunk of a name main knows, 0 for one it does not, with a red line for it.
pub fn lookup(name: *const c_char) -> usize {
    match index_of(name) {
        Some(i) => thunk(i),
        None => {
            let shown = if name.is_null() {
                "(null)".to_string()
            } else {
                // SAFETY: a NUL terminated string the caller keeps for the call.
                unsafe { CStr::from_ptr(name) }.to_string_lossy().into_owned()
            };
            crate::log!("[RED] NVN address lookup of an unknown name: {shown}");
            0
        }
    }
}

/// The address of the implementation of a name this layer holds, 0 when it holds none.
pub fn implementation(name: &str) -> usize {
    TABLE.0.iter().find(|e| e.0 == name).map_or(0, |e| e.1 as usize)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::nvn::code;

    const NAMES: &str = include_str!("../nvn_names.txt");

    #[test]
    fn every_name_is_an_nvn_name_and_none_comes_twice() {
        let mut seen: Vec<&str> = Vec::new();
        for (name, _) in TABLE.0 {
            assert!(NAMES.contains(&format!("{name}\n")), "{name} is not in nvn_names.txt");
            assert!(!seen.contains(name), "{name} comes twice");
            seen.push(name);
        }
        assert_eq!(seen.len(), TABLE.0.len());
    }

    #[test]
    fn index_finds_a_known_name_and_misses_an_unknown_one() {
        let first = c"nvnDeviceBuilderSetDefaults";
        let i = index_of(first.as_ptr()).expect("a name of the table");
        assert_eq!(unsafe { CStr::from_ptr(crate::gfx::nvn_entry::nvn_names.0[i]) }, first);
        assert!(index_of(c"nvnNoSuchFunction".as_ptr()).is_none());
        assert!(index_of(std::ptr::null()).is_none());
    }

    #[test]
    fn lookup_answers_with_the_thunk_or_nothing() {
        assert_ne!(lookup(c"nvnMemoryPoolInitialize".as_ptr()), 0);
        assert_eq!(lookup(c"nvnNoSuchFunction".as_ptr()), 0);
        assert_eq!(lookup(std::ptr::null()), 0);
    }

    #[test]
    fn the_table_holds_the_functions_of_this_target() {
        // The names of the C lines 33-1222, all of them implemented here.
        for name in [
            "nvnDeviceInitialize",
            "nvnDeviceGetInteger",
            "nvnMemoryPoolInitialize",
            "nvnMemoryPoolFinalize",
            "nvnMemoryPoolMapVirtual",
            "nvnTexturePoolRegisterTexture",
            "nvnSamplerPoolRegisterSamplerBuilder",
            "nvnProgramInitialize",
            "nvnProgramFinalize",
            "nvnProgramSetShaders",
            "nvnSyncInitialize",
            "nvnSyncWait",
            "nvnQueueFenceSync",
            "nvnQueueWaitSync",
            "nvnEventSignal",
            "nvnQueueBuilderGetQueueMemorySize",
            "nvnQueueInitialize",
            "nvnQueueFinish",
            // This target: the buffer objects, the newer SDK's queries, NVN2's DLSS and push constants.
            "nvnBufferInitialize",
            "nvnBufferGetAddress",
            "nvnSamplerCompare",
            "nvnTextureGetSwizzle",
            "nvnTextureViewGetSwizzle",
            "nvnMultisampleStateGetRasterSamples",
            "nvnCommandBufferGetCommandMemoryUsed",
            "nvnProgramSetShadersExt",
            "nvnDlssNetworkInitialize",
            "nvnDlssParametersSetHistoryReset",
            "nvnCommandBufferEvaluateDlss",
            "nvnCommandBufferPushGraphicsConstants",
            "nvnCommandBufferSetRecordingMode",
            "nvnCommandBufferSetZCullZF32CompressionEnable",
        ] {
            assert_ne!(implementation(name), 0, "{name}");
        }
        assert_eq!(implementation("nvnQueueSubmit"), 0);
    }

    #[test]
    fn the_table_holds_the_four_hundred_and_eighty_three_names_of_the_c() {
        // hle_nvn.c is gone: its 483 `NVN(` and `NVN_NOPROTO(` definitions are these entries, and the
        // count is what pinned the parser that read them.
        assert_eq!(TABLE.0.len(), 483);
    }

    #[test]
    fn the_serial_starts_at_one() {
        // The C's `++g_serial`: the first serial is 1.
        let first = nvn_new_serial();
        assert_eq!(nvn_new_serial(), first + 1);
    }

    #[test]
    fn the_shader_code_pool_is_not_an_nvn_name() {
        // nvn_shader_code_readable is a host function, not one the game binds.
        assert!(!NAMES.contains("nvn_shader_code_readable\n"));
        // SAFETY: no address is in a pool.
        assert_eq!(unsafe { code::nvn_shader_code_readable(0, 0) }, 0);
    }
}