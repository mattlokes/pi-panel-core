#include <stdlib.h>

#include <drm_fourcc.h>
#include <wlr/interfaces/wlr_buffer.h>

#include "mem_buffer.h"

struct mem_buffer {
    struct wlr_buffer base;
    uint32_t         *pixels;
};

static void mem_buffer_destroy(struct wlr_buffer *wlr_buffer) {
    struct mem_buffer *buf = wl_container_of(wlr_buffer, buf, base);
    wlr_buffer_finish(wlr_buffer);
    free(buf->pixels);
    free(buf);
}

static bool mem_buffer_begin_access(struct wlr_buffer *wlr_buffer,
        uint32_t flags, void **data, uint32_t *format, size_t *stride) {
    struct mem_buffer *buf = wl_container_of(wlr_buffer, buf, base);
    if (flags & WLR_BUFFER_DATA_PTR_ACCESS_WRITE) {
        return false;
    }
    *data   = buf->pixels;
    *format = DRM_FORMAT_ARGB8888;
    *stride = (size_t)wlr_buffer->width * 4;
    return true;
}

static void mem_buffer_end_access(struct wlr_buffer *wlr_buffer) {
    (void)wlr_buffer;
}

static const struct wlr_buffer_impl mem_buffer_impl = {
    .destroy               = mem_buffer_destroy,
    .begin_data_ptr_access = mem_buffer_begin_access,
    .end_data_ptr_access   = mem_buffer_end_access,
};

struct wlr_buffer *mem_buffer_create(int width, int height, uint32_t *pixels) {
    struct mem_buffer *buf = calloc(1, sizeof(*buf));
    if (!buf) {
        free(pixels);
        return NULL;
    }
    wlr_buffer_init(&buf->base, &mem_buffer_impl, width, height);
    buf->pixels = pixels;
    return &buf->base;
}
