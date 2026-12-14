// PEANUTS: Bloodframe (github.com/ducvd89/bloodframe, MIT; libbloodframe.so in the APK), frame generation's engine (vka_framegen.c): DM_FG_ENGINE=lsfg runs its LSFG 3.1 backend
// (the player's Lossless.dll, DM_LSFG_DLL), DM_FG_ENGINE=mako its experimental MAKO-FG backend (the model the APK carries, copied out by the launcher: DM_BF_MODEL; MAKO FG by
// Eugenio Segala, CC BY-NC 4.0, non-commercial only). Unset: LSFG when there is a Lossless.dll, else MAKO-FG. The library is opened only when one of them is chosen (no link-time dependency) and makes its own VkInstance / VkDevice on the game's
// physical device through the driver's vkGetInstanceProcAddr, so it runs on the driver the game loaded (a Turnip zip too).
// The frames go through AHardwareBuffers: two inputs (the library alternates them, one per present) and one output per generated frame, imported here as images of the
// game's device (VK_ANDROID_external_memory_android_hardware_buffer, enabled with DM_FG_ENGINE: vka_dev.c). Ownership moves with VK_QUEUE_FAMILY_EXTERNAL in GENERAL layout,
// the library's convention; the order is kept on the GPU by sync files (VK_KHR_external_semaphore_fd):
//   the copy of the game frame into the input waits for the frame's own timeline value and for the library's batch_complete of that input, and signals the sync file the
//   library's batch waits for (bb_lsfg_present in_sem_fd); a batch of the queue then waits for each output's out_ready sync file and takes the outputs back before the presents
//   after it (queue order) show them. The pacing (how many frames, how long each is held) is vka_framegen.c's, as for the built-in engine.
// Settings: DM_LSFG_MULT (the generated frames per real one: mult - 1, fixed at the library's start: a change starts it again), DM_LSFG_FLOW (flow scale %, 0 = 100),
// DM_BF_PERF=1 (the light model / the smaller motion search), DM_BF_FP16=0 (full precision; default half where the GPU and the dll have it)
#if defined(__ANDROID__)
#include "vka.h"
#include "vk_android.h"
#include <android/hardware_buffer.h>
#include <dlfcn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

// The library's C API (its android/bb_lsfg.h): the structures it takes, declared again here, as the host has no build dependency on it
typedef struct { void *gipa; const char *dll_path; uint8_t device_uuid[16], driver_uuid[16]; float flow_scale; int32_t performance, generation_count, shared_format, hdr, fp16; } bf_config;
typedef struct { uint32_t struct_size, version; int32_t backend, reserved; bf_config config; const char *model_path; } bf_config2;
typedef struct { uint64_t input_ahb_usage, output_ahb_usage; int32_t sync_fd_ok, input_copy, output_copy; } bf_info;
typedef struct { int32_t out_ready_fd[3], batch_complete_fd, gpu_synced; } bf_present_out;
enum { BF_MAKO = 1, BF_CONFIG_VERSION = 2, BF_MAXG = 3, BF_RING = 3 };

static struct {
    int state;   // 0 not tried, 1 the library open, -1 unavailable for the run
    void *lib;
    int (*init)(const bf_config *, bf_info *, char *, size_t);
    int (*init2)(const bf_config2 *, bf_info *, char *, size_t);
    int (*create)(AHardwareBuffer *, AHardwareBuffer *, AHardwareBuffer *const *, uint32_t, uint32_t, uint32_t, int32_t, char *, size_t);
    int (*present)(int, int, uint32_t, bf_present_out *, char *, size_t);
    int (*wait)(int, uint64_t);
    void (*destroy)(int), (*shutdown)(void);
    int (*diag)(char *, size_t), (*shader_set)(char *, size_t);
    PFN_vkGetSemaphoreFdKHR get_fd; PFN_vkImportSemaphoreFdKHR import_fd; PFN_vkGetAndroidHardwareBufferPropertiesANDROID ahb_props;
    int running, gens, flow, perf, engine; bf_info info;   // the library started with gens outputs, this flow and model
    int ctx; VkExtent2D ext;
    AHardwareBuffer *in[2], *out[BF_MAXG]; VkImage in_img[2]; VkDeviceMemory in_mem[2]; vka_img *out_im[BF_MAXG];
    int in_used[2], in_done_fd[2], out_host[BF_MAXG], presents;
    VkCommandPool pool;
    struct { VkCommandBuffer cb, acb; VkFence fence, afence; VkSemaphore sig, in_wait, out_wait[BF_MAXG]; vka_img *held; } r[BF_RING]; unsigned ri;
} B = {.ctx = -1, .in_done_fd = {-1, -1}};

