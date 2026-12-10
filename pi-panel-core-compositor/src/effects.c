#include <stdlib.h>
#include <string.h>
#include <time.h>

#include <wlr/render/pixman.h>
#include <wlr/types/wlr_buffer.h>
#include <wlr/types/wlr_output.h>
#include <wlr/types/wlr_scene.h>
#include <wlr/util/log.h>

#include "cJSON.h"
#include "effects.h"
#include "mem_buffer.h"
#include "ppfx.h"
#include "server.h"
#include "view.h"

/* The engine is made before there is an output; it is remade at the
 * output's size once there is one, with the same settings. */
#define PLACEHOLDER_W 1280
#define PLACEHOLDER_H 800

#define NS_PER_MS 1000000ull

#ifdef HAVE_WLR_CLIENT_BUFFER_CREATE
/* Exported by libwlroots 0.19 but declared only in its private headers
 * (types/wlr_buffer.h).  meson checks that the symbols are there. */
struct wlr_client_buffer *wlr_client_buffer_create(struct wlr_buffer *buffer,
    struct wlr_renderer *renderer);
bool wlr_client_buffer_apply_damage(struct wlr_client_buffer *client_buffer,
    struct wlr_buffer *next, const pixman_region32_t *damage);
#endif

static uint64_t now_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ull + (uint64_t)ts.tv_nsec;
}

/* ---------------------------------------------------------------------------
 * Images and nodes
 * ---------------------------------------------------------------------------*/

/* One buffer per engine image, kept while its version holds. */
static bool resize_bufs(struct effects_state *es, size_t n) {
    for (size_t i = n; i < es->n_bufs; i++) {
        if (es->bufs[i].buf) {
            wlr_buffer_unlock(es->bufs[i].buf);
        }
    }
    if (n == 0) {
        free(es->bufs);
        es->bufs   = NULL;
        es->n_bufs = 0;
        return true;
    }
    struct effects_buf *bufs = realloc(es->bufs, n * sizeof(*bufs));
    if (!bufs) {
        /* Shrinking cannot fail; growing can: keep what we had. */
        es->n_bufs = n < es->n_bufs ? n : es->n_bufs;
        return false;
    }
    if (n > es->n_bufs) {
        memset(bufs + es->n_bufs, 0, (n - es->n_bufs) * sizeof(*bufs));
    }
    es->bufs   = bufs;
    es->n_bufs = n;
    return true;
}

static struct wlr_buffer *buffer_for(struct effects_state *es, uint32_t index) {
    struct ppfx_image img;
    if (index >= es->n_bufs || !ppfx_image(es->fx, index, &img) ||
            img.width == 0 || img.height == 0) {
        return NULL;
    }
    struct effects_buf *b = &es->bufs[index];
    if (b->buf && b->version == img.version) {
        return b->buf;
    }
    if (b->buf) {
        wlr_buffer_unlock(b->buf);  /* nodes showing it keep their own lock */
        b->buf = NULL;
    }
    /* A copy: the engine may redraw its pixels while the renderer still
     * reads this buffer's. */
    size_t row = (size_t)img.width * 4;
    uint32_t *pixels = malloc(row * img.height);
    if (!pixels) {
        return NULL;
    }
    for (uint32_t y = 0; y < img.height; y++) {
        memcpy((uint8_t *)pixels + y * row, img.pixels + (size_t)y * img.stride, row);
    }
    struct wlr_buffer *mem = mem_buffer_create((int)img.width, (int)img.height, pixels);
    if (!mem) {
        return NULL;
    }
    /* Wrapped as a client buffer: its texture is made once, and every node
     * showing it shares that texture.  A plain buffer would be uploaded
     * again for each node and each time a node switches to it. */
    struct wlr_client_buffer *client = NULL;
#ifdef HAVE_WLR_CLIENT_BUFFER_CREATE
    client = wlr_client_buffer_create(mem, es->server->renderer);
#endif
    if (client) {
        b->buf = &client->base;     /* created holding one lock: ours */
        wlr_buffer_drop(mem);       /* the texture keeps what it needs */
    } else {
        wlr_buffer_lock(mem);
        wlr_buffer_drop(mem);
        b->buf = mem;
    }
    b->version = img.version;
    return b->buf;
}

static bool grow_nodes(struct effects_state *es, size_t n) {
    if (n <= es->cap_nodes) {
        return true;
    }
    size_t cap = es->cap_nodes ? es->cap_nodes : 64;
    while (cap < n) {
        cap *= 2;
    }
    struct effects_node *nodes = realloc(es->nodes, cap * sizeof(*nodes));
    if (!nodes) {
        return false;
    }
    memset(nodes + es->cap_nodes, 0, (cap - es->cap_nodes) * sizeof(*nodes));
    es->nodes     = nodes;
    es->cap_nodes = cap;
    return true;
}

