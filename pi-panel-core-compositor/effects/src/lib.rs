//! Overlay effects for pi-panel-compositor: snow, screen frost, Christmas
//! lights and a snow bank, after DeckScapes (see LICENSE.DeckScapes).
//!
//! This crate is the model.  It simulates the effects and draws their
//! pictures, but knows nothing of wlroots.  After each tick it offers
//!
//! - a table of images and a list of nodes placing them, bottom to top, for
//!   the few large, mostly still things (frost, the bank, the lights), which
//!   the compositor mirrors into scene buffers; and
//! - the canvas (canvas.rs), an output-sized buffer the compositor owns, for
//!   the many small moving things (snow), drawn on top, with the rectangles
//!   that changed.
//!
//! The compositor's side is src/effects.c; the C interface is at the bottom
//! of this file and in include/ppfx.h.

pub mod bank;
pub mod canvas;
pub mod config;
pub mod frost;
pub mod image;
pub mod lights;
pub mod plough;
pub mod rng;
pub mod snow;
pub mod worker;

use std::ffi::{c_char, CStr, CString};

use bank::Bank;
use canvas::{Canvas, Rect};
use config::Config;
use frost::Frost;
use image::{Image, Node};
use lights::Lights;
use snow::{Ground, Snow};

/// Snow wants every frame it can get; nothing else does yet.
const FRAME_ASAP: f64 = 0.0;

/// The canvas damage merge for the renderer; PPFX_DAMAGE=CELL,SHARE in the
/// environment overrides it, for tuning on a panel.
fn damage_merge(software: bool) -> canvas::Merge {
    let base = if software { canvas::MERGE_PIXMAN } else { canvas::MERGE_GPU };
    std::env::var("PPFX_DAMAGE")
        .ok()
        .and_then(|v| {
            let (c, s) = v.split_once(',')?;
            Some(canvas::Merge { cell: c.trim().parse().ok()?, full_share: s.trim().parse().ok()? })
        })
        .unwrap_or(base)
}

pub struct Engine {
    width: u32,
    height: u32,
    /// Hz; the display's, or 60 when it reports none.
    refresh: f64,
    software: bool,
    /// Paint slow pictures (frost) on worker threads.
    threaded: bool,
    seed: u64,
    config: Config,
    snow: Option<Snow>,
    frost: Option<Frost>,
    lights: Option<Lights>,
    bank: Option<Bank>,
    /// Monotonic ns of the first tick: effect clocks count from there, so
    /// they stay small enough for f32 maths.
    epoch: Option<u64>,
    nodes: Vec<Node>,
    /// This draw's exact rectangles, and the few large ones reported.
    touched: Vec<Rect>,
    damage: Vec<Rect>,
    /// Lights just switched off: their strip is to go from the canvas.
    lights_gone: Option<Rect>,
    /// How canvas damage is merged, for this renderer.
    merge: canvas::Merge,
}

impl Engine {
    pub fn new(width: u32, height: u32, refresh_mhz: u32, software: bool, seed: u64) -> Engine {
        let refresh = if refresh_mhz > 0 { refresh_mhz as f64 / 1000.0 } else { 60.0 };
        Engine {
            width: width.max(1),
            height: height.max(1),
            refresh,
            software,
            threaded: false,
            seed,
            config: Config::default(),
            snow: None,
            frost: None,
            lights: None,
            bank: None,
            epoch: None,
            nodes: Vec::new(),
            touched: Vec::new(),
            damage: Vec::new(),
            lights_gone: None,
            merge: damage_merge(software),
        }
    }