int vka_bf_engine(void) {   // 1 Bloodframe's LSFG 3.1, 2 its MAKO-FG: DM_FG_ENGINE=lsfg|mako; unset, LSFG when the player has a Lossless.dll (DM_LSFG_DLL), else MAKO-FG (in the APK)
    static int e = -1;
    if (e < 0) { const char *s = getenv("DM_FG_ENGINE"), *dll = getenv("DM_LSFG_DLL");
        e = s && !strcmp(s, "mako") ? 2 : s && !strcmp(s, "lsfg") ? 1 : dll && *dll ? 1 : 2; }
    return e;
}

static int lib_open(char *why, size_t n) {
    if (B.state) return B.state > 0;
    B.state = -1;
    if (!V.bf) { snprintf(why, n, "the GPU driver lacks VK_ANDROID_external_memory_android_hardware_buffer or VK_KHR_external_semaphore_fd"); return 0; }
    if (!(B.lib = dlopen("libbloodframe.so", RTLD_NOW | RTLD_LOCAL))) { snprintf(why, n, "libbloodframe.so is not in this build (%s)", dlerror()); return 0; }
#define S(f, n_) (*(void **)&B.f = dlsym(B.lib, n_))
    if (!S(init, "bb_lsfg_init") || !S(create, "bb_lsfg_create_context") || !S(present, "bb_lsfg_present") || !S(wait, "bb_lsfg_wait") || !S(destroy, "bb_lsfg_destroy_context") || !S(shutdown, "bb_lsfg_shutdown")) {
        snprintf(why, n, "libbloodframe.so lacks the bb_lsfg_* API"); return 0; }
    S(init2, "bb_lsfg_init_v2"); S(diag, "bb_lsfg_diagnostics"); S(shader_set, "bb_lsfg_shader_set");
#undef S
    B.get_fd = (PFN_vkGetSemaphoreFdKHR)vk.vkGetDeviceProcAddr(V.dev, "vkGetSemaphoreFdKHR");
    B.import_fd = (PFN_vkImportSemaphoreFdKHR)vk.vkGetDeviceProcAddr(V.dev, "vkImportSemaphoreFdKHR");
    B.ahb_props = (PFN_vkGetAndroidHardwareBufferPropertiesANDROID)vk.vkGetDeviceProcAddr(V.dev, "vkGetAndroidHardwareBufferPropertiesANDROID");
    if (!B.get_fd || !B.import_fd || !B.ahb_props) { snprintf(why, n, "the driver gives no sync file or AHardwareBuffer entry points"); return 0; }
    B.state = 1;
    return 1;
}

static void ctx_free(void) {
    if (!B.lib) return;
    vka_queue_idle();
    for (int i = 0; i < BF_RING; i++) if (B.r[i].held) { vka_tex_drop(B.r[i].held); B.r[i].held = NULL; }
    if (B.ctx >= 0) { B.wait(B.ctx, 2000000000ull); B.destroy(B.ctx); B.ctx = -1; }
    for (int i = 0; i < 2; i++) {
        if (B.in_img[i]) vk.vkDestroyImage(V.dev, B.in_img[i], NULL);
        if (B.in_mem[i]) vk.vkFreeMemory(V.dev, B.in_mem[i], NULL);
        if (B.in[i]) AHardwareBuffer_release(B.in[i]);
        if (B.in_done_fd[i] >= 0) close(B.in_done_fd[i]);
        B.in_img[i] = VK_NULL_HANDLE; B.in_mem[i] = VK_NULL_HANDLE; B.in[i] = NULL; B.in_done_fd[i] = -1; B.in_used[i] = 0;
    }
    for (int i = 0; i < BF_MAXG; i++) {
        if (B.out_im[i]) vka_tex_drop(B.out_im[i]);   // the last reference: destroyed by vka_tex.c, with the views the present made of it
        if (B.out[i]) AHardwareBuffer_release(B.out[i]);
        B.out_im[i] = NULL; B.out[i] = NULL; B.out_host[i] = 0;
    }
    B.ext = (VkExtent2D){0, 0}; B.presents = 0;
}