/* Bring the scene in line with the engine's nodes.  wlroots ignores setting
 * a node to what it already is, so only what changed is damaged.  Each real
 * change walks the scene, which is why the many moving things go on the
 * canvas instead. */
static void apply_nodes(struct effects_state *es) {
    resize_bufs(es, ppfx_image_count(es->fx));

    size_t n = 0;
    const struct ppfx_node *nodes = ppfx_nodes(es->fx, &n);
    if (!grow_nodes(es, n)) {
        n = es->cap_nodes;
    }
    for (size_t i = 0; i < n; i++) {
        struct effects_node *en = &es->nodes[i];
        const struct ppfx_node *pn = &nodes[i];
        if (!en->sb) {
            en->sb = wlr_scene_buffer_create(es->node_tree, NULL);
            if (!en->sb) {
                n = i;
                break;
            }
        }
        struct wlr_buffer *buf = buffer_for(es, pn->image);
        if (en->buf != buf) {
            wlr_scene_buffer_set_buffer(en->sb, buf);
            en->buf = buf;
        }
        if (!buf || pn->opacity <= 0.0f) {
            /* A light that's off keeps its node, just hidden. */
            wlr_scene_node_set_enabled(&en->sb->node, false);
            continue;
        }
        wlr_scene_buffer_set_dest_size(en->sb, (int)pn->width, (int)pn->height);
        wlr_scene_buffer_set_opacity(en->sb, pn->opacity);
        wlr_scene_node_set_position(&en->sb->node, pn->x, pn->y);
        wlr_scene_node_set_enabled(&en->sb->node, true);
    }
    /* Spare nodes stay for next time, empty and hidden. */
    for (size_t i = n; i < es->n_nodes; i++) {
        struct effects_node *en = &es->nodes[i];
        if (en->sb) {
            wlr_scene_node_set_enabled(&en->sb->node, false);
            wlr_scene_buffer_set_buffer(en->sb, NULL);
        }
        en->buf = NULL;
    }
    es->n_nodes = n;
}

/* ---------------------------------------------------------------------------
 * The canvas
 * ---------------------------------------------------------------------------*/

static void canvas_destroy(struct effects_state *es) {
    struct effects_canvas *c = &es->canvas;
    if (c->sb) {
        wlr_scene_node_destroy(&c->sb->node);  /* drops the scene's lock */
    }
    if (c->mem) {
        wlr_buffer_unlock(c->mem);  /* freed once a texture is done with it */
    }
    memset(c, 0, sizeof(*c));
}

/* What the canvas node shows.  Over the GPU renderer, a client buffer: its
 * texture then takes partial updates (wlr_client_buffer_apply_damage), where
 * a plain buffer would be uploaded whole every tick.  The scene holds the
 * only lock on it, which apply_damage requires.  Over pixman the texture
 * reads mem's pixels in place, so mem itself is shown. */
static struct wlr_buffer *canvas_wrap(struct effects_state *es) {
    struct effects_canvas *c = &es->canvas;
#ifdef HAVE_WLR_CLIENT_BUFFER_CREATE
    if (!es->software) {
        struct wlr_client_buffer *client =
            wlr_client_buffer_create(c->mem, es->server->renderer);
        if (client) {
            return &client->base;  /* holding one lock, for the caller */
        }
    }
#endif
    return wlr_buffer_lock(c->mem);
}

static void canvas_show(struct effects_state *es, const pixman_region32_t *damage) {
    struct effects_canvas *c = &es->canvas;
    struct wlr_buffer *buf = canvas_wrap(es);
    wlr_scene_buffer_set_buffer_with_damage(c->sb, buf, damage);
    wlr_buffer_unlock(buf);  /* the scene has its own now */
    c->shown = buf;
}

static bool canvas_create(struct effects_state *es) {
    struct effects_canvas *c = &es->canvas;
    uint32_t w = (uint32_t)es->server->output_width;
    uint32_t h = (uint32_t)es->server->output_height;
    if (w == 0 || h == 0) {
        return false;
    }
    uint32_t *pixels = calloc((size_t)w * h, 4);
    if (!pixels) {
        wlr_log(WLR_ERROR, "Effects: no memory for a %ux%u canvas", w, h);
        return false;
    }
    c->mem = mem_buffer_create((int)w, (int)h, pixels);
    if (!c->mem) {
        return false;
    }
    wlr_buffer_lock(c->mem);
    wlr_buffer_drop(c->mem);  /* freed when the last lock goes */
    c->pixels = (uint8_t *)pixels;
    c->width  = w;
    c->height = h;
    c->fresh  = true;
    c->sb = wlr_scene_buffer_create(es->layer, NULL);  /* above node_tree */
    if (!c->sb) {
        canvas_destroy(es);
        return false;
    }
    canvas_show(es, NULL);
    return true;
}

