//! The canvas: an output-sized buffer that the compositor owns and shows as
//! one scene node, which the many-small-things effects (snow) draw into.
//!
//! A scene node per flake looked natural, but wlroots walks the whole scene
//! for every node that moves: hundreds of flakes made that most of a Pi 4's
//! frame.  On the canvas, a tick erases where the flakes were, draws where
//! they are, and reports just those rectangles as damage.  The node never
//! moves, so there is no walk; pixman then composites only the damage, and
//! the GPU renderer uploads only the damage (wlr_client_buffer_apply_damage).

use crate::image::Image;

/// A rectangle in output pixels.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub fn is_empty(&self) -> bool {
        self.width <= 0 || self.height <= 0
    }

    /// The part inside a `w` x `h` area.
    pub fn clip(&self, w: u32, h: u32) -> Rect {
        let x0 = self.x.max(0);
        let y0 = self.y.max(0);
        let x1 = (self.x + self.width).min(w as i32);
        let y1 = (self.y + self.height).min(h as i32);
        Rect { x: x0, y: y0, width: (x1 - x0).max(0), height: (y1 - y0).max(0) }
    }
}

/// Premultiplied ARGB8888 pixels (bytes B, G, R, A), borrowed from the
/// compositor for the length of one draw.
pub struct Canvas<'a> {
    pub pixels: &'a mut [u8],
    pub width: u32,
    pub height: u32,
    pub stride: usize,
    /// What lies under the moving things, from the top-left corner
    /// (premultiplied RGBA): the lights.  Transparent beyond it.
    pub background: Option<&'a tiny_skia::Pixmap>,
}