void vka_bf_teardown(void) {
    ctx_free();
    if (B.running) { B.shutdown(); B.running = 0; }
}

static AHardwareBuffer *ahb_new(VkExtent2D e, uint64_t usage) {
    AHardwareBuffer_Desc d = {.width = e.width, .height = e.height, .layers = 1, .format = AHARDWAREBUFFER_FORMAT_R8G8B8A8_UNORM,
                              .usage = usage | AHARDWAREBUFFER_USAGE_GPU_SAMPLED_IMAGE | AHARDWAREBUFFER_USAGE_GPU_COLOR_OUTPUT};
    AHardwareBuffer *b = NULL;
    return AHardwareBuffer_allocate(&d, &b) ? NULL : b;
}

// An AHardwareBuffer as an image of the game's device (as vka_tex.c img_create_gl imports a GL texture's)
static VkResult ahb_image(AHardwareBuffer *b, VkExtent2D e, VkImage *img, VkDeviceMemory *mem) {
    VkAndroidHardwareBufferPropertiesANDROID hp = {VK_STRUCTURE_TYPE_ANDROID_HARDWARE_BUFFER_PROPERTIES_ANDROID};
    VkResult r = B.ahb_props(V.dev, b, &hp);
    uint32_t mt = UINT32_MAX;
    if (!r) { mt = vka_mem_type(hp.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, 0); if (mt == UINT32_MAX) mt = vka_mem_type(hp.memoryTypeBits, 0, 0); if (mt == UINT32_MAX) r = VK_ERROR_FORMAT_NOT_SUPPORTED; }
    VkExternalMemoryImageCreateInfo ei = {VK_STRUCTURE_TYPE_EXTERNAL_MEMORY_IMAGE_CREATE_INFO, NULL, VK_EXTERNAL_MEMORY_HANDLE_TYPE_ANDROID_HARDWARE_BUFFER_BIT_ANDROID};
    VkImageCreateInfo ci = {VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, .pNext = &ei, .imageType = VK_IMAGE_TYPE_2D, .format = VK_FORMAT_R8G8B8A8_UNORM, .extent = {e.width, e.height, 1},
                            .mipLevels = 1, .arrayLayers = 1, .samples = VK_SAMPLE_COUNT_1_BIT, .tiling = VK_IMAGE_TILING_OPTIMAL,
                            .usage = VK_IMAGE_USAGE_SAMPLED_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT,
                            .initialLayout = VK_IMAGE_LAYOUT_UNDEFINED};
    if (!r) r = vk.vkCreateImage(V.dev, &ci, NULL, img);
    VkImportAndroidHardwareBufferInfoANDROID ii = {VK_STRUCTURE_TYPE_IMPORT_ANDROID_HARDWARE_BUFFER_INFO_ANDROID, NULL, b};
    VkMemoryDedicatedAllocateInfo di = {VK_STRUCTURE_TYPE_MEMORY_DEDICATED_ALLOCATE_INFO, &ii, *img, VK_NULL_HANDLE};
    VkMemoryAllocateInfo ai = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, &di, hp.allocationSize, mt};
    if (!r) r = vk.vkAllocateMemory(V.dev, &ai, NULL, mem);
    if (!r) r = vk.vkBindImageMemory(V.dev, *img, *mem, 0);
    return r;
}

