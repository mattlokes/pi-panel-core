//! Snow piling up along the bottom of the screen.
//!
//! New, not a port: DeckScapes' accumulation (accumulation.ts) builds snow
//! caps on Steam's game covers, which a panel has no equivalent of.  The
//! look borrows its snowbank gradient (accumulationRenderer.ts, commit
//! 223fafd, Copyright (c) 2026 MrKingJayDee, BSD-3-Clause: see
//! LICENSE.DeckScapes).
//!
//! The bank is a height map in the snow's virtual pixels (snow.rs).  Each
//! flake that reaches it adds its area there and starts again at the top;
//! a relaxation pass keeps slopes at an angle of repose.  A fixed drift
//! profile along the screen makes some places gather more and stand higher
//! (up to max_height), so it builds into rolling mounds, not a slab.  Heavy
//! snow fills it in about twenty minutes; it melts away over two once it
//! stops snowing.  It is drawn at most five times a second, and only when
//! it has changed.
//!
//! With the plough on (bank.plough), a snow plough (plough.rs) comes along
//! a little while after the bank fills and clears it as it drives across,
//! and switching the bank off sends it out to clear the bank away rather than
//! the bank vanishing.  The cleared edge is redrawn at the bank's own pace;
//! the lag stays hidden under the plough's body, behind the blade.

use tiny_skia::{
    Color, FillRule, GradientStop, LinearGradient, Paint, PathBuilder, Pixmap, Point, SpreadMode,
    Stroke, Transform,
};

use crate::image::{Image, Node};
use crate::plough::Plough;
use crate::rng::Rng;
use crate::snow::{deck_scale, Ground};

/// Column width, virtual pixels.
const COL: f32 = 4.0;
/// Steepest slope between neighbouring columns (rise per COL).
const REPOSE: f32 = 0.55 * COL;
/// How much snow a landed flake leaves, per unit of its area.
const DEPOSIT: f32 = 0.3;
/// Seconds for a full bank to melt.
const MELT_S: f32 = 120.0;
/// Redraw interval while changing, ms.
const FRAME_MS: f64 = 200.0;
/// A change smaller than this (output pixels) waits for the next one.
const REDRAW_PX: f32 = 0.5;
/// How full the bank is (of every column at its cap) when the plough comes.
const FULL: f32 = 0.9;
/// The plough comes this long after the bank fills, ms: some, at random.
const PLOUGH_WAIT_MS: (f64, f64) = (5_000.0, 30_000.0);
/// Seconds the plough takes to cross the screen: some, at random.
const PLOUGH_CROSS_S: (f32, f32) = (10.0, 14.0);

/// DeckScapes' snowbank gradient, top to bottom.
const GRADIENT: [(f32, u32); 4] = [(0.0, 0xffffff), (0.4, 0xf7fbff), (0.75, 0xdceaf6), (1.0, 0xadc7de)];

pub struct Bank {
    out_w: u32,
    out_h: u32,
    scale: f32,
    vh: f32,
    /// Most height, virtual pixels.
    max_h: f32,
    heights: Vec<f32>,
    /// Each column's share of max_h, 0.45-1: the drifts.
    profile: Vec<f32>,
    /// Heights as last drawn.
    drawn: Vec<f32>,
    previous: Option<f64>,
    last_draw: f64,
    image: Option<Image>,
    /// bank.plough: a plough clears the bank when full, or switched off.
    plough_on: bool,
    plough: Option<Plough>,
    /// The blade's column as of the last tick: cleared up to there.
    blade_col: Option<isize>,
    /// When the plough sets off for a full bank, ms.
    due: Option<f64>,
    /// Switched off: the plough is clearing it away.
    retiring: bool,
    rng: Rng,
}

impl Bank {
    /// `max_height`: percent of the output's height.
    pub fn new(out_w: u32, out_h: u32, max_height: u32, seed: u64) -> Bank {
        let scale = deck_scale(out_w, out_h);
        let vw = out_w as f32 / scale;
        let vh = out_h as f32 / scale;
        let cols = (vw / COL).ceil() as usize + 1;
        // Slow waves of three lengths (a screen, a third, a tenth of one),
        // higher towards the corners, where snow drifts against the frame.
        let profile = (0..cols)
            .map(|i| {
                let u = i as f32 / (cols - 1).max(1) as f32;
                let tau = std::f32::consts::TAU;
                let wave = 0.55 * (u * tau * 1.3 + 0.7).sin()
                    + 0.3 * (u * tau * 3.1 + 2.1).sin()
                    + 0.15 * (u * tau * 9.7 + 4.4).sin();
                let corners = 0.25 * ((2.0 * u - 1.0).abs().powi(6));
                (0.72 + 0.23 * wave + corners).clamp(0.45, 1.0)
            })
            .collect();
        Bank {
            out_w,
            out_h,
            scale,
            vh,
            max_h: vh * max_height as f32 / 100.0,
            heights: vec![0.0; cols],
            profile,
            drawn: vec![0.0; cols],
            previous: None,
            last_draw: f64::NEG_INFINITY,
            image: None,
            plough_on: false,
            plough: None,
            blade_col: None,
            due: None,
            retiring: false,
            rng: Rng::new(seed),
        }
    }