    /// Paint slow pictures on worker threads, as the compositor wants:
    /// frames then arrive a tick or more late.  Off by default, so tests
    /// and previews get every frame at once.
    pub fn set_threaded(&mut self, on: bool) {
        self.threaded = on;
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Is anything on, or still on its way out (frost melting, snow
    /// settling, the bank being ploughed away)?
    pub fn any_enabled(&self) -> bool {
        self.config.any_enabled()
            || self.frost.is_some()
            || self.snow.is_some()
            || self.bank.is_some()
    }

    fn max_flakes(&self) -> usize {
        match self.config.max_flakes {
            0 if self.software => snow::AUTO_MAX_FLAKES_SOFTWARE,
            0 => snow::AUTO_MAX_FLAKES,
            n => n as usize,
        }
    }

    /// Updates per second.
    pub fn fps(&self) -> f64 {
        let auto = if self.software { self.refresh / 2.0 } else { self.refresh };
        match self.config.max_fps {
            0 => auto,
            n => (n as f64).min(self.refresh),
        }
        .max(1.0)
    }

    fn next_seed(&mut self) -> u64 {
        self.seed = self.seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
        self.seed
    }

    /// Apply a SetEffects call (JSON parameters).  Err names the bad one;
    /// nothing changes then.
    pub fn configure(&mut self, params: &serde_json::Value) -> Result<(), String> {
        let next = self.config.merged(params)?;
        self.config = next;

        let max_flakes = self.max_flakes();
        let snow_cfg = self.config.snow.clone();
        if !snow_cfg.enabled {
            // The flakes falling settle (tick drops the snow once they have).
            if let Some(s) = self.snow.as_mut() {
                s.stop();
            }
        } else if let Some(s) = self.snow.as_mut() {
            s.resume();
            s.set_intensity(snow_cfg.intensity);
            s.set_shape(snow_cfg.shape);
            s.set_size(snow_cfg.size);
            s.set_max_flakes(max_flakes);
        } else {
            let seed = self.next_seed();
            self.snow = Some(Snow::new(
                self.width,
                self.height,
                snow_cfg.intensity,
                snow_cfg.shape,
                snow_cfg.size,
                max_flakes,
                seed,
            ));
        }

        // Frost eases in and out (index.tsx commitFrost): growing from
        // nothing takes 10 s, melting 2.5 s, a change 1.5 s.
        let frost_cfg = self.config.frost.clone();
        match (frost_cfg.enabled, self.frost.as_mut()) {
            (true, Some(f)) => {
                let t = if f.target() > 0.0 { frost::CHANGE_MS } else { frost::GROW_MS };
                f.set_target(frost_cfg.intensity as f32, t);
            }
            (true, None) => {
                let mut f = Frost::new(self.width, self.height, self.threaded);
                f.set_target(frost_cfg.intensity as f32, frost::GROW_MS);
                self.frost = Some(f);
            }
            (false, Some(f)) => f.set_target(0.0, frost::MELT_MS),
            (false, None) => {}
        }

        let lights_cfg = self.config.lights.clone();
        match (lights_cfg.enabled, self.lights.as_mut()) {
            (true, Some(l)) => l.set(&lights_cfg),
            (true, None) => self.lights = Some(Lights::new(self.width, &lights_cfg, self.threaded)),
            (false, Some(l)) => {
                self.lights_gone = l.area();
                self.lights = None;
            }
            (false, None) => {}
        }

        let bank_cfg = self.config.bank.clone();
        match (bank_cfg.enabled, self.bank.as_mut()) {
            (true, Some(b)) => {
                b.unretire();
                b.set_max_height(bank_cfg.max_height);
                b.set_plough(bank_cfg.plough);
            }
            (true, None) => {
                let seed = self.next_seed();
                let mut b = Bank::new(self.width, self.height, bank_cfg.max_height, seed);
                b.set_plough(bank_cfg.plough);
                self.bank = Some(b);
            }
            // With the plough on, it comes to clear the bank away first.
            (false, Some(b)) => {
                if !b.retire() {
                    self.bank = None;
                }
            }
            (false, None) => {}
        }
        Ok(())
    }

    /// Paused (display off, or a slot that hides effects): forget the last
    /// frame time so that the first tick after does not leap.
    pub fn pause(&mut self) {
        if let Some(s) = self.snow.as_mut() {
            s.pause();
        }
        if let Some(b) = self.bank.as_mut() {
            b.pause();
        }
    }

    /// Advance every effect to `now` (monotonic ns, ideally when the frame
    /// will be shown) and rebuild the node list.  Returns when the next tick
    /// is due, or None when nothing animates.
    pub fn tick(&mut self, now_ns: u64) -> Option<u64> {
        let epoch = *self.epoch.get_or_insert(now_ns);
        let time = now_ns.saturating_sub(epoch) as f64 / 1e6;
        let mut wait: Option<f64> = None;
        let mut want = |ms: f64| wait = Some(wait.map_or(ms, |w: f64| w.min(ms)));

        // Switched off and every flake settled and erased: done.  The
        // canvas goes too, unless the lights are on it.
        if self.snow.as_ref().is_some_and(Snow::finished) {
            self.snow = None;
        }
        // Switched off and ploughed away: done.
        if self.bank.as_ref().is_some_and(Bank::finished) {
            self.bank = None;
        }
        // The bank keeps catching flakes while they settle; it melts after.
        let snowing = self.snow.is_some();
        if let Some(s) = self.snow.as_mut() {
            // Flakes settle on the bank, if there is one (and it isn't being
            // ploughed away).
            let ground = self
                .bank
                .as_mut()
                .filter(|b| !b.retiring())
                .map(|b| b as &mut dyn Ground);
            s.step(time, ground);
            want(FRAME_ASAP);
        }
        if let Some(b) = self.bank.as_mut() {
            if let Some(ms) = b.tick(time, snowing) {
                want(ms);
            }
        }
        if let Some(f) = self.frost.as_mut() {
            if let Some(ms) = f.tick(time) {
                want(ms);
            }
            if f.finished() {
                self.frost = None;
            }
        }
        if let Some(l) = self.lights.as_mut() {
            if let Some(ms) = l.tick(time) {
                want(ms);
            }
        }

        self.rebuild_nodes();
        let period = 1000.0 / self.fps();
        wait.map(|ms| now_ns + (ms.max(period) * 1e6) as u64)
    }

    fn rebuild_nodes(&mut self) {
        self.nodes.clear();
        // Bottom to top: frost, bank, lights; the canvas (snow) goes above.
        // Image indices count up in the same order.
        let mut base = 0u32;
        if let Some(f) = self.frost.as_ref() {
            f.nodes(base, &mut self.nodes);
            base += f.images().len() as u32;
        }
        if let Some(b) = self.bank.as_ref() {
            b.nodes(base, &mut self.nodes);
        }
    }

    /// Every image, in index order (the order the effects stack in).
    pub fn images(&self) -> impl Iterator<Item = &Image> {
        let frost = self.frost.iter().flat_map(|f| f.images().iter());
        let bank = self.bank.iter().flat_map(|b| b.images().iter());
        frost.chain(bank)
    }

    /// Does anything draw on the canvas?
    pub fn canvas_enabled(&self) -> bool {
        self.snow.is_some()
            || self.lights.is_some()
            || self.bank.as_ref().is_some_and(Bank::plough_active)
    }

    pub fn canvas_size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Draw this tick's canvas.  `pixels` is the engine's width x height
    /// with `stride` bytes per row, holding what the last call drew, or all
    /// zero when `fresh`.  Returns the rectangles that changed, merged into
    /// a few large ones (canvas::coalesce).
    pub fn draw_canvas(&mut self, pixels: &mut [u8], stride: usize, fresh: bool) -> &[Rect] {
        self.touched.clear();
        // The lights first: they are the background the snow erases to.
        let mut restore = Vec::new();
        restore.extend(self.lights_gone.take());
        if let Some(l) = self.lights.as_mut() {
            l.take_dirty(&mut restore);
            if fresh {
                restore.extend(l.area());
            }
        }
        let background = self.lights.as_ref().and_then(|l| l.plane());
        let mut canvas =
            Canvas { pixels, width: self.width, height: self.height, stride, background };
        for r in restore {
            let r = canvas.clear(r);
            if !r.is_empty() {
                self.touched.push(r);
            }
        }
        // The plough is painted last, over the snow: erased first, so the
        // snow's own erasing can't leave holes in it.
        let mut plough = self.bank.as_mut().and_then(Bank::plough_mut);
        if let Some(p) = plough.as_deref_mut() {
            p.erase(&mut canvas, fresh, &mut self.touched);
        }
        if let Some(s) = self.snow.as_mut() {
            // Flakes on a restored part were wiped with it: all are drawn
            // again anyway.
            s.draw(&mut canvas, fresh, &mut self.touched);
        }
        if let Some(p) = plough {
            if !p.gone() {
                p.paint(&mut canvas, &mut self.touched);
            }
        }
        canvas::coalesce(&self.touched, self.width, self.height, self.merge, &mut self.damage);
        &self.damage
    }

    pub fn image(&self, index: usize) -> Option<&Image> {
        self.images().nth(index)
    }

    pub fn image_count(&self) -> usize {
        self.images().count()
    }

    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    pub fn status_json(&self) -> serde_json::Value {
        self.config.to_json()
    }

    pub fn snow(&self) -> Option<&Snow> {
        self.snow.as_ref()
    }
}

// ---------------------------------------------------------------------------
// C interface (include/effects.h)
// ---------------------------------------------------------------------------

/// An image as C sees it.  `pixels` stays valid until the next
/// ppfx_configure or ppfx_tick.
#[repr(C)]
pub struct PpfxImage {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub version: u64,
    pub pixels: *const u8,
}

/// # Safety
/// Returns an engine to be freed with ppfx_free.
#[no_mangle]
pub extern "C" fn ppfx_new(width: u32, height: u32, refresh_mhz: u32, software: bool) -> *mut Engine {
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(1);
    let mut engine = Engine::new(width, height, refresh_mhz, software, seed);
    engine.set_threaded(true);
    Box::into_raw(Box::new(engine))
}

/// # Safety
/// `fx` comes from ppfx_new, or is NULL.
#[no_mangle]
pub unsafe extern "C" fn ppfx_free(fx: *mut Engine) {
    if !fx.is_null() {
        drop(Box::from_raw(fx));
    }
}

/// Apply SetEffects parameters (a JSON object).  On false, `err` holds the
/// name of the bad parameter.
///
/// # Safety
/// `fx` from ppfx_new; `json` a NUL-terminated string; `err` `errlen` bytes.
#[no_mangle]
pub unsafe extern "C" fn ppfx_configure(
    fx: *mut Engine,
    json: *const c_char,
    err: *mut c_char,
    errlen: usize,
) -> bool {
    let fx = &mut *fx;
    let result = CStr::from_ptr(json)
        .to_str()
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
        .ok_or_else(|| "parameters".to_string())
        .and_then(|v| fx.configure(&v));
    match result {
        Ok(()) => true,
        Err(name) => {
            if !err.is_null() && errlen > 0 {
                let bytes = name.as_bytes();
                let n = bytes.len().min(errlen - 1);
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), err as *mut u8, n);
                *err.add(n) = 0;
            }
            false
        }
    }
}