impl Canvas<'_> {
    /// Put a rectangle back to the background.  Returns the part that was
    /// on the canvas.
    pub fn clear(&mut self, r: Rect) -> Rect {
        let r = r.clip(self.width, self.height);
        if r.is_empty() {
            return r;
        }
        let row = r.width as usize * 4;
        let (bg, bg_w, bg_h) = match self.background {
            Some(b) => (b.data(), b.width() as i32, b.height() as i32),
            None => (&[][..], 0, 0),
        };
        for y in r.y..r.y + r.height {
            let o = y as usize * self.stride + r.x as usize * 4;
            let dst = &mut self.pixels[o..o + row];
            // The background's part of this row (it may end before r does).
            let n = if y < bg_h { (bg_w - r.x).clamp(0, r.width) as usize } else { 0 };
            if n > 0 {
                let s = ((y * bg_w + r.x) * 4) as usize;
                for (d, px) in dst[..n * 4].chunks_exact_mut(4).zip(bg[s..s + n * 4].chunks_exact(4)) {
                    d[0] = px[2];
                    d[1] = px[1];
                    d[2] = px[0];
                    d[3] = px[3];
                }
            }
            dst[n * 4..].fill(0);
        }
        r
    }

    /// Composite `img` at (x, y), its alpha scaled by `opacity` (Porter-Duff
    /// "over", premultiplied).  Returns the part that landed on the canvas.
    pub fn blit(&mut self, img: &Image, x: i32, y: i32, opacity: f32) -> Rect {
        let r = Rect { x, y, width: img.width as i32, height: img.height as i32 }
            .clip(self.width, self.height);
        if r.is_empty() {
            return r;
        }
        let k = (opacity.clamp(0.0, 1.0) * 256.0).round() as u32;
        let sx0 = (r.x - x) as usize;
        let sy0 = (r.y - y) as usize;
        let src_stride = img.width as usize * 4;
        for row in 0..r.height as usize {
            let so = (sy0 + row) * src_stride + sx0 * 4;
            let d0 = (r.y as usize + row) * self.stride + r.x as usize * 4;
            let src = &img.data[so..so + r.width as usize * 4];
            let dst = &mut self.pixels[d0..d0 + r.width as usize * 4];
            for (s, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
                let sa = (s[3] as u32 * k) >> 8;
                if sa == 0 {
                    continue;
                }
                let inv = 255 - sa;
                for c in 0..4 {
                    let sc = (s[c] as u32 * k) >> 8;
                    let dc = d[c] as u32 * inv;
                    // dc / 255, rounded
                    let dc = (dc + 128 + ((dc + 128) >> 8)) >> 8;
                    d[c] = (sc + dc).min(255) as u8;
                }
            }
        }
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::next_version;

    fn solid(w: u32, h: u32, px: [u8; 4]) -> Image {
        Image { width: w, height: h, data: px.repeat((w * h) as usize), version: next_version() }
    }

    #[test]
    fn blit_clips_and_composites() {
        let mut buf = vec![0u8; 10 * 10 * 4];
        let img = solid(4, 4, [200, 100, 50, 255]);
        let r = Canvas { pixels: &mut buf, width: 10, height: 10, stride: 40, background: None }.blit(&img, -2, 8, 1.0);
        assert_eq!(r, Rect { x: 0, y: 8, width: 2, height: 2 });
        assert_eq!(&buf[(9 * 10 + 1) * 4..(9 * 10 + 2) * 4], &[200, 100, 50, 255]);
        assert_eq!(&buf[(7 * 10) * 4..(7 * 10 + 1) * 4], &[0, 0, 0, 0]);
    }

    #[test]
    fn half_opacity_over_opaque() {
        let mut buf = [0, 0, 255, 255].repeat(4); // opaque red, 2x2
        Canvas { pixels: &mut buf, width: 2, height: 2, stride: 8, background: None }
            .blit(&solid(1, 1, [255, 255, 255, 255]), 0, 0, 0.5);
        // half white over red: B and G ~128, R and A 255
        assert!((buf[0] as i32 - 128).abs() <= 1, "{:?}", &buf[..4]);
        assert!((buf[1] as i32 - 128).abs() <= 1);
        assert_eq!(buf[2], 255);
        assert_eq!(buf[3], 255);
    }

    #[test]
    fn clear_clips() {
        let mut buf = vec![9u8; 4 * 4 * 4];
        let mut c = Canvas { pixels: &mut buf, width: 4, height: 4, stride: 16, background: None };
        assert_eq!(c.clear(Rect { x: 3, y: 3, width: 5, height: 5 }), Rect { x: 3, y: 3, width: 1, height: 1 });
        assert!(c.clear(Rect { x: 9, y: 0, width: 2, height: 2 }).is_empty());
        assert_eq!(&buf[60..64], &[0, 0, 0, 0]);
        assert_eq!(buf[56], 9);
    }

    #[test]
    fn clear_restores_the_background() {
        // A 3x1 red background (RGBA) over a 4x2 canvas.
        let mut bg = tiny_skia::Pixmap::new(3, 1).unwrap();
        bg.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
        let mut buf = vec![7u8; 4 * 2 * 4];
        let mut c = Canvas { pixels: &mut buf, width: 4, height: 2, stride: 16, background: Some(&bg) };
        c.clear(Rect { x: 1, y: 0, width: 3, height: 2 });
        assert_eq!(&buf[4..8], &[0, 0, 255, 255], "BGRA red");
        assert_eq!(&buf[12..16], &[0, 0, 0, 0], "past the background");
        assert_eq!(&buf[20..24], &[0, 0, 0, 0], "below it");
        assert_eq!(&buf[0..4], &[7, 7, 7, 7], "outside the rectangle");
    }
}

/// A damage rectangle costs the renderer per layer it crosses (pixman
/// composites each rectangle separately; the GPU renderer draws each
/// scissored), so hundreds of flake-sized rectangles cost more than
/// repainting larger areas once.  On the GPU every damaged pixel is also
/// uploaded, so there smaller cells, and never the whole canvas, win.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Merge {
    /// Cell size, pixels.
    pub cell: i32,
    /// Past this share of the canvas, damage all of it.
    pub full_share: f32,
}

pub const MERGE_PIXMAN: Merge = Merge { cell: 64, full_share: 0.5 };
pub const MERGE_GPU: Merge = Merge { cell: 32, full_share: 2.0 };