static vka_img *out_image(AHardwareBuffer *b, VkExtent2D e, int i) {   // an output as a vka_img, so the present shows it as it shows the built-in engine's
    vka_img *im = calloc(1, sizeof *im);
    if (!im) return NULL;
    im->serial = 0xF7000000ull + (uint64_t)i; im->refs = 1; im->inited = 1; im->gpu_owned = 1;
    im->f = (vka_fmt){VK_FORMAT_R8G8B8A8_UNORM, VK_FORMAT_R8G8B8A8_UNORM, 0, 0, 4, 1, 1};
    im->d.target = NVN_TEXTURE_TARGET_2D; im->d.width = e.width; im->d.height = e.height;
    im->usage = VK_IMAGE_USAGE_SAMPLED_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT;
    im->aspect = VK_IMAGE_ASPECT_COLOR_BIT; im->w = e.width; im->h = e.height; im->depth = im->layers = im->levels = im->samples = 1;
    VkResult r = ahb_image(b, e, &im->img, &im->m.dm);   // (m.size 0, no block: vka_imem_free frees it uncounted)
    if (r) { VRED("Bloodframe: output image %ux%u: %d", e.width, e.height, r); vka_tex_drop(im); return NULL; }
    return im;
}

static int start(int gens, int flow, int perf, char *why, size_t n) {
    if (B.running && B.gens == gens && B.flow == flow && B.perf == perf) return 1;
    ctx_free();
    if (B.running) { B.shutdown(); B.running = 0; }
    VkPhysicalDeviceIDProperties idp = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_ID_PROPERTIES};
    VkPhysicalDeviceProperties2 p2 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2, .pNext = &idp};
    vk.vkGetPhysicalDeviceProperties2(V.pd, &p2);
    bf_config c = {.gipa = (void *)vk.vkGetInstanceProcAddr, .dll_path = getenv("DM_LSFG_DLL"), .flow_scale = (flow > 0 ? flow : 100) / 100.0f, .performance = perf,
                   .generation_count = gens, .shared_format = VK_FORMAT_R8G8B8A8_UNORM, .hdr = 0, .fp16 = VKA_ENV("DM_BF_FP16", 1) != 0};
    memcpy(c.device_uuid, idp.deviceUUID, 16); memcpy(c.driver_uuid, idp.driverUUID, 16);
    char err[256] = ""; int rc;
    if (vka_bf_engine() == 2) {
        const char *model = getenv("DM_BF_MODEL");
        if (!B.init2) { snprintf(why, n, "this libbloodframe.so has no MAKO-FG backend (bb_lsfg_init_v2)"); return 0; }
        if (!model || !*model) { snprintf(why, n, "no MAKO-FG model folder (DM_BF_MODEL: the model/ folder scripts/fetch_mako_model.py fetched and checked)"); return 0; }
        bf_config2 c2 = {.struct_size = sizeof c2, .version = BF_CONFIG_VERSION, .backend = BF_MAKO, .config = c, .model_path = model};
        rc = B.init2(&c2, &B.info, err, sizeof err);
    } else {
        if (!c.dll_path || !*c.dll_path) { snprintf(why, n, "no Lossless.dll (the launcher looks in Documents/Emulation/bios, Switch2 and the app's files; or pick it in the launcher)"); return 0; }
        rc = B.init(&c, &B.info, err, sizeof err);
    }
    if (rc) { snprintf(why, n, "Bloodframe did not start: %s", err); return 0; }
    B.running = 1; B.gens = gens; B.flow = flow; B.perf = perf;
    char d[300] = "", s[200] = ""; if (B.diag) B.diag(d, sizeof d); if (B.shader_set) B.shader_set(s, sizeof s);
    VLOG("Bloodframe: %s backend, %d generated per real frame, flow %d%%%s; sync files %s; %s; %s", vka_bf_engine() == 2 ? "MAKO-FG (experimental)" : "LSFG 3.1", gens, flow > 0 ? flow : 100,
         perf ? ", light model" : "", B.info.sync_fd_ok ? "on" : "off (the library waits)", d, s);
    return 1;
}

