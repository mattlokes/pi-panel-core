//! A little snow plough that drives along the bottom of the screen and
//! clears the snow bank (bank.rs decides when, and does the clearing).
//!
//! New, not from DeckScapes.  The truck is drawn once per run with
//! tiny-skia, facing its way, with its roof beacon on and off; a frame then
//! copies one of the two onto the canvas (canvas.rs), after erasing where it
//! was, as the snow does.  Snow thrown off the blade flies up as a few soft
//! dots.
//!
//! Everything here is in output pixels.

use tiny_skia::{
    Color, FillRule, GradientStop, Paint, PathBuilder, Pixmap, Point, RadialGradient,
    Rect as SkRect, SpreadMode, Stroke, Transform,
};

use crate::canvas::{Canvas, Rect};
use crate::image::{shrink, Image};
use crate::rng::Rng;
use crate::snow::draw_dot;

/// The sprite's design box, in units: 180 wide, 100 high, facing right,
/// wheels on the bottom.
const BOX_W: f32 = 180.0;
const BOX_H: f32 = 100.0;
/// Where the blade's front edge is, in units from the back.
const BLADE_FRONT: f32 = 178.0;
/// Beacon flashes per second.
const BEACON_HZ: f64 = 2.0;
/// Most snow dots in the air.
const SPRAY_MAX: usize = 40;

struct Dot {
    x: f32,
    y: f32,
    vx: f32,
    vy: f32,
    life: f32,
    total: f32,
    size: usize,
}

pub struct Plough {
    out_w: u32,
    out_h: u32,
    /// Sprite size.
    w: u32,
    h: u32,
    /// Beacon off and on, facing the way it drives.
    sprites: [Image; 2],
    /// Snow dots, small to large.
    dots: Vec<Image>,
    /// +1 left to right, -1 right to left.
    dir: f32,
    /// The sprite's left edge.
    x: f32,
    /// Pixels per second.
    speed: f32,
    previous: Option<f64>,
    elapsed: f64,
    spray: Vec<Dot>,
    /// Fractional dots owed to the spray.
    owed: f32,
    rng: Rng,
    /// Where the last paint put things: erased by the next.
    drawn: Vec<Rect>,
}

impl Plough {
    /// A run across an `out_w` x `out_h` output by a plough `height` pixels
    /// high, taking about `cross_s` seconds to cross the screen.
    pub fn new(out_w: u32, out_h: u32, height: u32, left_to_right: bool, cross_s: f32, seed: u64) -> Plough {
        let h = height.clamp(8, out_h.max(8));
        let w = ((h as f32) * BOX_W / BOX_H).round() as u32;
        let dir = if left_to_right { 1.0 } else { -1.0 };
        let sprites = [
            Image::from_pixmap(draw_plough(w, h, dir < 0.0, false)),
            Image::from_pixmap(draw_plough(w, h, dir < 0.0, true)),
        ];
        let big = draw_dot(64);
        let dots = [0.06f32, 0.09, 0.12]
            .iter()
            .map(|k| Image::from_pixmap(shrink(&big, ((h as f32 * k).round() as u32).max(2))))
            .collect();
        // From just off one side until just off the other.
        let x = if dir > 0.0 { -(w as f32) } else { out_w as f32 };
        let speed = (out_w as f32 + w as f32) / cross_s.max(1.0);
        Plough {
            out_w,
            out_h,
            w,
            h,
            sprites,
            dots,
            dir,
            x,
            speed,
            previous: None,
            elapsed: 0.0,
            spray: Vec::new(),
            owed: 0.0,
            rng: Rng::new(seed),
            drawn: Vec::new(),
        }
    }

    pub fn left_to_right(&self) -> bool {
        self.dir > 0.0
    }

    /// The blade's front edge, output x.
    pub fn blade_x(&self) -> f32 {
        let k = self.w as f32 / BOX_W;
        if self.dir > 0.0 {
            self.x + BLADE_FRONT * k
        } else {
            self.x + (BOX_W - BLADE_FRONT) * k
        }
    }

