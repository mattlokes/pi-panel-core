//! Images handed to the compositor, and the nodes that place them.

use std::sync::atomic::{AtomicU64, Ordering};

use tiny_skia::Pixmap;

static NEXT_VERSION: AtomicU64 = AtomicU64::new(1);

/// A fresh version number.  Every image's contents get one, so the
/// compositor can tell a redrawn image from the one it already uploaded.
pub fn next_version() -> u64 {
    NEXT_VERSION.fetch_add(1, Ordering::Relaxed)
}

/// Premultiplied ARGB8888 (DRM_FORMAT_ARGB8888: bytes B, G, R, A in memory),
/// rows packed (stride = width * 4).
#[derive(Clone)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
    pub version: u64,
}

impl Image {
    /// Take a tiny-skia pixmap (premultiplied RGBA) and swap it to BGRA.
    pub fn from_pixmap(pixmap: Pixmap) -> Image {
        let width = pixmap.width();
        let height = pixmap.height();
        let mut data = pixmap.take();
        for px in data.chunks_exact_mut(4) {
            px.swap(0, 2);
        }
        Image { width, height, data, version: next_version() }
    }

    /// Back to a tiny-skia pixmap (for previews).
    pub fn to_pixmap(&self) -> Pixmap {
        let mut data = self.data.clone();
        for px in data.chunks_exact_mut(4) {
            px.swap(0, 2);
        }
        let size = tiny_skia::IntSize::from_wh(self.width, self.height).unwrap();
        Pixmap::from_vec(data, size).unwrap()
    }

    /// Fully transparent?  Such images are never shown.
    pub fn is_clear(&self) -> bool {
        self.data.chunks_exact(4).all(|px| px[3] == 0)
    }
}

/// One image placed on the output.  The compositor keeps a scene node per
/// entry, in this order, bottom to top.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Node {
    /// Index into the engine's image table.
    pub image: u32,
    /// Top-left corner, output pixels.
    pub x: i32,
    pub y: i32,
    /// Drawn size; 0 = the image's own size.
    pub width: u32,
    pub height: u32,
    /// 0-1, applied on top of the image's own alpha.
    pub opacity: f32,
}

/// Shrink a square-ish pixmap to `size` x `size` by area averaging (exact
/// for premultiplied pixels).  A pixmap no bigger is returned as is.
pub fn shrink(src: &Pixmap, size: u32) -> Pixmap {
    let (sw, sh) = (src.width(), src.height());
    if size >= sw && size >= sh {
        return src.clone();
    }
    let mut dst = Pixmap::new(size, size).unwrap();
    let fx = sw as f32 / size as f32;
    let fy = sh as f32 / size as f32;
    let s = src.data();
    let d = dst.data_mut();
    // Per destination pixel, the source span [x0, x1) with fractional ends.
    let span = |i: u32, f: f32, limit: u32| -> Vec<(u32, f32)> {
        let a = i as f32 * f;
        let b = ((i + 1) as f32 * f).min(limit as f32);
        let mut v = Vec::new();
        let mut x = a.floor() as u32;
        while (x as f32) < b && x < limit {
            let lo = a.max(x as f32);
            let hi = b.min(x as f32 + 1.0);
            if hi > lo {
                v.push((x, hi - lo));
            }
            x += 1;
        }
        v
    };
    let cols: Vec<_> = (0..size).map(|i| span(i, fx, sw)).collect();
    let area = fx * fy;
    for dy in 0..size {
        let rows = span(dy, fy, sh);
        for dx in 0..size {
            let mut acc = [0f32; 4];
            for &(sy, wy) in &rows {
                for &(sx, wx) in &cols[dx as usize] {
                    let o = ((sy * sw + sx) * 4) as usize;
                    let w = wx * wy;
                    for c in 0..4 {
                        acc[c] += s[o + c] as f32 * w;
                    }
                }
            }
            let o = ((dy * size + dx) * 4) as usize;
            for c in 0..4 {
                d[o + c] = (acc[c] / area).round().clamp(0.0, 255.0) as u8;
            }
            // Premultiplied: no channel may exceed alpha after rounding.
            let a = d[o + 3];
            for c in 0..3 {
                d[o + c] = d[o + c].min(a);
            }
        }
    }
    dst
}