static int context(VkExtent2D e, char *why, size_t n) {
    if (B.ctx >= 0 && B.ext.width == e.width && B.ext.height == e.height) return 1;
    ctx_free();
    for (int i = 0; i < 2; i++) {
        if (!(B.in[i] = ahb_new(e, B.info.input_ahb_usage))) { snprintf(why, n, "input AHardwareBuffer %ux%u not allocated", e.width, e.height); ctx_free(); return 0; }
        VkResult r = ahb_image(B.in[i], e, &B.in_img[i], &B.in_mem[i]);
        if (r) { snprintf(why, n, "input image import %d", r); ctx_free(); return 0; }
    }
    for (int i = 0; i < B.gens; i++) {
        if (!(B.out[i] = ahb_new(e, B.info.output_ahb_usage)) || !(B.out_im[i] = out_image(B.out[i], e, i))) { snprintf(why, n, "output %d of %ux%u not made", i, e.width, e.height); ctx_free(); return 0; }
    }
    char err[256] = "";
    B.ctx = B.create(B.in[0], B.in[1], B.out, (uint32_t)B.gens, e.width, e.height, VK_FORMAT_R8G8B8A8_UNORM, err, sizeof err);
    if (B.ctx < 0) { snprintf(why, n, "Bloodframe context %ux%u: %s", e.width, e.height, err); ctx_free(); return 0; }
    B.ext = e;
    VLOG("Bloodframe: context for %ux%u, %d outputs", e.width, e.height, B.gens);
    return 1;
}

int vka_bf_ready(VkExtent2D e, int gens, int flow, char *why, size_t n) {   // the library started and a context of this size: 1, else 0 with why (unavailable for the run when the library is not there)
    if (!lib_open(why, n)) return 0;
    if (gens < 1) gens = 1;
    if (gens > BF_MAXG) gens = BF_MAXG;
    int perf = VKA_ENV("DM_BF_PERF", 0) != 0;
    return start(gens, flow, perf, why, n) && context(e, why, n);
}

static VkSemaphore sem_new(int exportable) {
    VkExportSemaphoreCreateInfo ex = {VK_STRUCTURE_TYPE_EXPORT_SEMAPHORE_CREATE_INFO, NULL, VK_EXTERNAL_SEMAPHORE_HANDLE_TYPE_SYNC_FD_BIT};
    VkSemaphoreCreateInfo ci = {VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO, exportable ? &ex : NULL};
    VkSemaphore s = VK_NULL_HANDLE; vk.vkCreateSemaphore(V.dev, &ci, NULL, &s); return s;
}
static int sem_import(VkSemaphore s, int fd) {   // a sync file as the semaphore's temporary payload (the fd is the driver's then)
    VkImportSemaphoreFdInfoKHR ii = {VK_STRUCTURE_TYPE_IMPORT_SEMAPHORE_FD_INFO_KHR, NULL, s, VK_SEMAPHORE_IMPORT_TEMPORARY_BIT, VK_EXTERNAL_SEMAPHORE_HANDLE_TYPE_SYNC_FD_BIT, fd};
    if (B.import_fd(V.dev, &ii)) { close(fd); return 0; }
    return 1;
}
static void own(VkCommandBuffer cb, VkImage img, int to_external, int first) {   // the ownership move of the library's convention (VK_QUEUE_FAMILY_EXTERNAL, GENERAL)
    VkImageMemoryBarrier b = {VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER, .srcAccessMask = to_external ? VK_ACCESS_MEMORY_WRITE_BIT | VK_ACCESS_MEMORY_READ_BIT : 0,
                              .dstAccessMask = to_external ? 0 : VK_ACCESS_MEMORY_READ_BIT | VK_ACCESS_MEMORY_WRITE_BIT,
                              .oldLayout = first ? VK_IMAGE_LAYOUT_UNDEFINED : VK_IMAGE_LAYOUT_GENERAL, .newLayout = VK_IMAGE_LAYOUT_GENERAL,
                              .srcQueueFamilyIndex = first ? VK_QUEUE_FAMILY_IGNORED : to_external ? V.qf : VK_QUEUE_FAMILY_EXTERNAL,
                              .dstQueueFamilyIndex = first ? VK_QUEUE_FAMILY_IGNORED : to_external ? VK_QUEUE_FAMILY_EXTERNAL : V.qf,
                              .image = img, .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1}};
    vk.vkCmdPipelineBarrier(cb, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 0, NULL, 0, NULL, 1, &b);
}

