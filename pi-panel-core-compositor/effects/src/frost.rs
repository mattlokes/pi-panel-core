//! Frost growing in from the screen's edges.
//!
//! Ported from DeckScapes (src/environments/winter/frost.ts and the frost
//! timing in src/index.tsx, commit 223fafd), Copyright (c) 2026
//! MrKingJayDee, BSD-3-Clause: see LICENSE.DeckScapes.
//!
//! As in the original, the picture is drawn in a 640-unit-wide space from a
//! deterministic hash, so the same intensity always gives the same frost.
//! It is only redrawn while the intensity moves (about 30 times a second,
//! through cached crystal sprites), and drawn exactly with vectors once it
//! settles.  The original stretches a canvas of at most 1280px over the
//! screen; this draws at the output's resolution.
//!
//! The result is cut into four edge strips, so the clear middle of the
//! screen is no node at all.
//!
//! A frame takes tens of milliseconds on a Pi 4, too long for the
//! compositor's one thread, so the compositor's engine paints on a worker
//! thread (Painter) and picks up finished frames on later ticks.  Tests and
//! effects-preview paint in line, so their frames are exact.

use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};

use tiny_skia::{
    Color, FillRule, GradientStop, LineCap, Paint, PathBuilder, Pixmap, PixmapPaint, Point,
    RadialGradient, Shader, SpreadMode, Stroke, Transform,
};

use crate::image::{Image, Node};

/// The original's drawing space is 640 units wide.
const UNITS_W: f32 = 640.0;
/// Redraw interval while the intensity moves.
const FRAME_MS: f64 = 33.0;
/// Pixmap pixels per unit for cached crystal sprites, over the output scale.
const SPRITE_RES: f32 = 1.3;

/// Transition lengths, from index.tsx (commitFrost) and frost.ts (setTarget).
pub const GROW_MS: f64 = 10_000.0;
pub const MELT_MS: f64 = 2_500.0;
pub const CHANGE_MS: f64 = 1_500.0;
const INCREASE_MS: f64 = 4_000.0;

/// rand(n) from frost.ts: a sine hash in [0, 1).  Kept in f64, as in
/// JavaScript, so the picture matches.
fn rand(n: f64) -> f32 {
    let v = (n * 127.1 + 311.7).sin() * 43758.5453;
    (v - v.floor()) as f32
}

fn smoothstep(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

fn rgba(hex: u32, a: f32) -> Color {
    Color::from_rgba8(
        (hex >> 16) as u8,
        (hex >> 8) as u8,
        hex as u8,
        (a.clamp(0.0, 1.0) * 255.0).round() as u8,
    )
}

fn radial(stops: &[(f32, u32, f32)], alpha: f32) -> Shader<'static> {
    RadialGradient::new(
        Point::from_xy(0.0, 0.0),
        Point::from_xy(0.0, 0.0),
        1.0,
        stops.iter().map(|&(p, c, a)| GradientStop::new(p, rgba(c, a * alpha))).collect(),
        SpreadMode::Pad,
        Transform::identity(),
    )
    .expect("gradient")
}

const HAZE: [(f32, u32, f32); 4] = [
    (0.0, 0xb5cfdf, 0.58),
    (0.25, 0xa0c4d8, 0.35),
    (0.6, 0x9fc5da, 0.12),
    (1.0, 0x9fc5da, 0.0),
];

const GLOW: [(f32, u32, f32); 3] =
    [(0.0, 0xbed8e6, 0.36), (0.4, 0xaacadd, 0.14), (1.0, 0xaacadd, 0.0)];

fn fill_unit_circle(pm: &mut Pixmap, shader: Shader, ts: Transform) {
    let circle = PathBuilder::from_circle(0.0, 0.0, 1.0).unwrap();
    let paint = Paint { shader, anti_alias: true, ..Paint::default() };
    pm.fill_path(&circle, &paint, FillRule::Winding, ts, None);
}

fn stroke_line(pm: &mut Pixmap, ts: Transform, pts: &[(f32, f32)], quad: bool, color: Color, width: f32) {
    let mut pb = PathBuilder::new();
    pb.move_to(pts[0].0, pts[0].1);
    if quad {
        pb.quad_to(pts[1].0, pts[1].1, pts[2].0, pts[2].1);
    } else {
        pb.line_to(pts[1].0, pts[1].1);
    }
    let Some(path) = pb.finish() else { return };
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = true;
    let stroke = Stroke { width, line_cap: LineCap::Round, ..Stroke::default() };
    pm.stroke_path(&path, &paint, &stroke, ts, None);
}

