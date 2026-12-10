# pi-panel-core-compositor

A wlroots kiosk compositor with no configuration of its own. It shows one
fullscreen window at a time and is driven over Varlink (`io.pipanel.Compositor`)
by pi-panel-core-ctl. Slots are registered at runtime and matched to windows by
the client's systemd unit.

## The target

The compositor builds on arm64 trixie with the Raspberry Pi archive's wlroots
0.19: `pi@jazz` (Raspberry Pi 5) or **starscream** (the Pi 4 CI runner, which has
every build dependency, Rust included; work in `/srv/build/dev`). The dev
machine has no wlroots, meson or Rust. Sync and build like this:

```bash
rsync -a --delete --exclude .git --exclude build ./ pi@jazz:/opt/pi-panel/pi-panel-core/pi-panel-core-compositor/
ssh pi@jazz 'cd /opt/pi-panel/pi-panel-core/pi-panel-core-compositor && ninja -C build 2>&1 | tail -5'
```

The general jazz notes are in the root [CLAUDE.md](../CLAUDE.md).

- Do not run process-name patterns (`pgrep -f …`) inline over SSH, because they match your own session. Use `systemctl`/`systemd-run --user` units instead.
- `sudo` on jazz needs a password, so anything privileged goes back to the user.

## Running and restarting

It is `pi-panel-compositor.service`, part of `pi-panel.target`:

```bash
systemctl restart pi-panel-compositor          # no password: polkit rule from core-ctl
journalctl -u pi-panel-compositor -b
```

`ExecStart` points into `build/`. After `ninja`, the new binary runs only once
the unit restarts. If a fix "didn't work", check that the process is newer than
the binary.

To test without touching the live panel, run a headless instance plus apps as
`systemd-run --user` units. The README has the recipe. A user unit named
`pi-panel-app@a` exercises exactly the same cgroup matching as the real system
unit.

## Design points worth preserving