static void apply_canvas(struct effects_state *es) {
    struct effects_canvas *c = &es->canvas;
    if (!ppfx_canvas_enabled(es->fx)) {
        if (c->mem) {
            canvas_destroy(es);
        }
        return;
    }
    if (!c->mem && !canvas_create(es)) {
        return;
    }
    size_t n = 0;
    const struct ppfx_rect *rects =
        ppfx_canvas_draw(es->fx, c->pixels, c->width * 4, c->fresh, &n);
    c->fresh = false;
    if (n == 0) {
        return;
    }

    /* init_rects sorts the boxes into bands in one go; adding them one at a
     * time would cost a pass over the region each. */
    pixman_region32_t damage;
    pixman_box32_t stack[256];
    pixman_box32_t *boxes = n <= 256 ? stack : malloc(n * sizeof(*boxes));
    if (boxes) {
        for (size_t i = 0; i < n; i++) {
            boxes[i] = (pixman_box32_t){ rects[i].x, rects[i].y,
                rects[i].x + rects[i].width, rects[i].y + rects[i].height };
        }
        pixman_region32_init_rects(&damage, boxes, (int)n);
        if (boxes != stack) {
            free(boxes);
        }
    } else {
        pixman_region32_init_rect(&damage, 0, 0, c->width, c->height);
    }

#ifdef HAVE_WLR_CLIENT_BUFFER_CREATE
    struct wlr_client_buffer *client = wlr_client_buffer_get(c->shown);
    if (client && !wlr_client_buffer_apply_damage(client, c->mem, &damage)) {
        /* Shouldn't happen (the scene holds the only lock): upload anew. */
        canvas_show(es, &damage);
        pixman_region32_fini(&damage);
        return;
    }
#endif
    /* Setting the buffer it already shows makes the scene unlock it before
     * locking it again: with the scene's lock the only one (as apply_damage
     * wants), that frees it first.  Hold it across the call. */
    wlr_buffer_lock(c->shown);
    wlr_scene_buffer_set_buffer_with_damage(c->sb, c->shown, &damage);
    wlr_buffer_unlock(c->shown);
    pixman_region32_fini(&damage);
}

/* ---------------------------------------------------------------------------
 * Pacing
 * ---------------------------------------------------------------------------*/

static void request_frame(struct effects_state *es) {
    if (es->output && !es->paused) {
        wlr_output_schedule_frame(es->output);
    }
}

static int handle_timer(void *data) {
    struct effects_state *es = data;
    if (es->tick_at) {
        request_frame(es);
    }
    return 0;
}

/* The engine wants its next tick at |due| (0 = never).  Aim for the first
 * vblank no earlier than a quarter refresh before it, and ask for a frame
 * half a refresh ahead of that vblank: the commit then lands on it. */
static void plan(struct effects_state *es, uint64_t due) {
    if (!due || es->paused) {
        es->tick_at = 0;
        wl_event_source_timer_update(es->timer, 0);
        return;
    }
    uint64_t at = due;
    uint64_t r = es->refresh_ns, t = es->present_ns;
    if (r && t) {
        uint64_t aim = due > r / 4 ? due - r / 4 : 0;
        uint64_t k = aim > t ? (aim - t + r - 1) / r : 1;
        if (k < 1) {
            k = 1;
        }
        at = t + k * r - r / 2;
    }
    es->tick_at = at;
    uint64_t now = now_ns();
    if (at <= now) {
        wl_event_source_timer_update(es->timer, 0);
        request_frame(es);
        return;
    }
    wl_event_source_timer_update(es->timer, (int)((at - now + NS_PER_MS - 1) / NS_PER_MS));
}

/* Tick at the next frame. */
static void kick(struct effects_state *es) {
    if (es->paused) {
        return;
    }
    es->tick_at = now_ns();
    wl_event_source_timer_update(es->timer, 0);
    request_frame(es);
}

