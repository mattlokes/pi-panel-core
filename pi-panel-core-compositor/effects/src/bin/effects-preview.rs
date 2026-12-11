//! Render effects to PNG frames, the way the compositor would show them, to
//! look at a change without a panel.
//!
//!   effects-preview [--size 1920x1080] [--frames 1] [--fps 30]
//!                   [--warmup SECONDS] [--software] [--background FILE.png]
//!                   [--out DIR] SETTINGS-JSON
//!
//! SETTINGS-JSON is what SetEffects takes, e.g.
//!   '{"snow": {"enabled": true, "intensity": 80}}'
//! Frames are written to DIR/frame-0000.png and on.  --warmup runs the
//! simulation that long first (default 30 s: snow falls in from the top
//! and takes about that long to fill the screen; the bank takes longer).

use std::process::exit;

use pipanel_effects::Engine;
use tiny_skia::{Color, FilterQuality, Pixmap, PixmapPaint, Transform};

fn usage() -> ! {
    eprintln!(
        "usage: effects-preview [--size WxH] [--frames N] [--fps F] [--warmup S] \
         [--software] [--background PNG] [--out DIR] SETTINGS-JSON"
    );
    exit(2);
}

fn main() {
    let mut size = (1920u32, 1080u32);
    let mut frames = 1u32;
    let mut fps = 30.0f64;
    let mut warmup = 30.0f64;
    let mut software = false;
    let mut background: Option<String> = None;
    let mut out = String::from(".");
    let mut settings: Option<String> = None;

    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut val = || args.next().unwrap_or_else(|| usage());
        match a.as_str() {
            "--size" => {
                let v = val();
                let (w, h) = v.split_once('x').unwrap_or_else(|| usage());
                size = (w.parse().unwrap_or_else(|_| usage()), h.parse().unwrap_or_else(|_| usage()));
            }
            "--frames" => frames = val().parse().unwrap_or_else(|_| usage()),
            "--fps" => fps = val().parse().unwrap_or_else(|_| usage()),
            "--warmup" => warmup = val().parse().unwrap_or_else(|_| usage()),
            "--software" => software = true,
            "--background" => background = Some(val()),
            "--out" => out = val(),
            "-h" | "--help" => usage(),
            s if s.starts_with("--") => usage(),
            s => settings = Some(s.to_string()),
        }
    }
    let settings = settings.unwrap_or_else(|| usage());
    let params: serde_json::Value = serde_json::from_str(&settings).unwrap_or_else(|e| {
        eprintln!("effects-preview: settings: {e}");
        exit(2);
    });

    let mut fx = Engine::new(size.0, size.1, (fps * 1000.0) as u32, software, 42);
    if let Err(name) = fx.configure(&params) {
        eprintln!("effects-preview: invalid parameter {name}");
        exit(1);
    }

    let bg = background.map(|p| {
        Pixmap::load_png(&p).unwrap_or_else(|e| {
            eprintln!("effects-preview: {p}: {e}");
            exit(1);
        })
    });

    let step = (1e9 / fps) as u64;
    let mut now = 1_000_000_000u64;
    let warm_steps = (warmup * fps) as u64;
    for _ in 0..warm_steps {
        fx.tick(now);
        now += step;
    }

    std::fs::create_dir_all(&out).ok();
    let mut timing = std::time::Duration::ZERO;
    // The canvas, as the compositor keeps it: drawn on frame after frame.
    let stride = size.0 as usize * 4;
    let mut canvas = vec![0u8; stride * size.1 as usize];
    let mut fresh = true;
    let mut damaged = 0usize;
    for i in 0..frames {
        let t0 = std::time::Instant::now();
        fx.tick(now);
        if fx.canvas_enabled() {
            damaged = fx.draw_canvas(&mut canvas, stride, fresh).len();
            fresh = false;
        }
        timing += t0.elapsed();
        now += step;

        let mut frame = Pixmap::new(size.0, size.1).unwrap();
        match &bg {
            Some(b) => {
                let sx = size.0 as f32 / b.width() as f32;
                let sy = size.1 as f32 / b.height() as f32;
                frame.draw_pixmap(
                    0, 0, b.as_ref(), &PixmapPaint { quality: FilterQuality::Bilinear, ..Default::default() },
                    Transform::from_scale(sx, sy), None,
                );
            }
            None => frame.fill(Color::from_rgba8(0x1b, 0x26, 0x38, 0xff)),
        }
        for node in fx.nodes() {
            let img = fx.image(node.image as usize).expect("node image");
            let pm = img.to_pixmap();
            let paint = PixmapPaint { opacity: node.opacity, quality: FilterQuality::Bilinear, ..Default::default() };
            let ts = if node.width > 0 && node.height > 0 {
                Transform::from_row(
                    node.width as f32 / img.width as f32, 0.0, 0.0,
                    node.height as f32 / img.height as f32, node.x as f32, node.y as f32,
                )
            } else {
                Transform::from_translate(node.x as f32, node.y as f32)
            };
            frame.draw_pixmap(0, 0, pm.as_ref(), &paint, ts, None);
        }
        if fx.canvas_enabled() {
            let img = pipanel_effects::image::Image {
                width: size.0,
                height: size.1,
                data: canvas.clone(),
                version: 0,
            };
            frame.draw_pixmap(0, 0, img.to_pixmap().as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        }
        let path = format!("{out}/frame-{i:04}.png");
        frame.save_png(&path).unwrap_or_else(|e| {
            eprintln!("effects-preview: {path}: {e}");
            exit(1);
        });
    }
    eprintln!(
        "effects-preview: {frames} frame(s), {} images, {} nodes, {} canvas rects, {:.2} ms/tick",
        fx.image_count(),
        fx.nodes().len(),
        damaged,
        timing.as_secs_f64() * 1000.0 / frames.max(1) as f64
    );
}