/// Is any effect switched on?
///
/// # Safety
/// `fx` from ppfx_new.
#[no_mangle]
pub unsafe extern "C" fn ppfx_enabled(fx: *const Engine) -> bool {
    (*fx).any_enabled()
}

/// # Safety
/// `fx` from ppfx_new.
#[no_mangle]
pub unsafe extern "C" fn ppfx_pause(fx: *mut Engine) {
    (*fx).pause();
}

/// Advance to `now_ns` (CLOCK_MONOTONIC).  Returns the CLOCK_MONOTONIC ns
/// at which the next tick is due, or 0 when nothing animates.
///
/// # Safety
/// `fx` from ppfx_new.
#[no_mangle]
pub unsafe extern "C" fn ppfx_tick(fx: *mut Engine, now_ns: u64) -> u64 {
    (*fx).tick(now_ns).map_or(0, |t| t.max(1))
}

/// # Safety
/// `fx` from ppfx_new.
#[no_mangle]
pub unsafe extern "C" fn ppfx_image_count(fx: *const Engine) -> usize {
    (*fx).image_count()
}

/// # Safety
/// `fx` from ppfx_new; `out` writable.
#[no_mangle]
pub unsafe extern "C" fn ppfx_image(fx: *const Engine, index: usize, out: *mut PpfxImage) -> bool {
    match (*fx).image(index) {
        Some(img) => {
            *out = PpfxImage {
                width: img.width,
                height: img.height,
                stride: img.width * 4,
                version: img.version,
                pixels: img.data.as_ptr(),
            };
            true
        }
        None => false,
    }
}

