//! A string of Christmas lights along the top of the screen.
//!
//! Ported from DeckScapes (src/environments/winter/lights.ts,
//! commit 223fafd), Copyright (c) 2026 MrKingJayDee,
//! BSD-3-Clause: see LICENSE.DeckScapes.
//!
//! The artwork is the original's: SVG built as strings (four bulb types,
//! three ways of hanging, four palettes) on a 720x112 view box across the
//! top of the screen.  resvg draws it, on a worker (worker.rs), into three
//! layers: the cords and bulbs (back), each bulb's glow (one picture per
//! bulb, cropped to it), and the caps and highlights (front).  The original
//! interleaves those per bulb; drawing all the glows between the two strips
//! differs only where a halo crosses its neighbour's cap.
//!
//! Animation is the original's too: only each glow's level changes, thirty
//! times a second.  The three layers are composed flat onto the canvas's
//! background (see Lights), redrawn only where a glow changed.  "steady"
//! needs no ticks at all.

use std::f64::consts::PI;

use resvg::usvg;
use tiny_skia::{Pixmap, Transform};

use crate::config::{Bulb, Lights as Settings, Palette, Sequence, Speed, Style};
use crate::canvas::Rect;
use crate::worker::Worker;

/// The original's view box.
const VIEW_W: f64 = 720.0;
const VIEW_H: f64 = 112.0;
/// The original redraws its glows at about 30 fps.
const FRAME_MS: f64 = 32.0;

// ---------------------------------------------------------------------------
// Palettes and shapes
// ---------------------------------------------------------------------------

const INC_PAL: [[&str; 5]; 5] = [
    ["#a62e36", "#dc4548", "#f4786b", "#ffb4a0", "#ffe5cf"],
    ["#227746", "#42b86b", "#81d99a", "#b9edb5", "#efffdc"],
    ["#375b9e", "#547fc8", "#86a8ef", "#b8d0ff", "#edf0ff"],
    ["#b38921", "#e5b53e", "#ffda74", "#ffe9af", "#fff6dc"],
    ["#b45a20", "#eb8d36", "#ffb669", "#ffd5a0", "#fff0ce"],
];

const LED_PAL: [[&str; 5]; 5] = [
    ["#b90019", "#ff0025", "#ff1837", "#ff5368", "#ffbec8"],
    ["#007e27", "#00e538", "#16ff50", "#55ff83", "#caffd6"],
    ["#1027bc", "#1245ff", "#285cff", "#527fff", "#b0c7ff"],
    ["#b6a000", "#efdf00", "#fff000", "#fff94a", "#fffec2"],
    ["#ca4000", "#ff6200", "#ff8010", "#ffa23c", "#ffe0aa"],
];

const C9_PAL: [[&str; 7]; 5] = [
    ["#bc1021", "#df172d", "#fa3043", "#ff5965", "#ff929b", "#ffd5cf", "#ff5145"],
    ["#078638", "#09b449", "#10d661", "#38ed80", "#92f8ae", "#d1ffe0", "#65ff80"],
    ["#124ec1", "#126bea", "#258df9", "#50adff", "#94d1ff", "#d1edff", "#55caff"],
    ["#ce8b00", "#edaa00", "#ffc51a", "#ffdd48", "#fff08b", "#fff8d1", "#ffe74f"],
    ["#d54b08", "#ed6810", "#ff831d", "#ffa74a", "#ffca83", "#ffe5bb", "#ffb34b"],
];

const RADIANT: [[&str; 4]; 5] = [
    ["#ff2943", "#ff6978", "#ffb1b6", "#fff0e8"],
    ["#19ef58", "#67ff94", "#bcffd1", "#f0fff4"],
    ["#247dff", "#68bdff", "#b5e3ff", "#effaff"],
    ["#ffdc16", "#fff05d", "#fff9bd", "#ffffeb"],
    ["#ff8718", "#ffb954", "#ffe0a0", "#fff4dc"],
];

const CLEAR: [&str; 5] = ["#81909e", "#acbbc6", "#d6e0e7", "#edf4fa", "#ffffff"];

const INC_SHAPE: &str = "M-8 24 L8 24 L8.6 56 Q8.8 64 4.7 71 \
    Q2.9 74 2.4 79 Q5.3 82 2.3 85 Q0 87 -2.6 85 \
    Q-5.2 82 -2.4 79 Q-2.9 74 -4.7 71 \
    Q-8.8 64 -8.6 56Z";

const LED_SHAPE: &str = "M-8 30 L8 30 L8 48 Q8 49.5 6.5 49.7 \
    Q0 50.8 -6.5 49.7 Q-8 49.5 -8 48Z";

const C9_SHAPE: &str = "M-12 14 Q-14.5 18 -15.8 22 L-15.6 22.4 \
    Q-17.5 26 -17.8 30 L-17.5 30.4 \
    Q-18.5 34 -17.8 38 L-17.5 38.4 \
    Q-17 42 -15.8 46 L-15.5 46.4 \
    Q-13.8 50 -11.5 55 L-11.2 55.2 \
    Q-9 59 -7 62 Q0 74 7 62 Q9 59 11.2 55.2 \
    L11.5 55 Q13.8 50 15.5 46.4 L15.8 46 \
    Q17 42 17.5 38.4 L17.8 38 \
    Q18.5 34 17.5 30.4 L17.8 30 \
    Q17.5 26 15.6 22.4 L15.8 22 Q14.5 18 12 14Z";

// ---------------------------------------------------------------------------
// SVG helpers (the original's path(), stroke(), ellipse(), stops())
// ---------------------------------------------------------------------------