/// drawCrystal: one dendrite, hanging down from (0, 0).
fn draw_crystal(pm: &mut Pixmap, ts: Transform, seed: f64, size: f32, weight: f32, alpha: f32) {
    stroke_line(
        pm, ts,
        &[(0.0, 0.0), (size * 0.04, size * 0.45), (size * 0.09, size)],
        true, rgba(0xb4d0df, alpha), weight * 0.8,
    );
    for j in 0..9 {
        let jf = j as f32;
        let bx = size * 0.09 * (jf + 1.0) / 10.0;
        let by = size * (jf + 1.0) / 11.0;
        let taper = 1.0 - jf / 11.0;
        for sign in [-1.0f32, 1.0] {
            let jsign = j as f64 + sign as f64;
            stroke_line(
                pm, ts,
                &[
                    (bx, by),
                    (
                        bx + sign * size * (0.09 + rand(seed + jsign) * 0.18) * taper,
                        by + size * (0.13 + rand(seed + j as f64 + 30.0) * 0.16) * taper,
                    ),
                ],
                false, rgba(0xc2deea, alpha), weight * 0.48,
            );
            stroke_line(
                pm, ts,
                &[(bx, by), (bx + sign * size * 0.07 * taper, by + size * 0.2 * taper)],
                false, rgba(0xb5cfdc, alpha), 0.25,
            );
        }
    }
}

struct Sprite {
    pixmap: Pixmap,
    left: f32,
    top: f32,
}

/// What a frame is drawn from.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Job {
    value: f32,
    origin: f32,
    target: f32,
    growth_progress: f32,
    /// Mid-transition: cached sprites stand in for the crystals.
    animated: bool,
}

/// A painted frame: the edge strips and where they go.
struct Frame {
    images: Vec<Image>,
    nodes: Vec<Node>,
}

/// Paints frames.  Lives on the worker thread, or in the Frost itself.
struct Painter {
    out_w: u32,
    out_h: u32,
    /// Output pixels per unit.
    scale: f32,
    height: f32,
    sprites: HashMap<u64, Sprite>,
}

enum Painting {
    Inline(Painter),
    Worker { jobs: Sender<Job>, frames: Receiver<Frame>, busy: bool },
}

pub struct Frost {
    current: f32,
    target: f32,
    origin: f32,
    /// None until the first tick after set_target.
    started: Option<f64>,
    duration: f64,
    growth_progress: f32,
    moving: bool,
    last_draw: f64,
    /// The job the shown (or coming) frame is drawn from.
    asked: Option<Job>,
    painter: Painting,
    images: Vec<Image>,
    nodes: Vec<Node>,
}

impl Frost {
    /// `threaded`: paint on a worker thread (the compositor) rather than in
    /// tick (tests, previews).
    pub fn new(out_w: u32, out_h: u32, threaded: bool) -> Frost {
        let painter = Painter::new(out_w, out_h);
        let painter = if threaded {
            let (jobs, job_rx) = channel::<Job>();
            let (frame_tx, frames) = channel::<Frame>();
            std::thread::Builder::new()
                .name("ppfx-frost".into())
                .spawn(move || {
                    let mut p = painter;
                    // Ends when the Frost (the sender) is dropped.
                    while let Ok(mut job) = job_rx.recv() {
                        // Only the latest job matters.
                        while let Ok(next) = job_rx.try_recv() {
                            job = next;
                        }
                        if frame_tx.send(p.paint(job)).is_err() {
                            break;
                        }
                    }
                })
                .expect("frost thread");
            Painting::Worker { jobs, frames, busy: false }
        } else {
            Painting::Inline(painter)
        };
        Frost {
            current: 0.0,
            target: 0.0,
            origin: 0.0,
            started: None,
            duration: 0.0,
            growth_progress: 1.0,
            moving: false,
            last_draw: f64::NEG_INFINITY,
            asked: None,
            painter,
            images: Vec::new(),
            nodes: Vec::new(),
        }
    }

    pub fn target(&self) -> f32 {
        self.target
    }

    /// Gone: melted to nothing, still, and its last frame in.
    pub fn finished(&self) -> bool {
        !self.moving && self.target <= 0.0 && !self.busy()
    }

    fn busy(&self) -> bool {
        matches!(self.painter, Painting::Worker { busy: true, .. })
    }

    fn job(&self, animated: bool) -> Job {
        Job {
            value: self.current,
            origin: self.origin,
            target: self.target,
            growth_progress: self.growth_progress,
            animated,
        }
    }

