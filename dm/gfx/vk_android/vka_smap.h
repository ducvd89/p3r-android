// The texture cache's serial -> image map and the set of serials the CPU wrote early (vka_tex.c "Images by serial"): open addressing with tombstones.
// Before (until 2026-11-12) put stopped at the first tombstone of a probe chain and wrote there without looking further, so a serial whose live entry sat behind a tombstone
// was stored twice, and the delete that followed (map_del) left the second copy: a later get found an image that had been let go. The count of entries only went up (a put
// into a tombstone counted too, a delete never took one off), so the table doubled with the serials ever registered and map_del_im's scan of it grew with the session.
// Now: a probe runs past tombstones to the key or an empty slot; a new key goes into the first tombstone seen only after the chain proved it absent; live entries and tombstones
// are counted apart; the table is made again at the same size when tombstones filled it, and grows only when live entries need it.
// The includer defines VKA_SMAP_IM as the image type (PEANUTS: with uint32_t smap_n and smap_head fields, initially zero). Not thread-safe: the includer's lock (g_tmu). Tested by dm/host/tests/t_android_smap.c
#ifndef VKA_SMAP_H
#define VKA_SMAP_H
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <stdatomic.h>   // PEANUTS(upstream-candidate): version a removed mapping below

#define VKSM_TOMB (~0ull)   // never a valid serial
typedef struct { uint64_t serial; VKA_SMAP_IM *im; uint32_t prev, next; } smap_ent;   // serial 0 = empty, im NULL with a serial = a texture that has no image (format refused)
typedef struct { smap_ent *e; size_t cap, live, tomb; } vksm;   // cap: a power of two or 0; live + tomb < cap always, so a probe meets an empty slot

static size_t vksm_hslot(uint64_t s, size_t cap) { return (size_t)((s * 0x9E3779B97F4A7C15ull) >> 20) & (cap - 1); }
static smap_ent *vksm_get(const vksm *m, uint64_t s) {
    if (!m->cap) return NULL;
    for (size_t i = vksm_hslot(s, m->cap);; i = (i + 1) & (m->cap - 1)) { if (m->e[i].serial == s) return &m->e[i]; if (!m->e[i].serial) return NULL; }
}
// Per-image alias chains use slot + 1, with zero for the end. No allocation on insertion or removal.
// The CPU-write sets store NULL images and never join a chain.
static void vksm_link(smap_ent *base, smap_ent *e, VKA_SMAP_IM *im) {
    e->im = im;
    e->prev = e->next = 0;
    if (!im) return;
    uint32_t slot = (uint32_t)(e - base) + 1;
    e->next = im->smap_head;
    if (e->next) base[e->next - 1].prev = slot;
    im->smap_head = slot;
    im->smap_n++;
}
static void vksm_unlink(vksm *m, smap_ent *e) {
    if (!e->im) return;
    if (e->prev) m->e[e->prev - 1].next = e->next;
    else e->im->smap_head = e->next;
    if (e->next) m->e[e->next - 1].prev = e->prev;
    e->im->smap_n--;
}
// The live entries again in a table of cap slots (no tombstones). 0: no memory (the table stays as it was)
static int vksm_rebuild(vksm *m, size_t cap) {
    if (cap > UINT32_MAX) return 0;
    smap_ent *n = calloc(cap, sizeof *n);
    if (!n) return 0;
    // Only touch the old chains once allocation has succeeded. Rehash changes every slot.
    for (size_t i = 0; i < m->cap; i++) if (m->e[i].im) {
        m->e[i].im->smap_head = 0;
        m->e[i].im->smap_n = 0;
    }
    for (size_t i = 0; i < m->cap; i++) if (m->e[i].serial && m->e[i].serial != VKSM_TOMB) {
        size_t j = vksm_hslot(m->e[i].serial, cap); while (n[j].serial) j = (j + 1) & (cap - 1);
        n[j].serial = m->e[i].serial;
        vksm_link(n, &n[j], m->e[i].im);
    }
    free(m->e); m->e = n; m->cap = cap; m->tomb = 0; return 1;
}
// s -> im. 0: the table could not take a new key (no memory): s is not in it
static int vksm_put(vksm *m, uint64_t s, VKA_SMAP_IM *im) {
    smap_ent *e = vksm_get(m, s);
    if (e) { if (e->im != im) { vksm_unlink(m, e); vksm_link(m->e, e, im); } return 1; }   // PEANUTS: the images' entry counts (vksm_del_im)
    if ((m->live + m->tomb + 1) * 2 > m->cap) {   // full of live entries and tombstones: grown when live entries are the cause (room for a quarter of the table before the next), else only cleaned
        size_t c = m->cap ? m->cap : 1024; while ((m->live + 1) * 4 > c) c *= 2;
        if (!vksm_rebuild(m, c) && m->live + m->tomb + 1 >= m->cap) return 0;   // (without memory the old table serves while it keeps an empty slot)
    }
    size_t i = vksm_hslot(s, m->cap);
    while (m->e[i].serial && m->e[i].serial != VKSM_TOMB) i = (i + 1) & (m->cap - 1);   // (s is absent: the first free slot, a tombstone or the empty one)
    if (m->e[i].serial == VKSM_TOMB) m->tomb--;
    m->e[i].serial = s; vksm_link(m->e, &m->e[i], im); m->live++; return 1;   // PEANUTS: (smap_n)
}
static void vksm_del_ent(vksm *m, smap_ent *e) { vksm_unlink(m, e); e->serial = VKSM_TOMB; e->im = NULL; m->live--; m->tomb++; }   // PEANUTS: (smap_n)
static int vksm_del(vksm *m, uint64_t s) { smap_ent *e = vksm_get(m, s); if (e) vksm_del_ent(m, e); return e != NULL; }
// PEANUTS begin: version single-serial removals for the recording thread's descriptor memo.
// Collisions conservatively invalidate both serials. The registry lock covers obtaining the
// serial and its stamp. A lock-free check uses acquire after the removal publishes its epoch.
enum { VKSM_EPOCH_COUNT = 256 };   // 1 KiB of counters for the sequential texture serials
typedef _Atomic uint32_t vksm_epochs[VKSM_EPOCH_COUNT];
typedef struct { unsigned bucket; uint32_t value; } vksm_stamp;
static inline unsigned vksm_epoch_bucket(uint64_t serial) { return (unsigned)serial % VKSM_EPOCH_COUNT; }
static inline vksm_stamp vksm_stamp_of(const vksm_epochs epochs, uint64_t serial) {
    unsigned bucket = vksm_epoch_bucket(serial);
    return (vksm_stamp){bucket, atomic_load_explicit(&epochs[bucket], memory_order_relaxed)};
}
static inline int vksm_stamp_valid(const vksm_epochs epochs, vksm_stamp stamp) {
    return stamp.value == atomic_load_explicit(&epochs[stamp.bucket], memory_order_acquire);
}
static inline void vksm_del_scoped(vksm *m, vksm_epochs epochs, uint64_t serial) {
    if (vksm_del(m, serial)) atomic_fetch_add_explicit(&epochs[vksm_epoch_bucket(serial)], 1, memory_order_release);
}
// PEANUTS end
// Remove only the aliases of this image, even when the map has grown large.
static int vksm_del_im(vksm *m, VKA_SMAP_IM *im) {
    int n = 0;
    while (im->smap_head) { vksm_del_ent(m, &m->e[im->smap_head - 1]); n++; }
    return n;
}
#endif