/// JavaScript's number-to-string for the values used here.
fn n(v: f64) -> String {
    if v == v.trunc() && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

fn path(d: &str, fill: &str, opacity: f64) -> String {
    format!(r#"<path d="{d}" fill="{fill}" opacity="{}"/>"#, n(opacity))
}

fn stroke(d: &str, color: &str, width: f64, opacity: f64) -> String {
    format!(
        r#"<path d="{d}" fill="none" stroke="{color}" stroke-width="{}" opacity="{}" stroke-linecap="round"/>"#,
        n(width),
        n(opacity)
    )
}

fn ellipse(y: f64, rx: f64, ry: f64, fill: &str, opacity: f64, x: f64) -> String {
    format!(
        r#"<ellipse cx="{}" cy="{}" rx="{}" ry="{}" fill="{fill}" opacity="{}"/>"#,
        n(x), n(y), n(rx), n(ry), n(opacity)
    )
}

/// (offset, colour, opacity)
type Stop<'a> = (f64, &'a str, f64);

fn stops(values: &[Stop]) -> String {
    values
        .iter()
        .map(|&(p, c, o)| {
            format!(r#"<stop offset="{}" stop-color="{c}" stop-opacity="{}"/>"#, n(p), n(o))
        })
        .collect()
}

/// One bulb's artwork in its colour: defs, and the three layers.
struct Artwork {
    defs: String,
    base: String,
    lit: String,
    front: String,
}

struct Art {
    id: String,
    defs: String,
}

impl Art {
    fn g(&mut self, name: &str, values: &[Stop], vertical: bool) -> String {
        let key = format!("{}{name}", self.id);
        self.defs += &format!(
            r#"<linearGradient id="{key}" x1="0" y1="0" x2="{}" y2="{}">{}</linearGradient>"#,
            if vertical { 0 } else { 1 },
            if vertical { 1 } else { 0 },
            stops(values)
        );
        format!("url(#{key})")
    }

    fn r(&mut self, name: &str, values: &[Stop], extra: &str) -> String {
        let key = format!("{}{name}", self.id);
        self.defs += &format!(r#"<radialGradient id="{key}" {extra}>{}</radialGradient>"#, stops(values));
        format!("url(#{key})")
    }

    fn define_clip(&mut self, shape: &str) {
        self.defs += &format!(r#"<clipPath id="{}clip"><path d="{shape}"/></clipPath>"#, self.id);
    }

    fn clip(&self, content: &str) -> String {
        format!(r#"<g clip-path="url(#{}clip)">{content}</g>"#, self.id)
    }
}

/// artwork() from lights.ts: bulb `kind` in colour `k` of `palette`.
fn artwork(kind: Bulb, palette: Palette, k: usize, id: &str) -> Artwork {
    let mut art = Art { id: id.to_string(), defs: String::new() };
    let warm = palette == Palette::Warm;
    let ice = palette == Palette::Ice;
    let (base, lit, front);

    match kind {
        Bulb::Incandescent => {
            let c: [&str; 5] = if warm {
                CLEAR
            } else if ice {
                ["#527eaa", "#76b3e9", "#a3d7ff", "#d2eeff", "#f3fcff"]
            } else {
                INC_PAL[k]
            };
            let glass = art.g("glass", &[
                (0.0, c[0], 0.35), (0.055, c[2], 0.65), (0.105, c[4], 0.94),
                (0.15, c[3], 0.66), (0.21, c[1], 0.43), (0.29, c[0], 0.35),
                (0.46, c[0], 0.19), (0.62, c[1], 0.22), (0.77, c[2], 0.38),
                (0.87, c[3], 0.7), (0.93, c[4], 0.85), (0.97, c[1], 0.56),
                (1.0, c[0], 0.28),
            ], false);
            let a: [&str; 3] = if warm { ["#ffe1a3", "#ffca76", "#ffb34f"] } else { [c[3], c[2], c[1]] };
            let e: [&str; 4] =
                if warm { ["#fff9e7", "#fff0c9", "#ffd78d", "#e8ac5b"] } else { [c[4], c[3], c[2], c[1]] };
            let halo = art.r("halo", &[(0.0, a[0], 0.8), (0.3, a[1], 0.52), (0.65, a[2], 0.13), (1.0, a[2], 0.0)], "");
            let core = art.r("core", &[
                (0.0, e[0], 1.0), (0.12, e[1], 0.98), (0.3, e[2], 0.88),
                (0.55, e[3], 0.52), (1.0, e[3], 0.0),
            ], r#"cx=".46" cy=".43" r=".6""#);
            let shine = art.g("shine", &[
                (0.0, c[4], 0.2), (0.13, c[4], 0.95), (0.5, c[3], 0.82),
                (0.8, c[3], 0.38), (1.0, c[2], 0.0),
            ], true);
            let shoulder = art.r("shoulder", &[
                (0.0, c[4], 0.8), (0.3, c[3], 0.4), (0.75, c[1], 0.13), (1.0, c[1], 0.0),
            ], "");
            art.define_clip(INC_SHAPE);
            base = path(INC_SHAPE, &glass, 1.0);
            lit = ellipse(45.0, 37.0, 37.0, &halo, 1.0, 0.0)
                + &art.clip(&(ellipse(43.0, 11.5, 28.0, &core, 1.0, 0.0)
                    + &ellipse(61.0, 8.4, 6.0, &shoulder, 0.65, 0.0)
                    + &ellipse(82.2, 2.8, 2.7, &shoulder, 1.0, -0.8)));
            front = path("M-7.3 25 L-7.6 56 Q-7.6 64 -4.5 69 Q-3.2 71 -2.6 74 Q-3.6 67 -4.7 62 Q-5.6 56 -5.4 25Z", &shine, 1.0)
                + &stroke("M-6.8 28 L-7 52 Q-7.1 61 -5.2 65", c[4], 0.85, 0.6)
                + &path("M6.8 26 L7.4 56 Q7.4 63 4.3 70 Q3.1 73 2.8 76 Q4.1 65 4.8 57 L4.9 26Z", &shine, 0.58)
                + &stroke("M-8 24 Q0 29 8 24", c[3], 0.7, 0.65)
                + &stroke("M-7.9 58 Q-1 64 7.8 58", c[3], 0.65, 0.38)
                + &stroke("M-6.5 63 Q-5.3 68 -3.5 71", c[4], 0.66, 0.9)
                + &stroke("M-2.8 81.5 Q-2 80.2 -.4 80.8", c[4], 0.65, 0.86)
                + r##"<rect x="-13.5" width="27" height="22" rx="2.3" fill="#294b37"/><path d="M-6.5 3V19 M0 3V19 M6.5 3V19" stroke="#50735b" stroke-width="1.7"/><rect x="-15" y="21" width="30" height="6.5" rx="1.8" fill="#40664c"/>"##;
        }

        Bulb::Led => {
            let c: [&str; 5] = if warm {
                CLEAR
            } else if ice {
                ["#124b95", "#208aff", "#60baff", "#a8e0ff", "#ecfaff"]
            } else {
                LED_PAL[k]
            };
            let e: [&str; 5] = if warm { ["#ffce73", "#ffe19b", "#fff1c8", "#fff9e6", "#fffff7"] } else { c };
            let values: [(f64, usize, f64); 11] = [
                (0.0, 0, 0.48), (0.055, 2, 0.65), (0.12, 4, 0.85),
                (0.18, 3, 0.65), (0.25, 2, 0.23), (0.38, 1, 0.08),
                (0.62, 1, 0.1), (0.78, 2, 0.24), (0.9, 4, 0.7),
                (0.96, 2, 0.55), (1.0, 0, 0.4),
            ];
            let glass_stops: Vec<Stop> = values
                .iter()
                .map(|&(p, j, o)| (p, c[j], o * if warm { 1.0 } else { 0.6425 }))
                .collect();
            let glass = art.g("glass", &glass_stops, false);
            let halo = art.r("halo", &[
                (0.0, e[3], 1.0), (0.23, e[2], 0.888), (0.48, e[1], 0.5325),
                (0.82, e[1], 0.1195), (1.0, e[1], 0.0),
            ], "");
            let halo2 = art.r("halo2", &[
                (0.0, e[3], 0.65), (0.28, e[2], 0.6175), (0.55, e[1], 0.325), (1.0, e[1], 0.0),
            ], "");
            let core = art.r("core", &[
                (0.0, e[3], 1.0), (0.12, e[3], 0.98), (0.3, e[2], 0.95),
                (0.7, e[1], 0.9), (1.0, e[1], 0.0),
            ], "");
            let hot = art.r("hot", &[
                (0.0, e[4], 1.0), (0.16, e[3], 1.0), (0.42, e[2], 1.0),
                (0.8, e[2], 0.65), (1.0, e[1], 0.0),
            ], "");
            let recess = art.r("recess", &[
                (0.0, c[0], 0.65), (0.45, c[1], 0.35), (0.8, c[3], 0.7), (1.0, c[4], 0.9),
            ], r#"cx=".5" cy=".2" r=".8""#);
            let shine = art.g("shine", &[
                (0.0, "#fff", 0.3), (0.2, "#fff", 0.8), (0.7, c[4], 0.55), (1.0, c[3], 0.15),
            ], true);
            let metal = art.g("metal", &[
                (0.0, "#76858b", 1.0), (0.25, "#e1e8eb", 1.0), (0.5, "#849197", 1.0),
                (0.75, "#c2cdd0", 1.0), (1.0, "#62747a", 1.0),
            ], false);
            art.define_clip(LED_SHAPE);
            base = path(LED_SHAPE, &glass, 1.0)
                + &(if warm { String::new() } else { path(LED_SHAPE, c[1], 0.133) })
                + &format!(
                    r##"<g opacity=".65"><path d="M-4.8 30 L-4.8 37 L-1.8 38 L-1.8 30Z M1.6 30 L1.6 38 L5 36 L5 30Z M-3.8 36 L3.8 36 Q2 40 0 40 Q-2 40 -3.8 36Z" fill="{metal}"/><rect x="-1.1" y="36.2" width="2.2" height="1.6" rx=".4" fill="{}"/><path d="M0 36.4 Q1 33.5 3.5 34.5" stroke="#d1bd8d" stroke-width=".35" fill="none"/></g>"##,
                    if warm { "#e8dba3" } else { c[2] }
                )
                + &path("M-7.7 49.3 Q-3.9 46 -2.1 44 Q0 41 2.1 44 Q3.9 46 7.7 49.3 Q0 51 -7.7 49.3Z", &recess, 1.0);
            lit = ellipse(40.0, 27.55, 30.2, &halo, 1.0, 0.0)
                + &ellipse(40.0, 19.0, 23.0, &halo2, 1.0, 0.0)
                + &art.clip(&(path(LED_SHAPE, e[2], 0.5525)
                    + &ellipse(39.0, 10.0, 15.0, &core, 1.0, 0.0)
                    + &ellipse(41.0, 8.5, 12.0, &hot, 0.65, 0.0)
                    + &ellipse(44.5, 5.0, 5.0, &hot, 0.8075, 0.0)));
            front = path("M-7.1 30 L-7.1 48 L-5.4 48.4 L-5.4 30Z", &shine, 1.0)
                + &path("M6.9 30 L6.9 48 L5.8 48.5 L5.8 30Z", &shine, 0.63)
                + &stroke("M-3.2 46.3 Q0 42.5 3.2 46.3", c[4], 0.55, 0.7)
                + &stroke("M-7.4 49 Q0 50.5 7.4 49", c[4], 0.65, 0.75)
                + r##"<rect x="-10" y="-1" width="20" height="29" rx="2.5" fill="#294d39"/><path d="M-5.5 3V23 M-1.8 3V23 M1.8 3V23 M5.5 3V23" stroke="#50735b" stroke-width="1.3"/><path d="M-10.7 25 Q-11.5 29 -9.3 32 L9.3 32 Q11.5 29 10.7 25Z" fill="#40664c"/>"##;
        }

        Bulb::C9 => {
            let c: [&str; 7] = if warm {
                ["#96a8b7", "#b2c1cc", "#cbd7e0", "#e2eaf0", "#f1f5f8", "#ffffff", "#ffdf91"]
            } else if ice {
                ["#306b9d", "#4799d9", "#63b8ff", "#94d8ff", "#c6edff", "#f4fdff", "#9bd7ff"]
            } else {
                C9_PAL[k]
            };
            let v: [&str; 4] = if warm {
                ["#ffd47c", "#ffe8ac", "#fff5d4", "#fffdf2"]
            } else if ice {
                ["#63b8ff", "#a9e0ff", "#d9f3ff", "#f4fdff"]
            } else {
                RADIANT[k]
            };
            let body = art.g("body", &[
                (0.0, c[0], 1.0), (0.08, c[2], 1.0), (0.19, c[4], 1.0), (0.29, c[2], 1.0),
                (0.48, c[1], 1.0), (0.68, c[2], 1.0), (0.87, c[3], 1.0),
                (0.96, c[1], 1.0), (1.0, c[2], 1.0),
            ], false);
            let halo = art.r("halo", &[
                (0.0, if warm { "#ffe7af" } else { c[3] }, 1.0),
                (0.3, if warm { "#ffc96d" } else { c[2] }, 0.675),
                (0.65, if warm { "#efa94d" } else { c[1] }, 0.1625),
                (1.0, c[1], 0.0),
            ], "");
            let core = art.r("core", &[
                (0.0, if warm { "#fff8e3" } else { c[5] }, 1.0),
                (0.18, if warm { "#ffe6ad" } else { c[3] }, 1.0),
                (0.42, if warm { "#ffd17c" } else { c[2] }, 0.9),
                (0.73, if warm { "#ffbb55" } else { c[1] }, 0.45),
                (1.0, c[1], 0.0),
            ], "");
            let tip = art.g("tip", &[
                (0.0, c[6], 0.0), (0.35, c[6], 0.06), (0.65, c[6], 0.4),
                (0.85, c[6], 0.88), (1.0, c[6], 1.0),
            ], true);
            let rad = art.g("radiance", &[
                (0.0, v[0], 0.95), (0.2, v[1], 1.0), (0.43, v[2], 1.0),
                (0.6, v[1], 1.0), (0.85, v[0], 1.0), (1.0, v[1], 1.0),
            ], false);
            let hot = art.r("hot", &[
                (0.0, v[3], 1.0), (0.22, v[2], 1.0), (0.5, v[1], 0.9), (1.0, v[0], 0.0),
            ], r#"cx=".42" cy=".36" r=".75""#);
            let socket = art.g("socket", &[
                (0.0, "#18392d", 1.0), (0.2, "#466b53", 1.0), (0.4, "#294d39", 1.0),
                (0.85, "#214431", 1.0), (1.0, "#19392c", 1.0),
            ], false);
            for f in 0..8usize {
                art.defs += &format!(
                    r#"<linearGradient id="{}facet{f}" x1="{}" y1="{}" x2="{}" y2="{}">{}</linearGradient>"#,
                    art.id,
                    f % 2,
                    if f % 4 < 2 { 0 } else { 1 },
                    1 - f % 2,
                    if f % 4 < 2 { 1 } else { 0 },
                    stops(&[
                        (0.0, c[f % 3 + 2], 1.0), (0.08, c[f % 2 + 4], 1.0), (0.19, c[3], 1.0),
                        (0.43, c[1 + f % 2], 1.0), (0.79, c[2 + f % 2], 1.0),
                        (0.94, c[4], 1.0), (1.0, c[2], 1.0),
                    ])
                );
            }
            art.define_clip(C9_SHAPE);

            let pt = |x: f64, y: f64| format!("{} {}", n(19.0 * (x / 24.0).sin()), n(y));
            let tri = |a: &str, b: &str, c: &str| format!("M{a} L{b} L{c}Z");
            let (mut facets, mut illumination, mut reflections) =
                (String::new(), String::new(), String::new());
            for row in 0..12i32 {
                for j in -3..=3i32 {
                    let a = (j * 7) as f64 + (row % 2) as f64 * 3.5;
                    let z = 19.0 + row as f64 * 5.0;
                    let t = pt(a, z - 5.0);
                    let l = pt(a - 3.5, z);
                    let rr = pt(a + 3.5, z);
                    let b = pt(a, z + 5.0);
                    let m = pt(a - 0.6, z + 0.6);
                    let sparkle = (row as f64 * 13.7 + j as f64 * 8.3).sin().abs().powi(4);
                    let q = 0.25 + 0.75 * sparkle;
                    let idx = [
                        (row * 3 + j * 5).abs() % 8,
                        (row * 5 + j * 3 + 1).abs() % 8,
                        (row * 7 + j * 3 + 2).abs() % 8,
                        (row * 3 + j * 7 + 3).abs() % 8,
                    ];
                    let tris = [tri(&t, &l, &m), tri(&t, &rr, &m), tri(&l, &b, &m), tri(&rr, &b, &m)];
                    for (f, d) in tris.iter().enumerate() {
                        facets += &path(
                            d,
                            &format!("url(#{}facet{})", art.id, idx[f]),
                            if f == 3 { 0.55 } else { 1.0 },
                        );
                    }
                    facets += &stroke(&format!("M{l} L{t} L{rr}"), c[4], 0.28, 0.65);
                    facets += &path(
                        &tri(&pt(a - 3.1, z - 0.2), &pt(a - 0.7, z - 3.8), &pt(a - 1.3, z - 0.9)),
                        c[5],
                        0.15 + 0.8 * sparkle,
                    );
                    illumination += &path(&tri(&t, &l, &m), if warm { "#fff3c9" } else { c[5] }, q * 0.71);
                    reflections += &(path(&tri(&t, &rr, &m), v[1], 0.45)
                        + &path(&tri(&pt(a - 3.1, z - 0.2), &pt(a, z - 4.7), &pt(a - 0.5, z - 0.8)), v[3], q)
                        + &stroke(&format!("M{l} L{t}"), v[2], 0.45, q)
                        + &path(&tri(&m, &rr, &b), v[0], 0.3));
                }
            }
            base = path(C9_SHAPE, &body, 1.0) + &art.clip(&facets);
            lit = ellipse(36.0, 47.61, 56.8675, &halo, 1.0, 0.0)
                + &ellipse(36.0, 47.61, 56.8675, &halo, 0.25, 0.0)
                + &ellipse(36.0, 56.8675, 63.48, &halo, 0.5, 0.0)
                + &art.clip(&(ellipse(29.0, 23.0, 42.0, &core, 0.76, 0.0)
                    + &ellipse(36.0, 19.0, 37.0, &core, 0.4, 0.0)
                    + &illumination
                    + &path(C9_SHAPE, &rad, 0.85)
                    + &ellipse(37.0, 21.0, 39.0, &hot, 0.8, 0.0)
                    + &path(C9_SHAPE, &tip, 0.8)
                    + &reflections));
            front = format!(
                r##"<rect x="-12.5" width="25" height="16" rx="3" fill="{socket}"/><path d="M-8 3V13 M-3 3V13 M2 3V13 M7 3V13" stroke="#50735b" stroke-width="1.4"/>"##
            );
        }

        Bulb::Fairy => {
            let c = if warm {
                "#ffdb8a"
            } else if ice {
                "#80ccff"
            } else {
                ["#ff344b", "#24ef75", "#327aff", "#ffdf43", "#ff922b"][k]
            };
            let resin = art.g("resin", &[
                (0.0, "#e6edf0", 0.75), (0.24, "#fff", 0.85), (0.46, "#c6d5dc", 0.13),
                (0.72, "#b6c7ce", 0.23), (1.0, "#edf4f8", 0.65),
            ], true);
            let halo = art.r("halo", &[
                (0.0, if warm { "#fff5d1" } else { c }, 0.65),
                (0.27, c, 0.4225),
                (0.6, if warm { "#ffbf65" } else { c }, 0.1235),
                (1.0, c, 0.0),
            ], "");
            base = path(
                "M-10 0 Q-9 -4 -5 -5.5 Q0 -7 5 -5.5 Q9 -4 10 0 Q9 4 5 5.5 Q0 7 -5 5.5 Q-9 4 -10 0Z",
                &resin,
                1.0,
            ) + r##"<rect x="-3" y="-2" width="6" height="4" rx=".7" fill="#dbcda0" opacity=".8"/>"##;
            lit = ellipse(0.0, 36.0, 36.0, &halo, 1.0, 0.0)
                + &ellipse(0.0, 9.0, 5.5, c, 0.85, 0.0)
                + &ellipse(0.0, 4.0, 2.6, "#fffdf0", 1.0, 0.0);
            front = stroke("M-8 -2 Q-5 -5 2 -4.8", "#fff", 0.8, 0.8);
        }
    }
    Artwork { defs: art.defs, base, lit, front }
}

// ---------------------------------------------------------------------------
// Layout (createLayout)
// ---------------------------------------------------------------------------

const LOOSE_POINTS: [(f64, f64); 10] = [
    (0.0, 0.0), (85.0, 12.0), (165.0, 36.0), (240.0, 29.0), (320.0, 5.0),
    (390.0, 0.0), (470.0, 13.0), (550.0, 37.0), (630.0, 26.0), (720.0, 0.0),
];

/// The "natural" cord: a Hermite spline through LOOSE_POINTS.
fn loose_cord(x: f64) -> f64 {
    let px = (x / VIEW_W * 720.0).clamp(0.0, 720.0);
    let p = &LOOSE_POINTS;
    let mut i = 0;
    while i < p.len() - 2 && px > p[i + 1].0 {
        i += 1;
    }
    let (a, b) = (p[i], p[i + 1]);
    let prev = p[i.saturating_sub(1)];
    let next = p[(i + 2).min(p.len() - 1)];
    let w = b.0 - a.0;
    let t = (px - a.0) / w;
    let (t2, t3) = (t * t, t * t * t);
    let m0 = (b.1 - prev.1) / (b.0 - prev.0);
    let m1 = (next.1 - a.1) / (next.0 - a.0);
    ((2.0 * t3 - 3.0 * t2 + 1.0) * a.1
        + (t3 - 2.0 * t2 + t) * w * m0
        + (-2.0 * t3 + 3.0 * t2) * b.1
        + (t3 - t2) * w * m1)
        .max(0.0)
}

fn cord(style: Style, x: f64) -> f64 {
    match style {
        Style::Roof => 1.0,
        Style::Natural => loose_cord(x),
        Style::Scalloped => 25.0 * (PI * x / (VIEW_W / 4.0)).sin().abs(),
    }
}

/// The three full-width fairy-light swags.
fn fairy_cord(x: f64, s: usize) -> f64 {
    let u = x / VIEW_W;
    let sag = 4.0 * u * (1.0 - u);
    let y = match s {
        0 => 28.0 + 42.0 * sag + 3.0 * (2.0 * PI * u).sin() * sag,
        1 => 41.0 + 77.0 * sag * (0.78 + 0.45 * u) - 1.5 * (2.0 * PI * u).sin() * sag,
        _ => 55.0 + 17.0 * sag + 9.0 * (PI * u).sin() * sag,
    };
    y * 0.82
}

/// The whole string as one SVG with groups "back", "lit<i>" and "front".
pub fn layout_svg(bulb: Bulb, style: Style, palette: Palette) -> (String, usize) {
    let fairy = bulb == Bulb::Fairy;
    let count = match bulb {
        Bulb::Fairy => 45,
        Bulb::C9 => 18,
        _ => 24,
    };
    let scale = if fairy { 0.3135 } else { 0.48 };
    let mut defs = String::new();
    let mut cords = String::new();
    let mut have = [false; 5];

    for s in 0..(if fairy { 3 } else { 1 }) {
        for strand in 0..2 {
            let mut d = String::new();
            let mut x = 0.0f64;
            while x <= VIEW_W {
                let y = if fairy {
                    fairy_cord(x, s) + 0.72 * (x / 2.7 + strand as f64 * PI).sin()
                } else {
                    let taper = if style == Style::Natural {
                        1f64.min(x / 4.0).min((VIEW_W - x) / 4.0)
                    } else {
                        1.0
                    };
                    cord(style, x) + 0.67 * (x / 1.92 + strand as f64 * PI).sin() * taper
                };
                d += &format!("{}{} {:.2} ", if x == 0.0 { "M" } else { "L" }, n(x), y);
                x += 2.0;
            }
            let color = if fairy { ["#93603e", "#cf9763"][strand] } else { ["#294b34", "#52714b"][strand] };
            cords += &stroke(&d, color, if fairy { 0.85 } else { 0.82 }, 1.0);
        }
    }

    let (mut back, mut lits, mut front) = (cords, String::new(), String::new());
    for i in 0..count {
        let s = i % 3;
        let x = if fairy {
            ((i / 3) as f64 + 0.23 + s as f64 * 0.33) * VIEW_W / (count as f64 / 3.0)
        } else {
            (i as f64 + 0.5) * VIEW_W / count as f64
        };
        let y = if fairy { fairy_cord(x, s) } else { cord(style, x) };
        let angle = if fairy {
            (fairy_cord(x + 1.0, s) - fairy_cord(x - 1.0, s)).atan2(2.0) * 180.0 / PI
        } else {
            match style {
                Style::Roof => 0.0,
                Style::Natural => (i as f64 * 4.7).sin() * 4.0,
                Style::Scalloped => 12.0 * (PI * x / (VIEW_W / 4.0)).cos(),
            }
        };
        let k = match palette {
            Palette::RedGreen => i % 2,
            Palette::Ice => 2,
            Palette::Warm => 0,
            Palette::Multi => i % 5,
        };
        let id = format!("ds_{k}_");
        if !have[k] {
            have[k] = true;
            let a = artwork(bulb, palette, k, &id);
            defs += &a.defs;
            defs += &format!(r#"<g id="{id}base">{}</g>"#, a.base);
            defs += &format!(r#"<g id="{id}lit">{}</g>"#, a.lit);
            defs += &format!(r#"<g id="{id}front">{}</g>"#, a.front);
        }
        let place = format!(r#"transform="translate({} {}) rotate({}) scale({})""#, n(x), n(y), n(angle), n(scale));
        back += &format!(r##"<g {place}><use xlink:href="#{id}base"/></g>"##);
        lits += &format!(r##"<g id="lit{i}"><g {place}><use xlink:href="#{id}lit"/></g></g>"##);
        front += &format!(r##"<g {place}><use xlink:href="#{id}front"/></g>"##);
    }
    let svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 720 112" width="720" height="112"><defs>{defs}</defs><g id="back">{back}</g>{lits}<g id="front">{front}</g></svg>"#
    );
    (svg, count)
}

// ---------------------------------------------------------------------------
// Rendering (on the worker)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Debug)]
struct Look {
    bulb: Bulb,
    style: Style,
    palette: Palette,
}

/// A glow: its picture and where it goes on the strip.
struct Glow {
    pixmap: Pixmap,
    x: i32,
    y: i32,
}

/// The rendered string, in tiny-skia's premultiplied RGBA.
struct Rendered {
    look: Look,
    back: Pixmap,
    front: Pixmap,
    /// One per bulb; None if it drew nothing.
    glows: Vec<Option<Glow>>,
}

/// Render `node` into a w x h pixmap, the view box scaled by `s` and moved
/// by (-x0, -y0) pixels.  resvg crops to the node's bounding box; the
/// transform puts it back where it belongs.
fn render_node(node: &usvg::Node, s: f32, x0: f32, y0: f32, w: u32, h: u32) -> Option<Pixmap> {
    let bbox = node.abs_layer_bounding_box()?;
    let mut pm = Pixmap::new(w.max(1), h.max(1))?;
    let ts = Transform::from_row(s, 0.0, 0.0, s, bbox.x() * s - x0, bbox.y() * s - y0);
    resvg::render_node(node, ts, &mut pm.as_mut())?;
    Some(pm)
}

/// The strip's height for an output `out_w` wide.
pub fn strip_height(out_w: u32) -> u32 {
    (VIEW_H as f32 * out_w as f32 / VIEW_W as f32).ceil() as u32
}

fn render(look: Look, out_w: u32) -> Option<Rendered> {
    let (svg, count) = layout_svg(look.bulb, look.style, look.palette);
    let tree = usvg::Tree::from_str(&svg, &usvg::Options::default()).ok()?;
    let s = out_w as f32 / VIEW_W as f32;
    let strip_h = strip_height(out_w);
    let blank = || Pixmap::new(out_w, strip_h);
    let back = tree
        .node_by_id("back")
        .and_then(|n| render_node(n, s, 0.0, 0.0, out_w, strip_h))
        .or_else(blank)?;
    let front = tree
        .node_by_id("front")
        .and_then(|n| render_node(n, s, 0.0, 0.0, out_w, strip_h))
        .or_else(blank)?;
    let glows = (0..count)
        .map(|i| {
            let node = tree.node_by_id(&format!("lit{i}"))?;
            let b = node.abs_layer_bounding_box()?;
            // Cropped to the glow, and to the strip (the original's overlay
            // hides what overflows it).
            let x0 = (b.x() * s).floor().max(0.0);
            let y0 = (b.y() * s).floor().max(0.0);
            let x1 = (b.right() * s).ceil().min(out_w as f32);
            let y1 = (b.bottom() * s).ceil().min(strip_h as f32);
            if x1 <= x0 || y1 <= y0 {
                return None;
            }
            let pixmap = render_node(node, s, x0, y0, (x1 - x0) as u32, (y1 - y0) as u32)?;
            Some(Glow { pixmap, x: x0 as i32, y: y0 as i32 })
        })
        .collect();
    Some(Rendered { look, back, front, glows })
}

// ---------------------------------------------------------------------------
// The effect
// ---------------------------------------------------------------------------

/// The lights are drawn flat, onto `plane`: the strip as it looks now, back,
/// glows at their levels, front.  A scene node per glow, with its opacity
/// animated, made the renderer composite some twenty overlapping layers in
/// every damaged spot, which snow falling through the strip made most of a
/// Pi 4.  The plane is the canvas's background instead (canvas.rs): snow
/// erases back to it, and a tick redraws only the glows that changed.
pub struct Lights {
    settings: Settings,
    painter: Worker<Look, Option<Rendered>>,
    shown: Option<Rendered>,
    asked: Option<Look>,
    /// ms of the first tick: sequences count from there.
    start: Option<f64>,
    last: f64,
    /// Each glow's level, as drawn on the plane; -1 = not yet.
    level: Vec<f32>,
    plane: Option<Pixmap>,
    /// Parts of the plane redrawn since the canvas last took them.
    dirty: Vec<Rect>,
    /// A new rendering came: compose all of it.
    full: bool,
}

impl Lights {
    pub fn new(out_w: u32, settings: &Settings, threaded: bool) -> Lights {
        let mut l = Lights {
            settings: settings.clone(),
            painter: Worker::new("ppfx-lights", threaded, move |look| render(look, out_w)),
            shown: None,
            asked: None,
            start: None,
            last: f64::NEG_INFINITY,
            level: Vec::new(),
            plane: None,
            dirty: Vec::new(),
            full: false,
        };
        l.ask();
        l
    }

    fn look(&self) -> Look {
        Look { bulb: self.settings.bulb, style: self.settings.style, palette: self.settings.palette }
    }

    fn ask(&mut self) {
        let look = self.look();
        if self.asked != Some(look) && self.painter.submit(look) {
            self.asked = Some(look);
        }
        if let Some(Some(r)) = self.painter.poll() {
            // A string for an older look is still better than none, until
            // the right one comes.
            self.level = vec![-1.0; r.glows.len()];
            self.plane = Pixmap::new(r.back.width(), r.back.height());
            self.shown = Some(r);
            self.last = f64::NEG_INFINITY;
            self.full = true;
        }
    }

    /// New settings: a different look is drawn afresh; the rest (sequence,
    /// speed, brightness) applies from the next tick.
    pub fn set(&mut self, settings: &Settings) {
        self.settings = settings.clone();
        self.last = f64::NEG_INFINITY;
        self.ask();
    }

    fn power(&self) -> f32 {
        (self.settings.brightness as f32 / 100.0).clamp(0.1, 1.0)
    }

    /// The tick from lights.ts: glow `i`'s level at `t` seconds.
    fn level_at(&self, i: usize, count: usize, t: f64, c9: bool) -> f32 {
        let fi = i as f64;
        let p = match self.settings.sequence {
            Sequence::Steady => 1.0,
            Sequence::Alternating => {
                if ((t / 1.4).floor() as i64 + i as i64) % 2 == 0 { 1.0 } else { 0.0 }
            }
            Sequence::Fade => {
                let wave = 0.5 + 0.5 * (t * PI / 1.4 + fi * PI).cos();
                if c9 {
                    let a = wave.powf(2.5);
                    let b = (1.0 - wave).powf(2.5);
                    a / (a + b)
                } else {
                    wave
                }
            }
            Sequence::Chase => {
                let c = count as i64;
                let step = (t / 0.25).floor() as i64;
                if ((i as i64 - step) % c + c) % c < 3 { 1.0 } else { 0.0 }
            }
            Sequence::Breathing => 0.12 + 0.88 * (0.5 + 0.5 * (t * 2.0 * PI / 6.0).cos()),
            Sequence::Twinkle => {
                let wave = 0.5 + 0.5 * (t * (1.1 + 0.25 * (fi * 7.3).sin()) + fi * 2.399).sin();
                if c9 { wave.powf(2.8) } else { 0.2 + 0.8 * wave.powf(1.4) }
            }
        };
        ((p as f32 * self.power()) * 100.0).round() / 100.0
    }

    /// Advance to `now` (ms).  Returns ms until it wants the next tick.
    pub fn tick(&mut self, now: f64) -> Option<f64> {
        self.ask();
        let start = *self.start.get_or_insert(now);
        let waiting = self.painter.busy();
        if self.shown.is_none() {
            return waiting.then_some(FRAME_MS);
        }
        let animated = self.settings.sequence != Sequence::Steady;
        if now - self.last >= FRAME_MS - 1.0 {
            self.last = now;
            self.update((now - start) / 1000.0);
        }
        if animated {
            Some((self.last + FRAME_MS - now).max(1.0))
        } else {
            waiting.then_some(FRAME_MS)
        }
    }

    /// Bring the plane up to the levels at `t` seconds: redraw where a glow
    /// moved by more than the original's 0.005.
    fn update(&mut self, t: f64) {
        let Some(shown) = self.shown.as_ref() else { return };
        let speed = if self.settings.speed == Speed::Fast { 1.7 } else { 1.0 };
        let c9 = shown.look.bulb == Bulb::C9;
        let count = shown.glows.len();
        let mut changed = Vec::new();
        for i in 0..count {
            let v = self.level_at(i, count, t * speed, c9);
            if (self.level[i] - v).abs() > 0.005 {
                self.level[i] = v;
                if let Some(g) = &shown.glows[i] {
                    changed.push(Rect {
                        x: g.x,
                        y: g.y,
                        width: g.pixmap.width() as i32,
                        height: g.pixmap.height() as i32,
                    });
                }
            }
        }
        if changed.is_empty() && !self.full {
            return;
        }
        let Some(plane) = self.plane.as_mut() else { return };
        let (w, h) = (plane.width(), plane.height());
        // Changed glows that overlap are redrawn as one (each pixel once);
        // apart ones stay apart, so the gaps between bulbs aren't redrawn.
        let areas = if std::mem::take(&mut self.full) {
            vec![Rect { x: 0, y: 0, width: w as i32, height: h as i32 }]
        } else {
            merge_overlapping(changed)
        };
        for r in &areas {
            compose(shown, &self.level, plane, *r);
        }
        self.dirty.extend(areas);
    }

    /// The plane (premultiplied RGBA, the strip at the top of the output),
    /// once there is one.
    pub fn plane(&self) -> Option<&Pixmap> {
        self.shown.as_ref().and(self.plane.as_ref())
    }

    /// Parts of the plane redrawn since the last call.
    pub fn take_dirty(&mut self, out: &mut Vec<Rect>) {
        out.append(&mut self.dirty);
    }

    /// The whole strip, for a canvas that has none of it yet.
    pub fn area(&self) -> Option<Rect> {
        self.plane().map(|p| Rect { x: 0, y: 0, width: p.width() as i32, height: p.height() as i32 })
    }
}

/// Join rectangles that overlap into their bounding boxes, until none do.
fn merge_overlapping(mut rects: Vec<Rect>) -> Vec<Rect> {
    rects.sort_by_key(|r| r.x);
    let mut out: Vec<Rect> = Vec::with_capacity(rects.len());
    for r in rects {
        let hits = |a: &Rect| {
            a.x < r.x + r.width && r.x < a.x + a.width && a.y < r.y + r.height && r.y < a.y + a.height
        };
        match out.iter_mut().rev().find(|a| hits(a)) {
            Some(a) => {
                let x0 = a.x.min(r.x);
                let y0 = a.y.min(r.y);
                let x1 = (a.x + a.width).max(r.x + r.width);
                let y1 = (a.y + a.height).max(r.y + r.height);
                *a = Rect { x: x0, y: y0, width: x1 - x0, height: y1 - y0 };
            }
            None => out.push(r),
        }
    }
    out
}

/// Redraw rectangle `r` of the plane: back, every glow crossing it at its
/// level, front.
fn compose(shown: &Rendered, level: &[f32], plane: &mut Pixmap, r: Rect) {
    let r = r.clip(plane.width(), plane.height());
    if r.is_empty() {
        return;
    }
    // The back, copied.
    let pw = plane.width() as usize;
    let row = r.width as usize * 4;
    {
        let src = shown.back.data();
        let dst = plane.data_mut();
        for y in r.y as usize..(r.y + r.height) as usize {
            let o = (y * pw + r.x as usize) * 4;
            dst[o..o + row].copy_from_slice(&src[o..o + row]);
        }
    }
    for (g, &lv) in shown.glows.iter().zip(level) {
        if let Some(g) = g {
            if lv > 0.0 {
                blend(plane, r, &g.pixmap, g.x, g.y, lv);
            }
        }
    }
    blend(plane, r, &shown.front, 0, 0, 1.0);
}

/// Composite `src`, placed at (sx, sy), over `dst` inside `r`, its alpha
/// scaled by `opacity`: premultiplied "over", the same byte order on both
/// sides.  Transparent source pixels (most of them) are skipped.
fn blend(dst: &mut Pixmap, r: Rect, src: &Pixmap, sx: i32, sy: i32, opacity: f32) {
    let x0 = r.x.max(sx);
    let y0 = r.y.max(sy);
    let x1 = (r.x + r.width).min(sx + src.width() as i32);
    let y1 = (r.y + r.height).min(sy + src.height() as i32);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let k = (opacity.clamp(0.0, 1.0) * 256.0).round() as u32;
    let (dw, sw) = (dst.width() as usize, src.width() as usize);
    let n = (x1 - x0) as usize * 4;
    let sdata = src.data();
    let ddata = dst.data_mut();
    for y in y0..y1 {
        let so = ((y - sy) as usize * sw + (x0 - sx) as usize) * 4;
        let d0 = (y as usize * dw + x0 as usize) * 4;
        let s = &sdata[so..so + n];
        let d = &mut ddata[d0..d0 + n];
        for (sp, dp) in s.chunks_exact(4).zip(d.chunks_exact_mut(4)) {
            let sa = sp[3] as u32 * k >> 8;
            if sa == 0 {
                continue;
            }
            if sa == 255 {
                dp.copy_from_slice(sp);
                continue;
            }
            let inv = 255 - sa;
            for c in 0..4 {
                let sc = sp[c] as u32 * k >> 8;
                let dc = dp[c] as u32 * inv;
                let dc = (dc + 128 + ((dc + 128) >> 8)) >> 8;
                dp[c] = (sc + dc).min(255) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(bulb: Bulb, sequence: Sequence) -> Settings {
        Settings {
            enabled: true,
            bulb,
            style: Style::Scalloped,
            palette: Palette::Multi,
            sequence,
            speed: Speed::Normal,
            brightness: 100,
        }
    }

    #[test]
    fn merges_only_what_overlaps() {
        let r = |x, y, w, h| Rect { x, y, width: w, height: h };
        let m = merge_overlapping(vec![r(50, 0, 20, 10), r(0, 0, 20, 10), r(15, 5, 10, 10)]);
        assert_eq!(m, vec![r(0, 0, 25, 15), r(50, 0, 20, 10)]);
    }

    #[test]
    fn every_look_parses() {
        for &bulb in Bulb::ALL {
            for &style in Style::ALL {
                for &palette in Palette::ALL {
                    let (svg, count) = layout_svg(bulb, style, palette);
                    let tree = usvg::Tree::from_str(&svg, &usvg::Options::default())
                        .unwrap_or_else(|e| panic!("{bulb:?} {style:?} {palette:?}: {e}"));
                    for i in 0..count {
                        assert!(tree.node_by_id(&format!("lit{i}")).is_some(), "lit{i}");
                    }
                    assert!(tree.node_by_id("back").is_some());
                    assert!(tree.node_by_id("front").is_some());
                }
            }
        }
    }

    #[test]
    fn steady_draws_the_plane_once() {
        let mut l = Lights::new(1280, &settings(Bulb::Led, Sequence::Steady), false);
        assert_eq!(l.tick(0.0), None, "steady: no more ticks");
        let plane = l.plane().expect("plane");
        assert_eq!((plane.width(), plane.height()), (1280, strip_height(1280)));
        assert!(plane.data().chunks_exact(4).any(|p| p[3] > 0));
        let mut dirty = Vec::new();
        l.take_dirty(&mut dirty);
        assert!(!dirty.is_empty());
        let glows = l.shown.as_ref().unwrap().glows.iter().flatten().count();
        assert_eq!(glows, 24);
        // Nothing moves: nothing more to redraw.
        l.tick(100.0);
        dirty.clear();
        l.take_dirty(&mut dirty);
        assert!(dirty.is_empty());
    }

    #[test]
    fn sequences_follow_the_original() {
        let l = Lights::new(720, &settings(Bulb::Fairy, Sequence::Chase), false);
        // chase: three lit, moving one bulb every 0.25 s
        let lit: Vec<usize> = (0..45).filter(|&i| l.level_at(i, 45, 0.0, false) > 0.0).collect();
        assert_eq!(lit, vec![0, 1, 2]);
        let lit: Vec<usize> = (0..45).filter(|&i| l.level_at(i, 45, 0.26, false) > 0.0).collect();
        assert_eq!(lit, vec![1, 2, 3]);
        // brightness scales, rounded to hundredths
        let mut s = settings(Bulb::Fairy, Sequence::Steady);
        s.brightness = 55;
        let l = Lights::new(720, &s, false);
        assert_eq!(l.level_at(3, 45, 1.0, false), 0.55);
    }

    #[test]
    fn animated_sequences_tick_at_30fps_and_redraw_what_moved() {
        let mut l = Lights::new(720, &settings(Bulb::Incandescent, Sequence::Chase), false);
        assert_eq!(l.tick(0.0), Some(FRAME_MS));
        assert_eq!(l.tick(10.0), Some(FRAME_MS - 10.0));
        let mut dirty = Vec::new();
        l.take_dirty(&mut dirty);
        dirty.clear();
        // One chase step later two bulbs changed: a strip of the plane
        // around them is redrawn, not all of it.
        l.tick(260.0);
        l.take_dirty(&mut dirty);
        assert!(!dirty.is_empty());
        let area: i32 = dirty.iter().map(|r| r.width * r.height).sum();
        assert!(area < 720 * strip_height(720) as i32 / 2, "{dirty:?}");
    }
}