/// The nodes, bottom to top; valid until the next ppfx_configure or
/// ppfx_tick.
///
/// # Safety
/// `fx` from ppfx_new; `count` writable.
#[no_mangle]
pub unsafe extern "C" fn ppfx_nodes(fx: *const Engine, count: *mut usize) -> *const Node {
    let nodes = (*fx).nodes();
    *count = nodes.len();
    nodes.as_ptr()
}

/// Does anything draw on the canvas (so it needs one)?
///
/// # Safety
/// `fx` from ppfx_new.
#[no_mangle]
pub unsafe extern "C" fn ppfx_canvas_enabled(fx: *const Engine) -> bool {
    (*fx).canvas_enabled()
}

/// Draw the canvas after a tick; see Engine::draw_canvas.  Returns the
/// changed rectangles (valid until the next call) and their count.
///
/// # Safety
/// `fx` from ppfx_new; `pixels` holds the engine's height rows of `stride`
/// bytes, at least width * 4 each; `count` writable.
#[no_mangle]
pub unsafe extern "C" fn ppfx_canvas_draw(
    fx: *mut Engine,
    pixels: *mut u8,
    stride: u32,
    fresh: bool,
    count: *mut usize,
) -> *const Rect {
    let fx = &mut *fx;
    let (w, h) = fx.canvas_size();
    if pixels.is_null() || (stride as usize) < w as usize * 4 {
        *count = 0;
        return std::ptr::null();
    }
    let len = (h as usize - 1) * stride as usize + w as usize * 4;
    let buf = std::slice::from_raw_parts_mut(pixels, len);
    let rects = fx.draw_canvas(buf, stride as usize, fresh);
    *count = rects.len();
    rects.as_ptr()
}

