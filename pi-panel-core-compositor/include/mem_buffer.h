#ifndef MEM_BUFFER_H
#define MEM_BUFFER_H

#include <stdint.h>

struct wlr_buffer;

/* A read-only wlr_buffer over premultiplied ARGB8888 pixels in memory, rows
 * packed (stride = width * 4).  It takes ownership of |pixels| (malloc'd) and
 * frees them with the buffer.  The renderer (gles2 or pixman) reads them
 * through data-pointer access.  The caller holds one lock: drop it with
 * wlr_buffer_drop() once the scene has its own.  NULL on OOM (|pixels| is
 * freed then too). */
struct wlr_buffer *mem_buffer_create(int width, int height, uint32_t *pixels);

#endif /* MEM_BUFFER_H */