void effects_frame(struct effects_state *es, struct wlr_output *output) {
    if (output == es->output) {
        es->stat_frames++;
    }
    if (output != es->output || es->paused || !es->tick_at) {
        return;
    }
    uint64_t now = now_ns();
    if (now + NS_PER_MS < es->tick_at) {
        return;  /* someone else's frame; the timer brings ours */
    }
    /* The frame this commit makes is shown at the next vblank. */
    uint64_t shown = now;
    uint64_t r = es->refresh_ns, t = es->present_ns;
    if (r && t && now >= t) {
        shown = t + ((now - t) / r + 1) * r;
    }
    uint64_t due = ppfx_tick(es->fx, shown);
    apply_nodes(es);
    apply_canvas(es);
    plan(es, due);

    es->stat_ticks++;
    struct wlr_scene_output *so =
        wlr_scene_get_scene_output(es->server->scene, es->output);
    if (so) {
        /* What this commit will redraw: ours and anyone else's damage. */
        pixman_region32_t *d = &so->damage_ring.current;
        int nr = 0;
        const pixman_box32_t *b = pixman_region32_rectangles(d, &nr);
        for (int i = 0; i < nr; i++) {
            es->stat_damage += (uint64_t)(b[i].x2 - b[i].x1) * (uint64_t)(b[i].y2 - b[i].y1);
        }
    }
    if (!es->stat_since) {
        es->stat_since = now;
    } else if (now - es->stat_since >= 10000000000ull) {
        wlr_log(WLR_DEBUG, "Effects: %.1f ticks/s, %.1f frames/s, %zu nodes, "
            "%.0f damaged px/tick, refresh %.2f Hz",
            es->stat_ticks * 1e9 / (double)(now - es->stat_since),
            es->stat_frames * 1e9 / (double)(now - es->stat_since), es->n_nodes,
            es->stat_ticks ? (double)es->stat_damage / es->stat_ticks : 0.0,
            es->refresh_ns ? 1e9 / (double)es->refresh_ns : 0.0);
        es->stat_since = now;
        es->stat_ticks = 0;
        es->stat_frames = 0;
        es->stat_damage = 0;
    }
}

static void handle_present(struct wl_listener *listener, void *data) {
    struct effects_state *es = wl_container_of(listener, es, present);
    const struct wlr_output_event_present *ev = data;
    if (!ev->presented) {
        return;
    }
    es->present_ns = (uint64_t)ev->when.tv_sec * 1000000000ull + (uint64_t)ev->when.tv_nsec;
    if (ev->refresh > 0) {
        es->refresh_ns = (uint64_t)ev->refresh;
    }
}

/* ---------------------------------------------------------------------------
 * Visibility
 * ---------------------------------------------------------------------------*/

static bool skip_shown(struct effects_state *es) {
    struct view *view = es->server->active_view;
    if (!view || es->n_skip == 0) {
        return false;
    }
    char buf[32];
    const char *name = view_name(view, buf, sizeof(buf));
    for (size_t i = 0; i < es->n_skip; i++) {
        if (strcmp(es->skip_slots[i], name) == 0) {
            return true;
        }
    }
    return false;
}

void effects_update_visibility(struct effects_state *es) {
    bool paused = !es->output || !es->server->output_power || skip_shown(es);
    if (paused == es->paused) {
        return;
    }
    es->paused = paused;
    wlr_scene_node_set_enabled(&es->layer->node, !paused);
    if (paused) {
        ppfx_pause(es->fx);
        plan(es, 0);
        es->stat_since = 0;
        es->stat_ticks = 0;
    } else {
        kick(es);
    }
    wlr_log(WLR_DEBUG, "Effects %s", paused ? "paused" : "resumed");
}

/* ---------------------------------------------------------------------------
 * Settings
 * ---------------------------------------------------------------------------*/

static void free_skip(char **list, size_t n) {
    for (size_t i = 0; i < n; i++) {
        free(list[i]);
    }
    free(list);
}

