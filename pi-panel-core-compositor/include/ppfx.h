#ifndef PPFX_H
#define PPFX_H

/* The C side of the effects engine, the Rust crate in effects/ (its lib.rs
 * has the same functions).  The engine simulates and draws; it knows nothing
 * of wlroots.  effects.c shows its output two ways:
 *
 * - images and nodes, for the few large, mostly still things (frost, the
 *   snow bank, the lights): a scene buffer per node;
 * - the canvas, an output-sized buffer effects.c owns, for the many small
 *   moving things (snow): one scene buffer on top, redrawn in place, with
 *   the changed rectangles as its damage. */

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

struct ppfx;

/* Premultiplied DRM_FORMAT_ARGB8888.  |pixels| is valid until the next
 * ppfx_configure or ppfx_tick; |version| changes whenever they do. */
struct ppfx_image {
    uint32_t       width;
    uint32_t       height;
    uint32_t       stride;
    uint64_t       version;
    const uint8_t *pixels;
};

/* One image placed on the output, bottom to top. */
struct ppfx_node {
    uint32_t image;    /* index into the image table */
    int32_t  x, y;     /* top-left, output pixels */
    uint32_t width;    /* drawn size; 0 = the image's own */
    uint32_t height;
    float    opacity;  /* 0-1 */
};

struct ppfx_rect {
    int32_t x, y, width, height;
};

/* refresh_mhz 0 = unknown (60 Hz is assumed); software = the pixman renderer. */
struct ppfx *ppfx_new(uint32_t width, uint32_t height, uint32_t refresh_mhz,
                      bool software);
void ppfx_free(struct ppfx *fx);

/* Apply SetEffects parameters given as a JSON object (skip_slots removed).
 * On false the settings are unchanged and |err| names the bad parameter. */
bool ppfx_configure(struct ppfx *fx, const char *json, char *err, size_t errlen);

/* Is any effect switched on? */
bool ppfx_enabled(const struct ppfx *fx);

/* Paused: the next tick starts afresh rather than catching up. */
void ppfx_pause(struct ppfx *fx);

/* Advance to |now_ns| (CLOCK_MONOTONIC, ideally when the frame will be
 * shown) and rebuild the nodes.  Returns when the next tick is due
 * (CLOCK_MONOTONIC ns), or 0 when nothing animates. */
uint64_t ppfx_tick(struct ppfx *fx, uint64_t now_ns);

size_t ppfx_image_count(const struct ppfx *fx);
bool ppfx_image(const struct ppfx *fx, size_t index, struct ppfx_image *out);
const struct ppfx_node *ppfx_nodes(const struct ppfx *fx, size_t *count);

/* Does anything draw on the canvas (so it needs one)? */
bool ppfx_canvas_enabled(const struct ppfx *fx);

/* After ppfx_tick: draw the canvas into |pixels|, the output's size with
 * |stride| bytes per row, which hold what the previous call drew, or all
 * zero when |fresh|.  Returns the changed rectangles (*count of them), valid
 * until the next call. */
const struct ppfx_rect *ppfx_canvas_draw(struct ppfx *fx, uint8_t *pixels,
    uint32_t stride, bool fresh, size_t *count);

/* The settings, as the interface's Effects type minus skip_slots.  Free
 * with ppfx_string_free. */
char *ppfx_status_json(const struct ppfx *fx);
void ppfx_string_free(char *s);

#endif /* PPFX_H */