    /// bank.plough.  Switched off, a plough already out finishes its run.
    pub fn set_plough(&mut self, on: bool) {
        self.plough_on = on;
        if !on {
            self.due = None;
        }
    }

    /// Switched off.  With the plough on and snow to clear, the plough
    /// clears it away first: true, keep the bank until `finished`.  Else
    /// false: drop it now.
    pub fn retire(&mut self) -> bool {
        if self.plough_on && !self.is_empty() {
            self.retiring = true;
            true
        } else {
            false
        }
    }

    /// Switched on again while the plough clears it away: it stays.
    pub fn unretire(&mut self) {
        self.retiring = false;
    }

    pub fn retiring(&self) -> bool {
        self.retiring
    }

    /// Retired and cleared away, the plough gone.
    pub fn finished(&self) -> bool {
        self.retiring && self.plough.is_none() && self.is_empty()
    }

    /// The plough, while it is out (on screen or still being erased).
    pub fn plough_mut(&mut self) -> Option<&mut Plough> {
        self.plough.as_mut()
    }

    pub fn plough_active(&self) -> bool {
        self.plough.is_some()
    }

    /// How full, of every column at its cap: 0-1.
    fn fullness(&self) -> f32 {
        let cap: f32 = self.profile.iter().map(|p| self.max_h * p).sum();
        if cap <= 0.0 {
            return 0.0;
        }
        self.heights.iter().sum::<f32>() / cap
    }

    /// Should a plough set off now?
    fn plough_wanted(&mut self, now: f64) -> bool {
        if self.retiring {
            return self.heights.iter().any(|&h| h > 0.0);
        }
        if !self.plough_on || self.fullness() < FULL {
            self.due = None;
            return false;
        }
        let due = match self.due {
            Some(d) => d,
            None => {
                let (lo, hi) = PLOUGH_WAIT_MS;
                let d = now + lo + self.rng.f() as f64 * (hi - lo);
                self.due = Some(d);
                d
            }
        };
        now >= due
    }

    fn start_plough(&mut self) {
        // A little taller than the deepest the bank gets, so its blade
        // covers it; never tiny.
        let deepest = self.max_h * self.scale;
        let height = (deepest * 1.2).max(self.out_h as f32 * 0.06).round() as u32;
        let ltr = self.rng.f() < 0.5;
        let (lo, hi) = PLOUGH_CROSS_S;
        let cross = lo + self.rng.f() * (hi - lo);
        let seed = (self.rng.f() as f64 * 4294967296.0) as u64;
        self.plough = Some(Plough::new(self.out_w, self.out_h, height, ltr, cross, seed));
        self.blade_col = None;
        self.due = None;
    }

    /// Drive the plough on, clearing every column its blade has passed.
    /// Returns the column boundary relaxation mustn't cross (between the
    /// cleared side and the snow ahead): snow doesn't slide past the blade.
    fn plough_on_to(&mut self, now: f64) -> Option<usize> {
        let p = self.plough.as_mut()?;
        let n = self.heights.len() as isize;
        // The blade's column: the last one passed, on its way.
        let col = |p: &Plough, scale: f32| {
            let v = p.blade_x() / scale / COL;
            if p.left_to_right() { v.floor() as isize } else { v.ceil() as isize }
        };
        let ltr = p.left_to_right();
        let ahead = (col(p, self.scale) + if ltr { 1 } else { -1 }).clamp(0, n - 1) as usize;
        let depth = self.heights[ahead] * self.scale;
        p.step(now, depth);
        let to = col(p, self.scale);
        let from = self.blade_col.unwrap_or(if ltr { -1 } else { n });
        let (lo, hi) = if ltr { (from + 1, to) } else { (to, from - 1) };
        for i in lo.max(0)..=hi.min(n - 1) {
            self.heights[i as usize] = 0.0;
        }
        self.blade_col = Some(to);
        // Between `to` and the column ahead.
        let edge = if ltr { to + 1 } else { to };
        (edge > 0 && edge < n).then_some(edge as usize)
    }