bool effects_configure(struct effects_state *es, cJSON *params, const char **bad) {
    static char bad_name[64];

    /* skip_slots is ours; everything else is the engine's. */
    char **skip = NULL;
    size_t n_skip = 0;
    bool new_skip = false;
    cJSON *list = cJSON_GetObjectItemCaseSensitive(params, "skip_slots");
    if (list && !cJSON_IsNull(list)) {
        if (!cJSON_IsArray(list)) {
            *bad = "skip_slots";
            return false;
        }
        int count = cJSON_GetArraySize(list);
        skip = calloc(count ? (size_t)count : 1, sizeof(*skip));
        if (!skip) {
            *bad = "skip_slots";
            return false;
        }
        cJSON *item;
        cJSON_ArrayForEach(item, list) {
            if (!cJSON_IsString(item) || !*item->valuestring ||
                    !(skip[n_skip++] = strdup(item->valuestring))) {
                free_skip(skip, n_skip);
                *bad = "skip_slots";
                return false;
            }
        }
        new_skip = true;
    }

    cJSON *rest = cJSON_Duplicate(params, true);
    if (rest) {
        cJSON_DeleteItemFromObjectCaseSensitive(rest, "skip_slots");
    }
    char *json = rest ? cJSON_PrintUnformatted(rest) : NULL;
    cJSON_Delete(rest);
    bool ok = json && ppfx_configure(es->fx, json, bad_name, sizeof(bad_name));
    free(json);
    if (!ok) {
        free_skip(skip, n_skip);
        *bad = bad_name[0] ? bad_name : "parameters";
        return false;
    }

    if (new_skip) {
        free_skip(es->skip_slots, es->n_skip);
        es->skip_slots = skip;
        es->n_skip     = n_skip;
    }

    char *status = ppfx_status_json(es->fx);
    wlr_log(WLR_INFO, "Effects: %s", status ? status : "?");
    ppfx_string_free(status);

    effects_update_visibility(es);
    kick(es);
    return true;
}

cJSON *effects_json(struct effects_state *es) {
    char *s = ppfx_status_json(es->fx);
    cJSON *o = s ? cJSON_Parse(s) : NULL;
    ppfx_string_free(s);
    if (!o) {
        o = cJSON_CreateObject();
    }
    cJSON *list = cJSON_AddArrayToObject(o, "skip_slots");
    for (size_t i = 0; list && i < es->n_skip; i++) {
        cJSON_AddItemToArray(list, cJSON_CreateString(es->skip_slots[i]));
    }
    return o;
}

/* ---------------------------------------------------------------------------
 * Lifetime
 * ---------------------------------------------------------------------------*/

void effects_init(struct effects_state *es, struct server *server) {
    memset(es, 0, sizeof(*es));
    es->server = server;
    es->paused = true;
    wl_list_init(&es->present.link);
    /* First under overlay_layer, so the clock (created later) stays on top. */
    es->layer = wlr_scene_tree_create(server->overlay_layer);
    if (es->layer) {
        wlr_scene_node_set_enabled(&es->layer->node, false);
        es->node_tree = wlr_scene_tree_create(es->layer);
    }
    es->fx    = ppfx_new(PLACEHOLDER_W, PLACEHOLDER_H, 0, false);
    es->timer = wl_event_loop_add_timer(server->event_loop, handle_timer, es);
}

void effects_finish(struct effects_state *es) {
    if (es->timer) {
        wl_event_source_remove(es->timer);
        es->timer = NULL;
    }
    wl_list_remove(&es->present.link);
    wl_list_init(&es->present.link);
    canvas_destroy(es);
    if (es->layer) {
        wlr_scene_node_destroy(&es->layer->node);  /* and every node in it */
        es->layer = NULL;
        es->node_tree = NULL;
    }
    free(es->nodes);
    es->nodes = NULL;
    es->n_nodes = es->cap_nodes = 0;
    resize_bufs(es, 0);
    free_skip(es->skip_slots, es->n_skip);
    es->skip_slots = NULL;
    es->n_skip = 0;
    ppfx_free(es->fx);
    es->fx = NULL;
}

void effects_output_changed(struct effects_state *es, struct wlr_output *output) {
    if (output == es->output) {
        return;
    }
    wl_list_remove(&es->present.link);
    wl_list_init(&es->present.link);
    es->output     = output;
    es->present_ns = 0;
    es->refresh_ns = 0;

    if (output) {
        es->present.notify = handle_present;
        wl_signal_add(&output->events.present, &es->present);
        if (output->refresh > 0) {
            es->refresh_ns = 1000000000000ull / (uint64_t)output->refresh;
        }

        /* Remake the engine at the output's size, keeping the settings. */
        struct server *server = es->server;
        bool software = wlr_renderer_is_pixman(server->renderer);
        es->software = software;
        canvas_destroy(es);  /* sized for the old output, if any */
        struct ppfx *fx = ppfx_new((uint32_t)server->output_width,
            (uint32_t)server->output_height,
            output->refresh > 0 ? (uint32_t)output->refresh : 0, software);
        char *settings = ppfx_status_json(es->fx);
        char err[64];
        if (fx && settings && ppfx_configure(fx, settings, err, sizeof(err))) {
            ppfx_free(es->fx);
            es->fx = fx;
        } else {
            ppfx_free(fx);
        }
        ppfx_string_free(settings);
        wlr_log(WLR_INFO, "Effects: %dx%d, %s renderer", server->output_width,
            server->output_height, software ? "pixman" : "gpu");
    }
    effects_update_visibility(es);
    kick(es);
}
