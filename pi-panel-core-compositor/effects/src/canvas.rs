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
}

impl Canvas<'_> {
    /// Make a rectangle transparent.  Returns the part that was on the
    /// canvas.
    pub fn clear(&mut self, r: Rect) -> Rect {
        let r = r.clip(self.width, self.height);
        if r.is_empty() {
            return r;
        }
        let row = r.width as usize * 4;
        for y in r.y..r.y + r.height {
            let o = y as usize * self.stride + r.x as usize * 4;
            self.pixels[o..o + row].fill(0);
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
        let r = Canvas { pixels: &mut buf, width: 10, height: 10, stride: 40 }.blit(&img, -2, 8, 1.0);
        assert_eq!(r, Rect { x: 0, y: 8, width: 2, height: 2 });
        assert_eq!(&buf[(9 * 10 + 1) * 4..(9 * 10 + 2) * 4], &[200, 100, 50, 255]);
        assert_eq!(&buf[(7 * 10) * 4..(7 * 10 + 1) * 4], &[0, 0, 0, 0]);
    }

    #[test]
    fn half_opacity_over_opaque() {
        let mut buf = [0, 0, 255, 255].repeat(4); // opaque red, 2x2
        Canvas { pixels: &mut buf, width: 2, height: 2, stride: 8 }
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
        let mut c = Canvas { pixels: &mut buf, width: 4, height: 4, stride: 16 };
        assert_eq!(c.clear(Rect { x: 3, y: 3, width: 5, height: 5 }), Rect { x: 3, y: 3, width: 1, height: 1 });
        assert!(c.clear(Rect { x: 9, y: 0, width: 2, height: 2 }).is_empty());
        assert_eq!(&buf[60..64], &[0, 0, 0, 0]);
        assert_eq!(buf[56], 9);
    }
}