    pub fn set_max_height(&mut self, max_height: u32) {
        self.max_h = self.vh * max_height as f32 / 100.0;
        for (h, p) in self.heights.iter_mut().zip(&self.profile) {
            *h = h.min(self.max_h * p);
        }
    }

    pub fn pause(&mut self) {
        self.previous = None;
        if let Some(p) = self.plough.as_mut() {
            p.pause();
        }
    }

    pub fn is_empty(&self) -> bool {
        self.heights.iter().all(|&h| h <= 0.0) && self.image.is_none()
    }

    fn height_at(&self, x: f32) -> f32 {
        let p = (x / COL).clamp(0.0, (self.heights.len() - 1) as f32);
        let i = (p.floor() as usize).min(self.heights.len() - 2);
        let t = p - i as f32;
        self.heights[i] * (1.0 - t) + self.heights[i + 1] * t
    }

    /// Spread slopes steeper than REPOSE to the neighbours, both ways, but
    /// not between columns `barrier - 1` and `barrier` (the plough's blade).
    fn relax(&mut self, barrier: Option<usize>) {
        let n = self.heights.len();
        let open = |i: usize| barrier != Some(i + 1);
        for _ in 0..2 {
            for i in (0..n - 1).filter(|&i| open(i)) {
                let d = self.heights[i] - self.heights[i + 1];
                if d.abs() > REPOSE {
                    let m = (d.abs() - REPOSE) / 2.0 * d.signum();
                    self.heights[i] -= m;
                    self.heights[i + 1] += m;
                }
            }
            for i in (0..n - 1).rev().filter(|&i| open(i)) {
                let d = self.heights[i + 1] - self.heights[i];
                if d.abs() > REPOSE {
                    let m = (d.abs() - REPOSE) / 2.0 * d.signum();
                    self.heights[i + 1] -= m;
                    self.heights[i] += m;
                }
            }
        }
        for (h, p) in self.heights.iter_mut().zip(&self.profile) {
            *h = h.clamp(0.0, self.max_h * p);
        }
    }

