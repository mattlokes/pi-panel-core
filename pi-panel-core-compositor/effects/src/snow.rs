//! Falling snow.
//!
//! Ported from DeckScapes (src/environments/snow.ts and snowSprites.ts,
//! commit 223fafd), Copyright (c) 2026 MrKingJayDee, BSD-3-Clause: see
//! LICENSE.DeckScapes.
//!
//! The simulation is the original's, step for step, in "virtual" pixels: the
//! Steam Deck's 1280x800 screen scaled to fit the output, so flakes have the
//! same size and density relative to the screen as on the Deck.
//!
//! What differs is the drawing.  The original rotates and scales a 64px
//! canvas sprite per flake per frame.  Here every sprite is drawn up front at
//! a ladder of pixel sizes and, for the ones whose rotation shows, a set of
//! angles; a frame then copies the nearest one per flake onto the canvas
//! (canvas.rs), after erasing where the flakes were.
//!
//! `size` (snow.size) scales every flake as drawn, on top of the fit to the
//! screen: the simulation doesn't change, except that the edges where flakes
//! wrap round move out with it, so big flakes don't pop in and out.
//!
//! New flakes start above the screen, spread over a screen's height of sky,
//! and fall in: switched on, the snow arrives from the top instead of
//! filling the screen at once (the original scatters them over it).
//!
//! Switched off, the snow stops (`stop`): no new flakes come, and the ones
//! falling carry on until they land or leave the screen.  It is `finished`
//! once the last one is gone and erased.

use std::f32::consts::PI;

use tiny_skia::{
    Color, FillRule, GradientStop, LineCap, Paint, PathBuilder, Pixmap, Point, RadialGradient,
    Rect as SkRect, SpreadMode, Stroke, Transform,
};

use crate::canvas::{Canvas, Rect};
use crate::config::Shape;
use crate::image::Image;
use crate::rng::Rng;

/// The Steam Deck's screen, which the original's numbers are tuned for.
pub const DECK_W: f32 = 1280.0;
pub const DECK_H: f32 = 800.0;

const KINDS: usize = 8;
/// Rotation frames per sprite kind, and the angle they cover.  The fluffy
/// flakes (0-3) are irregular all round; the crystals (4-5) repeat every 60
/// degrees; the soft flakes (6-7) look the same at any angle.
const FRAMES: [usize; KINDS] = [8, 8, 8, 8, 8, 8, 1, 1];
const FRAME_SPAN: [f32; KINDS] = [
    2.0 * PI, 2.0 * PI, 2.0 * PI, 2.0 * PI, PI / 3.0, PI / 3.0, 2.0 * PI, 2.0 * PI,
];

/// The sprites' canvas size in the original.
const SPRITE_BOX: u32 = 64;

/// Dots: a flake's radius times this is the dot's box (its soft edge
/// included), about the size its fluffy flake would look.
const DOT_MULT: f32 = 2.8;

/// The biggest flake: radius 3.2 times the crystals' 4.5 multiplier.
const MAX_FLAKE_SIZE: f32 = 3.2 * 4.5;

/// Flakes allowed when the settings say "auto".  The original peaks at 500
/// (intensity 100); pixman draws every flake on the CPU.
pub const AUTO_MAX_FLAKES: usize = 500;
pub const AUTO_MAX_FLAKES_SOFTWARE: usize = 200;

#[derive(Clone, Debug)]
pub struct Flake {
    pub x: f32,
    pub y: f32,
    radius: f32,
    speed: f32,
    phase: f32,
    opacity: f32,
    drift: f32,
    rotation: f32,
    spin: f32,
    pub sprite: usize,
    wind_factor: f32,
    turbulence_factor: f32,
    fall_boost: f32,
    /// Still above the screen, falling in: it doesn't wrap round the top.
    entering: bool,
}

/// Output pixels per virtual (Steam Deck) pixel.
pub fn deck_scale(out_w: u32, out_h: u32) -> f32 {
    (out_w as f32 / DECK_W).min(out_h as f32 / DECK_H).max(0.25)
}