    /// Driven off the far side, and the last snow it threw has landed.
    pub fn gone(&self) -> bool {
        let off = if self.dir > 0.0 { self.x >= self.out_w as f32 } else { self.x + self.w as f32 <= 0.0 };
        off && self.spray.is_empty()
    }

    /// Gone, and erased from the canvas.
    pub fn done(&self) -> bool {
        self.gone() && self.drawn.is_empty()
    }

    /// Forget the last frame time (after a pause).
    pub fn pause(&mut self) {
        self.previous = None;
    }

    /// Advance to `now` (ms).  `depth` is how deep (output pixels) the snow
    /// is just ahead of the blade: the deeper, the more it throws.
    pub fn step(&mut self, now: f64, depth: f32) {
        let dt = match self.previous {
            Some(p) => ((now - p) / 1000.0).clamp(0.0, 0.05) as f32,
            None => 0.016,
        };
        self.previous = Some(now);
        self.elapsed += dt as f64;
        self.x += self.dir * self.speed * dt;

        // Snow flies up and forward off the blade, more the deeper it is.
        let h = self.h as f32;
        let blade = self.blade_x();
        if depth > 0.5 && blade >= 0.0 && blade <= self.out_w as f32 {
            self.owed += 70.0 * (depth / h).min(1.0) * dt;
            while self.owed >= 1.0 && self.spray.len() < SPRAY_MAX {
                self.owed -= 1.0;
                let r = &mut self.rng;
                let total = 0.5 + r.f() * 0.6;
                self.spray.push(Dot {
                    x: blade,
                    y: self.out_h as f32 - depth * (0.4 + 0.6 * r.f()),
                    vx: self.dir * (self.speed * 0.8 + r.f() * h * 1.5),
                    vy: -(h * (1.2 + r.f() * 1.8)),
                    life: total,
                    total,
                    size: r.below(3) as usize,
                });
            }
            self.owed = self.owed.min(1.0);
        }
        let gravity = h * 9.0;
        let floor = self.out_h as f32;
        for d in &mut self.spray {
            d.vy += gravity * dt;
            d.x += d.vx * dt;
            d.y += d.vy * dt;
            d.life -= dt;
        }
        self.spray.retain(|d| d.life > 0.0 && d.y < floor);
    }

    /// Erase what the last paint drew.  `fresh` = the canvas is blank.
    pub fn erase(&mut self, canvas: &mut Canvas, fresh: bool, damage: &mut Vec<Rect>) {
        if fresh {
            self.drawn.clear();
        }
        for r in self.drawn.drain(..) {
            let r = canvas.clear(r);
            if !r.is_empty() {
                damage.push(r);
            }
        }
    }

    /// Draw the plough and its spray where they are now.
    pub fn paint(&mut self, canvas: &mut Canvas, damage: &mut Vec<Rect>) {
        let beacon = (self.elapsed * BEACON_HZ).fract() < 0.5;
        let sprite = &self.sprites[beacon as usize];
        let y = self.out_h as i32 - self.h as i32;
        let r = canvas.blit(sprite, self.x.round() as i32, y, 1.0);
        if !r.is_empty() {
            self.drawn.push(r);
            damage.push(r);
        }
        for d in &self.spray {
            let img = &self.dots[d.size];
            let half = img.width as f32 / 2.0;
            let alpha = (d.life / d.total).clamp(0.0, 1.0) * 0.9;
            let r = canvas.blit(img, (d.x - half).round() as i32, (d.y - half).round() as i32, alpha);
            if !r.is_empty() {
                self.drawn.push(r);
                damage.push(r);
            }
        }
    }
}

fn rgb(c: u32) -> Color {
    Color::from_rgba8((c >> 16) as u8, (c >> 8) as u8, c as u8, 255)
}

fn fill(pm: &mut Pixmap, pb: PathBuilder, color: Color, ts: Transform) {
    if let Some(path) = pb.finish() {
        let mut paint = Paint::default();
        paint.set_color(color);
        paint.anti_alias = true;
        pm.fill_path(&path, &paint, FillRule::Winding, ts, None);
    }
}