- **Slots and views are separate structs** (`slot.c`, `view.c`). A slot outlives its window. Adopting an unregistered window is just `view->slot = slot`. Views share one id counter with slots.
- **The unit comes from `/proc/<pid>/cgroup`.** Take the innermost `.service`/`.scope` component. This replaced both the old process-tree walk and fork-parent tracking. It works through wrappers like `uv run`.
- **App_id arrives late.** It usually comes after `new_toplevel`, so `set_app_id` retries adoption.
- **Unregistered windows never show themselves.** The only automatic switch is "nothing visible and a *registered* window maps".
- **Emit events before mutating.** `ipc_event_*` encodes immediately. For example, send `slot_removed` for `anon-N` *before* setting `view->slot`.
- **Clients are closed only from an idle callback** (`client_doom` → `reap_doomed`), never under a handler or a broadcast loop.
- **A Subscribe never ends.** Any further call on that connection drops the client. A subscriber more than `IPC_OUT_MAX` behind is dropped, never waited on.
- **Scene order is app_layer, then fade_rect, then overlay_layer.** Overlays (the effects, then the clock) stay visible through a fade, so position `fade_rect` with `place_below(overlay_layer)`, never `raise_to_top`. The effects' tree is `overlay_layer`'s first child (made by `effects_init`, before the clock's node), so the clock stays on top.
- **The effects engine is Rust (`effects/`), the scene glue C (`effects.c`).** The crate knows nothing of wlroots, like `clock_render.c`, so `effects-preview` and `cargo test` run anywhere. `include/ppfx.h` mirrors its C interface by hand: change both together. Its crates come from Debian (`effects/.cargo/config.toml`), so a new dependency needs its `librust-*-dev` package in PACKAGES.md and in pi-panel-image's build layer.
- **Don't give moving things a scene node each.** In wlroots 0.19, every node move, resize or opacity change walks the whole scene (`scene_update_region`): N moving nodes cost N walks per frame. That was most of a Pi 4's CPU with 200 snowflakes. Many small moving things go on the effects canvas instead: one output-sized buffer that is redrawn in place, with only the changed rectangles as damage, so there is no walk at all. The canvas went from 36% to 3% of a Pi 4 core (pixman, 1280x720, 200 flakes at 30 fps). Nodes are for the few large, mostly still things (frost, the bank, the lights).
- **Effect images are shown through `wlr_client_buffer`.** A client buffer's texture is shared by every node showing it, and takes partial updates (`wlr_client_buffer_apply_damage`). A plain `wlr_buffer` is uploaded again by each node, every time it is set. `wlr_client_buffer_create` and `_apply_damage` are exported but declared only in wlroots' private headers, so `effects.c` declares them itself, behind meson's `has_function` check. `apply_damage` refuses a buffer anyone else holds a lock on, so the canvas's client buffer is held by the scene alone. **That makes setting it again dangerous:** `wlr_scene_buffer_set_buffer*` unlocks the old buffer before locking the new one, so re-setting the buffer whose only lock is the scene's frees it first. That segfaulted on the Pi 5 (GLES) on the first tick. Lock it across the call. With pixman the texture reads the canvas memory in place, so the canvas is shown as the plain `mem_buffer`.
- **Canvas damage is merged per renderer** (`canvas::Merge`): pixman uses 64px cells and the whole canvas past half of it; the GPU uses 32px cells and never the whole canvas, since every damaged pixel is uploaded. `PPFX_DAMAGE=CELL,SHARE` in `compositor.env` overrides it for tuning. On the Pi 5 (1080p60, GLES) the choice barely mattered: snow at 100 (500 flakes) cost 22-24% of a core at 60 fps and 12% at 30 fps; at 50 it cost 7%; animated lights cost 11%.
- **Effect ticks ride frame events.** `effects_frame` runs in the output's frame handler before the commit. A one-shot timer asks for a frame half a refresh before the vblank that the next tick is for (from the last `present` event). Nothing is scheduled while no effect is on, while the output is off, or while a `skip_slots` slot is shown.
- **The clock has no polling timer.** It uses a `CLOCK_REALTIME` timerfd that is armed for the next minute or second, with `TFD_TIMER_CANCEL_ON_SET`, so an NTP step at boot redraws it at once. Its text is drawn by `clock_render.c`, which is free of wlroots so that `clock-preview` can use it.
- **The clock font must be static, with fixed-width digits in its character map.** stb_truetype ignores variation axes, so a variable font draws only its default weight. It applies no OpenType features either, so `tnum` can't be asked for. `tools/make-clock-font.py` points 0–9 and `:` at Inter's tabular glyphs instead. With proportional digits the clock changes width every minute.
- **The interface file is the source of truth.** `tools/embed.py` compiles `src/io.pipanel.Compositor.varlink` into the binary. Edit the file, not a C string.

## wlroots 0.19 specifics

The compositor builds against **0.19.1**, which is the version on the Pi. The API differs from 0.17 and 0.18 in ways that fail both loudly and quietly:

- Map/unmap live on `wlr_surface.events`, **not** `wlr_xdg_surface.events`.
- `wlr_scene_xdg_surface_create()` returns `wlr_scene_tree *`.
- Bind `xdg_shell.events.new_toplevel`, **not** `.new_surface`.
- Do not configure a toplevel before its initial commit, or wlroots asserts. Configure from the commit handler, gated on `base->initial_commit`.
- Unlink **every** listener in the toplevel destroy handler, and in `view_free_all`. Otherwise wlroots asserts on free.

Build essentials:
- `-DWLR_USE_UNSTABLE`.
- `xdg-shell-protocol.h` is generated by `wayland-scanner`.
- `c_std=gnu11` plus `-D_GNU_SOURCE`.

## Untested

Touch input and the DRM/logind session under the systemd unit have not been exercised on hardware. Everything else was tested headless on jazz, including the IPC hostile cases (garbage, an oversized message, a stalled subscriber).