    /// Advance to `now` (ms); `snowing` = snow is falling.  Returns ms until
    /// it wants the next tick, or None when there is nothing to do.
    pub fn tick(&mut self, now: f64, snowing: bool) -> Option<f64> {
        let dt = match self.previous {
            Some(p) => ((now - p) / 1000.0).clamp(0.0, 0.5) as f32,
            None => 0.0,
        };
        self.previous = Some(now);
        // A plough done with its run and erased: gone.
        if self.plough.as_ref().is_some_and(Plough::done) {
            self.plough = None;
        }
        if self.plough.is_none() && self.plough_wanted(now) {
            self.start_plough();
        }
        if !snowing {
            let melt = self.max_h / MELT_S * dt;
            for h in &mut self.heights {
                *h = (*h - melt).max(0.0);
            }
        }
        let barrier = self.plough_on_to(now);
        self.relax(barrier);

        let moved = self
            .heights
            .iter()
            .zip(&self.drawn)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max)
            * self.scale;
        let pending = moved > REDRAW_PX || (moved > 0.0 && !snowing);
        if pending && now - self.last_draw >= FRAME_MS - 1.0 {
            self.redraw();
            self.last_draw = now;
        }
        if self.plough.is_some() {
            // Out driving: every frame.
            Some(0.0)
        } else if snowing || !self.heights.iter().all(|&h| h <= 0.0) || pending {
            Some((self.last_draw + FRAME_MS - now).max(1.0))
        } else {
            None
        }
    }

    fn redraw(&mut self) {
        self.drawn.clone_from(&self.heights);
        let top = self.heights.iter().cloned().fold(0.0f32, f32::max);
        if top * self.scale < 0.5 {
            self.image = None;
            return;
        }
        // An image just deep enough for the bank, at the bottom.
        let s = self.scale;
        let img_h = ((top * s).ceil() as u32 + 3).min(self.out_h);
        let Some(mut pm) = Pixmap::new(self.out_w, img_h) else { return };
        let base = img_h as f32;
        let surface: Vec<(f32, f32)> = self
            .heights
            .iter()
            .enumerate()
            .map(|(i, &h)| ((i as f32 * COL * s).min(self.out_w as f32), base - h * s))
            .collect();

        // The surface as a smooth curve through the column tops' midpoints.
        let mut edge = PathBuilder::new();
        edge.move_to(surface[0].0, surface[0].1);
        for w in surface.windows(2) {
            let mid = ((w[0].0 + w[1].0) / 2.0, (w[0].1 + w[1].1) / 2.0);
            edge.quad_to(w[0].0, w[0].1, mid.0, mid.1);
        }
        let last = *surface.last().unwrap();
        edge.line_to(last.0, last.1);
        let mut body = edge.clone();
        body.line_to(self.out_w as f32, base);
        body.line_to(0.0, base);
        body.close();

        let stops = GRADIENT
            .iter()
            .map(|&(p, c)| {
                GradientStop::new(p, Color::from_rgba8((c >> 16) as u8, (c >> 8) as u8, c as u8, 255))
            })
            .collect();
        if let (Some(body), Some(shader)) = (
            body.finish(),
            LinearGradient::new(
                Point::from_xy(0.0, base - top * s),
                Point::from_xy(0.0, base),
                stops,
                SpreadMode::Pad,
                Transform::identity(),
            ),
        ) {
            let paint = Paint { shader, anti_alias: true, ..Paint::default() };
            pm.fill_path(&body, &paint, FillRule::Winding, Transform::identity(), None);
        }
        // A soft blue shadow under a bright rim.
        if let Some(edge) = edge.finish() {
            let mut paint = Paint::default();
            paint.anti_alias = true;
            paint.set_color(Color::from_rgba8(0xb8, 0xcf, 0xe2, 110));
            let shadow = Stroke { width: 2.5 * s.max(1.0), ..Stroke::default() };
            pm.stroke_path(&edge, &paint, &shadow, Transform::from_translate(0.0, 2.0 * s), None);
            paint.set_color(Color::from_rgba8(255, 255, 255, 230));
            let rim = Stroke { width: 1.2 * s.max(1.0), ..Stroke::default() };
            pm.stroke_path(&edge, &paint, &rim, Transform::identity(), None);
        }
        self.image = Some(Image::from_pixmap(pm));
    }

    pub fn images(&self) -> &[Image] {
        self.image.as_slice()
    }

    pub fn nodes(&self, base: u32, out: &mut Vec<Node>) {
        if let Some(img) = &self.image {
            out.push(Node {
                image: base,
                x: 0,
                y: (self.out_h - img.height) as i32,
                width: 0,
                height: 0,
                opacity: 1.0,
            });
        }
    }
}

impl Ground for Bank {
    fn surface(&self, x: f32) -> f32 {
        self.vh - self.height_at(x)
    }