fn poly(points: &[(f32, f32)]) -> PathBuilder {
    let mut pb = PathBuilder::new();
    pb.move_to(points[0].0, points[0].1);
    for &(x, y) in &points[1..] {
        pb.line_to(x, y);
    }
    pb.close();
    pb
}

fn rect(x0: f32, y0: f32, x1: f32, y1: f32) -> PathBuilder {
    poly(&[(x0, y0), (x1, y0), (x1, y1), (x0, y1)])
}

fn circle(cx: f32, cy: f32, r: f32) -> PathBuilder {
    let mut pb = PathBuilder::new();
    if let Some(rc) = SkRect::from_xywh(cx - r, cy - r, 2.0 * r, 2.0 * r) {
        pb.push_oval(rc);
    }
    pb
}

/// The plough truck in a `w` x `h` pixmap: an orange truck with a grey blade
/// at the front and an amber beacon on the cab, facing right (or left when
/// `mirror`).
pub fn draw_plough(w: u32, h: u32, mirror: bool, beacon_on: bool) -> Pixmap {
    let mut pm = Pixmap::new(w.max(1), h.max(1)).unwrap();
    let (sx, sy) = (w as f32 / BOX_W, h as f32 / BOX_H);
    let ts = if mirror {
        Transform::from_row(-sx, 0.0, 0.0, sy, w as f32, 0.0)
    } else {
        Transform::from_row(sx, 0.0, 0.0, sy, 0.0, 0.0)
    };

    // The beacon's glow first, behind everything.
    if beacon_on {
        if let Some(shader) = RadialGradient::new(
            Point::from_xy(113.0, 19.0),
            Point::from_xy(113.0, 19.0),
            18.0,
            vec![
                GradientStop::new(0.0, Color::from_rgba8(255, 200, 40, 170)),
                GradientStop::new(1.0, Color::from_rgba8(255, 170, 0, 0)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        ) {
            let paint = Paint { shader, anti_alias: true, ..Paint::default() };
            if let Some(r) = SkRect::from_xywh(95.0, 1.0, 36.0, 36.0) {
                pm.fill_rect(r, &paint, ts, None);
            }
        }
    }

    // Chassis, and the arm out to the blade.
    fill(&mut pm, rect(26.0, 64.0, 152.0, 80.0), rgb(0x2b2f33), ts);
    fill(&mut pm, rect(146.0, 68.0, 162.0, 76.0), rgb(0x3a3f44), ts);
    // The body: a tipper bed behind the cab.
    fill(&mut pm, poly(&[(18.0, 42.0), (92.0, 42.0), (92.0, 68.0), (22.0, 68.0)]), rgb(0xe8731c), ts);
    fill(&mut pm, rect(18.0, 42.0, 92.0, 47.0), rgb(0xf6a04a), ts);
    // Hazard stripes along the bed.
    for i in 0..5 {
        let x = 26.0 + i as f32 * 13.0;
        fill(&mut pm, poly(&[(x, 58.0), (x + 6.0, 58.0), (x + 2.0, 64.0), (x - 4.0, 64.0)]), rgb(0x2b2f33), ts);
    }
    // The cab, its window and a headlight.
    fill(&mut pm, poly(&[(94.0, 68.0), (94.0, 24.0), (128.0, 24.0), (142.0, 44.0), (150.0, 46.0), (150.0, 68.0)]), rgb(0xf08a24), ts);
    fill(&mut pm, poly(&[(100.0, 30.0), (125.0, 30.0), (136.0, 45.0), (100.0, 45.0)]), rgb(0xbfe3ff), ts);
    fill(&mut pm, rect(144.0, 50.0, 150.0, 56.0), rgb(0xfff4c2), ts);
    // The beacon.
    fill(&mut pm, rect(108.0, 16.0, 118.0, 24.0), rgb(if beacon_on { 0xffc21a } else { 0x9a6a10 }), ts);
    // Wheels.
    for cx in [50.0, 124.0] {
        fill(&mut pm, circle(cx, 86.0, 14.0), rgb(0x1c1f22), ts);
        fill(&mut pm, circle(cx, 86.0, 6.0), rgb(0x8d959c), ts);
    }
    // The blade: a curved steel plate down to the ground, with a dark edge.
    let mut blade = PathBuilder::new();
    blade.move_to(158.0, 48.0);
    blade.quad_to(174.0, 50.0, 170.0, 60.0);
    blade.quad_to(BLADE_FRONT, 80.0, BLADE_FRONT, 99.0);
    blade.line_to(156.0, 99.0);
    blade.quad_to(164.0, 74.0, 158.0, 48.0);
    blade.close();
    fill(&mut pm, blade, rgb(0xa7b1ba), ts);
    let mut edge = PathBuilder::new();
    edge.move_to(158.0, 48.0);
    edge.quad_to(164.0, 74.0, 156.0, 99.0);
    if let Some(path) = edge.finish() {
        let mut paint = Paint::default();
        paint.set_color(rgb(0x5c656d));
        paint.anti_alias = true;
        pm.stroke_path(&path, &paint, &Stroke { width: 2.5, ..Stroke::default() }, ts, None);
    }
    pm
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(p: &mut Plough, depth: f32) -> (usize, Vec<f32>) {
        let mut t = 0.0;
        let mut steps = 0;
        let mut blades = Vec::new();
        while !p.gone() {
            t += 16.7;
            p.step(t, depth);
            blades.push(p.blade_x());
            steps += 1;
            assert!(steps < 60 * 60, "never leaves");
        }
        (steps, blades)
    }

    #[test]
    fn crosses_in_its_time_one_way() {
        for (seed, ltr) in [(1, true), (2, false)] {
            let mut p = Plough::new(1920, 1080, 80, ltr, 12.0, seed);
            assert_eq!(p.left_to_right(), ltr);
            let (steps, blades) = run(&mut p, 0.0);
            let secs = steps as f32 / 60.0;
            assert!((11.0..14.0).contains(&secs), "{secs} s");
            for w in blades.windows(2) {
                assert!(if ltr { w[1] >= w[0] } else { w[1] <= w[0] });
            }
            if ltr {
                assert!(blades[0] < 10.0 && *blades.last().unwrap() > 1920.0);
            } else {
                assert!(blades[0] > 1910.0 && *blades.last().unwrap() < 0.0);
            }
        }
    }

    #[test]
    fn throws_snow_only_when_there_is_some() {
        let mut p = Plough::new(1280, 720, 60, true, 10.0, 3);
        let mut t = 0.0;
        for _ in 0..120 {
            t += 16.7;
            p.step(t, 0.0);
        }
        assert!(p.spray.is_empty());
        for _ in 0..60 {
            t += 16.7;
            p.step(t, 40.0);
        }
        assert!(!p.spray.is_empty());
        assert!(p.spray.len() <= SPRAY_MAX);
    }

    #[test]
    fn paints_then_erases_itself() {
        let (w, h) = (640u32, 360u32);
        let mut px = vec![0u8; (w * h * 4) as usize];
        let mut p = Plough::new(w, h, 40, false, 6.0, 4);
        let mut t = 0.0;
        let mut damage = Vec::new();
        let mut painted = false;
        loop {
            t += 16.7;
            p.step(t, 20.0);
            let mut c = Canvas { pixels: &mut px, width: w, height: h, stride: w as usize * 4, background: None };
            p.erase(&mut c, false, &mut damage);
            if p.gone() {
                break;
            }
            p.paint(&mut c, &mut damage);
            painted |= px.chunks_exact(4).any(|q| q[3] > 0);
        }
        assert!(painted);
        assert!(p.done());
        assert!(px.chunks_exact(4).all(|q| q[3] == 0), "left on the canvas");
    }

    #[test]
    fn sprites_face_their_way() {
        let right = draw_plough(180, 100, false, true);
        let left = draw_plough(180, 100, true, true);
        assert!(right.pixels().iter().any(|p| p.alpha() > 0));
        // Mirror images: the blade's foot is at the far right, or far left.
        let at = |pm: &Pixmap, x: u32| pm.pixel(x, 98).unwrap().alpha();
        assert!(at(&right, 175) > 0 && at(&right, 4) == 0);
        assert!(at(&left, 4) > 0 && at(&left, 175) == 0);
    }
}