/// Where flakes stop falling: the snow bank's surface, in virtual pixels
/// from the top, at a virtual x.  None = they fall off the bottom.
pub trait Ground {
    fn surface(&self, x: f32) -> f32;
    /// A flake of this radius settled at x.
    fn land(&mut self, x: f32, radius: f32);
}

pub struct Snow {
    rng: Rng,
    intensity: f32,
    max_flakes: usize,
    /// Output pixels per virtual pixel.
    scale: f32,
    /// snow.size as a factor: 1.0 = the original's sizes.
    size: f32,
    width: f32,
    height: f32,
    flakes: Vec<Flake>,
    previous: Option<f64>,
    level: f32,
    wind: f32,
    gust: f32,
    gust_target: f32,
    next_gust: f64,
    gust_response: f32,
    shape: Shape,
    sprites: Sprites,
    /// Where the last draw put flakes: erased by the next.
    drawn: Vec<Rect>,
    /// Switched off: the flakes falling settle, and none come after them.
    stopping: bool,
}

impl Snow {
    pub fn new(
        out_w: u32,
        out_h: u32,
        intensity: u32,
        shape: Shape,
        size: u32,
        max_flakes: usize,
        seed: u64,
    ) -> Snow {
        let scale = deck_scale(out_w, out_h);
        let intensity = intensity as f32;
        let size = size_factor(size);
        Snow {
            rng: Rng::new(seed),
            intensity,
            max_flakes,
            scale,
            size,
            width: out_w as f32 / scale,
            height: out_h as f32 / scale,
            flakes: Vec::new(),
            previous: None,
            level: intensity,
            wind: 0.0,
            gust: 0.0,
            gust_target: 0.0,
            next_gust: 0.0,
            gust_response: 1.5,
            shape,
            sprites: Sprites::new(scale * size, shape),
            drawn: Vec::new(),
            stopping: false,
        }
    }

    /// Let the flakes on screen settle, and send no more.
    pub fn stop(&mut self) {
        self.stopping = true;
    }

    /// Snow again, carrying on from the flakes still falling.
    pub fn resume(&mut self) {
        self.stopping = false;
    }

    pub fn stopping(&self) -> bool {
        self.stopping
    }

    /// Stopped, every flake gone and erased from the canvas.
    pub fn finished(&self) -> bool {
        self.stopping && self.flakes.is_empty() && self.drawn.is_empty()
    }

    pub fn set_intensity(&mut self, value: u32) {
        self.intensity = (value as f32).clamp(10.0, 100.0);
    }

    /// Flakes or dots.  The flakes keep falling where they are.
    pub fn set_shape(&mut self, shape: Shape) {
        if shape != self.shape {
            self.shape = shape;
            self.sprites = Sprites::new(self.scale * self.size, shape);
        }
    }

    /// Flake size in percent.  The flakes keep falling where they are.
    pub fn set_size(&mut self, percent: u32) {
        let size = size_factor(percent);
        if size != self.size {
            self.size = size;
            self.sprites = Sprites::new(self.scale * size, self.shape);
        }
    }

