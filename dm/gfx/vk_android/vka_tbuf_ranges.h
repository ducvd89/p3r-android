// Convert changes in linear buffer storage to non-overlapping rectangles in its row-wrapped image.
// The caller supplies nvn_dirty_bounds_since and falls back to a whole-row copy for unsupported shapes.
#ifndef VKA_TBUF_RANGES_H
#define VKA_TBUF_RANGES_H
#include <stdint.h>
#include <stddef.h>

enum { VKTR_MAX = 32 };
typedef struct { uint32_t x, y, w, h; } vktr_rect;
static unsigned vktr_ranges(vktr_rect out[VKTR_MAX], const void *span, const uint8_t *mem, size_t size,
                            uint32_t width, uint32_t bpp, uint32_t first, uint32_t end, uint64_t stamp) {
    if (!width || !bpp || (bpp & (bpp - 1)) || bpp > 16 || first >= end || end - first > VKTR_MAX) return 0;
    size_t pitch = (size_t)width * bpp;
    unsigned n = 0;
    for (uint32_t y = first; y < end; y++) {
        size_t off = (size_t)y * pitch, lo, hi;
        if (off >= size) return 0;
        size_t len = size - off < pitch ? size - off : pitch;
        if (len % bpp) return 0;
        if (!nvn_dirty_bounds_since(span, mem + off, len, stamp, &lo, &hi)) continue;
        uint32_t x = (uint32_t)(lo / bpp), w = (uint32_t)((hi + bpp - 1) / bpp) - x;
        if (n && x == 0 && w == width && out[n-1].w == width && out[n-1].y + out[n-1].h == y)
            out[n-1].h++;
        else out[n++] = (vktr_rect){x, y, w, 1};
    }
    return n;
}
#endif