/// Merge `rects` into few large ones: the cells they touch, joined into
/// runs along each row, and runs that line up across rows into one.  When
/// that covers more than `m.full_share` of the canvas, the whole canvas.
pub fn coalesce(rects: &[Rect], width: u32, height: u32, m: Merge, out: &mut Vec<Rect>) {
    let (cell, full_share) = (m.cell.max(1), m.full_share);
    out.clear();
    if rects.is_empty() {
        return;
    }
    let (w, h) = (width as i32, height as i32);
    let cols = (w + cell - 1) / cell;
    let rows = (h + cell - 1) / cell;
    let mut dirty = vec![false; (cols * rows) as usize];
    for r in rects {
        let r = r.clip(width, height);
        if r.is_empty() {
            continue;
        }
        for cy in r.y / cell..=(r.y + r.height - 1) / cell {
            for cx in r.x / cell..=(r.x + r.width - 1) / cell {
                dirty[(cy * cols + cx) as usize] = true;
            }
        }
    }
    let area: i64 = dirty.iter().filter(|&&d| d).count() as i64 * (cell * cell) as i64;
    if area as f32 > full_share * (w as i64 * h as i64) as f32 {
        out.push(Rect { x: 0, y: 0, width: w, height: h });
        return;
    }
    // Runs that are still open below: (first col, end col, index in out).
    let mut open: Vec<(i32, i32, usize)> = Vec::new();
    for cy in 0..rows {
        let mut row_runs = Vec::new();
        let mut cx = 0;
        while cx < cols {
            if !dirty[(cy * cols + cx) as usize] {
                cx += 1;
                continue;
            }
            let c0 = cx;
            while cx < cols && dirty[(cy * cols + cx) as usize] {
                cx += 1;
            }
            row_runs.push((c0, cx));
        }
        let mut next_open = Vec::with_capacity(row_runs.len());
        for (c0, c1) in row_runs {
            match open.iter().find(|o| o.0 == c0 && o.1 == c1) {
                Some(&(_, _, i)) => {
                    out[i].height += cell;
                    next_open.push((c0, c1, i));
                }
                None => {
                    out.push(Rect { x: c0 * cell, y: cy * cell, width: (c1 - c0) * cell, height: cell });
                    next_open.push((c0, c1, out.len() - 1));
                }
            }
        }
        open = next_open;
    }
    for r in out.iter_mut() {
        *r = r.clip(width, height);
    }
}

#[cfg(test)]
mod coalesce_tests {
    use super::*;

    fn r(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x, y, width: w, height: h }
    }

    #[test]
    fn joins_cells_runs_and_rows() {
        let mut out = Vec::new();
        // Two flakes in neighbouring cells of one row, one a row below in
        // the same columns: one rectangle two cells wide, two high.
        coalesce(&[r(10, 10, 8, 8), r(70, 20, 8, 8), r(5, 70, 100, 8)], 640, 400, Merge { cell: 64, full_share: 0.9 }, &mut out);
        assert_eq!(out, vec![r(0, 0, 128, 128)]);
        // Apart: separate rectangles, clipped to the canvas.
        coalesce(&[r(0, 0, 4, 4), r(630, 390, 20, 20)], 640, 400, Merge { cell: 64, full_share: 0.9 }, &mut out);
        assert_eq!(out, vec![r(0, 0, 64, 64), r(576, 384, 64, 16)]);
    }

    #[test]
    fn whole_canvas_past_the_share() {
        let mut out = Vec::new();
        let many: Vec<Rect> = (0..100).map(|i| r((i * 37) % 600, (i * 53) % 380, 10, 10)).collect();
        coalesce(&many, 640, 400, Merge { cell: 64, full_share: 0.3 }, &mut out);
        assert_eq!(out, vec![r(0, 0, 640, 400)]);
        coalesce(&[], 640, 400, MERGE_PIXMAN, &mut out);
        assert!(out.is_empty());
    }
}