    /// Ask for the current state to be painted.  Inline painters paint at
    /// once; a busy worker is not asked again until it delivers.
    fn redraw(&mut self, animated: bool) -> bool {
        let job = self.job(animated);
        if self.asked == Some(job) {
            return true;
        }
        match &mut self.painter {
            Painting::Inline(p) => {
                let frame = p.paint(job);
                self.images = frame.images;
                self.nodes = frame.nodes;
            }
            Painting::Worker { jobs, busy, .. } => {
                if *busy {
                    return false;
                }
                if jobs.send(job).is_err() {
                    return false;
                }
                *busy = true;
            }
        }
        self.asked = Some(job);
        true
    }

    /// Take a frame the worker finished.
    fn collect(&mut self) {
        if let Painting::Worker { frames, busy, .. } = &mut self.painter {
            loop {
                match frames.try_recv() {
                    Ok(frame) => {
                        self.images = frame.images;
                        self.nodes = frame.nodes;
                        *busy = false;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        *busy = false;
                        break;
                    }
                }
            }
        }
    }

    /// setTarget: move to `value` (0-100) over `duration_ms`.  An increase
    /// of a visible frost by an ordinary change takes longer, so the new ice
    /// can grow.
    pub fn set_target(&mut self, value: f32, duration_ms: f64) {
        let next = value.clamp(0.0, 100.0);
        if next == self.target {
            return;
        }
        let increasing = self.target > 0.0 && next > self.target && duration_ms == CHANGE_MS;
        self.origin = self.current;
        self.target = next;
        self.duration = if increasing { INCREASE_MS } else { duration_ms };
        self.growth_progress = if self.duration > 0.0 && self.target > self.origin { 0.0 } else { 1.0 };
        if duration_ms <= 0.0 {
            self.growth_progress = 1.0;
            self.current = self.target;
            self.moving = false;
            self.last_draw = f64::NEG_INFINITY;
            self.redraw(false);
            return;
        }
        self.started = None;
        self.moving = true;
    }

    /// Advance to `now` (ms).  Returns ms until it wants the next tick, or
    /// None when still.
    pub fn tick(&mut self, now: f64) -> Option<f64> {
        self.collect();
        if !self.moving {
            // The still frame may still be waiting for a free worker, or
            // being painted: look again a frame later.
            if self.asked != Some(self.job(false)) {
                self.redraw(false);
            }
            return self.busy().then_some(FRAME_MS);
        }
        let started = *self.started.get_or_insert(now);
        let progress = ((now - started) / self.duration.max(1.0)).clamp(0.0, 1.0) as f32;
        let eased = smoothstep(progress);
        self.growth_progress = if self.target > self.origin { progress } else { 1.0 };
        self.current = self.origin + (self.target - self.origin) * eased;

        if progress >= 1.0 {
            self.current = self.target;
            self.moving = false;
            self.redraw(false);
            return self.busy().then_some(FRAME_MS);
        }
        if now - self.last_draw >= FRAME_MS - 1.0 && self.redraw(true) {
            self.last_draw = now;
        }
        Some((self.last_draw + FRAME_MS - now).max(1.0))
    }

    pub fn images(&self) -> &[Image] {
        &self.images
    }

    pub fn nodes(&self, base: u32, out: &mut Vec<Node>) {
        out.extend(self.nodes.iter().map(|n| Node { image: n.image + base, ..*n }));
    }

}

impl Painter {
    fn new(out_w: u32, out_h: u32) -> Painter {
        Painter {
            out_w,
            out_h,
            scale: out_w as f32 / UNITS_W,
            height: UNITS_W * out_h as f32 / out_w.max(1) as f32,
            sprites: HashMap::new(),
        }
    }

    /// How far in from an edge anything is drawn at intensity `v`, in output
    /// pixels: the haze patches reach furthest ((8 + .52v) * 1.35 units);
    /// crystals and corner glows stay inside that.
    fn reach(&self, v: f32) -> u32 {
        (((8.0 + v * 0.52) * 1.35 + 4.0) * self.scale).ceil() as u32
    }

    fn paint(&mut self, job: Job) -> Frame {
        let mut frame = Frame { images: Vec::new(), nodes: Vec::new() };
        if job.value <= 0.01 {
            return frame;
        }
        let mut pm = Pixmap::new(self.out_w, self.out_h).unwrap();
        self.draw(&mut pm, &job);
        self.cut(&pm, self.reach(job.value.max(job.target).max(job.origin)), &mut frame);
        frame
    }