    pub fn set_max_flakes(&mut self, n: usize) {
        self.max_flakes = n;
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    pub fn virtual_size(&self) -> (f32, f32) {
        (self.width, self.height)
    }

    pub fn sprites(&self) -> &[Image] {
        &self.sprites.images
    }

    pub fn flakes(&self) -> &[Flake] {
        &self.flakes
    }

    /// Forget the last frame time (after a pause), as the original does when
    /// the page is hidden.
    pub fn pause(&mut self) {
        self.previous = None;
    }

    fn random_sprite(&mut self) -> usize {
        let roll = self.rng.f();
        if roll < 0.6 {
            return self.rng.below(4) as usize;
        }
        if roll < 0.8 {
            return 4 + self.rng.below(2) as usize;
        }
        6 + self.rng.below(2) as usize
    }

    /// A new flake, somewhere in a screen's height of sky above the top.
    fn create_flake(&mut self) -> Flake {
        let edge = 10.0 * self.size.max(1.0);
        let r = &mut self.rng;
        let x = r.f() * self.width;
        let y = -edge - r.f() * self.height;
        let radius = 0.8 + r.f() * 2.4;
        let speed = 15.0 + r.f() * 40.0;
        let phase = r.f() * PI * 2.0;
        let opacity = 0.35 + r.f() * 0.65;
        let drift = 0.5 + r.f();
        let rotation = r.f() * PI * 2.0;
        let spin = (r.f() - 0.5) * 0.8;
        let sprite = self.random_sprite();
        let group = self.rng.f();
        let (wind_factor, turbulence_factor, fall_boost) = if group < 0.20 {
            (0.12, 0.08, 0.35)
        } else if group < 0.52 {
            (1.15, 0.45, 1.5)
        } else if group < 0.80 {
            (0.22, 0.25, 3.0)
        } else {
            (0.65, 1.35, 1.5)
        };
        Flake {
            x, y, radius, speed, phase, opacity, drift, rotation, spin, sprite,
            wind_factor, turbulence_factor, fall_boost, entering: true,
        }
    }

    /// How many flakes the original shows at this (eased) intensity.
    pub fn count_for(level: f32) -> usize {
        let n = if level <= 50.0 {
            12.0 + level * 1.76
        } else if level <= 75.0 {
            100.0 + (level - 50.0) * 5.0
        } else {
            225.0 + (level - 75.0) * 11.0
        };
        n.round().max(0.0) as usize
    }

    /// Advance to `time` (ms).  `ground` is the snow bank, if there is one.
    pub fn step(&mut self, time: f64, mut ground: Option<&mut dyn Ground>) {
        let dt = match self.previous {
            Some(p) => ((time - p) / 1000.0).clamp(0.0, 0.05) as f32,
            None => 0.016,
        };
        self.previous = Some(time);

        self.level += (self.intensity - self.level) * (dt * 3.0).min(1.0);
        let storm = ((self.level - 50.0) / 50.0).max(0.0).powi(2);

        if time >= self.next_gust {
            self.gust_target = if self.rng.f() < 0.15 {
                0.0
            } else {
                let sign = if self.rng.f() < 0.5 { -1.0 } else { 1.0 };
                sign * (60.0 + self.rng.f() * 240.0)
            };
            self.gust_response = 0.7 + self.rng.f() * 4.0;
            self.next_gust = time + 600.0 + self.rng.f() as f64 * 6500.0;
        }
        self.gust += (self.gust_target - self.gust) * (dt * self.gust_response).min(1.0);
        let target_wind = self.gust * storm;
        self.wind += (target_wind - self.wind) * (dt * 2.2).min(1.0);

        // Stopping, the flakes there are fall out instead.
        if !self.stopping {
            let count = Snow::count_for(self.level).min(self.max_flakes);
            while self.flakes.len() < count {
                let f = self.create_flake();
                self.flakes.push(f);
            }
            self.flakes.truncate(count);
        }

        let storm_active = storm > 0.0;
        let base_fall = 0.75 + self.level / 200.0;
        let t = time as f32;
        let drift_time = t * 0.001;
        let local_time = t * 0.0018;
        let turbulence_time_x = t * 0.0031;
        let turbulence_time_y = t * 0.0023;
        let (width, height) = (self.width, self.height);
        // How far past the edges flakes go before they wrap round: the
        // original's 10px (15 at the top), further out for bigger flakes.
        let m = self.size.max(1.0);
        let (edge, top) = (10.0 * m, 15.0 * m);

        let stopping = self.stopping;
        let mut i = 0;
        while i < self.flakes.len() {
            let f = &mut self.flakes[i];
            let mut turbulence_x = 0.0;
            let mut turbulence_y = 0.0;
            let mut storm_spin = 0.0;

            if storm_active {
                let local_phase = f.x * 0.009 + f.y * 0.007 + local_time;
                let phase = local_phase + f.phase * 0.4;
                turbulence_x =
                    phase.sin() * 110.0 + (turbulence_time_x + f.phase).cos() * 65.0;
                turbulence_y =
                    phase.cos() * 90.0 + (turbulence_time_y + f.phase).sin() * 55.0;
                storm_spin = (local_phase + f.phase).sin() * storm * 3.5;
            }

            f.y += (f.speed * (base_fall + storm * f.fall_boost)
                + turbulence_y * storm * f.turbulence_factor)
                * dt;
            f.x += ((drift_time + f.phase).sin() * 12.0
                + self.wind * f.drift * f.wind_factor
                + turbulence_x * storm * f.turbulence_factor)
                * dt;
            f.rotation += (f.spin + storm_spin) * dt;

            if f.entering && f.y >= -edge {
                f.entering = false;
            }
            // Stopping, a flake leaving the screen anywhere is gone (those
            // still in the sky above it too).
            if stopping && (f.y < -top || f.x < -edge || f.x > width + edge) {
                self.flakes.swap_remove(i);
                continue;
            }
            if f.y < -top && !f.entering {
                f.y = height + edge;
            }

            // The original lets flakes fall 10px past the bottom; with a bank
            // they settle on its surface instead.
            let landed = match ground.as_deref_mut() {
                Some(g) if f.x >= 0.0 && f.x <= width && f.y >= g.surface(f.x) => {
                    g.land(f.x, f.radius);
                    true
                }
                _ => false,
            };
            if (landed || f.y > height + edge) && stopping {
                self.flakes.swap_remove(i);
                continue;
            }
            if landed || f.y > height + edge {
                let x = self.rng.f() * width;
                let sprite = self.random_sprite();
                let f = &mut self.flakes[i];
                f.y = -edge;
                f.x = x;
                f.sprite = sprite;
                i += 1;
                continue;
            }

            if f.x < -edge {
                f.x = width + edge;
            }
            if f.x > width + edge {
                f.x = -edge;
            }
            i += 1;
        }
    }

    /// Erase the flakes drawn last time and draw them where they are now.
    /// `fresh` = the canvas is blank (new), so there is nothing to erase.
    /// The rectangles touched go to `damage`.
    pub fn draw(&mut self, canvas: &mut Canvas, fresh: bool, damage: &mut Vec<Rect>) {
        if fresh {
            self.drawn.clear();
        }
        for r in self.drawn.drain(..) {
            let r = canvas.clear(r);
            if !r.is_empty() {
                damage.push(r);
            }
        }
        let dots = self.shape == Shape::Dots;
        for f in &self.flakes {
            let (mult, alpha) = match f.sprite {
                _ if dots => (DOT_MULT, f.opacity),
                4 | 5 => (4.5, f.opacity),
                6 | 7 => (4.2, f.opacity * 0.9),
                _ => (3.2, f.opacity),
            };
            let px = f.radius * mult * self.scale * self.size;
            let (image, size) = self.sprites.pick(f.sprite, f.rotation, px);
            let half = size as f32 / 2.0;
            let x = (f.x * self.scale - half).round() as i32;
            let y = (f.y * self.scale - half).round() as i32;
            let r = canvas.blit(&self.sprites.images[image as usize], x, y, alpha);
            if !r.is_empty() {
                self.drawn.push(r);
                damage.push(r);
            }
        }
    }
}

fn size_factor(percent: u32) -> f32 {
    percent.clamp(SIZE_MIN, SIZE_MAX) as f32 / 100.0
}
const SIZE_MIN: u32 = crate::config::SNOW_SIZE_MIN as u32;
const SIZE_MAX: u32 = crate::config::SNOW_SIZE_MAX as u32;

/// Every sprite kind, at each size on the ladder and each rotation frame.
/// Image index = kind_base[kind] + frame * sizes.len() + size_index.  For
/// dots, one image per size: a disc looks the same at any angle.
struct Sprites {
    sizes: Vec<u32>,
    kind_base: [u32; KINDS],
    images: Vec<Image>,
    dots: bool,
}

impl Sprites {
    /// `scale`: output pixels per virtual pixel, times the flake size.
    fn new(scale: f32, shape: Shape) -> Sprites {
        // Integer pixel sizes about 20% apart, from 2px to the largest flake.
        let largest = (MAX_FLAKE_SIZE * scale).ceil().max(2.0) as u32 + 1;
        let mut sizes = vec![2u32];
        while *sizes.last().unwrap() < largest {
            let s = *sizes.last().unwrap();
            sizes.push((s + 1).max((s as f32 * 1.2).round() as u32));
        }

        let mut kind_base = [0u32; KINDS];
        let mut images = Vec::new();
        if shape == Shape::Dots {
            let big = draw_dot(SPRITE_BOX.max(*sizes.last().unwrap()));
            for &size in &sizes {
                images.push(Image::from_pixmap(crate::image::shrink(&big, size)));
            }
            return Sprites { sizes, kind_base, images, dots: true };
        }
        for kind in 0..KINDS {
            kind_base[kind] = images.len() as u32;
            for frame in 0..FRAMES[kind] {
                let angle = FRAME_SPAN[kind] * frame as f32 / FRAMES[kind] as f32;
                // Drawn at the original's 64px and shrunk, as the browser
                // does: thin crystal arms fade instead of vanishing.
                let big = draw_sprite(kind, SPRITE_BOX.max(*sizes.last().unwrap()), angle);
                for &size in &sizes {
                    images.push(Image::from_pixmap(crate::image::shrink(&big, size)));
                }
            }
        }
        Sprites { sizes, kind_base, images, dots: false }
    }

