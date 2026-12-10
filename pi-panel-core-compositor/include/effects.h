#ifndef EFFECTS_H
#define EFFECTS_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <wayland-server-core.h>

/* The overlay effects (snow, frost, Christmas lights, a snow bank).  The Rust
 * engine in effects/ (ppfx.h) simulates and draws them; this shows them in
 * |layer|, the first child of overlay_layer: above the apps and the fade,
 * below the clock.  In |layer|, bottom to top:
 *
 * - node_tree: a scene buffer per engine node (frost, bank, lights);
 * - the canvas: one output-sized scene buffer (snow), redrawn in place each
 *   tick with only the changed rectangles as damage.
 *
 * Ticks ride the output's frame events, so they line up with the display.
 * A one-shot timer brings the next one about: it fires half a refresh before
 * the vblank the tick is for, and asks for a frame; the tick then predicts
 * that vblank's time.  Nothing runs while no effect is on, while the display
 * is off, or while the shown slot is one of skip_slots. */

struct server;
struct ppfx;
struct wlr_buffer;
struct wlr_output;
struct wlr_scene_buffer;
struct wlr_scene_tree;
struct cJSON;

struct effects_node {
    struct wlr_scene_buffer *sb;
    struct wlr_buffer       *buf;     /* what sb shows (the scene's lock) */
};

struct effects_buf {
    uint64_t           version;       /* of the image buf was made from */
    struct wlr_buffer *buf;           /* our lock */
};

/* Output-sized, premultiplied ARGB8888; |mem| owns the pixels. */
struct effects_canvas {
    uint8_t                 *pixels;
    uint32_t                 width, height;
    struct wlr_buffer       *mem;     /* our lock */
    struct wlr_buffer       *shown;   /* sb's buffer: a client buffer over mem
                                       * (held by the scene only), or mem */
    struct wlr_scene_buffer *sb;
    bool                     fresh;   /* all zero: nothing to erase */
};

struct effects_state {
    struct server          *server;
    struct ppfx            *fx;
    bool                    software;  /* the pixman renderer */

    struct wlr_scene_tree  *layer;
    struct wlr_scene_tree  *node_tree;
    struct effects_node    *nodes;     /* bottom to top */
    size_t                  n_nodes;   /* in use */
    size_t                  cap_nodes;
    struct effects_buf     *bufs;      /* one per engine image */
    size_t                  n_bufs;
    struct effects_canvas   canvas;

    char                  **skip_slots;
    size_t                  n_skip;

    bool                    paused;    /* display off, a skip slot, no output */
    uint64_t                tick_at;   /* CLOCK_MONOTONIC ns; 0 = idle */
    struct wl_event_source *timer;

    /* Ticks counted for the --debug log */
    uint64_t                stat_since;
    uint32_t                stat_ticks;
    uint32_t                stat_frames;  /* frame events, ours or not */
    uint64_t                stat_damage;  /* pixels, summed over the ticks */

    /* The primary output's last presentation, to place ticks on vblanks */
    struct wlr_output      *output;
    struct wl_listener      present;
    uint64_t                present_ns;
    uint64_t                refresh_ns;  /* 0 = unknown */
};

void effects_init(struct effects_state *es, struct server *server);
void effects_finish(struct effects_state *es);

/* The primary output appeared (or went: output NULL). */
void effects_output_changed(struct effects_state *es, struct wlr_output *output);

/* Apply SetEffects |params|.  False with *bad set to the parameter's name
 * when one is invalid; nothing changes then. */
bool effects_configure(struct effects_state *es, struct cJSON *params,
                       const char **bad);

/* The Effects type, for Status and the SetEffects reply. */
struct cJSON *effects_json(struct effects_state *es);

/* From the output's frame handler, before the scene commit. */
void effects_frame(struct effects_state *es, struct wlr_output *output);

/* The shown slot or the display power changed. */
void effects_update_visibility(struct effects_state *es);

#endif /* EFFECTS_H */