    /// The four edge strips of `pm`, `d` pixels deep.
    fn cut(&self, pm: &Pixmap, d: u32, frame: &mut Frame) {
        let (w, h) = (self.out_w, self.out_h);
        let d = d.min(h / 2).min(w / 2).max(1);
        let strips = [
            (0, 0, w, d),
            (0, h - d, w, d),
            (0, d, d, h - 2 * d),
            (w - d, d, d, h - 2 * d),
        ];
        for (x, y, sw, sh) in strips {
            if sw == 0 || sh == 0 {
                continue;
            }
            let mut data = Vec::with_capacity((sw * sh * 4) as usize);
            for row in y..y + sh {
                let o = ((row * w + x) * 4) as usize;
                data.extend_from_slice(&pm.data()[o..o + (sw * 4) as usize]);
            }
            for px in data.chunks_exact_mut(4) {
                px.swap(0, 2);
            }
            let img = Image { width: sw, height: sh, data, version: crate::image::next_version() };
            if img.is_clear() {
                continue;
            }
            frame.nodes.push(Node {
                image: frame.images.len() as u32,
                x: x as i32,
                y: y as i32,
                width: 0,
                height: 0,
                opacity: 1.0,
            });
            frame.images.push(img);
        }
    }

    fn crystal_sprite(&mut self, seed: u64, size: f32, weight: f32, opacity: f32) -> &Sprite {
        let res = self.scale * SPRITE_RES;
        self.sprites.entry(seed).or_insert_with(|| {
            let left = -(size * 0.4 + 3.0).ceil();
            let top = -3.0;
            let w = (size * 0.8 + 6.0).ceil();
            let h = (size * 1.25 + 6.0).ceil();
            let mut pixmap =
                Pixmap::new((w * res).ceil().max(1.0) as u32, (h * res).ceil().max(1.0) as u32)
                    .unwrap();
            let ts = Transform::from_row(res, 0.0, 0.0, res, -left * res, -top * res);
            draw_crystal(&mut pixmap, ts, seed as f64, size, weight, opacity * 0.64);
            Sprite { pixmap, left, top }
        })
    }