// One game frame: its picture (src, the crop cx cy cw ch; copied as it is when copy, else blitted) into the next input, then ng (0 .. gens) generated frames out of the library.
// fence: the frame's timeline value; the window texture stays alive (held) until the copy is done. → the frames generated (0 on a failure: the game frame alone is shown)
int vka_bf_frame(vka_img *src, int copy, int cx, int cy, int cw, int ch, uint64_t fence, size_t ng, vka_img **gen) {
    if (B.ctx < 0) { vka_tex_drop(src); return 0; }
    if (ng > (size_t)B.gens) ng = (size_t)B.gens;
    unsigned k = B.ri++ % BF_RING;
    if (!B.r[k].cb) {
        if (!B.pool) { VkCommandPoolCreateInfo pi = {VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, .flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT, .queueFamilyIndex = V.qf}; vk.vkCreateCommandPool(V.dev, &pi, NULL, &B.pool); }
        VkCommandBufferAllocateInfo ai = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .commandPool = B.pool, .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 1};
        VkFenceCreateInfo fi = {VK_STRUCTURE_TYPE_FENCE_CREATE_INFO, .flags = VK_FENCE_CREATE_SIGNALED_BIT};
        vk.vkAllocateCommandBuffers(V.dev, &ai, &B.r[k].cb); vk.vkAllocateCommandBuffers(V.dev, &ai, &B.r[k].acb);
        vk.vkCreateFence(V.dev, &fi, NULL, &B.r[k].fence); vk.vkCreateFence(V.dev, &fi, NULL, &B.r[k].afence);
        B.r[k].sig = sem_new(1); B.r[k].in_wait = sem_new(0);
        for (int g = 0; g < BF_MAXG; g++) B.r[k].out_wait[g] = sem_new(0);
    }
    VkFence fs[2] = {B.r[k].fence, B.r[k].afence};
    vk.vkWaitForFences(V.dev, 2, fs, VK_TRUE, UINT64_MAX);
    if (B.r[k].held) { vka_tex_drop(B.r[k].held); B.r[k].held = NULL; }
    vk.vkResetFences(V.dev, 1, &B.r[k].fence);
    int s = B.presents & 1;   // the input the library takes at this present (it alternates them)
    VkSemaphore waits[2]; uint64_t wvals[2] = {fence, 0}; VkPipelineStageFlags wst[2] = {VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT}; uint32_t nw = 0;
    if (fence) waits[nw++] = V.tl;
    if (B.in_done_fd[s] >= 0) { int fd = B.in_done_fd[s]; B.in_done_fd[s] = -1; if (sem_import(B.r[k].in_wait, fd)) waits[nw++] = B.r[k].in_wait; }
    VkCommandBuffer cb = B.r[k].cb; vk.vkResetCommandBuffer(cb, 0);
    VkCommandBufferBeginInfo bi = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO, .flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT};
    vk.vkBeginCommandBuffer(cb, &bi);
    vka_barrier(cb);   // the replay's writes to the window texture, and the presents still reading the outputs (earlier submissions)
    for (int g = 0; g < B.gens; g++) if (B.out_host[g]) { own(cb, B.out_im[g]->img, 1, 0); B.out_host[g] = 0; }   // the outputs the presents showed go back to the library
    own(cb, B.in_img[s], 0, !B.in_used[s]);
    if (copy) {
        VkImageCopy c = {{VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, {cx, cy, 0}, {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, {0, 0, 0}, {(uint32_t)cw, (uint32_t)ch, 1}};
        vk.vkCmdCopyImage(cb, src->img, VK_IMAGE_LAYOUT_GENERAL, B.in_img[s], VK_IMAGE_LAYOUT_GENERAL, 1, &c);
    } else {
        VkImageBlit b = {{VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, {{cx, cy, 0}, {cx + cw, cy + ch, 1}}, {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, {{0, 0, 0}, {cw, ch, 1}}};
        vk.vkCmdBlitImage(cb, src->img, VK_IMAGE_LAYOUT_GENERAL, B.in_img[s], VK_IMAGE_LAYOUT_GENERAL, 1, &b, VK_FILTER_NEAREST);
    }
    own(cb, B.in_img[s], 1, 0);
    vk.vkEndCommandBuffer(cb);
    VkTimelineSemaphoreSubmitInfo ti = {VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO, .waitSemaphoreValueCount = nw, .pWaitSemaphoreValues = wvals};
    VkSubmitInfo si = {VK_STRUCTURE_TYPE_SUBMIT_INFO, .pNext = &ti, .waitSemaphoreCount = nw, .pWaitSemaphores = waits, .pWaitDstStageMask = wst,
                       .commandBufferCount = 1, .pCommandBuffers = &cb, .signalSemaphoreCount = 1, .pSignalSemaphores = &B.r[k].sig};
    pthread_mutex_lock(&V.qmu); VkResult r = vk.vkQueueSubmit(V.q, 1, &si, B.r[k].fence); pthread_mutex_unlock(&V.qmu);
    B.r[k].held = src;
    if (r) { static _Atomic int n; if (atomic_fetch_add(&n, 1) < 8) VRED("Bloodframe: input copy submission %d", r); return 0; }
    B.in_used[s] = 1;
    int in_fd = -1;
    VkSemaphoreGetFdInfoKHR gi = {VK_STRUCTURE_TYPE_SEMAPHORE_GET_FD_INFO_KHR, NULL, B.r[k].sig, VK_EXTERNAL_SEMAPHORE_HANDLE_TYPE_SYNC_FD_BIT};
    if (B.get_fd(V.dev, &gi, &in_fd)) { vk.vkWaitForFences(V.dev, 1, &B.r[k].fence, VK_TRUE, UINT64_MAX); in_fd = -1; }   // (no sync file: the copy done on the CPU's side, -1 = complete)
    bf_present_out po; char err[256] = "";
    if (B.present(B.ctx, in_fd, (uint32_t)ng, &po, err, sizeof err)) {
        static _Atomic int n; if (atomic_fetch_add(&n, 1) < 8) VRED("Bloodframe: present: %s", err);
        return 0;
    }
    B.presents++;
    B.in_done_fd[s] = po.batch_complete_fd;
    if (!ng) { for (int g = 0; g < BF_MAXG; g++) if (po.out_ready_fd[g] >= 0) close(po.out_ready_fd[g]); return 0; }
    // The outputs back on the game's queue before the presents after this read them: their ready sync files waited for on the GPU, their ownership taken back
    VkSemaphore ow[BF_MAXG]; VkPipelineStageFlags ost[BF_MAXG]; uint32_t no = 0;
    for (size_t g = 0; g < BF_MAXG; g++) {
        int fd = po.out_ready_fd[g];
        if (fd < 0) continue;
        if (g < ng && sem_import(B.r[k].out_wait[g], fd)) { ow[no] = B.r[k].out_wait[g]; ost[no++] = VK_PIPELINE_STAGE_ALL_COMMANDS_BIT; }
        else if (g >= ng) close(fd);
    }
    vk.vkResetFences(V.dev, 1, &B.r[k].afence);
    VkCommandBuffer acb = B.r[k].acb; vk.vkResetCommandBuffer(acb, 0);
    vk.vkBeginCommandBuffer(acb, &bi);
    for (size_t g = 0; g < ng; g++) { own(acb, B.out_im[g]->img, 0, 0); B.out_host[g] = 1; }
    vka_barrier(acb);
    vk.vkEndCommandBuffer(acb);
    VkSubmitInfo ai = {VK_STRUCTURE_TYPE_SUBMIT_INFO, .waitSemaphoreCount = no, .pWaitSemaphores = ow, .pWaitDstStageMask = ost, .commandBufferCount = 1, .pCommandBuffers = &acb};
    pthread_mutex_lock(&V.qmu); r = vk.vkQueueSubmit(V.q, 1, &ai, B.r[k].afence); pthread_mutex_unlock(&V.qmu);
    if (r) { static _Atomic int n; if (atomic_fetch_add(&n, 1) < 8) VRED("Bloodframe: output acquire submission %d", r); return 0; }
    for (size_t g = 0; g < ng; g++) gen[g] = B.out_im[g];
    return (int)ng;
}
#endif