    /// The pre-drawn image nearest to a flake of `px` pixels at `rotation`,
    /// and its size.
    fn pick(&self, kind: usize, rotation: f32, px: f32) -> (u32, u32) {
        let si = self
            .sizes
            .iter()
            .enumerate()
            .min_by(|a, b| {
                (*a.1 as f32 - px).abs().total_cmp(&(*b.1 as f32 - px).abs())
            })
            .map(|(i, _)| i)
            .unwrap_or(0);
        if self.dots {
            return (si as u32, self.sizes[si]);
        }
        let frames = FRAMES[kind];
        let span = FRAME_SPAN[kind];
        let turn = rotation.rem_euclid(span) / span;
        let frame = ((turn * frames as f32).round() as usize) % frames;
        let index = self.kind_base[kind] + (frame * self.sizes.len() + si) as u32;
        (index, self.sizes[si])
    }
}

/// A round dot filling `size` x `size`: solid in the middle, its last
/// fifth fading out.
pub fn draw_dot(size: u32) -> Pixmap {
    let mut pm = Pixmap::new(size, size).unwrap();
    let half = size as f32 / 2.0;
    let shader = RadialGradient::new(
        Point::from_xy(half, half),
        Point::from_xy(half, half),
        half,
        vec![
            GradientStop::new(0.0, color(255, 255, 255, 1.0)),
            GradientStop::new(0.8, color(246, 250, 255, 1.0)),
            GradientStop::new(1.0, color(240, 246, 255, 0.0)),
        ],
        SpreadMode::Pad,
        Transform::identity(),
    )
    .unwrap();
    let paint = Paint { shader, anti_alias: true, ..Paint::default() };
    let rect = SkRect::from_xywh(0.0, 0.0, size as f32, size as f32).unwrap();
    pm.fill_rect(rect, &paint, Transform::identity(), None);
    pm
}

fn color(r: u8, g: u8, b: u8, a: f32) -> Color {
    Color::from_rgba8(r, g, b, (a * 255.0).round() as u8)
}

/// One sprite from snowSprites.ts, drawn in its 64x64 box (origin at the
/// centre) scaled to size x size pixels and turned by `angle`.
pub fn draw_sprite(kind: usize, size: u32, angle: f32) -> Pixmap {
    let mut pm = Pixmap::new(size, size).unwrap();
    let k = size as f32 / 64.0;
    let (s, c) = angle.sin_cos();
    let half = size as f32 / 2.0;
    let ts = Transform::from_row(k * c, k * s, -k * s, k * c, half, half);

    if kind < 4 {
        // Fluffy, irregular flakes.
        let mut pb = PathBuilder::new();
        for p in 0..24 {
            let pf = p as f32;
            let a = pf / 24.0 * PI * 2.0;
            let r = 18.0
                + (pf * 2.3 + kind as f32 * 0.9).sin() * 3.0
                + (pf * 1.7 + kind as f32 * 1.4).cos() * 2.5
                + if p % 3 == 0 { 1.5 } else { 0.0 };
            let (x, y) = (a.cos() * r, a.sin() * r);
            if p == 0 {
                pb.move_to(x, y);
            } else {
                pb.line_to(x, y);
            }
        }
        pb.close();
        let path = pb.finish().unwrap();
        let mut paint = Paint::default();
        paint.set_color(color(0xf4, 0xf8, 0xff, 1.0));
        paint.anti_alias = true;
        pm.fill_path(&path, &paint, FillRule::Winding, ts, None);
    } else if kind < 6 {
        // Six-armed crystals.
        let mut pb = PathBuilder::new();
        for arm in 0..6 {
            let a = arm as f32 * PI / 3.0;
            let (sa, ca) = a.sin_cos();
            let rot = |x: f32, y: f32| (x * ca - y * sa, x * sa + y * ca);
            let mut seg = |pts: &[(f32, f32)]| {
                let (x, y) = rot(pts[0].0, pts[0].1);
                pb.move_to(x, y);
                for &(px, py) in &pts[1..] {
                    let (x, y) = rot(px, py);
                    pb.line_to(x, y);
                }
            };
            seg(&[(0.0, 0.0), (0.0, -24.0)]);
            seg(&[(-7.0, -18.0), (0.0, -12.0), (7.0, -18.0)]);
            seg(&[(-5.0, -10.0), (0.0, -5.0), (5.0, -10.0)]);
        }
        let path = pb.finish().unwrap();
        let mut paint = Paint::default();
        paint.set_color(color(0xf2, 0xf7, 0xff, 1.0));
        paint.anti_alias = true;
        let stroke = Stroke { width: 2.5, line_cap: LineCap::Round, ..Stroke::default() };
        pm.stroke_path(&path, &paint, &stroke, ts, None);
    } else {
        // Soft-focus flakes.  Canvas's gradient starts with a 2px circle;
        // tiny-skia's starts from a point, which is indistinguishable here.
        let shader = RadialGradient::new(
            Point::from_xy(-3.0, -3.0),
            Point::from_xy(0.0, 0.0),
            26.0,
            vec![
                GradientStop::new(0.0, color(255, 255, 255, 1.0)),
                GradientStop::new(0.45, color(245, 250, 255, 0.8)),
                GradientStop::new(1.0, color(230, 242, 255, 0.0)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        )
        .unwrap();
        let paint = Paint { shader, anti_alias: true, ..Paint::default() };
        let rect = SkRect::from_xywh(-32.0, -32.0, 64.0, 64.0).unwrap();
        pm.fill_rect(rect, &paint, ts, None);
    }
    pm
}

/// Step `s` for `secs` at 60 fps from t = 0, so the snow has fallen in.
/// Returns the time reached (ms).
#[cfg(test)]
fn warm_up(s: &mut Snow, secs: f64) -> f64 {
    let mut t = 0.0;
    for _ in 0..(secs * 60.0) as usize {
        t += 16.7;
        s.step(t, None);
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snow_falls_in_from_the_top() {
        let mut s = Snow::new(1280, 800, 50, Shape::Flakes, 100, 1000, 8);
        s.step(16.7, None);
        assert_eq!(s.flakes().len(), 100);
        assert!(s.flakes().iter().all(|f| f.y < 0.0 && f.entering), "flakes on screen at once");
        let (_, h) = s.virtual_size();
        // Two seconds in: the first have come in at the top, none far down.
        let mut t = 16.7;
        for _ in 0..120 {
            t += 16.7;
            s.step(t, None);
        }
        let shown: Vec<f32> = s.flakes().iter().filter(|f| f.y >= 0.0).map(|f| f.y).collect();
        assert!(!shown.is_empty());
        assert!(shown.iter().all(|&y| y < h / 4.0), "{shown:?}");
        // A minute in: down to the bottom.
        for _ in 0..3600 {
            t += 16.7;
            s.step(t, None);
        }
        assert!(s.flakes().iter().any(|f| f.y > h * 0.75));
    }

    #[test]
    fn count_curve_matches_original() {
        assert_eq!(Snow::count_for(10.0), 30);
        assert_eq!(Snow::count_for(50.0), 100);
        assert_eq!(Snow::count_for(75.0), 225);
        assert_eq!(Snow::count_for(100.0), 500);
    }

    #[test]
    fn flakes_follow_intensity_and_cap() {
        let mut s = Snow::new(1920, 1080, 50, Shape::Flakes, 100, 1000, 1);
        let mut t = 0.0;
        for _ in 0..60 {
            t += 16.7;
            s.step(t, None);
        }
        assert_eq!(s.flakes().len(), 100);
        s.set_max_flakes(40);
        s.step(t + 16.7, None);
        assert_eq!(s.flakes().len(), 40);
    }

    #[test]
    fn flakes_stay_near_the_screen() {
        let mut s = Snow::new(1280, 800, 100, Shape::Flakes, 100, 1000, 2);
        let mut t = 0.0;
        for _ in 0..2000 {
            t += 16.7;
            s.step(t, None);
        }
        let (w, h) = s.virtual_size();
        for f in s.flakes() {
            assert!(f.x >= -11.0 && f.x <= w + 11.0, "x {}", f.x);
            if f.entering {
                assert!(f.y < -10.0, "entering at {}", f.y);
            } else {
                assert!(f.y >= -16.0 && f.y <= h + 11.0, "y {}", f.y);
            }
        }
    }

    #[test]
    fn dots_are_one_image_per_size() {
        let mut s = Snow::new(1920, 1080, 50, Shape::Dots, 100, 1000, 3);
        assert_eq!(s.sprites().len(), s.sprites.sizes.len());
        assert!(s.sprites().iter().all(|i| !i.is_clear()));
        // Sizes still vary with each flake's radius.
        warm_up(&mut s, 20.0);
        let (w, h) = (1920u32, 1080u32);
        let mut px = vec![0u8; (w * h * 4) as usize];
        let mut damage = Vec::new();
        let mut c = Canvas { pixels: &mut px, width: w, height: h, stride: w as usize * 4, background: None };
        s.draw(&mut c, true, &mut damage);
        let widths: std::collections::HashSet<i32> = damage.iter().map(|r| r.width).collect();
        assert!(widths.len() > 3, "{widths:?}");
        // Back to flakes: the full set again.
        s.set_shape(Shape::Flakes);
        assert!(s.sprites().len() > 10 * s.sprites.sizes.len());
    }

    #[test]
    fn sprites_cover_every_flake_size() {
        let s = Snow::new(1920, 1080, 50, Shape::Flakes, 100, 1000, 3);
        let largest = MAX_FLAKE_SIZE * s.scale();
        assert!(*s.sprites.sizes.last().unwrap() as f32 >= largest);
        let per_frame = s.sprites.sizes.len();
        let expected: usize = FRAMES.iter().map(|f| f * per_frame).sum();
        assert_eq!(s.sprites().len(), expected);
        assert!(s.sprites().iter().all(|i| !i.is_clear()));
    }
}

#[cfg(test)]
mod draw_tests {
    use super::*;

    /// The mean width of the flakes drawn on a fresh canvas, leaving out
    /// those cut by its edges.
    fn mean_width(s: &mut Snow, w: u32, h: u32) -> f32 {
        let mut px = vec![0u8; (w * h * 4) as usize];
        let mut damage = Vec::new();
        let mut c = Canvas { pixels: &mut px, width: w, height: h, stride: w as usize * 4, background: None };
        s.draw(&mut c, true, &mut damage);
        let whole: Vec<i32> = damage.iter().filter(|r| r.width == r.height).map(|r| r.width).collect();
        assert!(whole.len() > 20, "{} flakes drawn", whole.len());
        whole.iter().sum::<i32>() as f32 / whole.len() as f32
    }

    #[test]
    fn size_scales_the_flakes() {
        let (w, h) = (1920u32, 1080u32);
        let mut s = Snow::new(w, h, 50, Shape::Flakes, 100, 1000, 4);
        warm_up(&mut s, 20.0);
        let normal = mean_width(&mut s, w, h);
        s.set_size(200);
        // The same flakes, twice the size; the sprites still cover them all.
        assert!(*s.sprites.sizes.last().unwrap() as f32 >= MAX_FLAKE_SIZE * s.scale() * 2.0);
        let big = mean_width(&mut s, w, h);
        assert!((big / normal - 2.0).abs() < 0.2, "{normal} -> {big}");
        // Out of range is clamped, not trusted.
        s.set_size(1000);
        assert_eq!(s.size, 3.0);
    }

    #[test]
    fn stopping_lets_flakes_settle() {
        let (w, h) = (1280u32, 720u32);
        let mut s = Snow::new(w, h, 80, Shape::Flakes, 100, 1000, 6);
        let mut px = vec![0u8; (w * h * 4) as usize];
        let mut damage = Vec::new();
        let mut t = 0.0;
        let mut fresh = true;
        let mut frame = |s: &mut Snow, t: f64, px: &mut Vec<u8>| {
            s.step(t, None);
            damage.clear();
            let mut c = Canvas { pixels: px, width: w, height: h, stride: w as usize * 4, background: None };
            s.draw(&mut c, fresh, &mut damage);
            fresh = false;
        };
        for _ in 0..1800 {
            t += 16.7;
            frame(&mut s, t, &mut px);
        }
        let full = s.flakes().len();
        assert!(full > 100);
        s.stop();
        let mut last = full;
        let mut settled_at = None;
        for n in 0..(90 * 60) {
            t += 16.7;
            frame(&mut s, t, &mut px);
            let now = s.flakes().len();
            assert!(now <= last, "a flake came after stop");
            last = now;
            if s.finished() {
                settled_at = Some(n);
                break;
            }
        }
        let n = settled_at.expect("never settled");
        assert!(n > 60, "settled at once ({n} frames)");
        assert!(px.chunks_exact(4).all(|p| p[3] == 0), "flakes left on the canvas");
    }

    #[test]
    fn resume_mid_settle() {
        let mut s = Snow::new(1280, 800, 50, Shape::Flakes, 100, 1000, 7);
        let mut t = 0.0;
        for _ in 0..60 {
            t += 16.7;
            s.step(t, None);
        }
        s.stop();
        for _ in 0..600 {
            t += 16.7;
            s.step(t, None);
        }
        let thinned = s.flakes().len();
        assert!(thinned < 100, "{thinned}");
        s.resume();
        assert!(!s.finished());
        s.step(t + 16.7, None);
        assert_eq!(s.flakes().len(), 100);
    }

    #[test]
    fn big_flakes_wrap_further_out() {
        let mut s = Snow::new(1280, 800, 100, Shape::Flakes, 300, 1000, 5);
        let mut t = 0.0;
        let mut beyond = false;
        for _ in 0..2000 {
            t += 16.7;
            s.step(t, None);
            let (w, _) = s.virtual_size();
            beyond |= s.flakes().iter().any(|f| f.x < -11.0 || f.x > w + 11.0);
        }
        let (w, h) = s.virtual_size();
        for f in s.flakes().iter().filter(|f| !f.entering) {
            assert!(f.x >= -31.0 && f.x <= w + 31.0, "x {}", f.x);
            assert!(f.y >= -46.0 && f.y <= h + 31.0, "y {}", f.y);
        }
        assert!(beyond);
    }

    #[test]
    fn redraw_erases_and_reports_both() {
        let (w, h) = (640u32, 400u32);
        let mut s = Snow::new(w, h, 30, Shape::Flakes, 100, 1000, 9);
        let mut px = vec![0u8; (w * h * 4) as usize];
        let warm = warm_up(&mut s, 20.0);
        let mut damage = Vec::new();
        {
            let mut c = Canvas { pixels: &mut px, width: w, height: h, stride: w as usize * 4, background: None };
            s.draw(&mut c, true, &mut damage);
        }
        let first = damage.clone();
        assert!(!first.is_empty());
        let mut t = warm;
        for _ in 0..30 {
            t += 33.0;
            s.step(t, None);
        }
        damage.clear();
        {
            let mut c = Canvas { pixels: &mut px, width: w, height: h, stride: w as usize * 4, background: None };
            s.draw(&mut c, false, &mut damage);
        }
        // Every old rectangle is reported again (erased) before the new ones.
        assert_eq!(&damage[..first.len()], &first[..]);
        // Nothing is left outside the new flakes.
        let new = &damage[first.len()..];
        for y in 0..h as i32 {
            for x in 0..w as i32 {
                let inside = new.iter().any(|r| x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height);
                if !inside {
                    assert_eq!(px[((y as u32 * w + x as u32) * 4 + 3) as usize], 0, "stray pixel at {x},{y}");
                }
            }
        }
    }
}