    fn land(&mut self, x: f32, radius: f32) {
        let area = std::f32::consts::PI * radius * radius * DEPOSIT;
        // Spread over the column and its neighbours, more in the middle.
        let c = (x / COL).round() as isize;
        let share = [(c - 1, 0.25), (c, 0.5), (c + 1, 0.25)];
        for (i, k) in share {
            let Ok(i) = usize::try_from(i) else { continue };
            if i < self.heights.len() {
                // Drifts gather more.
                let p = self.profile[i];
                self.heights[i] = (self.heights[i] + area * k * p * p / COL).min(self.max_h * p);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn piles_up_to_the_cap_and_keeps_its_slopes() {
        // Snow landing on one spot a little at a time, as it does, relaxed
        // every tick.
        let mut b = Bank::new(1280, 800, 5, 1);
        let mut t = 0.0;
        for _ in 0..4_000 {
            for _ in 0..20 {
                b.land(640.0, 2.0);
            }
            b.tick(t, true);
            t += 33.0;
        }
        let top = b.heights.iter().cloned().fold(0.0f32, f32::max);
        assert!(top <= 40.0 + 0.01, "capped at 5% of 800: {top}");
        // Full where it landed: as high as the drift profile lets it.
        let cap = 40.0 * b.profile[160];
        assert!((b.heights[160] - cap).abs() < 0.05, "{} of {cap}", b.heights[160]);
        for w in b.heights.windows(2) {
            assert!((w[0] - w[1]).abs() <= REPOSE + 0.01);
        }
    }

    #[test]
    fn draws_at_the_bottom_then_melts_away() {
        let mut b = Bank::new(640, 400, 6, 1);
        for i in 0..4000 {
            b.land((i * 7 % 640) as f32, 2.5);
        }
        assert!(b.tick(0.0, true).is_some());
        let mut nodes = Vec::new();
        b.nodes(0, &mut nodes);
        assert_eq!(nodes.len(), 1);
        let img = &b.images()[0];
        assert_eq!(nodes[0].y as u32 + img.height, 400);
        assert!(!img.is_clear());

        // No more snow: gone within MELT_S.
        let mut t = 0.0;
        while b.tick(t, false).is_some() {
            t += 100.0;
            assert!(t < (MELT_S as f64 + 10.0) * 1000.0, "never melts");
        }
        assert!(b.is_empty());
    }

    /// A bank filled to its caps.
    fn full_bank(plough: bool) -> Bank {
        let mut b = Bank::new(1280, 720, 6, 5);
        b.set_plough(plough);
        for (h, p) in b.heights.iter_mut().zip(&b.profile) {
            *h = b.max_h * p;
        }
        b
    }

    /// Tick while snowing (nothing landing) until the plough has been and
    /// gone, or `limit_s`.  Returns the seconds when it set off, if it did.
    fn until_ploughed(b: &mut Bank, limit_s: f64) -> Option<f64> {
        let mut t = 0.0;
        let mut set_off = None;
        while t < limit_s * 1000.0 {
            b.tick(t, true);
            if b.plough_active() && set_off.is_none() {
                set_off = Some(t / 1000.0);
            }
            if set_off.is_some() && !b.plough_active() {
                break;
            }
            // The canvas erasing it, as the engine does each frame.
            if let Some(p) = b.plough_mut() {
                if p.gone() {
                    let mut px = vec![0u8; 1280 * 720 * 4];
                    let mut c = crate::canvas::Canvas {
                        pixels: &mut px, width: 1280, height: 720, stride: 1280 * 4, background: None,
                    };
                    p.erase(&mut c, false, &mut Vec::new());
                }
            }
            t += 16.7;
        }
        set_off
    }

    #[test]
    fn a_full_bank_gets_ploughed() {
        let mut b = full_bank(true);
        assert!(b.fullness() > 0.99);
        let set_off = until_ploughed(&mut b, 60.0).expect("no plough came");
        let (lo, hi) = PLOUGH_WAIT_MS;
        assert!(set_off >= lo / 1000.0 - 0.1 && set_off <= hi / 1000.0 + 0.1, "{set_off} s");
        assert!(b.heights.iter().all(|&h| h == 0.0), "not cleared");
        assert!(!b.retiring());
    }

    #[test]
    fn without_the_plough_it_stays_full() {
        let mut b = full_bank(false);
        assert!(until_ploughed(&mut b, 40.0).is_none());
        assert!(b.fullness() > 0.99);
    }

    #[test]
    fn snow_ahead_of_the_blade_stays_put() {
        let mut b = full_bank(true);
        b.start_plough();
        let mut t = 0.0;
        // Halfway across.
        for _ in 0..(6 * 60) {
            b.tick(t, true);
            t += 16.7;
        }
        let p = b.plough.as_ref().unwrap();
        let at = (p.blade_x() / b.scale / COL) as usize;
        let ltr = p.left_to_right();
        let n = b.heights.len();
        let (behind, ahead): (Vec<usize>, Vec<usize>) = if ltr {
            ((0..at.saturating_sub(1)).collect(), (at + 2..n).collect())
        } else {
            ((at + 2..n).collect(), (0..at.saturating_sub(1)).collect())
        };
        assert!(behind.iter().all(|&i| b.heights[i] == 0.0));
        assert!(ahead.iter().all(|&i| (b.heights[i] - b.max_h * b.profile[i]).abs() < 0.01));
    }

    #[test]
    fn switched_off_it_is_ploughed_away() {
        // Plough off, or nothing to clear: drop it at once.
        assert!(!full_bank(false).retire());
        let mut empty = Bank::new(1280, 720, 6, 5);
        empty.set_plough(true);
        assert!(!empty.retire());

        let mut b = full_bank(true);
        assert!(b.retire());
        assert!(!b.finished());
        let set_off = until_ploughed(&mut b, 60.0).expect("no plough came");
        assert!(set_off < 0.1, "waited {set_off} s");
        let mut t = 60_000.0;
        while !b.finished() {
            b.tick(t, true);
            t += 16.7;
            assert!(t < 70_000.0, "never finished");
        }
    }

    #[test]
    fn flakes_land_on_the_surface() {
        let mut b = Bank::new(1280, 800, 10, 1);
        assert_eq!(b.surface(100.0), 800.0);
        b.heights[25] = 20.0;
        assert_eq!(b.surface(100.0), 780.0);
        assert!(b.surface(102.0) > 780.0);
    }
}