/// The settings as the Effects type (without skip_slots), as JSON.  Free
/// with ppfx_string_free.
///
/// # Safety
/// `fx` from ppfx_new.
#[no_mangle]
pub unsafe extern "C" fn ppfx_status_json(fx: *const Engine) -> *mut c_char {
    let s = (*fx).status_json().to_string();
    CString::new(s).map_or(std::ptr::null_mut(), CString::into_raw)
}

/// # Safety
/// `s` from ppfx_status_json, or NULL.
#[no_mangle]
pub unsafe extern "C" fn ppfx_string_free(s: *mut c_char) {
    if !s.is_null() {
        drop(CString::from_raw(s));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn idle_until_configured() {
        let mut e = Engine::new(1920, 1080, 60_000, false, 1);
        assert_eq!(e.tick(1_000_000), None);
        assert!(e.nodes().is_empty());
    }

    #[test]
    fn snow_ticks_at_the_frame_rate() {
        let mut e = Engine::new(1920, 1080, 60_000, false, 1);
        e.configure(&json!({"snow": {"enabled": true, "intensity": 50}})).unwrap();
        let now = 5_000_000_000u64;
        let next = e.tick(now).unwrap();
        assert_eq!(next - now, (1e9 / 60.0) as u64);
        assert!(e.canvas_enabled());
        // The snow falls in from the top: give it time to come in.
        let mut t = next;
        for _ in 0..(20 * 60) {
            t = e.tick(t).unwrap();
        }
        let mut px = vec![0u8; 1920 * 1080 * 4];
        let n = e.draw_canvas(&mut px, 1920 * 4, true).len();
        assert!(n > 0);
        assert!(px.chunks_exact(4).any(|p| p[3] > 0));

        // pixman: half the display rate; a cap below that wins.
        let mut e = Engine::new(1920, 1080, 60_000, true, 1);
        e.configure(&json!({"snow": {"enabled": true, "intensity": 50}})).unwrap();
        assert_eq!(e.tick(now).unwrap() - now, (1e9 / 30.0) as u64);
        e.configure(&json!({"max_fps": 20})).unwrap();
        assert_eq!(e.tick(now).unwrap() - now, (1e9 / 20.0) as u64);
    }

    /// Tick and draw as the compositor does until nothing animates.
    /// Returns the ticks taken.
    fn run_out(e: &mut Engine, px: &mut [u8], now: &mut u64) -> usize {
        let stride = e.canvas_size().0 as usize * 4;
        let mut ticks = 0;
        while let Some(next) = e.tick(*now) {
            if e.canvas_enabled() {
                e.draw_canvas(px, stride, false);
            }
            *now = next;
            ticks += 1;
            assert!(ticks < 120 * 60, "never settles");
        }
        ticks
    }

    #[test]
    fn switching_off_lets_the_snow_settle_then_drops_it() {
        let mut e = Engine::new(1280, 800, 60_000, false, 1);
        let mut px = vec![0u8; 1280 * 800 * 4];
        e.configure(&json!({"snow": {"enabled": true, "intensity": 50}})).unwrap();
        let mut now = 1_000_000_000u64;
        let mut fresh = true;
        for _ in 0..(20 * 60) {
            now = e.tick(now).unwrap();
            e.draw_canvas(&mut px, 1280 * 4, fresh);
            fresh = false;
        }
        e.configure(&json!({"snow": {"enabled": false, "intensity": 50}})).unwrap();
        // Still falling.
        assert!(e.canvas_enabled());
        assert!(e.any_enabled());
        let ticks = run_out(&mut e, &mut px, &mut now);
        assert!(ticks > 60, "gone after {ticks} ticks");
        assert!(!e.canvas_enabled());
        assert!(!e.any_enabled());
        assert!(px.chunks_exact(4).all(|p| p[3] == 0), "flakes left behind");
    }

    #[test]
    fn no_frozen_flakes_with_the_lights_on() {
        let (w, h) = (1280u32, 800u32);
        let mut e = Engine::new(w, h, 60_000, false, 2);
        let mut px = vec![0u8; (w * h * 4) as usize];
        e.configure(&json!({"snow": {"enabled": true, "intensity": 80}})).unwrap();
        let mut on = e.config().to_json()["lights"].clone();
        on["enabled"] = json!(true);
        on["sequence"] = json!("steady");
        e.configure(&json!({ "lights": on })).unwrap();
        let mut now = 1_000_000_000u64;
        let mut fresh = true;
        for _ in 0..(20 * 60) {
            now = e.tick(now).unwrap();
            e.draw_canvas(&mut px, w as usize * 4, fresh);
            fresh = false;
        }
        e.configure(&json!({"snow": {"enabled": false, "intensity": 80}})).unwrap();
        let mut ticks = 0;
        while e.snow().is_some() {
            // Steady lights alone don't animate: the tick that drops the
            // snow may want no more.
            now = e.tick(now).unwrap_or(now + 16_666_667);
            e.draw_canvas(&mut px, w as usize * 4, false);
            ticks += 1;
            assert!(ticks < 120 * 60, "never settles");
        }
        // The lights stay; below them the canvas is clear.
        assert!(e.canvas_enabled());
        let area = e.lights.as_ref().unwrap().area().unwrap();
        let below = (area.y + area.height) as usize;
        let row = w as usize * 4;
        assert!(px[below * row..].chunks_exact(4).all(|p| p[3] == 0), "frozen flakes");
    }

    #[test]
    fn snow_back_on_while_settling_carries_on() {
        let mut e = Engine::new(1280, 800, 60_000, false, 3);
        e.configure(&json!({"snow": {"enabled": true, "intensity": 50}})).unwrap();
        let mut now = 1_000_000_000u64;
        for _ in 0..(20 * 60) {
            now = e.tick(now).unwrap();
        }
        e.configure(&json!({"snow": {"enabled": false, "intensity": 50}})).unwrap();
        for _ in 0..600 {
            now = e.tick(now).unwrap();
        }
        let thinned = e.snow().unwrap().flakes().len();
        assert!(thinned < 100);
        e.configure(&json!({"snow": {"enabled": true, "intensity": 50}})).unwrap();
        assert!(!e.snow().unwrap().stopping());
        e.tick(now);
        assert_eq!(e.snow().unwrap().flakes().len(), 100);
    }

    #[test]
    fn frost_grows_and_melts_away() {
        let mut e = Engine::new(1280, 800, 60_000, false, 1);
        e.configure(&json!({"frost": {"enabled": true, "intensity": 50}})).unwrap();
        let mut now = 1_000_000_000u64;
        let mut ticks = 0;
        while let Some(next) = e.tick(now) {
            assert!(next > now);
            now = next;
            ticks += 1;
            assert!(ticks < 2000, "never settles");
        }
        // About 10 s at 30 frames a second, then still.
        assert!((250..400).contains(&ticks), "{ticks} ticks");
        assert_eq!(e.nodes().len(), 4);
        assert_eq!(e.image_count(), 4);
        e.configure(&json!({"frost": {"enabled": false, "intensity": 50}})).unwrap();
        assert!(e.any_enabled(), "still melting");
        while let Some(next) = e.tick(now) {
            now = next;
        }
        assert!(!e.any_enabled());
        assert!(e.nodes().is_empty());
    }

    #[test]
    fn snow_builds_a_bank() {
        let mut e = Engine::new(1280, 800, 60_000, false, 3);
        e.configure(&json!({
            "snow": {"enabled": true, "intensity": 100},
            "bank": {"enabled": true, "max_height": 6},
        }))
        .unwrap();
        let mut now = 1_000_000_000u64;
        // Two simulated minutes of heavy snow.
        for _ in 0..(120 * 60) {
            now = e.tick(now).unwrap();
        }
        assert_eq!(e.nodes().len(), 1, "the bank");
        let n = e.nodes()[0];
        let img = e.image(n.image as usize).unwrap();
        assert_eq!(n.y as u32 + img.height, 800);
        assert!(img.height > 5, "{} px after two minutes", img.height);
    }

    #[test]
    fn switching_the_bank_off_sends_the_plough() {
        let (w, h) = (1280u32, 720u32);
        let mut e = Engine::new(w, h, 60_000, false, 4);
        let mut px = vec![0u8; (w * h * 4) as usize];
        e.configure(&json!({
            "snow": {"enabled": true, "intensity": 100},
            "bank": {"enabled": true, "max_height": 2, "plough": true},
        }))
        .unwrap();
        let mut now = 1_000_000_000u64;
        let mut fresh = true;
        // A minute of heavy snow: some bank (maybe a plough already).
        for _ in 0..(60 * 60) {
            now = e.tick(now).unwrap();
            e.draw_canvas(&mut px, w as usize * 4, fresh);
            fresh = false;
        }
        e.configure(&json!({
            "snow": {"enabled": false, "intensity": 100},
            "bank": {"enabled": false, "max_height": 2, "plough": true},
        }))
        .unwrap();
        assert!(e.any_enabled());
        let mut ploughed = false;
        let mut ticks = 0;
        while let Some(next) = e.tick(now) {
            ploughed |= e.bank.as_ref().is_some_and(Bank::plough_active);
            if e.canvas_enabled() {
                e.draw_canvas(&mut px, w as usize * 4, false);
            }
            now = next;
            ticks += 1;
            assert!(ticks < 120 * 60, "never done");
        }
        assert!(ploughed, "no plough came");
        assert!(e.bank.is_none());
        assert!(!e.canvas_enabled() && !e.any_enabled());
        assert!(e.nodes().is_empty());
        assert!(px.chunks_exact(4).all(|p| p[3] == 0), "left on the canvas");
    }

    #[test]
    fn a_full_bank_is_ploughed_while_it_snows() {
        let (w, h) = (1280u32, 720u32);
        let mut e = Engine::new(w, h, 60_000, false, 5);
        e.configure(&json!({
            "snow": {"enabled": true, "intensity": 100},
            "bank": {"enabled": true, "max_height": 1, "plough": true},
        }))
        .unwrap();
        let mut now = 1_000_000_000u64;
        let mut ploughed = false;
        // Up to ten minutes of heavy snow (no drawing: the bank needn't).
        for _ in 0..(10 * 60 * 60) {
            now = e.tick(now).unwrap();
            if e.bank.as_ref().unwrap().plough_active() {
                ploughed = true;
                break;
            }
        }
        assert!(ploughed, "the bank never filled, or no plough came");
        assert!(e.canvas_enabled());
    }

    #[test]
    fn ffi_round_trip() {
        unsafe {
            let fx = ppfx_new(800, 480, 60_000, false);
            let mut err = [0 as c_char; 32];
            let ok = CString::new(r#"{"snow":{"enabled":true,"intensity":200}}"#).unwrap();
            assert!(!ppfx_configure(fx, ok.as_ptr(), err.as_mut_ptr(), err.len()));
            assert_eq!(CStr::from_ptr(err.as_ptr()).to_str().unwrap(), "snow");
            let ok = CString::new(r#"{"snow":{"enabled":true,"intensity":20}}"#).unwrap();
            assert!(ppfx_configure(fx, ok.as_ptr(), err.as_mut_ptr(), err.len()));
            assert!(ppfx_tick(fx, 10) > 10);
            assert!(ppfx_canvas_enabled(fx));
            // Let the snow fall in from the top.
            let mut t = 10;
            for _ in 0..(20 * 60) {
                t = ppfx_tick(fx, t);
            }
            let mut px = vec![0u8; 800 * 480 * 4];
            let mut n = 0usize;
            let rects = ppfx_canvas_draw(fx, px.as_mut_ptr(), 800 * 4, true, &mut n);
            assert!(n > 0 && !rects.is_null());
            let r = *rects;
            assert!(r.x >= 0 && r.y >= 0 && r.x + r.width <= 800 && r.y + r.height <= 480);
            assert!(ppfx_canvas_draw(fx, px.as_mut_ptr(), 10, false, &mut n).is_null());
            assert_eq!(n, 0);
            let s = ppfx_status_json(fx);
            let v: serde_json::Value =
                serde_json::from_str(CStr::from_ptr(s).to_str().unwrap()).unwrap();
            assert_eq!(v["snow"]["intensity"], 20);
            ppfx_string_free(s);
            ppfx_free(fx);
        }
    }
}