    /// draw(value, animated) from frost.ts.
    fn draw(&mut self, pm: &mut Pixmap, job: &Job) {
        let (value, animated) = (job.value, job.animated);
        let (width, height) = (UNITS_W, self.height);
        let base = Transform::from_scale(self.scale, self.scale);

        for side in 0..4u32 {
            let side_ts = match side {
                1 => base.pre_translate(width, 0.0).pre_concat(Transform::from_rotate(90.0)),
                2 => base.pre_translate(width, height).pre_concat(Transform::from_rotate(180.0)),
                3 => base.pre_translate(0.0, height).pre_concat(Transform::from_rotate(-90.0)),
                _ => base,
            };
            let length = if side % 2 == 0 { width } else { height };
            let sidef = side as f64;

            // Irregular frozen condensation: overlapping soft patches.
            let patches = (length / 24.0).ceil() as u32 + 1;
            for i in 0..patches {
                let seed = sidef * 900.0 + i as f64 * 17.0;
                let x = i as f32 * length / (patches - 1) as f32;
                let variation = 0.65 + rand(seed + 1.0) * 0.7;
                let depth = (8.0 + value * 0.52) * variation;
                let spread = (28.0 + rand(seed + 2.0) * 28.0) * (0.65 + value * 0.0035);
                let ts = side_ts
                    .pre_translate(x + (rand(seed + 3.0) - 0.5) * 9.0, -2.0)
                    .pre_scale(spread, depth);
                fill_unit_circle(pm, radial(&HAZE, value * 0.0065), ts);
            }

            // Fine granular ice connecting the crystals.
            let grains = (length / 640.0 * 500.0).round() as u32;
            for i in 0..grains {
                let seed = i as f64 + sidef * 700.0;
                let x = rand(seed + 31.0) * length;
                let uneven = 0.65 + rand(seed + 83.0) * 0.7;
                let y = rand(seed + 72.0).powi(3) * (4.0 + value * 0.32) * uneven;
                let alpha = value * 0.006 * (0.25 + rand(i as f64 + 13.0) * 0.65);
                let color = if i % 3 == 0 { 0x759eaf } else { 0xc1dce8 };
                let r = 0.18 + rand(seed + 99.0) * 0.8;
                if let Some(path) = PathBuilder::from_circle(x, y, r) {
                    let mut paint = Paint::default();
                    paint.set_color(rgba(color, alpha));
                    paint.anti_alias = true;
                    pm.fill_path(&path, &paint, FillRule::Winding, side_ts, None);
                }
            }

            // Dendritic ice growing straight from the edge.
            let count = (length / 640.0 * 100.0).round() as u32;
            for i in 0..count {
                let seed = sidef * 400.0 + i as f64 * 11.0;
                let x = rand(seed) * length;
                let size = 8.0 + rand(seed + 1.0).powf(1.7) * 46.0;
                let lean = (rand(seed + 2.0) - 0.5) * 65.0;
                let opacity = 0.3 + rand(seed + 3.0) * 0.65;
                let weight = 0.35 + rand(seed + 4.0) * 0.8;
                let delay = rand(seed + 91.0) * 0.14;
                let local = ((job.growth_progress - delay) / (1.0 - delay)).clamp(0.0, 1.0);
                let crystal_value = if job.target > job.origin && job.growth_progress < 1.0 {
                    job.origin + (job.target - job.origin) * smoothstep(local)
                } else {
                    value
                };
                let growth = (0.18 + crystal_value * 0.011) * (crystal_value / 10.0).min(1.0);
                if growth <= 0.0 {
                    continue;
                }
                let ts = side_ts
                    .pre_translate(x, -1.0)
                    .pre_concat(Transform::from_rotate(lean))
                    .pre_scale(growth, growth);
                let fade = (crystal_value / 60.0).min(1.0);
                if animated {
                    let res = self.scale * SPRITE_RES;
                    let sprite = self.crystal_sprite(seed as u64, size, weight, opacity);
                    let sts = ts.pre_translate(sprite.left, sprite.top).pre_scale(1.0 / res, 1.0 / res);
                    let paint = PixmapPaint {
                        opacity: fade,
                        quality: tiny_skia::FilterQuality::Bilinear,
                        ..PixmapPaint::default()
                    };
                    pm.draw_pixmap(0, 0, sprite.pixmap.as_ref(), &paint, sts, None);
                } else {
                    draw_crystal(pm, ts, seed, size, weight, opacity * 0.64 * fade);
                }
            }
        }

        // Soft crystalline build-up in the corners.
        for (x, y) in [(0.0, 0.0), (width, 0.0), (width, height), (0.0, height)] {
            let ts = base.pre_translate(x, y).pre_scale(22.0 + value * 0.45, 18.0 + value * 0.38);
            fill_unit_circle(pm, radial(&GLOW, value * 0.0095), ts);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(f: &mut Frost, from: f64, to: f64) -> f64 {
        let mut t = from;
        while t <= to {
            f.tick(t);
            t += 16.7;
        }
        t
    }

    #[test]
    fn rand_matches_javascript() {
        // Math.sin(1*127.1+311.7)*43758.5453, fractional part, from node.
        let v = ((1.0f64 * 127.1 + 311.7).sin() * 43758.5453).fract();
        let v = if v < 0.0 { v + 1.0 } else { v };
        assert!((rand(1.0) as f64 - v).abs() < 1e-6);
        assert!((0.0..1.0).contains(&rand(12345.0)));
    }

    #[test]
    fn grows_then_settles_into_edge_strips() {
        let mut f = Frost::new(1280, 800, false);
        f.set_target(40.0, GROW_MS);
        assert!(f.tick(0.0).is_some());
        let t = run(&mut f, 16.7, 5_000.0);
        assert!(f.current > 0.0 && f.current < 40.0);
        run(&mut f, t, 10_100.0);
        assert_eq!(f.tick(10_200.0), None);
        assert_eq!(f.current, 40.0);
        // Four strips, none covering the middle.
        assert_eq!(f.nodes.len(), 4);
        let d = Painter::new(1280, 800).reach(40.0) as i32;
        for n in &f.nodes {
            let img = &f.images[n.image as usize];
            assert!(img.width as i32 <= d || img.height as i32 <= d);
        }
    }

    #[test]
    fn increase_takes_longer_and_melting_ends() {
        let mut f = Frost::new(640, 400, false);
        f.set_target(40.0, 0.0);
        assert!(!f.nodes.is_empty());
        f.set_target(80.0, CHANGE_MS);
        assert_eq!(f.duration, INCREASE_MS);
        f.set_target(0.0, MELT_MS);
        f.tick(0.0);
        run(&mut f, 16.7, 2_600.0);
        assert!(f.finished());
        assert!(f.nodes.is_empty());
    }

    #[test]
    fn worker_delivers_the_settled_frame() {
        let mut f = Frost::new(640, 400, true);
        f.set_target(50.0, 300.0);
        let mut t = 0.0f64;
        let mut wants: Option<f64> = Some(0.0);
        while let Some(ms) = wants {
            std::thread::sleep(std::time::Duration::from_millis(ms.max(1.0) as u64));
            t += ms.max(1.0);
            wants = f.tick(t);
            assert!(t < 30_000.0, "never settles");
        }
        assert!(!f.busy());
        assert_eq!(f.nodes.len(), 4);
        assert_eq!(f.asked, Some(f.job(false)));
    }
}
