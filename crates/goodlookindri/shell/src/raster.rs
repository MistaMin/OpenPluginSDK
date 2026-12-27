//! Software replay of [`goodlookindri::scene::Cmd`].
//!
//! Every shape is a signed-distance function; coverage is `0.5 - d` clamped to 0..1, which gives
//! one pixel of anti-aliasing with no supersampling. Slow for very large scenes, but it has no
//! dependencies and no requirement beyond the standard library.
//!
//! The 3D 2.0 commands reuse the same distance functions: shadows map distance through
//! ½·erfc(d / (σ√2)), feathered fills through a smoothstep. All blending is in sRGB bytes, like
//! the original commands, so old and new layers stack predictably.

use crate::text::{self, Glyph, GlyphCache};
use goodlookindri::color::{nearest, Color};
use goodlookindri::scene::{Blend, Cmd, FontId, Image, Paint, Point, Rect, Scene, Shape, Stops};

/// Opaque `0x00RRGGBB` pixels, top row first.
pub struct Framebuffer {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u32>,
    glyphs: GlyphCache,
}

#[derive(Clone, Copy)]
struct Clip {
    cx: f32,
    cy: f32,
    hx: f32,
    hy: f32,
    r: f32,
}

enum Fill {
    Solid(Color),
    Grad { top: Color, bottom: Color, vertical: bool, bx: f32, by: f32, inv_v: f32, inv_d: f32 },
}

impl Fill {
    fn grad(top: Color, bottom: Color, vertical: bool, bx: f32, by: f32, bw: f32, bh: f32) -> Fill {
        if top == bottom {
            return Fill::Solid(top);
        }
        Fill::Grad { top, bottom, vertical, bx, by, inv_v: 1.0 / bh.max(1e-3), inv_d: 1.0 / (bw + bh).max(1e-3) }
    }
    fn at(&self, x: f32, y: f32) -> Color {
        match self {
            Fill::Solid(c) => *c,
            Fill::Grad { top, bottom, vertical, bx, by, inv_v, inv_d } => {
                let t = if *vertical { (y - by) * inv_v } else { ((x - bx) + (y - by)) * inv_d };
                top.mix(*bottom, t)
            }
        }
    }
    /// [`blend`] of the pixels of `run`, which starts at column `x`, with the colours of a gradient that is not vertical.
    fn diagonal_run(&self, run: &mut [u32], x: usize, py: f32, cov: f32) {
        let Fill::Grad { top, bottom, bx, by, inv_d, .. } = *self else { return };
        let at = |x: usize| ((x as i32 as f32 + 0.5 - bx) + (py - by)) * inv_d;
        // Positions only rise along a row, so none is NaN if the ends are not.
        if run.len() < 8 || at(x).is_nan() || at(x + run.len() - 1).is_nan() {
            for (i, dst) in run.iter_mut().enumerate() {
                blend(dst, self.at((x + i) as f32 + 0.5, py), cov);
            }
            return;
        }
        let piece = Piece { from: 0.0, span: 1.0, a: channels(top), b: channels(bottom) };
        let mut ts = [0.0f32; 64];
        for (k, run) in run.chunks_mut(64).enumerate() {
            let ts = &mut ts[..run.len()];
            for (j, t) in ts.iter_mut().enumerate() {
                *t = at(x + k * 64 + j);
            }
            piece_run(run, ts, &[cov], Blend::Over, &piece);
        }
    }
}

fn sd_round(px: f32, py: f32, cx: f32, cy: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let r = r.min(hx).min(hy).max(0.0);
    let qx = (px - cx).abs() - (hx - r);
    let qy = (py - cy).abs() - (hy - r);
    let (ox, oy) = (qx.max(0.0), qy.max(0.0));
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

fn sd_ellipse(px: f32, py: f32, cx: f32, cy: f32, a: f32, b: f32) -> f32 {
    let (a, b) = (a.max(1e-3), b.max(1e-3));
    let (dx, dy) = ((px - cx) / a, (py - cy) / b);
    ((dx * dx + dy * dy).sqrt() - 1.0) * a.min(b)
}

fn seg_dist(px: f32, py: f32, a: Point, b: Point) -> f32 {
    let (vx, vy) = (b.x - a.x, b.y - a.y);
    let (wx, wy) = (px - a.x, py - a.y);
    let l2 = vx * vx + vy * vy;
    // A point has v = 0 and so t = 0, whatever it is divided by.
    let t = ((wx * vx + wy * vy) / if l2 > 0.0 { l2 } else { 1.0 }).clamp(0.0, 1.0);
    let (dx, dy) = (wx - vx * t, wy - vy * t);
    (dx * dx + dy * dy).sqrt()
}

fn poly_dist(pts: &[Point], closed: bool, px: f32, py: f32) -> f32 {
    let n = pts.len();
    let mut d = f32::MAX;
    let last = if closed { n } else { n.saturating_sub(1) };
    for i in 0..last {
        d = d.min(seg_dist(px, py, pts[i], pts[(i + 1) % n]));
    }
    d
}

fn poly_signed(pts: &[Point], px: f32, py: f32) -> f32 {
    let n = pts.len();
    let mut inside = false;
    let mut j = n - 1;
    for i in 0..n {
        let (a, b) = (pts[i], pts[j]);
        if (a.y > py) != (b.y > py) && px < (b.x - a.x) * (py - a.y) / (b.y - a.y) + a.x {
            inside = !inside;
        }
        j = i;
    }
    let d = poly_dist(pts, true, px, py);
    if inside {
        -d
    } else {
        d
    }
}

/// A segment that reaches `reach` past its line, for a walk down the rows.
#[derive(Clone, Copy)]
struct Seg {
    a: Point,
    b: Point,
    reach: f64,
    top: f64,
    bottom: f64,
    left: f64,
    right: f64,
    slope: f64,
    half: f64,
    far: bool,
}

impl Seg {
    fn new(a: Point, b: Point, reach: f64) -> Seg {
        let (ax, ay, bx, by) = (a.x as f64, a.y as f64, b.x as f64, b.y as f64);
        let (vx, vy) = (bx - ax, by - ay);
        // Past 65536 the rounding of `seg_dist` can exceed AA_GUARD, so there the pixels to measure are found exactly.
        let far = [ax, ay, bx, by, reach].iter().any(|v| v.abs() > (EXACT / 64.0) as f64);
        Seg {
            a,
            b,
            reach,
            top: ay.min(by) - reach,
            bottom: ay.max(by) + reach,
            left: ax.min(bx) - reach,
            right: ax.max(bx) + reach,
            slope: vx / vy,
            half: reach * (vx * vx + vy * vy).sqrt() / vy.abs(),
            far,
        }
    }
    /// Columns of `x0..x1` that hold every pixel of row `py` within reach: the box of the segment cut by the band around its
    /// line. For a level line the band has no ends: they come out infinite or NaN, and the box is left.
    #[inline(always)]
    fn span(&self, py: f32, x0: usize, x1: usize) -> (usize, usize) {
        let py = py as f64;
        if self.far {
            let span = capsule_row_span(self.a.x as f64, self.a.y as f64, self.b.x as f64, self.b.y as f64, self.reach, py);
            return span.and_then(|(l, h)| int_x_range(l - 0.01, h + 0.01, x0, x1)).map_or((x1, x1), |(l, h)| (l, h + 1));
        }
        let mid = self.a.x as f64 + (py - self.a.y as f64) * self.slope;
        let (l, h) = (mid - self.half, mid + self.half);
        let (l, h) = (if l > self.left { l } else { self.left }, if h < self.right { h } else { self.right });
        (((l - 0.5) as i32).max(x0 as i32) as usize, ((h + 0.5) as i32).clamp(0, x1 as i32) as usize)
    }
    /// The distances of a block of pixels from column `x`.
    #[inline(always)]
    fn dists(&self, x: usize, py: f32) -> Lanes {
        lanes(x, |px| seg_dist(px, py, self.a, self.b))
    }
}

/// The segments of a polyline: each row looks only at those that can reach it.
struct Edges {
    all: Vec<Seg>,
    live: usize,
    next: usize,
}

impl Edges {
    /// The first `count` segments, each reaching `reach` past its ends; the last one goes back to the first point.
    fn new(pts: &[Point], count: usize, reach: f64) -> Edges {
        let mut all: Vec<_> = pts.iter().zip(pts[1..].iter().chain(&pts[..1])).take(count).map(|(&a, &b)| Seg::new(a, b, reach)).collect();
        all.sort_unstable_by(|a, b| a.top.total_cmp(&b.top));
        Edges { all, live: 0, next: 0 }
    }
    /// The segments that reach row `py`, which must not be above the row of the last call. They are kept at the front of `all`.
    fn at(&mut self, py: f64) -> &[Seg] {
        let mut n = 0;
        for i in (0..self.live).chain(self.next..self.all.len()) {
            if self.all[i].top > py {
                break;
            }
            self.next = self.next.max(i + 1);
            if self.all[i].bottom >= py {
                self.all[n] = self.all[i];
                n += 1;
            }
        }
        self.live = n;
        &self.all[..n]
    }
}

/// Pixels measured and blended at once: the width of the vector registers of the default targets.
const LANES: usize = 4;
type Lanes = [f32; LANES];
/// `KEEP[n]` has all bits set in the first `n` of a block.
const KEEP: [[u32; LANES]; LANES + 1] = [[0, 0, 0, 0], [!0, 0, 0, 0], [!0, !0, 0, 0], [!0, !0, !0, 0], [!0; LANES]];

/// `f` of the centres of the pixels from column `x`.
#[inline(always)]
fn lanes(x: usize, f: impl Fn(f32) -> f32) -> Lanes {
    let mut out = [0.0; LANES];
    for (i, o) in out.iter_mut().enumerate() {
        *o = f((x as i32 + i as i32) as f32 + 0.5);
    }
    out
}

/// Lowers `near`, which starts at column `x0`, to the distances of the pixels `l..h` from `seg`. It must be a block longer than the row.
#[inline(always)]
fn nearer(near: &mut [f32], x0: usize, seg: &Seg, py: f32, l: usize, h: usize) {
    let mut x = l;
    while x < h {
        let (d, near) = (seg.dists(x, py), &mut near[x - x0..x - x0 + LANES]);
        // Past the row the distance becomes NaN, which is below nothing.
        let d: [_; LANES] = std::array::from_fn(|i| f32::from_bits(d[i].to_bits() | !KEEP[(h - x).min(LANES)][i]));
        for (n, d) in near.iter_mut().zip(d) {
            *n = if d < *n { d } else { *n };
        }
        x += LANES;
    }
}

/// A [`Shape`] in device pixels.
#[derive(Clone, Copy)]
struct Sdf {
    ellipse: bool,
    cx: f32,
    cy: f32,
    hx: f32,
    hy: f32,
    r: f32,
}

impl Sdf {
    fn new(shape: Shape, s: f32) -> Sdf {
        let (rect, ellipse, r) = match shape {
            Shape::Ellipse(r) => (r, true, 0.0),
            Shape::Round(r, k) => (r, false, k),
        };
        Sdf { ellipse, cx: (rect.x + rect.w * 0.5) * s, cy: (rect.y + rect.h * 0.5) * s, hx: rect.w * 0.5 * s, hy: rect.h * 0.5 * s, r: r * s }
    }
    fn dist(&self, px: f32, py: f32) -> f32 {
        if self.ellipse {
            sd_ellipse(px, py, self.cx, self.cy, self.hx, self.hy)
        } else {
            sd_round(px, py, self.cx, self.cy, self.hx, self.hy, self.r)
        }
    }
    /// The coverage of a block of pixels from column `x`: a smoothstep over the feather `f`, or an anti-aliased edge up to `f` = 1. A NaN is 0.
    #[inline(always)]
    fn cover(&self, x: usize, py: f32, f: f32) -> Lanes {
        // Each choice is made for the whole block, so that the pixels go through every step side by side.
        let mut v = if self.ellipse {
            lanes(x, |px| sd_ellipse(px, py, self.cx, self.cy, self.hx, self.hy))
        } else {
            lanes(x, |px| sd_round(px, py, self.cx, self.cy, self.hx, self.hy, self.r))
        };
        if f > 1.0 {
            for v in &mut v {
                *v = smooth(-*v / f);
            }
        } else {
            for v in &mut v {
                *v = (0.5 - *v).clamp(0.0, 1.0);
            }
        }
        for v in &mut v {
            *v = if *v > 0.0 { *v } else { 0.0 };
        }
        v
    }
    fn bb(&self, pad: f32) -> [f32; 4] {
        [self.cx - self.hx - pad, self.cy - self.hy - pad, self.cx + self.hx + pad, self.cy + self.hy + pad]
    }
    /// The corner radius as `sd_round` clamps it.
    fn corner(&self) -> f32 {
        self.r.min(self.hx).min(self.hy).max(0.0)
    }
    /// Per column `x0..x1` for [`Sdf::dists`] of a rounded rectangle: the side offset, and the distance where a side is nearest.
    fn cols(&self, x0: usize, x1: usize) -> Vec<(f32, f32)> {
        let rc = self.corner();
        (x0..x1)
            .map(|x| {
                let px = x as f32 + 0.5;
                let a = (px - self.cx).abs() - (self.hx - rc);
                (a, ((a.max(0.0) * a.max(0.0)).sqrt() + a.min(0.0)) - rc)
            })
            .collect()
    }
    /// [`Sdf::dist`] of the pixels `lo..lo + out.len()` in row `py`, with `cols` their [`Sdf::cols`]. Where a rounded rectangle's
    /// nearest edge is a side, its distance depends on the column alone; where it is the top or bottom edge, on the row alone.
    /// Each is computed once with the operations of `sd_round` and `sd_ellipse`, so the values are equal bit for bit.
    fn dists(&self, cols: &[(f32, f32)], lo: usize, py: f32, out: &mut [f32]) {
        if self.ellipse || ![self.cx, self.cy, self.hx, self.hy, self.r].iter().all(|v| v.is_finite()) {
            for (i, o) in out.iter_mut().enumerate() {
                *o = self.dist((lo + i) as i32 as f32 + 0.5, py);
            }
        } else {
            // `b` is the row's offset past the straight edges; a column is on a side where `a >= b`, see `cols`.
            let b = (py - self.cy).abs() - (self.hy - self.corner());
            let ob = b.max(0.0);
            let row = ((ob * ob).sqrt() + b.min(0.0)) - self.corner();
            for (o, c) in out.iter_mut().zip(cols) {
                *o = if c.0 >= b { c.1 } else { row };
            }
            // Past the top or bottom edge, a column with a positive side offset lies on the corner arc: measure it.
            if b > 0.0 {
                for (i, (o, c)) in out.iter_mut().zip(cols).enumerate() {
                    if c.0 > 0.0 {
                        *o = self.dist((lo + i) as f32 + 0.5, py);
                    }
                }
            }
        }
    }
}

/// A [`Paint`] resolved to device pixels.
enum Shader {
    Solid(Color),
    Linear {
        stops: Stops,
        ox: f32,
        oy: f32,
        dx: f32,
        dy: f32,
    },
    /// Focal radial in the unit space of the ellipse: `e` is centre − focus, `a` = |e|² − 1.
    Radial {
        stops: Stops,
        fx: f32,
        fy: f32,
        irx: f32,
        iry: f32,
        ex: f32,
        ey: f32,
        a: f32,
    },
    Conic {
        stops: Stops,
        cx: f32,
        cy: f32,
        start: f32,
    },
}

impl Shader {
    fn new(paint: &Paint, sh: &Sdf, s: f32) -> Shader {
        match *paint {
            Paint::Solid(c) => Shader::Solid(c),
            Paint::Linear { stops, angle } => {
                let (c, n) = (angle.cos(), angle.sin());
                let he = (c.abs() * sh.hx + n.abs() * sh.hy).max(1e-3);
                Shader::Linear { stops, ox: sh.cx - c * he, oy: sh.cy - n * he, dx: c / (2.0 * he), dy: n / (2.0 * he) }
            }
            Paint::Radial { stops, center, rx, ry, focus } => {
                let (irx, iry) = (1.0 / (rx * s).max(1e-3), 1.0 / (ry * s).max(1e-3));
                let (mut ex, mut ey) = ((center.x - focus.x) * s * irx, (center.y - focus.y) * s * iry);
                let l = (ex * ex + ey * ey).sqrt();
                if l > 0.98 {
                    ex *= 0.98 / l;
                    ey *= 0.98 / l;
                }
                let (fx, fy) = (center.x * s - ex / irx, center.y * s - ey / iry);
                Shader::Radial { stops, fx, fy, irx, iry, ex, ey, a: ex * ex + ey * ey - 1.0 }
            }
            Paint::Conic { stops, center, start } => Shader::Conic { stops, cx: center.x * s, cy: center.y * s, start },
        }
    }
    fn at(&self, px: f32, py: f32) -> Color {
        match self {
            Shader::Solid(c) => *c,
            Shader::Linear { stops, ox, oy, dx, dy } => stops.at((px - ox) * dx + (py - oy) * dy),
            Shader::Radial { stops, fx, fy, irx, iry, ex, ey, a } => {
                let (qx, qy) = ((px - fx) * irx, (py - fy) * iry);
                let de = qx * ex + qy * ey;
                stops.at((de - (de * de - a * (qx * qx + qy * qy)).max(0.0).sqrt()) / a)
            }
            Shader::Conic { stops, cx, cy, start } => stops.at(((py - cy).atan2(px - cx) - start).rem_euclid(std::f32::consts::TAU) / std::f32::consts::TAU),
        }
    }
    /// The colour `stops.at(t)` gives, the piece of the gradient `t` falls in, and whether every channel
    /// is clear of a rounding boundary by 0.001 before it is rounded (the arithmetic of `Color::mix` is off
    /// by under 0.0001 at 255, so between two such points of one piece with one colour no channel can
    /// round another way).
    fn stop_colour(stops: &Stops, t: f32) -> (Color, usize, bool) {
        let n = stops.len();
        if !(t > stops.get(0).0) {
            return (stops.at(t), 0, true);
        }
        for i in 1..n {
            let (p1, c1) = stops.get(i);
            if t <= p1 {
                let (p0, c0) = stops.get(i - 1);
                let span = p1 - p0;
                let tt = (if span > 0.0 { (t - p0) / span } else { 1.0 }).clamp(0.0, 1.0);
                let clear = [(c0.r(), c1.r()), (c0.g(), c1.g()), (c0.b(), c1.b()), (c0.a(), c1.a())].iter().all(|&(a, b)| {
                    let v = a as f32 * (1.0 - tt) + b as f32 * tt;
                    ((v - v.floor()) - 0.5).abs() > 1.0e-3
                });
                return (c0.mix(c1, tt), i, clear);
            }
        }
        (stops.at(t), n, true)
    }
}

impl Shader {
    /// The gradient positions of the pixels from column `x`, as [`Shader::at`] computes them. Those of a conic gradient are
    /// estimates instead; the result is how far off one can be, else 0.
    #[inline(always)]
    fn positions(&self, x: usize, py: f32, ts: &mut [f32]) -> f32 {
        let px = |j: usize| (x as i32 + j as i32) as f32 + 0.5;
        match *self {
            Shader::Solid(_) => {}
            Shader::Linear { ox, oy, dx, dy, .. } => {
                let k = (py - oy) * dy;
                for (j, t) in ts.iter_mut().enumerate() {
                    *t = (px(j) - ox) * dx + k;
                }
            }
            Shader::Radial { fx, fy, irx, iry, ex, ey, a, .. } => {
                let qy = (py - fy) * iry;
                let (qyey, qy2) = (qy * ey, qy * qy);
                for (j, t) in ts.iter_mut().enumerate() {
                    let qx = (px(j) - fx) * irx;
                    let de = qx * ex + qyey;
                    *t = (de - (de * de - a * (qx * qx + qy2)).max(0.0).sqrt()) / a;
                }
            }
            Shader::Conic { cx, cy, start, .. } => {
                let start = start as f64 / std::f32::consts::TAU as f64;
                let (dy, from) = (py - cy, (start - start.round()) as f32);
                for (j, t) in ts.iter_mut().enumerate() {
                    let t0 = turns(dy, px(j) - cx) - from;
                    *t = if t0 < 0.0 { t0 + 1.0 } else { t0 };
                }
                // `atan2` and `turns` are each off by a few units in the last place, under 2e-7 together; the exact way also
                // rounds the angle after taking `start` off. The rest is margin.
                return 1.0e-6 + start.abs() as f32 * 2.0e-7;
            }
        }
        0.0
    }
}

/// `atan2(y, x)` in turns, without a branch or a call (Abramowitz and Stegun 4.4.49, error under 2e-8 rad before rounding).
/// NaN where both are zero.
#[inline(always)]
fn turns(y: f32, x: f32) -> f32 {
    let (ax, ay) = (x.abs(), y.abs());
    let steep = ax < ay;
    let z = if steep { ax / ay } else { ay / ax };
    let q = z * z;
    let p = 1.0
        + q * (-0.333_331_45
            + q * (0.199_935_5 + q * (-0.142_089 + q * (0.106_562_64 + q * (-0.075_289_64 + q * (0.042_909_61 + q * (-0.016_165_737 + q * 0.002_866_225_7)))))));
    let t = z * p * (0.5 * std::f32::consts::FRAC_1_PI);
    let t = if steep { 0.25 - t } else { t };
    let t = if x < 0.0 { 0.5 - t } else { t };
    if y < 0.0 {
        -t
    } else {
        t
    }
}

/// Pixels a gradient paints at once.
const CHUNK: usize = 64;

/// A gradient cut at its stops: `pieces[i]` holds the positions up to `end[i]`.
struct Ramp {
    end: [f32; 7],
    pieces: [Piece; 7],
}

impl Ramp {
    fn new(shader: &Shader) -> Ramp {
        let mut p = Ramp { end: [f32::INFINITY; 7], pieces: [Piece { from: 0.0, span: 1.0, a: [0.0; 4], b: [0.0; 4] }; 7] };
        if let Shader::Linear { stops, .. } | Shader::Radial { stops, .. } | Shader::Conic { stops, .. } = shader {
            let n = stops.len();
            let one = |c: Color| Piece { from: 0.0, span: 1.0, a: channels(c), b: channels(c) };
            p.end[0] = stops.get(0).0;
            p.pieces[0] = one(stops.first());
            for i in 1..n {
                let ((p0, c0), (p1, c1)) = (stops.get(i - 1), stops.get(i));
                p.end[i] = p1;
                p.pieces[i] = Piece { from: p0, span: p1 - p0, a: channels(c0), b: channels(c1) };
            }
            p.pieces[n] = one(stops.last());
        }
        p
    }
    /// [`compose`] of the pixels of `run`, at most [`CHUNK`] from column `x`, with the colours of `shader` at the coverages `cov`,
    /// one per pixel or a single one for all.
    fn paint(&self, shader: &Shader, run: &mut [u32], x: usize, py: f32, cov: &[f32], mode: Blend) {
        let mut ts = [0.0f32; CHUNK];
        let ts = &mut ts[..run.len()];
        let off = shader.positions(x, py, ts);
        let mut i = 0;
        // One stretch of pixels per piece. As in `Stops::at`, a NaN belongs to the first one.
        while i < ts.len() {
            let p = self.end.iter().position(|&end| !(ts[i] > end)).unwrap_or(0);
            let (from, to) = (if p > 0 { self.end[p - 1] } else { f32::NEG_INFINITY }, self.end[p]);
            let out = |t: f32| (t > to) | ((p > 0) & !(t > from));
            let rest = &ts[i..];
            // Eight at a time as far as that goes.
            let n = 8 * rest.chunks_exact(8).take_while(|ts| !ts.iter().fold(false, |any, &t| any | out(t))).count();
            let n = n + rest[n..].iter().position(|&t| out(t)).unwrap_or(rest.len() - n);
            let (run, ts, cov) = (&mut run[i..i + n], &mut ts[i..i + n], if cov.len() == 1 { cov } else { &cov[i..i + n] });
            if off > 0.0 {
                self.pieces[p].paint_sure(run, ts, cov, mode, (from.max(0.0), to.min(1.0), off), |j| shader.at((x + i + j) as f32 + 0.5, py));
            } else {
                // One colour, wherever the pixels are in it, and now no NaN.
                if p == 0 {
                    ts.fill(0.0);
                }
                piece_run(run, ts, cov, mode, &self.pieces[p]);
            }
            i += n;
        }
    }
}

/// erfc for the shadow falloff (Abramowitz and Stegun 7.1.27, error under 5e-4, no `exp`).
fn erfc(x: f32) -> f32 {
    let z = x.abs();
    let p = 1.0 + z * (0.278393 + z * (0.230389 + z * (0.000972 + z * 0.078108)));
    let p2 = p * p;
    let r = 1.0 / (p2 * p2);
    if x >= 0.0 {
        r
    } else {
        2.0 - r
    }
}

fn channels(c: Color) -> [f32; 4] {
    [c.r() as f32, c.g() as f32, c.b() as f32, c.a() as f32]
}

fn smooth(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn bounds(pts: &[Point]) -> [f32; 4] {
    let mut b = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
    for p in pts {
        b = [b[0].min(p.x), b[1].min(p.y), b[2].max(p.x), b[3].max(p.y)];
    }
    b
}

// Coverage is rounded to 1 or 0 once distance passes 0.5; this margin keeps fast paths away from that edge.
const AA_GUARD: f64 = 0.05;
// Pixel positions up to here are exact to a quarter pixel in f32; paths that skip measuring stay below it.
const EXACT: f32 = 4_194_304.0;

fn int_x_range(lo_px: f64, hi_px: f64, x0: usize, x1: usize) -> Option<(usize, usize)> {
    if hi_px < lo_px || x1 <= x0 {
        return None;
    }
    let lo = ((lo_px - 0.5).ceil() as i64).max(x0 as i64);
    let hi = ((hi_px - 0.5).floor() as i64).min(x1 as i64 - 1);
    (lo <= hi).then_some((lo as usize, hi as usize))
}

/// The pixels `inset` or more inside the sides of a box: from the first to one past the last.
/// Up to half of [`EXACT`] all rounding together stays under half a pixel.
fn even_columns(cx: f32, hx: f32, inset: f32, x0: usize, x1: usize) -> Option<(usize, usize)> {
    let half = hx - inset;
    if !(half >= 0.0 && hx <= EXACT * 0.5 && cx.abs() <= EXACT) {
        return None;
    }
    int_x_range(cx as f64 - half as f64, cx as f64 + half as f64, x0, x1).map(|(l, h)| (l, h + 1))
}

/// The columns in which every clip has one coverage per row: a clip is a filled rounded rectangle.
fn clip_columns(clips: &[Clip], x0: usize, x1: usize) -> Option<(usize, usize)> {
    clips.iter().try_fold((x0, x1), |(l, h), c| even_columns(c.cx, c.hx, c.r.min(c.hx).min(c.hy).max(0.0).max(1.0), l, h))
}

/// `l..h` inside [`clip_columns`], if it is long enough for [`Framebuffer::fill_row`] and no clip touches it; else none, at `end`.
/// `cov` must be the clip function of the caller's pixel loop: they differ for clips with infinite edges.
#[inline(always)]
fn clear_run(l: usize, h: usize, end: usize, cov: impl FnOnce(f32) -> f32) -> (usize, usize) {
    if h >= l.saturating_add(8) && cov(l as f32 + 0.5) == 1.0 {
        (l, h)
    } else {
        (end, end)
    }
}

fn capsule_row_span(ax: f64, ay: f64, bx: f64, by: f64, r: f64, py: f64) -> Option<(f64, f64)> {
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    for (cx, cy) in [(ax, ay), (bx, by)] {
        let dy = py - cy;
        if dy.abs() <= r {
            let dx = (r * r - dy * dy).max(0.0).sqrt();
            lo = lo.min(cx - dx);
            hi = hi.max(cx + dx);
        }
    }
    let (vx, vy) = (bx - ax, by - ay);
    let l = (vx * vx + vy * vy).sqrt();
    if l > 0.0 && vy != 0.0 {
        let (nx, ny) = (-vy / l, vx / l);
        for sign in [1.0f64, -1.0] {
            let t = (py - ay - sign * r * ny) / vy;
            if (0.0..=1.0).contains(&t) {
                let x = ax + t * vx + sign * r * nx;
                lo = lo.min(x);
                hi = hi.max(x);
            }
        }
    }
    (lo <= hi).then_some((lo, hi))
}

fn clips_cover(clips: &[Clip], x0: usize, y0: usize, x1: usize, y1: usize) -> bool {
    if clips.is_empty() || x0 >= x1 || y0 >= y1 {
        return true;
    }
    let (l, t, r, b) = (x0 as f32 + 0.5, y0 as f32 + 0.5, x1 as f32 - 0.5, y1 as f32 - 0.5);
    clips.iter().all(|c| {
        let ok = |px, py| sd_round(px, py, c.cx, c.cy, c.hx, c.hy, c.r) <= -0.5 - AA_GUARD as f32;
        ok(l, t) && ok(r, t) && ok(l, b) && ok(r, b)
    })
}

#[inline]
fn clip_factor(clips: &[Clip], no_clip: bool, px: f32, py: f32) -> f32 {
    if no_clip {
        return 1.0;
    }
    let margin = 0.5 + AA_GUARD as f32;
    let mut inside = true;
    for c in clips {
        let (dx, dy) = ((px - c.cx).abs(), (py - c.cy).abs());
        if dx >= c.hx + margin || dy >= c.hy + margin {
            return 0.0;
        }
        let r = c.r.min(c.hx).min(c.hy).max(0.0);
        if dx > c.hx - r - margin || dy > c.hy - r - margin {
            inside = false;
        }
    }
    if inside {
        1.0
    } else {
        clip_coverage(clips, px, py)
    }
}

/// The clips over a shape, for a walk down its rows. `cov` is the clip function of a pixel.
struct RowClip<F> {
    cov: F,
    no_clip: bool,
    cols: (usize, usize),
}

impl<F: Fn(f32, f32) -> f32> RowClip<F> {
    fn new(clips: &[Clip], (x0, y0, x1, y1): (usize, usize, usize, usize), cov: F) -> Self {
        let no_clip = clips_cover(clips, x0, y0, x1, y1);
        RowClip { cov, no_clip, cols: if no_clip { (0, usize::MAX) } else { clip_columns(clips, x0, x1).unwrap_or((0, 0)) } }
    }
    /// The columns of row `py` that no clip touches.
    #[inline(always)]
    fn row(&self, py: f32) -> (usize, usize) {
        if self.no_clip || (self.cols.0 < self.cols.1 && (self.cov)(self.cols.0 as f32 + 0.5, py) == 1.0) {
            self.cols
        } else {
            (0, 0)
        }
    }
    /// The coverages `cov` of the block at column `x`, times those of the clips. `clear` is [`RowClip::row`] of the row.
    #[inline(always)]
    fn apply(&self, clear: (usize, usize), x: usize, py: f32, mut cov: Lanes) -> Lanes {
        if x >= clear.0 && x < clear.1.saturating_sub(LANES - 1) {
            return cov;
        }
        for (i, c) in cov.iter_mut().enumerate() {
            if *c > 0.0 {
                *c *= (self.cov)((x as i32 + i as i32) as f32 + 0.5, py);
            }
        }
        cov
    }
}

impl Framebuffer {
    pub fn new(width: usize, height: usize) -> Self {
        Self { width, height, pixels: vec![0; width * height], glyphs: GlyphCache::default() }
    }

    pub fn clear(&mut self, c: Color) {
        let v = c.0 & 0x00ff_ffff;
        for p in self.pixels.iter_mut() {
            *p = v;
        }
    }

    /// PPM (P6) bytes, for tests and CI artefacts.
    pub fn to_ppm(&self) -> Vec<u8> {
        let mut out = format!("P6\n{} {}\n255\n", self.width, self.height).into_bytes();
        for p in &self.pixels {
            out.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8]);
        }
        out
    }

    /// Paints `scene`. Scene units are multiplied by `scale` (the backing scale of the display).
    pub fn replay(&mut self, scene: &Scene, scale: f32) {
        let s = scale;
        let mut clips: Vec<Clip> = Vec::new();
        let mut font = FontId::DEFAULT;
        for cmd in &scene.cmds {
            match cmd {
                Cmd::FillEllipse { rect, top, bottom, diagonal } => {
                    let (x, y, w, h) = (rect.x * s, rect.y * s, rect.w * s, rect.h * s);
                    let fill = Fill::grad(*top, *bottom, !*diagonal, x, y, w, h);
                    self.paint_fill_ellipse(&clips, Rect::new(x, y, w, h), &fill);
                }
                Cmd::StrokeEllipse { rect, color, width } => {
                    let (x, y, w, h) = (rect.x * s, rect.y * s, rect.w * s, rect.h * s);
                    let hw = (width * s).max(1.0) * 0.5;
                    self.paint_stroke_ellipse(&clips, Rect::new(x, y, w, h), hw, *color);
                }
                Cmd::FillRoundRect { rect, radius, top, bottom, vertical } => {
                    let (x, y, w, h) = (rect.x * s, rect.y * s, rect.w * s, rect.h * s);
                    let fill = Fill::grad(*top, *bottom, *vertical, x, y, w, h);
                    self.paint_round(&clips, Rect::new(x, y, w, h), radius * s, None, &fill);
                }
                Cmd::FillRect { rect, top, bottom, vertical } => {
                    let (x, y, w, h) = (rect.x * s, rect.y * s, rect.w * s, rect.h * s);
                    let fill = Fill::grad(*top, *bottom, *vertical, x, y, w, h);
                    if !self.fill_rect_aligned(&clips, x, y, w, h, &fill) {
                        self.paint_round(&clips, Rect::new(x, y, w, h), 0.0, None, &fill);
                    }
                }
                Cmd::StrokeRoundRect { rect, radius, color, width } => {
                    let (x, y, w, h) = (rect.x * s, rect.y * s, rect.w * s, rect.h * s);
                    let hw = (width * s).max(1.0) * 0.5;
                    self.paint_round(&clips, Rect::new(x, y, w, h), radius * s, Some(hw), &Fill::Solid(*color));
                }
                Cmd::Line { a, b, color, width } => {
                    let (a, b) = (a.mul(s), b.mul(s));
                    let hw = (width * s).max(1.0) * 0.5;
                    self.paint_line(&clips, a, b, hw, *color);
                }
                Cmd::FillPoly { pts, top, bottom, diagonal } => {
                    if pts.len() < 3 {
                        continue;
                    }
                    let pts: Vec<Point> = pts.iter().map(|p| p.mul(s)).collect();
                    let bb = bounds(&pts);
                    let fill = Fill::grad(*top, *bottom, !*diagonal, bb[0], bb[1], bb[2] - bb[0], bb[3] - bb[1]);
                    self.paint_poly(&clips, &pts, bb, &fill);
                }
                Cmd::StrokePoly { pts, color, width, closed } => {
                    if pts.len() < 2 {
                        continue;
                    }
                    let pts: Vec<Point> = pts.iter().map(|p| p.mul(s)).collect();
                    self.paint_polyline(&clips, &pts, *closed, (width * s).max(1.0) * 0.5, *color);
                }
                Cmd::StrokeArc { center, radius, from, to, color, width } => {
                    let (c, r) = (center.mul(s), radius * s);
                    let steps = (((to - from).abs() * r / 2.0).ceil() as usize).clamp(4, 512);
                    let pts: Vec<Point> = (0..=steps)
                        .map(|i| {
                            let a = from + (to - from) * i as f32 / steps as f32;
                            Point::new(c.x + r * a.cos(), c.y + r * a.sin())
                        })
                        .collect();
                    self.paint_polyline(&clips, &pts, false, (width * s).max(1.0) * 0.5, *color);
                }
                Cmd::Text { at, text, color, size, center } => {
                    let px = text::quantise(size * s);
                    let (pens, total) = text::pen_positions(font, text, px);
                    let x0 = if *center { at.x * s - total * 0.5 } else { at.x * s };
                    let baseline = at.y * s + px * text::MIDDLE;
                    for (c, pen) in pens {
                        let g = self.glyphs.get_in(font, c, px);
                        let ox = (x0 + pen).round() as i64 + g.left as i64;
                        let oy = (baseline - g.top as f32).round() as i64;
                        blit(&mut self.pixels, self.width, self.height, &clips, g, ox, oy, *color);
                    }
                }
                Cmd::ClipRound { rect, radius } => {
                    clips.push(Clip { cx: (rect.x + rect.w * 0.5) * s, cy: (rect.y + rect.h * 0.5) * s, hx: rect.w * 0.5 * s, hy: rect.h * 0.5 * s, r: radius * s });
                }
                Cmd::PopClip => {
                    clips.pop();
                }
                Cmd::Font(f) => font = *f,
                Cmd::Fill { shape, paint, feather, blend } => {
                    let sh = Sdf::new(*shape, s);
                    let shader = Shader::new(paint, &sh, s);
                    let (f, mode) = (feather * s, *blend);
                    if f <= 1.0 && !sh.ellipse {
                        self.shade_round(&clips, &sh, &shader, mode);
                        continue;
                    }
                    self.fill_rows(&clips, &sh, f, &shader, mode);
                }
                Cmd::Shadow { shape, sigma, color } => {
                    let sh = Sdf::new(*shape, s);
                    let sg = (sigma * s).max(0.3);
                    let k = std::f32::consts::FRAC_1_SQRT_2 / sg;
                    let (x0, _, x1, _) = self.area(&clips, sh.bb(sg * 3.5));
                    if x1 - x0 < ROW_MIN {
                        self.shade(&clips, sh.bb(sg * 3.5), |dst, px, py, cc| darken(dst, *color, 0.5 * erfc(sh.dist(px, py) * k) * cc));
                    } else {
                        self.shadow_rows(&clips, &sh, sg * 3.5, k, *color);
                    }
                }
                Cmd::InnerShadow { shape, offset, sigma, color } => {
                    let sh = Sdf::new(*shape, s);
                    let moved = Sdf::new(shape.translated(*offset), s);
                    let k = std::f32::consts::FRAC_1_SQRT_2 / (sigma * s).max(0.3);
                    let (x0, y0, x1, y1) = self.area(&clips, sh.bb(0.0));
                    if sh.ellipse || x1 - x0 < 22 || y1 - y0 < 5 {
                        // flat or narrow: the set-up of two distance rows costs more than it saves
                        self.shade(&clips, sh.bb(0.0), |dst, px, py, cc| {
                            let mask = (0.5 - sh.dist(px, py)).clamp(0.0, 1.0) * cc;
                            if mask > 0.0 {
                                darken(dst, *color, mask * 0.5 * erfc(-moved.dist(px, py) * k));
                            }
                        });
                    } else {
                        self.inner_rows(&clips, &sh, &moved, k, *color);
                    }
                }
                Cmd::Image { img, dest, opacity } => self.image(&clips, img, *dest, *opacity, s),
                _ => {}
            }
        }
    }

    /// Lays `color` over the pixels `l..h` of row `y`, a block at a time, with the coverage `cover` gives for the block at a column.
    #[inline(always)]
    fn cover_row(&mut self, y: usize, l: usize, h: usize, color: Color, mode: Blend, mut cover: impl FnMut(usize) -> Lanes) {
        let mut next = l;
        while next < h {
            let x = next;
            next += LANES;
            let mut cov = cover(x);
            for (c, k) in cov.iter_mut().zip(&KEEP[(h - x).min(LANES)]) {
                *c = f32::from_bits(c.to_bits() & k);
            }
            if cov == [0.0; LANES] {
                continue;
            }
            // A block may reach past the row, with coverage zero there; only at the end of the frame it is done pixel by pixel.
            let rest = &mut self.pixels[y * self.width + x..];
            if let Some(run) = rest.first_chunk_mut() {
                cover_run(run, color, &cov, mode);
            } else {
                for (dst, c) in rest.iter_mut().zip(cov) {
                    if c > 0.0 {
                        compose(dst, color, c, mode);
                    }
                }
            }
        }
    }

    /// Visits every pixel centre in `bb` (plus one pixel) that the clips do not hide entirely,
    /// with the clip coverage there.
    fn shade<F: FnMut(&mut u32, f32, f32, f32)>(&mut self, clips: &[Clip], bb: [f32; 4], mut f: F) {
        let (x0, y0, x1, y1) = self.area(clips, bb);
        for y in y0..y1 {
            let py = y as f32 + 0.5;
            for x in x0..x1 {
                let px = x as f32 + 0.5;
                let cc = clip_coverage(clips, px, py);
                if cc > 0.0 {
                    f(&mut self.pixels[y * self.width + x], px, py, cc);
                }
            }
        }
    }

    /// A feathered fill (or an ellipse's anti-aliased edge), a row at a time, over the [`fill_span`] of each row. The arithmetic
    /// per pixel is the plain pass's; the pixels the span leaves out have coverage zero and would not be composed.
    #[inline(never)] // inlined into replay, this cost the knob pages about 1% more instructions
    fn fill_rows(&mut self, clips: &[Clip], sh: &Sdf, f: f32, shader: &Shader, mode: Blend) {
        let (x0, y0, x1, y1) = self.area(clips, sh.bb(0.0));
        // The plain pass: a NaN has no span, and an area this narrow costs less this way (measured).
        if f.is_nan() || x1 - x0 <= if let Shader::Solid(_) = shader { 5 } else { 8 } {
            return self.shade(clips, sh.bb(0.0), |dst, px, py, cc| {
                let d = sh.dist(px, py);
                let cov = if f > 1.0 { smooth(-d / f) } else { (0.5 - d).clamp(0.0, 1.0) } * cc;
                if cov > 0.0 {
                    compose(dst, shader.at(px, py), cov, mode);
                }
            });
        }
        let lim = if f > 1.0 { 0.0 } else { 0.5 };
        let clip = RowClip::new(clips, (x0, y0, x1, y1), |px, py| clip_coverage(clips, px, py));
        let ramp = Ramp::new(shader);
        for y in y0..y1 {
            let py = y as f32 + 0.5;
            let (l, h) = fill_span(sh, py, lim, x0, x1);
            let clear = clip.row(py);
            let cover = |x| clip.apply(clear, x, py, sh.cover(x, py, f));
            if let Shader::Solid(col) = *shader {
                self.cover_row(y, l, h, col, mode, cover);
                continue;
            }
            for x in (l..h).step_by(CHUNK) {
                let n = CHUNK.min(h - x);
                let mut cov = [0.0; CHUNK];
                for i in (0..n).step_by(LANES) {
                    cov[i..i + LANES].copy_from_slice(&cover(x + i));
                }
                let even = cov[1..n].iter().fold(true, |even, &c| even & (c == cov[0]));
                ramp.paint(shader, &mut self.pixels[y * self.width + x..][..n], x, py, &cov[..if even { 1 } else { n }], mode);
            }
        }
    }

    /// A drop shadow, a row at a time, with the arithmetic of the plain pass. Exact: the only pixels it leaves out are at `z` or
    /// farther, where each channel moves by under half a level (see [`cut_z`]).
    #[inline(never)]
    fn shadow_rows(&mut self, clips: &[Clip], sh: &Sdf, pad: f32, k: f32, color: Color) {
        let (x0, y0, x1, y1) = self.area(clips, sh.bb(pad));
        let no_clip = clips_cover(clips, x0, y0, x1, y1);
        let cols = sh.cols(x0, x1);
        let z = cut_z(color.alpha_f());
        let mut cov = vec![0.0f32; x1 - x0];
        for y in y0..y1 {
            let py = y as f32 + 0.5;
            sh.dists(&cols, x0, py, &mut cov);
            for c in cov.iter_mut() {
                *c *= k;
            }
            erfc_row(&mut cov, z);
            for c in cov.iter_mut() {
                *c = 0.5 * *c;
            }
            if !no_clip {
                for (i, c) in cov.iter_mut().enumerate() {
                    let cc = clip_coverage(clips, (x0 + i) as f32 + 0.5, py);
                    *c = if cc > 0.0 { *c * cc } else { 0.0 };
                }
            }
            darken_run(&mut self.pixels[y * self.width + x0..y * self.width + x1], color, &cov);
        }
    }

    /// An inner shadow of a rounded rectangle, a row at a time, from the distance rows of the shape and of the moved shape.
    /// Pixels in the still box are left alone: a pixel `inset` or more inside the moved shape has `moved.dist <= -inset` (with
    /// `inset >= corner radius`, every side term of `sd_round` is at most `-inset`), so its `0.5 * erfc(-moved.dist * k)` is at
    /// most `0.5 * erfc(z)` and it moves by under half a level (see [`cut_z`]). Every other pixel gets the plain pass's
    /// `mask * 0.5 * erfc(-moved.dist * k)`, through [`erfc_row`] and [`darken_run`].
    #[inline(never)]
    fn inner_rows(&mut self, clips: &[Clip], sh: &Sdf, moved: &Sdf, k: f32, color: Color) {
        let (x0, y0, x1, y1) = self.area(clips, sh.bb(0.0));
        let no_clip = clips_cover(clips, x0, y0, x1, y1);
        let z = cut_z(color.alpha_f());
        let inset = (z / k).max(moved.corner()) + 0.5;
        let still = even_columns(moved.cx, moved.hx, inset, x0, x1).filter(|_| moved.cy.abs() <= EXACT && moved.hy <= EXACT * 0.5);
        let (cs, cm) = (sh.cols(x0, x1), moved.cols(x0, x1));
        let (mut mask, mut arg) = (vec![0.0f32; x1 - x0], vec![0.0f32; x1 - x0]);
        for y in y0..y1 {
            let py = y as f32 + 0.5;
            let (gl, gh) = match still {
                Some((l, h)) if (py - moved.cy).abs() <= moved.hy - inset => (l, h),
                _ => (x1, x1),
            };
            for (lo, hi) in [(x0, gl), (gh, x1)] {
                if lo >= hi {
                    continue;
                }
                let (a, b) = (lo - x0, hi - x0);
                sh.dists(&cs[a..b], lo, py, &mut mask[a..b]);
                moved.dists(&cm[a..b], lo, py, &mut arg[a..b]);
                for i in a..b {
                    let cc = if no_clip { 1.0 } else { clip_coverage(clips, (x0 + i) as f32 + 0.5, py) };
                    mask[i] = (0.5 - mask[i]).clamp(0.0, 1.0) * cc;
                    arg[i] = -arg[i] * k;
                }
                erfc_row(&mut arg[a..b], z);
                for i in a..b {
                    arg[i] = if mask[i] > 0.0 { mask[i] * 0.5 * arg[i] } else { 0.0 };
                }
                darken_run(&mut self.pixels[y * self.width + lo..y * self.width + hi], color, &arg[a..b]);
            }
        }
    }

    /// Visits a rounded rectangle, or its outline `hw` to each side, as pieces of rows that have one coverage
    /// each: single pixels at the ends of a row, all pixels between them at once. Between the ends the nearest
    /// edge is above or below, or so far away that a fill is covered and an outline is not.
    fn round_rows<F: FnMut(&mut [u32], usize, f32, f32)>(
        &mut self,
        clips: &[Clip],
        (x0, y0, x1, y1): (usize, usize, usize, usize),
        sh: &Sdf,
        hw: Option<f32>,
        mut paint: F,
    ) {
        let no_clip = clips_cover(clips, x0, y0, x1, y1);
        let corner = |r: f32, hx: f32, hy: f32| r.min(hx).min(hy).max(0.0);
        let clipped = if no_clip { Some((x0, x1)) } else { clip_columns(clips, x0, x1) };
        let (r, near) = (corner(sh.r, sh.hx, sh.hy), hw.unwrap_or(0.0) + 1.0);
        let columns = |inset: f32| clipped.and_then(|(l, h)| even_columns(sh.cx, sh.hx, inset, l, h)).unwrap_or((x1, x1));
        let (beside, corners) = (columns(near), columns(r.max(near)));
        for y in y0..y1 {
            let py = y as f32 + 0.5;
            let row = &mut self.pixels[y * self.width..(y + 1) * self.width];
            let cov = |x: usize| {
                let px = x as f32 + 0.5;
                let d = sh.dist(px, py);
                (0.5 - hw.map_or(d, |hw| d.abs() - hw)).clamp(0.0, 1.0) * if no_clip { 1.0 } else { clip_coverage(clips, px, py) }
            };
            let (a, b) = if (py - sh.cy).abs() <= sh.hy - r { beside } else { corners };
            for x in (x0..a).chain(b..x1) {
                let c = cov(x);
                if c > 0.0 {
                    paint(&mut row[x..=x], x, py, c);
                }
            }
            if a < b {
                let c = cov(a);
                if c > 0.0 {
                    paint(&mut row[a..b], a, py, c);
                }
            }
        }
    }

    fn paint_round(&mut self, clips: &[Clip], b: Rect, r: f32, hw: Option<f32>, fill: &Fill) {
        let sh = Sdf { ellipse: false, cx: b.x + b.w * 0.5, cy: b.y + b.h * 0.5, hx: b.w * 0.5, hy: b.h * 0.5, r };
        let diagonal = matches!(fill, Fill::Grad { vertical: false, .. });
        self.round_rows(clips, self.area(clips, sh.bb(hw.unwrap_or(0.0))), &sh, hw, |run, x, py, cov| {
            if diagonal {
                return fill.diagonal_run(run, x, py, cov);
            }
            let col = fill.at(0.0, py);
            if cov == 1.0 && col.a() == 255 {
                run.fill(col.0 & 0x00ff_ffff);
            } else {
                for dst in run {
                    blend(dst, col, cov);
                }
            }
        });
    }

    fn shade_round(&mut self, clips: &[Clip], sh: &Sdf, shader: &Shader, mode: Blend) {
        const SHORT: usize = 16;
        const SMALL: usize = 24;
        if let Shader::Solid(col) = *shader {
            self.round_rows(clips, self.area(clips, sh.bb(0.0)), sh, None, |run, _x, _py, cov| {
                if let [dst] = run {
                    compose(dst, col, cov, mode);
                } else {
                    apply_run(run, col, cov, mode);
                }
            });
            return;
        }
        struct Short<'a> {
            shader: &'a Shader,
            mode: Blend,
        }
        impl Short<'_> {
            #[inline(never)]
            fn run(&self, run: &mut [u32], x: usize, py: f32, cov: f32) {
                let run = run.iter_mut().enumerate().map(|(i, dst)| (dst, (x + i) as f32 + 0.5));
                match (self.shader, self.mode) {
                    (Shader::Linear { stops, ox, oy, dx, dy }, Blend::Over) => {
                        let k = (py - oy) * dy;
                        run.for_each(|(dst, px)| blend(dst, stops.at((px - ox) * dx + k), cov))
                    }
                    (_, Blend::Over) => run.for_each(|(dst, px)| blend(dst, self.shader.at(px, py), cov)),
                    _ => run.for_each(|(dst, px)| compose(dst, self.shader.at(px, py), cov, self.mode)),
                }
            }
        }
        let short_ctx = Short { shader, mode };
        let narrow = sh.hx * 2.0 <= SHORT as f32 || (sh.hx * 2.0 <= SMALL as f32 && sh.hy * 2.0 <= SMALL as f32);
        if !sh.ellipse && narrow {
            self.round_rows(clips, self.area(clips, sh.bb(0.0)), sh, None, |run, x, py, cov| short_ctx.run(run, x, py, cov));
            return;
        }
        // Built only when the first long run needs it.
        let mut ramp: Option<Ramp> = None;
        self.round_rows(clips, self.area(clips, sh.bb(0.0)), sh, None, |run, x, py, cov| {
            if let [dst] = run {
                let px = x as f32 + 0.5;
                match (shader, mode) {
                    (Shader::Linear { stops, ox, oy, dx, dy }, Blend::Over) => {
                        let k = (py - oy) * dy;
                        blend(dst, stops.at((px - ox) * dx + k), cov);
                    }
                    (_, Blend::Over) => blend(dst, shader.at(px, py), cov),
                    _ => compose(dst, shader.at(px, py), cov, mode),
                }
                return;
            }
            let short = match shader {
                Shader::Linear { stops, .. } | Shader::Radial { stops, .. } | Shader::Conic { stops, .. }
                    if stops.len() > 2 && (stops.first().a() == 0 || stops.last().a() == 0) =>
                {
                    CHUNK
                }
                _ => SHORT,
            };
            if run.len() <= short {
                short_ctx.run(run, x, py, cov);
                return;
            }
            if let Shader::Linear { stops, ox, oy, dx, dy } = shader {
                let k = (py - oy) * dy;
                let t = |i: usize| ((x + i) as f32 + 0.5 - ox) * dx + k;
                let (t0, t1) = (t(0), t(run.len() - 1));
                // The position is monotonic along a row. Both ends in the same piece of the gradient, with the
                // same colour, and no channel near a rounding boundary: every pixel between has that colour.
                let piece = |t: f32| (0..stops.len()).find(|&i| t <= stops.get(i).0);
                if piece(t0) == piece(t1) {
                    let ((c0, s0, ok0), (c1, s1, ok1)) = (Shader::stop_colour(stops, t0), Shader::stop_colour(stops, t1));
                    if ok0 && ok1 && s0 == s1 && c0 == c1 {
                        apply_run(run, c0, cov, mode);
                        return;
                    }
                }
            }
            let ramp = ramp.get_or_insert_with(|| Ramp::new(shader));
            for (k, run) in run.chunks_mut(CHUNK).enumerate() {
                ramp.paint(shader, run, x + k * CHUNK, py, &[cov], mode);
            }
        });
    }

    fn image(&mut self, clips: &[Clip], img: &Image, dest: Rect, opacity: f32, s: f32) {
        let op = opacity.clamp(0.0, 1.0);
        let (x, y, w, h) = (dest.x * s, dest.y * s, dest.w * s, dest.h * s);
        let (iw, ih) = (img.w as usize, img.h as usize);
        if op <= 0.0 || iw == 0 || ih == 0 || !(w > 0.0 && h > 0.0) {
            return;
        }
        let whole = |v: f32| (v - v.round()).abs() < 1e-3;
        if whole(x) && whole(y) && (w - iw as f32).abs() < 1e-3 && (h - ih as f32).abs() < 1e-3 {
            let (ox, oy) = (x.round() as i64, y.round() as i64);
            let (cx0, cy0, cx1, cy1) = clip_box(clips, self.width, self.height);
            let cut = |o: i64, n: usize, lo: usize, hi: usize| (o.max(lo as i64) as usize, o.saturating_add(n as i64).clamp(0, hi as i64) as usize);
            let ((x0, x1), (y0, y1)) = (cut(ox, iw, cx0, cx1), cut(oy, ih, cy0, cy1));
            if x0 >= x1 {
                return;
            }
            let no_clip = x1 - x0 >= 4 && clips_cover(clips, x0, y0, x1, y1);
            let (a, b) = if no_clip {
                (x0, x1)
            } else if x1 - x0 < ROW_MIN {
                (x1, x1)
            } else {
                clip_columns(clips, x0, x1).unwrap_or((x1, x1))
            };
            for y in y0..y1 {
                let row = &mut self.pixels[y * self.width + x0..y * self.width + x1];
                let src = &img.px[(y as i64 - oy) as usize * iw + (x0 as i64 - ox) as usize..][..x1 - x0];
                let k = |x: usize| op * if no_clip { 1.0 } else { clip_coverage(clips, x as f32 + 0.5, y as f32 + 0.5) };
                for x in (x0..a).chain(b..x1) {
                    let k = k(x);
                    if k > 0.0 {
                        over_pre(&mut row[x - x0], unpack(src[x - x0]), k);
                    }
                }
                let k = if a < b { k(a) } else { 0.0 };
                if k > 0.0 {
                    for (row, src) in row[a - x0..b - x0].chunks_mut(16).zip(src[a - x0..b - x0].chunks(16)) {
                        if k == 1.0 && src.iter().fold(!0, |all, t| all & t) >= 0xff00_0000 {
                            for (dst, t) in row.iter_mut().zip(src) {
                                *dst = t & 0x00ff_ffff;
                            }
                        } else {
                            for (dst, t) in row.iter_mut().zip(src) {
                                over_pre(dst, unpack(*t), k);
                            }
                        }
                    }
                }
            }
            return;
        }
        let (su, sv) = (iw as f32 / w, ih as f32 / h);
        let (cx, cy, hx, hy) = (x + w * 0.5, y + h * 0.5, w * 0.5, h * 0.5);
        let area = self.area(clips, [x, y, x + w, y + h]);
        let (nx, ny) = (area.2 - area.0, area.3 - area.1);
        if nx >= 8 && nx * ny >= 128 {
            // [`bilinear`], with each row of texels stretched once for all rows of pixels that use it.
            let texels = |t: f32, n: usize| {
                let (i, last) = (t.floor() as i64, n as i64 - 1);
                (i.clamp(0, last) as usize, i.saturating_add(1).clamp(0, last) as usize, t - t.floor())
            };
            let mix = |a: [f32; 4], b: [f32; 4], t: f32| -> [f32; 4] { std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t) };
            let cols: Vec<_> = (area.0..area.2).map(|c| texels((c as f32 + 0.5 - x) * su - 0.5, iw)).collect();
            let mut rows = [(ih, vec![]), (ih, vec![])];
            self.round_rows(clips, area, &Sdf { ellipse: false, cx, cy, hx, hy, r: 0.0 }, None, |run, c, py, cov| {
                let (a, b, t) = texels((py - y) * sv - 0.5, ih);
                if rows[1].0 == a {
                    rows.swap(0, 1);
                }
                for ((have, row), want) in rows.iter_mut().zip([a, b]) {
                    if *have == want {
                        continue;
                    }
                    let src = &img.px[want * iw..][..iw];
                    *have = want;
                    row.clear();
                    row.extend(cols.iter().map(|&(a, b, t)| mix(unpack(src[a]), unpack(src[b]), t)));
                }
                let k = cov * op;
                if k > 0.0 {
                    for ((dst, p), q) in run.iter_mut().zip(&rows[0].1[c - area.0..]).zip(&rows[1].1[c - area.0..]) {
                        over_pre(dst, mix(*p, *q, t), k);
                    }
                }
            });
            return;
        }
        self.shade(clips, [x, y, x + w, y + h], |dst, px, py, cc| {
            let k = (0.5 - sd_round(px, py, cx, cy, hx, hy, 0.0)).clamp(0.0, 1.0) * cc * op;
            if k > 0.0 {
                over_pre(dst, bilinear(img, (px - x) * su - 0.5, (py - y) * sv - 0.5), k);
            }
        });
    }

    /// The pixels a shape with the box `bb` can touch: one pixel wider, cut to the frame and the clips.
    fn area(&self, clips: &[Clip], bb: [f32; 4]) -> (usize, usize, usize, usize) {
        let (cx0, cy0, cx1, cy1) = clip_box(clips, self.width, self.height);
        let lo = |v: f32| ((v.floor() as i64) - 1).max(0) as usize;
        let hi = |v: f32| ((v.ceil() as i64) + 1).max(0) as usize;
        let (x0, y0, x1, y1) = (lo(bb[0]).max(cx0), lo(bb[1]).max(cy0), hi(bb[2]).min(cx1), hi(bb[3]).min(cy1));
        if x0 < x1 && y0 < y1 {
            (x0, y0, x1, y1)
        } else {
            (0, 0, 0, 0)
        }
    }

    /// Pixels `x0..x1` of row `y` with no clip: one colour for a solid or vertical gradient, else each pixel's own.
    /// Out of line, so that the per-pixel callers compile as they did.
    #[inline(never)]
    fn fill_row(&mut self, y: usize, x0: usize, x1: usize, py: f32, fill: &Fill) {
        let row = &mut self.pixels[y * self.width + x0..y * self.width + x1];
        match fill {
            Fill::Grad { vertical: false, .. } => fill.diagonal_run(row, x0, py, 1.0),
            _ => {
                let col = fill.at(0.0, py);
                if col.a() == 255 {
                    row.fill(col.0 & 0x00ff_ffff);
                } else {
                    blend_run(row, col);
                }
            }
        }
    }

    #[inline(always)]
    fn paint_fill(&mut self, clips: &[Clip], no_clip: bool, x: usize, y: usize, cov: f32, fill: &Fill) {
        let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
        let cc = clip_factor(clips, no_clip, px, py);
        let cov = cov * cc;
        if cov <= 0.0 {
            return;
        }
        let col = fill.at(px, py);
        let dst = &mut self.pixels[y * self.width + x];
        if cov == 1.0 && col.a() == 255 {
            *dst = col.0 & 0x00ff_ffff;
        } else {
            blend(dst, col, cov);
        }
    }

    #[inline]
    fn paint_solid(&mut self, clips: &[Clip], no_clip: bool, x: usize, y: usize, cov: f32, col: Color) {
        let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
        let cc = clip_factor(clips, no_clip, px, py);
        let cov = cov * cc;
        if cov <= 0.0 {
            return;
        }
        let dst = &mut self.pixels[y * self.width + x];
        if cov == 1.0 && col.a() == 255 {
            *dst = col.0 & 0x00ff_ffff;
        } else {
            blend(dst, col, cov);
        }
    }

    #[inline(never)] // as `fill_rows`
    fn paint_fill_ellipse(&mut self, clips: &[Clip], r: Rect, fill: &Fill) {
        let (x, y, w, h) = (r.x, r.y, r.w, r.h);
        let (a, b) = (w * 0.5, h * 0.5);
        let (cx, cy) = (x + a, y + b);
        let bb = [x, y, x + w, y + h];
        if !(w > 0.0 && h > 0.0 && w.is_finite() && h.is_finite() && x.is_finite() && y.is_finite()) {
            self.draw(clips, bb, |px, py| sd_ellipse(px, py, cx, cy, a, b), fill);
            return;
        }
        let (x0, y0, x1, y1) = self.area(clips, bb);
        if x0 == x1 {
            return;
        }
        let no_clip = clips_cover(clips, x0, y0, x1, y1);
        let (cl, ch) = if no_clip { (x0, x1) } else { clip_columns(clips, x0, x1).unwrap_or((x1, x1)) };
        let (ea, eb) = (a.max(1e-3) as f64, b.max(1e-3) as f64);
        let m = ea.min(eb);
        let r_out = 1.0 + (0.5 + AA_GUARD) / m;
        let r_in = 1.0 - (0.5 + AA_GUARD) / m;
        let (r_out2, r_in2) = (r_out * r_out, if r_in > 0.0 { r_in * r_in } else { -1.0 });
        let (cx_f, cy_f) = (cx as f64, cy as f64);
        for yy in y0..y1 {
            let py = yy as f32 + 0.5;
            let ny = (py as f64 - cy_f) / eb;
            let ny2 = ny * ny;
            if ny2 >= r_out2 {
                continue;
            }
            let half_out = ea * (r_out2 - ny2).sqrt() + 1e-3;
            let Some((xl, xh)) = int_x_range(cx_f - half_out, cx_f + half_out, x0, x1) else {
                continue;
            };
            let inner = if r_in > 0.0 && ny2 < r_in2 {
                let half = ea * (r_in2 - ny2).sqrt() - 1e-3;
                if half > 0.0 {
                    int_x_range(cx_f - half, cx_f + half, xl, xh + 1)
                } else {
                    None
                }
            } else {
                None
            };
            let (il, ih) = inner.unwrap_or((usize::MAX, 0));
            let (l, h) = clear_run(il.max(cl), (ih + 1).min(ch), xh + 1, |px| clip_factor(clips, no_clip, px, py));
            if l < h {
                self.fill_row(yy, l, h, py, fill);
            }
            let mut xx = xl;
            while xx <= xh {
                if xx == l {
                    xx = h;
                    continue;
                }
                let px = xx as f32 + 0.5;
                let cov = if xx >= il && xx <= ih { 1.0 } else { (0.5 - sd_ellipse(px, py, cx, cy, a, b)).clamp(0.0, 1.0) };
                if cov > 0.0 {
                    self.paint_fill(clips, no_clip, xx, yy, cov, fill);
                }
                xx += 1;
            }
        }
    }

    fn paint_stroke_ellipse(&mut self, clips: &[Clip], r: Rect, hw: f32, color: Color) {
        let (x, y, w, h) = (r.x, r.y, r.w, r.h);
        let (a, b) = (w * 0.5, h * 0.5);
        let (cx, cy) = (x + a, y + b);
        let bb = [x - hw, y - hw, x + w + hw, y + h + hw];
        if !(w > 0.0 && h > 0.0 && w.is_finite() && h.is_finite() && x.is_finite() && y.is_finite() && hw.is_finite()) {
            self.draw(clips, bb, |px, py| sd_ellipse(px, py, cx, cy, a, b).abs() - hw, &Fill::Solid(color));
            return;
        }
        let (x0, y0, x1, y1) = self.area(clips, bb);
        let no_clip = clips_cover(clips, x0, y0, x1, y1);
        let (ea, eb) = (a.max(1e-3) as f64, b.max(1e-3) as f64);
        let m = ea.min(eb);
        let outer_d = hw as f64 + 0.5 + AA_GUARD;
        let inner_d = hw as f64 - 0.5 - AA_GUARD;
        let r_out = 1.0 + outer_d / m;
        let r_skip = 1.0 - outer_d / m;
        let full = inner_d > 0.0;
        let r_full_hi = 1.0 + inner_d / m;
        let r_full_lo = 1.0 - inner_d / m;
        let r_out2 = r_out * r_out;
        let r_skip2 = if r_skip > 0.0 { r_skip * r_skip } else { -1.0 };
        let r_full_hi2 = if full { r_full_hi * r_full_hi } else { -1.0 };
        let r_full_lo2 = if full && r_full_lo > 0.0 { r_full_lo * r_full_lo } else { -1.0 };
        let (cx_f, cy_f) = (cx as f64, cy as f64);
        for yy in y0..y1 {
            let py = yy as f32 + 0.5;
            let ny = (py as f64 - cy_f) / eb;
            let ny2 = ny * ny;
            if ny2 >= r_out2 {
                continue;
            }
            let half_out = ea * (r_out2 - ny2).sqrt() + 1e-3;
            let Some((xl, xh)) = int_x_range(cx_f - half_out, cx_f + half_out, x0, x1) else {
                continue;
            };
            let hole = if r_skip > 0.0 && ny2 < r_skip2 {
                let half = ea * (r_skip2 - ny2).sqrt() - 1e-3;
                if half > 0.0 {
                    int_x_range(cx_f - half, cx_f + half, xl, xh + 1)
                } else {
                    None
                }
            } else {
                None
            };
            let (full_out, full_in) = if full && ny2 < r_full_hi2 {
                let out = ea * (r_full_hi2 - ny2).sqrt() - 1e-3;
                let inn = if r_full_lo > 0.0 && ny2 < r_full_lo2 { ea * (r_full_lo2 - ny2).sqrt() + 1e-3 } else { 0.0 };
                (out, inn)
            } else {
                (-1.0, 0.0)
            };
            let mut spans = [(0usize, 0usize); 2];
            let mut ns = 0;
            match hole {
                Some((hl, hh)) => {
                    if xl < hl {
                        spans[ns] = (xl, hl - 1);
                        ns += 1;
                    }
                    if hh < xh {
                        spans[ns] = (hh + 1, xh);
                        ns += 1;
                    }
                }
                None => {
                    spans[0] = (xl, xh);
                    ns = 1;
                }
            }
            for &(from, to) in &spans[..ns] {
                for xx in from..=to {
                    let px = xx as f32 + 0.5;
                    let dx = (px as f64 - cx_f).abs();
                    let cov = if full && dx <= full_out && dx >= full_in {
                        1.0
                    } else {
                        (0.5 - (sd_ellipse(px, py, cx, cy, a, b).abs() - hw)).clamp(0.0, 1.0)
                    };
                    if cov > 0.0 {
                        self.paint_solid(clips, no_clip, xx, yy, cov, color);
                    }
                }
            }
        }
    }

    #[inline(never)] // as `fill_rows`
    fn paint_line(&mut self, clips: &[Clip], a: Point, b: Point, hw: f32, color: Color) {
        let bb = bounds(&[a, b]);
        let bx = [bb[0] - hw, bb[1] - hw, bb[2] + hw, bb[3] + hw];
        if !(a.x.is_finite() && a.y.is_finite() && b.x.is_finite() && b.y.is_finite() && hw.is_finite()) {
            self.draw(clips, bx, |px, py| seg_dist(px, py, a, b) - hw, &Fill::Solid(color));
            return;
        }
        let (x0, y0, x1, y1) = self.area(clips, bx);
        let seg = Seg::new(a, b, hw as f64 + 0.5 + AA_GUARD);
        // Measured: filling the inside of an opaque line pays from about 3 pixels of width, and is all the loop below has over this one.
        if !seg.far && (hw <= 1.5 || color.a() < 255) {
            // The two differ under a clip without an end. A box a few pixels wide is drawn as `draw` does it.
            let clip = RowClip::new(clips, (x0, y0, x1, y1), |px, py| if x1 - x0 <= 8 { clip_coverage(clips, px, py) } else { clip_factor(clips, false, px, py) });
            for y in y0..y1 {
                let py = y as f32 + 0.5;
                let (l, h) = seg.span(py, x0, x1);
                let clear = clip.row(py);
                self.cover_row(y, l, h, color, Blend::Over, |x| clip.apply(clear, x, py, seg.dists(x, py).map(|d| (0.5 - (d - hw)).clamp(0.0, 1.0))));
            }
            return;
        }
        // In a box a few pixels wide, measuring every pixel costs less than the row spans below.
        if x1 - x0 <= 8 {
            self.draw(clips, bx, |px, py| seg_dist(px, py, a, b) - hw, &Fill::Solid(color));
            return;
        }
        let no_clip = clips_cover(clips, x0, y0, x1, y1);
        let (ax, ay, ex, ey) = (a.x as f64, a.y as f64, b.x as f64, b.y as f64);
        let r_out = hw as f64 + 0.5 + AA_GUARD;
        let r_full = hw as f64 - 0.5 - AA_GUARD;
        for yy in y0..y1 {
            let py = yy as f32 + 0.5;
            let pyf = py as f64;
            let Some((olo, ohi)) = capsule_row_span(ax, ay, ex, ey, r_out, pyf) else {
                continue;
            };
            let Some((xl, xh)) = int_x_range(olo - 0.01, ohi + 0.01, x0, x1) else {
                continue;
            };
            let full = if r_full > 0.0 {
                capsule_row_span(ax, ay, ex, ey, r_full, pyf).and_then(|(flo, fhi)| int_x_range(flo + 0.01, fhi - 0.01, xl, xh + 1))
            } else {
                None
            };
            let (il, ih) = full.unwrap_or((xh + 1, xh));
            if il <= ih && no_clip && color.a() == 255 {
                self.pixels[yy * self.width + il..=yy * self.width + ih].fill(color.0 & 0x00ff_ffff);
            } else {
                for xx in il..=ih {
                    self.paint_solid(clips, no_clip, xx, yy, 1.0, color);
                }
            }
            for (from, to) in [(xl, il), (ih + 1, xh + 1)] {
                for xx in from..to {
                    let px = xx as f32 + 0.5;
                    let cov = (0.5 - (seg_dist(px, py, a, b) - hw)).clamp(0.0, 1.0);
                    if cov > 0.0 {
                        self.paint_solid(clips, no_clip, xx, yy, cov, color);
                    }
                }
            }
        }
    }

    /// Each segment is measured only at the pixels it can reach, a subset of what `poly_dist` measures.
    #[inline(never)] // as `fill_rows`
    fn paint_polyline(&mut self, clips: &[Clip], pts: &[Point], closed: bool, hw: f32, color: Color) {
        let bb = bounds(pts);
        let bx = [bb[0] - hw, bb[1] - hw, bb[2] + hw, bb[3] + hw];
        if !(hw.is_finite() && pts.iter().all(|p| p.x.is_finite() && p.y.is_finite())) {
            self.draw(clips, bx, |px, py| poly_dist(pts, closed, px, py) - hw, &Fill::Solid(color));
            return;
        }
        let (x0, y0, x1, y1) = self.area(clips, bx);
        let clip = RowClip::new(clips, (x0, y0, x1, y1), |px, py| clip_factor(clips, false, px, py));
        let last = if closed { pts.len() } else { pts.len() - 1 };
        let mut edges = Edges::new(pts, last, hw as f64 + 0.5 + AA_GUARD);
        let mut near = vec![f32::MAX; x1 - x0 + LANES];
        for y in y0..y1 {
            let py = y as f32 + 0.5;
            let (mut lo, mut hi) = (x1, x0);
            for seg in edges.at(py as f64) {
                let (l, h) = seg.span(py, x0, x1);
                nearer(&mut near, x0, seg, py, l, h);
                if l < h {
                    (lo, hi) = (lo.min(l), hi.max(h));
                }
            }
            if lo >= hi {
                continue;
            }
            let clear = clip.row(py);
            self.cover_row(y, lo, hi, color, Blend::Over, |x| {
                let near: &mut Lanes = (&mut near[x - x0..x - x0 + LANES]).try_into().unwrap();
                clip.apply(clear, x, py, std::mem::replace(near, [f32::MAX; LANES]).map(|d| (0.5 - (d - hw)).clamp(0.0, 1.0)))
            });
        }
    }

    /// [`poly_signed`] over a whole polygon. An edge is measured only at the pixels it can reach; any other pixel is
    /// covered or empty by the crossings of its row, which is what `poly_signed` counts.
    fn paint_poly(&mut self, clips: &[Clip], pts: &[Point], bb: [f32; 4], fill: &Fill) {
        let (x0, y0, x1, y1) = self.area(clips, bb);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        // A box a few pixels wide costs less measured whole; past 65536 the rounding of `seg_dist` can exceed AA_GUARD.
        let limit = EXACT / 64.0;
        if (x1 - x0 <= 5 && pts.len() <= 4)
            || !pts.iter().all(|p| p.x.abs() <= limit && p.y.abs() <= limit)
            || !clips.iter().all(|c| [c.cx, c.cy, c.hx, c.hy].iter().all(|v| v.abs() <= limit))
        {
            return self.draw(clips, bb, |px, py| poly_signed(pts, px, py), fill);
        }
        let no_clip = clips_cover(clips, x0, y0, x1, y1);
        // Runs take boxes 64 px wide or more.
        if x1 - x0 >= 64 {
            self.poly_rows::<true>(clips, pts, [x0, y0, x1, y1], no_clip, fill)
        } else {
            self.poly_rows::<false>(clips, pts, [x0, y0, x1, y1], no_clip, fill)
        }
    }

    /// The rows of [`Framebuffer::paint_poly`] over the box `[x0, y0, x1, y1]`. `RUNS` false is the pixel loop alone.
    #[inline(never)]
    fn poly_rows<const RUNS: bool>(&mut self, clips: &[Clip], pts: &[Point], [x0, y0, x1, y1]: [usize; 4], no_clip: bool, fill: &Fill) {
        let reach = 0.5 + AA_GUARD;
        let mut edges = Edges::new(pts, pts.len(), reach);
        let mut near = vec![f32::MAX; x1 - x0 + LANES];
        let mut cross: Vec<f32> = Vec::new();
        for yy in y0..y1 {
            let py = yy as f32 + 0.5;
            cross.clear();
            let (mut lo, mut hi) = (x1, x0);
            // The edge as `poly_dist` walks it; its crossing as `poly_signed` computes it, from the later point.
            for seg in edges.at(py as f64) {
                let (p, q) = (seg.a, seg.b);
                if (q.y > py) != (p.y > py) {
                    cross.push((p.x - q.x) * (py - q.y) / (p.y - q.y) + q.x);
                }
                let (l, h) = seg.span(py, x0, x1);
                nearer(&mut near, x0, seg, py, l, h);
                if l < h {
                    (lo, hi) = (lo.min(l), hi.max(h));
                }
            }
            cross.sort_by(f32::total_cmp);
            // Left of the first crossing and right of the last one a pixel is outside, so the run only reaches past them.
            if let (Some(&f), Some(&l)) = (cross.first(), cross.last()) {
                let (x0f, x1f) = (x0 as f32, x1 as f32);
                lo = lo.min((f.floor() - 1.0).clamp(x0f, x1f) as usize);
                hi = hi.max((l.ceil() + 1.0).clamp(x0f, x1f) as usize);
            }
            let mut c = 0;
            // `short`: pixels before it sit in a stretch too short for a run, scanned once. `skip`: pixels before it a run painted.
            let (mut short, mut skip) = (lo, lo);
            for xx in lo..hi {
                if RUNS && xx < skip {
                    continue;
                }
                let px = xx as f32 + 0.5;
                while c < cross.len() && cross[c] <= px {
                    c += 1;
                }
                let inside = (cross.len() - c) % 2 == 1;
                if RUNS && inside && xx >= short && near[xx - x0] == f32::MAX {
                    // Inside, untouched by any edge and whole under the clip: one row run. It holds no crossing, for one of
                    // the two pixels beside a crossing lies within 0.5 of it and is measured. `near` stays f32::MAX there.
                    let end = (xx..hi).find(|&e| near[e - x0] != f32::MAX || clip_factor(clips, no_clip, e as f32 + 0.5, py) != 1.0).unwrap_or(hi);
                    if end >= xx + 8 {
                        self.fill_row(yy, xx, end, py, fill);
                        skip = end;
                        continue;
                    }
                    short = end;
                }
                let d = std::mem::replace(&mut near[xx - x0], f32::MAX);
                let cov = if d < f32::MAX {
                    (0.5 - if inside { -d } else { d }).clamp(0.0, 1.0)
                } else if inside {
                    1.0
                } else {
                    0.0
                };
                // `paint_fill` written out: a call here slowed the ellipse path of the knobs (measured).
                let cov = cov * clip_factor(clips, no_clip, px, py);
                if cov <= 0.0 {
                    continue;
                }
                let col = fill.at(px, py);
                let dst = &mut self.pixels[yy * self.width + xx];
                if cov == 1.0 && col.a() == 255 {
                    *dst = col.0 & 0x00ff_ffff;
                } else {
                    blend(dst, col, cov);
                }
            }
        }
    }

    fn fill_rect_aligned(&mut self, clips: &[Clip], x: f32, y: f32, w: f32, h: f32, fill: &Fill) -> bool {
        // Integer edges have full coverage at covered centres; the bound keeps f32 centres and edges exact.
        let whole = |v: f32| v.abs() <= EXACT && v.fract() == 0.0;
        if !whole(x) || !whole(y) || !whole(w) || !whole(h) || !whole(x + w) || !whole(y + h) || w <= 0.0 || h <= 0.0 {
            return false;
        }
        let x0 = ((x as i64).max(0) as usize).min(self.width);
        let y0 = ((y as i64).max(0) as usize).min(self.height);
        let x1 = (((x + w) as i64).max(0) as usize).min(self.width);
        let y1 = (((y + h) as i64).max(0) as usize).min(self.height);
        let (cx0, cy0, cx1, cy1) = clip_box(clips, self.width, self.height);
        let (x0, y0, x1, y1) = (x0.max(cx0), y0.max(cy0), x1.min(cx1), y1.min(cy1));
        if x1 < x0 + 8 {
            for yi in y0..y1 {
                self.rect_pixels(clips, yi, x0, x1, fill);
            }
            return true;
        }
        let no_clip = clips_cover(clips, x0, y0, x1, y1);
        let (cl, ch) = if no_clip { (x0, x1) } else { clip_columns(clips, x0, x1).unwrap_or((x1, x1)) };
        for yi in y0..y1 {
            let py = yi as f32 + 0.5;
            let (l, h) = clear_run(cl, ch, x1, |px| if no_clip { 1.0 } else { clip_coverage(clips, px, py) });
            self.rect_pixels(clips, yi, x0, l, fill);
            if l < h {
                self.fill_row(yi, l, h, py, fill);
            }
            self.rect_pixels(clips, yi, h, x1, fill);
        }
        true
    }

    /// Pixels `x0..x1` of row `y` of an aligned rectangle, each with its own clip coverage.
    #[inline(always)]
    fn rect_pixels(&mut self, clips: &[Clip], y: usize, x0: usize, x1: usize, fill: &Fill) {
        let py = y as f32 + 0.5;
        for xi in x0..x1 {
            let px = xi as f32 + 0.5;
            let cov = clip_coverage(clips, px, py);
            if cov <= 0.0 {
                continue;
            }
            blend(&mut self.pixels[y * self.width + xi], fill.at(px, py), cov);
        }
    }

    fn draw<D: Fn(f32, f32) -> f32>(&mut self, clips: &[Clip], bb: [f32; 4], dist: D, fill: &Fill) {
        let (x0, y0, x1, y1) = self.area(clips, bb);
        for y in y0..y1 {
            let py = y as f32 + 0.5;
            for x in x0..x1 {
                let px = x as f32 + 0.5;
                let cov = (0.5 - dist(px, py)).clamp(0.0, 1.0) * clip_coverage(clips, px, py);
                if cov <= 0.0 {
                    continue;
                }
                blend(&mut self.pixels[y * self.width + x], fill.at(px, py), cov);
            }
        }
    }
}

/// The pixels the clips can leave visible, one pixel wider, cut to the frame.
fn clip_box(clips: &[Clip], width: usize, height: usize) -> (usize, usize, usize, usize) {
    clips.iter().fold((0, 0, width, height), |(x0, y0, x1, y1), c| {
        if ![c.cx, c.cy, c.hx, c.hy].iter().all(|v| v.abs() <= EXACT) {
            return (x0, y0, x1, y1);
        }
        let lo = |v: f32| ((v.floor() as i64) - 1).max(0) as usize;
        let hi = |v: f32| ((v.ceil() as i64) + 1).max(0) as usize;
        (x0.max(lo(c.cx - c.hx)), y0.max(lo(c.cy - c.hy)), x1.min(hi(c.cx + c.hx)), y1.min(hi(c.cy + c.hy)))
    })
}

/// Product of the coverage of every active clip at a point.
fn clip_coverage(clips: &[Clip], px: f32, py: f32) -> f32 {
    let mut cov = 1.0;
    for c in clips {
        cov *= (0.5 - sd_round(px, py, c.cx, c.cy, c.hx, c.hy, c.r)).clamp(0.0, 1.0);
        if cov <= 0.0 {
            break;
        }
    }
    cov
}

/// Source-over blend of `col` at `cov` into one opaque pixel.
#[inline(always)]
fn blend(dst: &mut u32, col: Color, cov: f32) {
    let a = col.alpha_f() * cov;
    if a <= 0.0 {
        return;
    }
    let mix = |s: u8, d: u32| nearest(d as f32 + (s as f32 - d as f32) * a);
    let (dr, dg, db) = ((*dst >> 16) & 255, (*dst >> 8) & 255, *dst & 255);
    *dst = (mix(col.r(), dr) << 16) | (mix(col.g(), dg) << 8) | mix(col.b(), db);
}

/// One colour over a run, with the alpha and source channels worked out once.
fn apply_run(run: &mut [u32], col: Color, cov: f32, mode: Blend) {
    let a = col.alpha_f() * cov;
    if a <= 0.0 {
        return;
    }
    let (r, g, b) = (col.r() as f32, col.g() as f32, col.b() as f32);
    if mode == Blend::Over {
        if a == 1.0 {
            run.fill(col.0 & 0x00ff_ffff);
            return;
        }
        for p in run.iter_mut() {
            let v = *p;
            let d = ((v >> 16) & 255) as f32;
            let nr = nearest(d + (r - d) * a);
            let d = ((v >> 8) & 255) as f32;
            let ng = nearest(d + (g - d) * a);
            let d = (v & 255) as f32;
            let nb = nearest(d + (b - d) * a);
            *p = (nr << 16) | (ng << 8) | nb;
        }
    } else {
        for p in run.iter_mut() {
            let v = *p;
            let ch = |s: f32, at: u32| {
                let d = ((v >> at) & 255) as f32;
                let x = match mode {
                    Blend::Add => d + s * a,
                    _ => d + (255.0 - d) * s / 255.0 * a,
                };
                nearest(x.min(255.0)) << at
            };
            *p = ch(r, 16) | ch(g, 8) | ch(b, 0);
        }
    }
}

/// [`compose`] of one colour into a block of pixels, each with its own coverage.
#[inline(always)]
fn cover_run(run: &mut [u32; LANES], col: Color, cov: &Lanes, mode: Blend) {
    let (alpha, [r, g, b, _]) = (col.alpha_f(), channels(col));
    macro_rules! blend_all {
        ($f:expr) => {
            for (dst, c) in run.iter_mut().zip(cov) {
                let (a, v) = (alpha * c, *dst);
                let ch = |s: f32, at: u32| nearest($f(s, ((v >> at) & 255) as i32 as f32, a)) << at;
                let new = ch(r, 16) | ch(g, 8) | ch(b, 0);
                *dst = if a > 0.0 { new } else { v };
            }
        };
    }
    match mode {
        Blend::Over => blend_all!(|s: f32, d: f32, a: f32| d + (s - d) * a),
        Blend::Add => blend_all!(|s: f32, d: f32, a: f32| (d + s * a).min(255.0)),
        Blend::Screen => blend_all!(|s: f32, d: f32, a: f32| (d + (255.0 - d) * s / 255.0 * a).min(255.0)),
    }
}

/// A gradient between two stops: colour `a` at position `from`, `b` at `from + span`, channels `[r, g, b, a]`.
#[derive(Clone, Copy)]
struct Piece {
    from: f32,
    span: f32,
    a: [f32; 4],
    b: [f32; 4],
}

impl Piece {
    /// [`piece_run`] at positions that are estimates, each up to `off` from the exact one. Where that leaves the colour open, the
    /// pixel gets the colour `exact` gives for its index: where the position is that close to an end of the piece (`from`, `to`),
    /// or a channel that close to the middle of two values. Everywhere else the exact position is in this piece too and rounds
    /// to the same colour.
    fn paint_sure(&self, run: &mut [u32], ts: &[f32], cov: &[f32], mode: Blend, (from, to, off): (f32, f32, f32), exact: impl Fn(usize) -> Color) {
        let Piece { from: p0, span, a, b } = *self;
        let widest = a.iter().zip(&b).fold(0.0f32, |w, (a, b)| w.max((a - b).abs()));
        // How far a channel can be from its middle: the slope times `off`, and the rounding of the interpolation (under 1e-4 at 255).
        let far = 0.5 - (widest / span * off + 2.0e-4);
        let mut open = [false; CHUNK];
        for (open, &t) in open.iter_mut().zip(ts) {
            let u = ((t - p0) / span).clamp(0.0, 1.0);
            let sure = |c: usize| {
                let v = a[c] * (1.0 - u) + b[c] * u;
                // Adding 2^23 rounds to a whole number.
                (v - ((v + 8_388_608.0) - 8_388_608.0)).abs() < far
            };
            *open = !((t - from > off) & (to - t > off) & sure(0) & sure(1) & sure(2) & sure(3));
        }
        let mut fixed = [(0, 0); CHUNK];
        let mut n = 0;
        for (k, eight) in open.chunks(8).enumerate() {
            if eight == [false; 8] {
                continue;
            }
            for j in (k * 8..k * 8 + 8).filter(|&j| open[j]) {
                let mut dst = run[j];
                let cov = if let [cov] = *cov { cov } else { cov[j] };
                if cov > 0.0 {
                    compose(&mut dst, exact(j), cov, mode);
                }
                fixed[n] = (j, dst);
                n += 1;
            }
        }
        piece_run(run, ts, cov, mode, self);
        for &(j, dst) in &fixed[..n] {
            run[j] = dst;
        }
    }
}

/// [`compose`] of the pixels of `run` at the positions `ts` of one piece of a gradient, at the coverages `cov`: one per pixel or a
/// single one for all. No position may be NaN. No branch in the loops, so that they vectorise.
fn piece_run(run: &mut [u32], ts: &[f32], cov: &[f32], mode: Blend, &Piece { from, span, a, b }: &Piece) {
    if a[3] == 0.0 && b[3] == 0.0 {
        return;
    }
    let colour = |t: f32| {
        let t = ((t - from) / span).clamp(0.0, 1.0);
        std::array::from_fn::<u32, 4, _>(|c| nearest(a[c] * (1.0 - t) + b[c] * t))
    };
    macro_rules! blend_all {
        ($cov:expr, $f:expr) => {
            for ((dst, &t), cov) in run.iter_mut().zip(ts).zip($cov) {
                let ([r, g, b, alpha], v) = (colour(t), *dst);
                let a = alpha as i32 as f32 / 255.0 * cov;
                let ch = |s: u32, at: u32| nearest($f(s as i32 as f32, ((v >> at) & 255) as i32 as f32, a)) << at;
                // A zero alpha leaves the whole word alone; only a positive alpha clears its top byte.
                let top = v & 0xff00_0000 & ((a > 0.0) as u32).wrapping_sub(1);
                *dst = top | ch(r, 16) | ch(g, 8) | ch(b, 0);
            }
        };
    }
    macro_rules! blend_mode {
        ($cov:expr) => {
            match mode {
                Blend::Over => blend_all!($cov, |s: f32, d: f32, a: f32| d + (s - d) * a),
                Blend::Add => blend_all!($cov, |s: f32, d: f32, a: f32| (d + s * a).min(255.0)),
                Blend::Screen => blend_all!($cov, |s: f32, d: f32, a: f32| (d + (255.0 - d) * s / 255.0 * a).min(255.0)),
            }
        };
    }
    let &[cov] = cov else { return blend_mode!(cov) };
    if a == b {
        return apply_run(run, Color::rgba(a[0] as u32, a[1] as u32, a[2] as u32, a[3] as u32), cov, mode);
    }
    if mode == Blend::Over && cov == 1.0 && a[3] == 255.0 && b[3] == 255.0 {
        for (dst, &t) in run.iter_mut().zip(ts) {
            let [r, g, b, _] = colour(t);
            *dst = (r << 16) | (g << 8) | b;
        }
        return;
    }
    blend_mode!(std::iter::repeat(cov))
}

/// [`blend`] of one colour into a run of pixels: the same formula, with the alpha worked out once for the run.
fn blend_run(run: &mut [u32], col: Color) {
    let a = col.alpha_f();
    if a <= 0.0 {
        return;
    }
    // `round` for 0..=255: add the float below one half, cut off. `round` itself is a library call per channel on x86_64.
    // SAFETY: `a` is a byte over 255, so in 0..=1, and the value lies between two bytes.
    let mix = |s: f32, d: u32| {
        let d = d as i32 as f32;
        unsafe { (d + (s - d) * a + 0.499_999_97).to_int_unchecked::<i32>() as u32 }
    };
    let (r, g, b) = (col.r() as f32, col.g() as f32, col.b() as f32);
    for dst in run {
        let (dr, dg, db) = ((*dst >> 16) & 255, (*dst >> 8) & 255, *dst & 255);
        *dst = (mix(r, dr) << 16) | (mix(g, dg) << 8) | mix(b, db);
    }
}

/// [`blend`] for [`Blend::Over`]; `Add` and `Screen` only brighten.
#[inline(always)]
fn compose(dst: &mut u32, col: Color, cov: f32, mode: Blend) {
    let a = col.alpha_f() * cov;
    let ch = |s: u8, d: u32| -> u32 {
        let (s, d) = (s as f32, d as f32);
        let v = match mode {
            Blend::Add => d + s * a,
            _ => d + (255.0 - d) * s / 255.0 * a,
        };
        nearest(v.min(255.0))
    };
    match mode {
        Blend::Over => blend(dst, col, cov),
        _ => {
            if a <= 0.0 {
                return;
            }
            let (dr, dg, db) = ((*dst >> 16) & 255, (*dst >> 8) & 255, *dst & 255);
            *dst = (ch(col.r(), dr) << 16) | (ch(col.g(), dg) << 8) | ch(col.b(), db);
        }
    }
}

/// The columns `x0..x1` of row `py` that can hold a point with `sh.dist < lim`. Pixels outside are at `lim` or farther,
/// so their coverage is zero (`smooth(-d/f)` is zero for `d >= 0`, and `clamp(0.5 - d)` for `d >= 0.5`).
/// Ellipse: `dist < lim` iff `|p'| < 1 + lim / min(a, b)`, so the span is that chord of the row, plus one pixel.
/// Rounded rectangle, only with `lim = 0`: the interior is full width on the straight band (`qy <= 0`) and, past it, the
/// chord of the corner arc; a row with `qy >= r` is outside. The whole row for geometry past `EXACT`,
/// and for curves so large that the rounding of `dist` shows in the coverage (from about 30000 pixels).
fn fill_span(sh: &Sdf, py: f32, lim: f32, x0: usize, x1: usize) -> (usize, usize) {
    if !(sh.r.is_finite() && [sh.cx, sh.cy, sh.hx, sh.hy].iter().all(|v| v.abs() <= EXACT)) || sh.hx.min(sh.hy) > 8192.0 {
        return (x0, x1);
    }
    let half = if sh.ellipse {
        let (a, b) = (sh.hx.max(1e-3), sh.hy.max(1e-3));
        let rr = 1.0 + lim / a.min(b);
        let dy = (py - sh.cy) / b;
        let t = rr * rr - dy * dy;
        if !(t > 0.0) {
            return (x1, x1);
        }
        a * t.sqrt() + 1.0
    } else {
        let r = sh.corner();
        let qy = (py - sh.cy).abs() - (sh.hy - r);
        if !(qy < r) {
            return (x1, x1);
        }
        if qy <= 0.0 {
            sh.hx + 1.0
        } else {
            sh.hx - r + (r * r - qy * qy).sqrt() + 1.0
        }
    };
    match int_x_range(sh.cx as f64 - half as f64, sh.cx as f64 + half as f64, x0, x1) {
        Some((l, h)) => (l, h + 1),
        None => (x1, x1),
    }
}

/// [`darken_run`] of one pixel.
fn darken(dst: &mut u32, col: Color, cov: f32) {
    darken_run(std::slice::from_mut(dst), col, &[cov]);
}

/// The smallest `z` on a 0.05 grid with `0.5 * erfc(z) * alpha * 255 <= 0.49`. A pixel whose shadow argument is `z` or more has
/// `cov <= 0.5 * erfc(z)` (`erfc` falls with its argument, and `cc <= 1`), so `a = alpha * cov` moves a channel `v` by
/// `v * a * (1 - s/255) <= 255 * a <= 0.49`; the rounding error is about 1e-5, so `round` returns `v` as it was.
fn cut_z(alpha: f32) -> f32 {
    let mut z = 0.0f32;
    while z < 20.0 && 0.5 * erfc(z) * alpha * 255.0 > 0.49 {
        z += 0.05;
    }
    z
}

/// A shadow whose area is narrower than this takes the plain pass: there the row code's set-up costs more than it saves
/// (measured on one-pixel-wide pictures).
const ROW_MIN: usize = 16;

/// `erfc` of each shadow argument in `arg`, in place. An argument of `z` or more becomes 0: that pixel moves each channel by
/// under half a level (see [`cut_z`]). No branch, so that the loop vectorises.
fn erfc_row(arg: &mut [f32], z: f32) {
    for a in arg.iter_mut() {
        *a = if *a >= z { 0.0 } else { erfc(*a) };
    }
}

/// Multiplies each pixel of `run` toward `col` by its coverage in `cov` times the alpha of `col`: black darkens evenly and
/// keeps the hue underneath; a tinted shadow filters like coloured glass. A coverage of 0 changes nothing, since every
/// channel is multiplied by 1 and rounds back to itself, so no branch is needed.
fn darken_run(run: &mut [u32], col: Color, cov: &[f32]) {
    let alpha = col.alpha_f();
    let keep = [col.r(), col.g(), col.b()].map(|s| 1.0 - s as f32 / 255.0);
    for (p, c) in run.iter_mut().zip(cov) {
        let a = alpha * c;
        let v = *p;
        let ch = |at: u32, k: f32| nearest(((v >> at) & 255) as f32 * (1.0 - a * k));
        *p = (ch(16, keep[0]) << 16) | (ch(8, keep[1]) << 8) | ch(0, keep[2]);
    }
}

/// Premultiplied `0xAARRGGBB` as `[a, r, g, b]` in 0..255.
fn unpack(p: u32) -> [f32; 4] {
    [(p >> 24) as f32, ((p >> 16) & 255) as f32, ((p >> 8) & 255) as f32, (p & 255) as f32]
}

/// Bilinear sample at texel coordinates (texel centres on integers), clamped at the edges.
fn bilinear(img: &Image, u: f32, v: f32) -> [f32; 4] {
    let (w, h) = (img.w as i64, img.h as i64);
    let (fu, fv) = (u.floor(), v.floor());
    let (tx, ty) = (u - fu, v - fv);
    let at = |x: i64, y: i64| unpack(img.px[(y.clamp(0, h - 1) * w + x.clamp(0, w - 1)) as usize]);
    let (x, y) = (fu as i64, fv as i64);
    let (p00, p10, p01, p11) = (at(x, y), at(x + 1, y), at(x, y + 1), at(x + 1, y + 1));
    let mut o = [0.0; 4];
    for i in 0..4 {
        let top = p00[i] + (p10[i] - p00[i]) * tx;
        let bot = p01[i] + (p11[i] - p01[i]) * tx;
        o[i] = top + (bot - top) * ty;
    }
    o
}

/// Premultiplied source-over of `p` scaled by `k` into one opaque pixel.
#[inline(always)]
fn over_pre(dst: &mut u32, p: [f32; 4], k: f32) {
    let inv = 1.0 - p[0] / 255.0 * k;
    // `round`, which is a library call on x86_64: add the float below one half, cut off. SAFETY: `max` and `min` leave 0..=255, also from NaN.
    let ch = |s: f32, d: u32| unsafe { (s * k + d as f32 * inv + 0.499_999_97).max(0.0).min(255.0).to_int_unchecked::<i32>() as u32 };
    let (dr, dg, db) = ((*dst >> 16) & 255, (*dst >> 8) & 255, *dst & 255);
    *dst = (ch(p[1], dr) << 16) | (ch(p[2], dg) << 8) | ch(p[3], db);
}

/// Blends one glyph's coverage with its top-left corner at (`ox`, `oy`), skipping pixels off the buffer.
fn luma(r: u8, g: u8, b: u8) -> u32 {
    2 * r as u32 + 5 * g as u32 + b as u32
}

fn blit(pixels: &mut [u32], width: usize, height: usize, clips: &[Clip], g: &Glyph, ox: i64, oy: i64, col: Color) {
    static LIFTED: std::sync::OnceLock<[f32; 256]> = std::sync::OnceLock::new();
    let lifted = LIFTED.get_or_init(|| std::array::from_fn(|v| (v as f32 / 255.0).powf(1.0 / 1.45)));
    let (cx0, cy0, cx1, cy1) = clip_box(clips, width, height);
    for row in 0..g.height {
        let py = oy + row as i64;
        if py < cy0 as i64 || py >= cy1 as i64 {
            continue;
        }
        for column in 0..g.width {
            let px = ox + column as i64;
            if px < cx0 as i64 || px >= cx1 as i64 {
                continue;
            }
            let cov = g.coverage[row * g.width + column] as f32 / 255.0;
            if cov <= 0.0 {
                continue;
            }
            let dst = &mut pixels[py as usize * width + px as usize];
            // Edges blended in sRGB come out too dark, which thins light text on a dark ground; lift them there.
            let cov = if luma(col.r(), col.g(), col.b()) > luma((*dst >> 16) as u8, (*dst >> 8) as u8, *dst as u8) {
                lifted[g.coverage[row * g.width + column] as usize]
            } else {
                cov
            };
            let cov = cov * clip_coverage(clips, px as f32 + 0.5, py as f32 + 0.5);
            blend(dst, col, cov);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    const W: usize = 64;
    fn rgb(p: u32) -> [i32; 3] {
        [(p >> 16 & 255) as i32, (p >> 8 & 255) as i32, (p & 255) as i32]
    }
    fn render(sc: &Scene, bg: u32) -> Framebuffer {
        let mut fb = Framebuffer::new(W, W);
        fb.clear(Color(bg));
        fb.replay(sc, 1.0);
        fb
    }
    fn px(fb: &Framebuffer, x: usize, y: usize) -> u32 {
        fb.pixels[y * fb.width + x]
    }

    #[test]
    fn font_command_changes_the_face_until_the_scene_ends() {
        let draw = |font: Option<FontId>| {
            let mut sc = Scene::new();
            if let Some(f) = font {
                sc.font(f);
            }
            sc.text(Point::new(4.0, 32.0), "0123", Color(0xffffffff), 20.0, false);
            render(&sc, 0xff000000).pixels
        };
        let mono = text::register(text::bundled::JETBRAINS_MONO_REGULAR).unwrap();
        assert_eq!(draw(None), draw(Some(FontId::DEFAULT)), "a scene starts in the default face");
        assert_ne!(draw(None), draw(Some(mono)), "Cmd::Font switches the face");
        assert_eq!(draw(None), draw(Some(FontId(9999))), "an unknown id draws the default face");
    }

    #[test]
    fn glyph_edges_lift_only_light_text_on_dark() {
        let g = Glyph { width: 1, height: 1, left: 0, top: 0, coverage: vec![128] };
        let mut p = [0xff000000u32];
        blit(&mut p, 1, 1, &[], &g, 0, 0, Color(0xffffffff));
        assert!(rgb(p[0])[0] > 150, "white edge on black lifted: {:?}", rgb(p[0]));
        let mut p = [0xffffffffu32];
        blit(&mut p, 1, 1, &[], &g, 0, 0, Color(0xff000000));
        assert_eq!(rgb(p[0])[0], 127, "black edge on white unchanged");
    }

    #[test]
    fn shadow_is_darkest_in_the_middle_and_falls_off() {
        let mut sc = Scene::new();
        sc.shadow_ellipse(Rect::new(22.0, 22.0, 20.0, 20.0), 4.0, Color(0xff000000));
        let fb = render(&sc, 0xffffffff);
        let row: Vec<i32> = (32..W).map(|x| rgb(px(&fb, x, 32))[0]).collect();
        assert!(row[0] < 8, "centre {}", row[0]);
        assert!(row.windows(2).all(|w| w[0] <= w[1]), "{:?}", row);
        assert!((100..160).contains(&rgb(px(&fb, 42, 32))[0]), "edge {}", rgb(px(&fb, 42, 32))[0]);
        assert_eq!(px(&fb, 63, 32), 0x00ffffff);
        assert_eq!(px(&fb, 0, 0), 0x00ffffff);
        // Multiply, not overlay: a black shadow at half alpha halves every channel and keeps the hue.
        let mut sc = Scene::new();
        sc.shadow_round(Rect::new(0.0, 0.0, 64.0, 64.0), 4.0, 2.0, Color(0x80000000));
        let c = rgb(px(&render(&sc, 0xff6480c8), 32, 32));
        assert!((c[0] - 50).abs() <= 1 && (c[1] - 64).abs() <= 1 && (c[2] - 100).abs() <= 1, "{:?}", c);
        // An orange shadow filters a blue backdrop to black instead of painting orange on it.
        let mut sc = Scene::new();
        sc.shadow_round(Rect::new(0.0, 0.0, 64.0, 64.0), 4.0, 2.0, Color(0xffff8000));
        assert_eq!(rgb(px(&render(&sc, 0xff0000ff), 32, 32)), [0, 0, 0]);
    }

    #[test]
    fn inner_shadow_darkens_the_rim_only() {
        let mut sc = Scene::new();
        sc.inner_shadow(Shape::Ellipse(Rect::new(8.0, 8.0, 48.0, 48.0)), Point::new(0.0, 3.0), 3.0, Color(0xff000000));
        let fb = render(&sc, 0xffffffff);
        let (top, mid, bottom) = (rgb(px(&fb, 32, 9))[0], rgb(px(&fb, 32, 32))[0], rgb(px(&fb, 32, 54))[0]);
        assert!(top < 120 && mid > 250 && bottom > top, "{} {} {}", top, mid, bottom);
        assert_eq!(px(&fb, 2, 2), 0x00ffffff);
    }

    #[test]
    fn radial_gradient_centre_edge_and_focus() {
        let r = Rect::new(8.0, 8.0, 48.0, 48.0);
        let stops = Stops::two(Color(0xffffffff), Color(0xff000000));
        let mut sc = Scene::new();
        sc.fill_ellipse_radial(r, stops, r.center());
        let fb = render(&sc, 0xff808080);
        assert!(rgb(px(&fb, 32, 32))[0] > 245);
        assert!(rgb(px(&fb, 32, 9))[0] < 20 && rgb(px(&fb, 54, 32))[0] < 20);
        assert!((rgb(px(&fb, 44, 32))[0] - 128).abs() < 12);
        assert_eq!(px(&fb, 2, 2), 0x00808080);
        let mut sc = Scene::new();
        sc.fill_ellipse_radial(r, stops, Point::new(22.0, 22.0));
        let fb = render(&sc, 0xff808080);
        assert!(rgb(px(&fb, 22, 22))[0] > 245);
        assert!(rgb(px(&fb, 22, 22))[0] > rgb(px(&fb, 42, 42))[0] + 100);
        // Multi-stop: the middle stop shows between centre and rim.
        let mut sc = Scene::new();
        sc.fill_round_radial(r, 6.0, Stops::new(&[(0.0, Color(0xffff0000)), (0.5, Color(0xff00ff00)), (1.0, Color(0xff0000ff))]), r.center());
        let fb = render(&sc, 0xff000000);
        let (mid, rim) = (rgb(px(&fb, 44, 32)), rgb(px(&fb, 32, 55)));
        assert!(mid[1] > 235 && mid[0] < 20 && mid[2] < 20, "{:?}", mid);
        assert!(rim[2] > 200 && rim[0] == 0, "{:?}", rim);
    }

    #[test]
    fn linear_and_conic_multi_stop() {
        let r = Rect::new(0.0, 0.0, 64.0, 64.0);
        let stops = Stops::even(&[Color(0xffff0000), Color(0xff00ff00), Color(0xff0000ff)]);
        let mut sc = Scene::new();
        sc.fill_round_linear(r, 0.0, stops, 0.0);
        let fb = render(&sc, 0xff000000);
        assert!(rgb(px(&fb, 0, 30))[0] > 245 && rgb(px(&fb, 63, 30))[2] > 245);
        assert!(rgb(px(&fb, 32, 5))[1] > 245);
        let mut sc = Scene::new();
        sc.fill_round_linear(r, 0.0, stops, std::f32::consts::FRAC_PI_2);
        let fb = render(&sc, 0xff000000);
        assert!(rgb(px(&fb, 30, 0))[0] > 245 && rgb(px(&fb, 30, 63))[2] > 245);
        let mut sc = Scene::new();
        sc.fill_ellipse_conic(r, Stops::even(&[Color(0xffff0000), Color(0xff00ff00), Color(0xff0000ff), Color(0xffff0000)]), 0.0);
        let fb = render(&sc, 0xff000000);
        let (right, below, left) = (rgb(px(&fb, 60, 32)), rgb(px(&fb, 31, 60)), rgb(px(&fb, 4, 31)));
        assert!(right[0] > 200 && right[1] < 60, "{:?}", right);
        assert!(below[1] > below[0] && below[1] > below[2], "{:?}", below);
        assert!(left[1] > 60 && left[2] > 60, "{:?}", left);
    }

    #[test]
    fn feathered_glow_and_light_blends() {
        let mut sc = Scene::new();
        sc.glow_ellipse(Rect::new(8.0, 8.0, 48.0, 48.0), Color(0xffffffff), 16.0, Blend::Over);
        let fb = render(&sc, 0xff000000);
        assert_eq!(px(&fb, 32, 32), 0x00ffffff);
        let row: Vec<i32> = (32..W).map(|x| rgb(px(&fb, x, 32))[0]).collect();
        assert!(row.windows(2).all(|w| w[0] >= w[1]), "{:?}", row);
        assert!(row[18] > 10 && row[18] < 245, "{}", row[18]);
        assert_eq!(px(&fb, 57, 32), 0);
        let mut sc = Scene::new();
        sc.glow_round(Rect::new(0.0, 0.0, 64.0, 64.0), 0.0, Color(0xffff0000), 0.0, Blend::Add);
        assert_eq!(px(&render(&sc, 0xff00ff00), 32, 32), 0x00ffff00);
        let mut sc = Scene::new();
        sc.glow_round(Rect::new(0.0, 0.0, 64.0, 64.0), 0.0, Color(0xff808080), 0.0, Blend::Screen);
        let c = rgb(px(&render(&sc, 0xff808080), 32, 32));
        assert!((c[0] - 192).abs() <= 1, "{:?}", c);
        let mut sc = Scene::new();
        sc.glow_round(Rect::new(0.0, 0.0, 64.0, 64.0), 0.0, Color(0xffffffff), 0.0, Blend::Add);
        assert_eq!(px(&render(&sc, 0xffc0c0c0), 32, 32), 0x00ffffff);
    }

    #[test]
    fn image_blits_one_to_one_and_blends_premultiplied() {
        let pix: Vec<u32> = (0..12u32).map(|i| 0xff000000 | (i * 20) << 16 | (255 - i * 20) << 8 | (i * 7)).collect();
        let img = Arc::new(Image::new(4, 3, pix.clone()));
        let mut sc = Scene::new();
        sc.image(&img, Rect::new(5.0, 7.0, 4.0, 3.0), 1.0);
        let fb = render(&sc, 0xff000000);
        for j in 0..3 {
            for i in 0..4 {
                assert_eq!(px(&fb, 5 + i, 7 + j), pix[j * 4 + i] & 0xffffff);
            }
        }
        assert_eq!(px(&fb, 4, 7), 0);
        assert_eq!(px(&fb, 9, 7), 0);
        // Half-transparent premultiplied red over white: 64 + 255 * (1 - 128/255).
        let half = Arc::new(Image::new(1, 1, vec![0x80400000]));
        let mut sc = Scene::new();
        sc.image(&half, Rect::new(1.0, 1.0, 1.0, 1.0), 1.0);
        sc.image(&half, Rect::new(2.0, 1.0, 1.0, 1.0), 0.5);
        let fb = render(&sc, 0xffffffff);
        assert_eq!(rgb(px(&fb, 1, 1)), [191, 127, 127]);
        assert_eq!(rgb(px(&fb, 2, 1)), [223, 191, 191]);
        // Scaled path: a solid 2x2 image doubled at scale 2 covers 8x8 device pixels exactly.
        let solid = Arc::new(Image::new(2, 2, vec![0xff3366cc; 4]));
        let mut sc = Scene::new();
        sc.image(&solid, Rect::new(1.0, 1.0, 4.0, 4.0), 1.0);
        let mut fb = Framebuffer::new(16, 16);
        fb.replay(&sc, 2.0);
        assert_eq!(fb.pixels[2 * 16 + 2], 0x003366cc);
        assert_eq!(fb.pixels[9 * 16 + 9], 0x003366cc);
        assert_eq!(fb.pixels[10 * 16 + 10], 0);
        // Bilinear between a black and a white texel lands mid-grey; clips still apply.
        let ramp = Arc::new(Image::new(2, 1, vec![0xff000000, 0xffffffff]));
        let mut sc = Scene::new();
        sc.clip_round(Rect::new(0.0, 0.0, 8.0, 16.0), 0.0);
        sc.image(&ramp, Rect::new(0.0, 0.0, 16.0, 1.0), 1.0);
        sc.pop_clip();
        let mut fb = Framebuffer::new(16, 1);
        fb.clear(Color(0xff00ff00));
        fb.replay(&sc, 1.0);
        assert_eq!(fb.pixels[2], 0);
        assert_eq!(rgb(fb.pixels[7]), [112, 112, 112]); // u = 7.5 / 8 - 0.5
        assert_eq!(fb.pixels[8], 0x0000ff00);
    }

    #[test]
    fn lowered_scene_still_paints() {
        let mut sc = Scene::new();
        sc.shadow_ellipse(Rect::new(20.0, 20.0, 24.0, 24.0), 4.0, Color(0xff000000));
        sc.fill_ellipse_radial(Rect::new(20.0, 20.0, 24.0, 24.0), Stops::two(Color(0xffffffff), Color(0xff202020)), Point::new(28.0, 28.0));
        let fb = render(&sc.lower_basic(), 0xff808080);
        assert!(rgb(px(&fb, 32, 32))[0] > 128 && rgb(px(&fb, 32, 46))[0] < 128);
    }

    #[test]
    fn fills_and_clips() {
        let mut sc = Scene::new();
        sc.fill_rect(Rect::new(2.0, 2.0, 4.0, 4.0), Color(0xffff0000), Color(0xffff0000), true);
        let mut fb = Framebuffer::new(8, 8);
        fb.replay(&sc, 1.0);
        assert_eq!(fb.pixels[3 * 8 + 3], 0x00ff0000);
        assert_eq!(fb.pixels[0], 0);
        let mut sc = Scene::new();
        sc.clip_round(Rect::new(0.0, 0.0, 3.0, 8.0), 0.0);
        sc.fill_rect(Rect::new(0.0, 0.0, 8.0, 8.0), Color(0xff00ff00), Color(0xff00ff00), true);
        sc.pop_clip();
        let mut fb = Framebuffer::new(8, 8);
        fb.replay(&sc, 1.0);
        assert_eq!(fb.pixels[4], 0);
        assert_eq!(fb.pixels[1], 0x0000ff00);
    }

    #[test]
    fn scale_doubles_geometry() {
        let mut sc = Scene::new();
        sc.fill_rect(Rect::new(1.0, 1.0, 2.0, 2.0), Color(0xffffffff), Color(0xffffffff), true);
        let mut fb = Framebuffer::new(8, 8);
        fb.replay(&sc, 2.0);
        assert_eq!(fb.pixels[2 * 8 + 2], 0x00ffffff);
        assert_eq!(fb.pixels[5 * 8 + 5], 0x00ffffff);
        assert_eq!(fb.pixels[6 * 8 + 6], 0);
    }

    #[test]
    fn every_knob_style_draws_pixels() {
        for flat in [false, true] {
            let mut sc = Scene::new();
            goodlookindri::gallery::paint_page(&mut sc, 0, flat, false);
            let mut fb = Framebuffer::new(700, 500);
            fb.clear(Color(0xff202020));
            fb.replay(&sc, 1.0);
            assert!(fb.pixels.iter().any(|p| *p != 0x00202020));
        }
    }

    /// Every pixel of a shape's box measured, clips included: what the shorter paths must equal.
    fn plain(fb: &mut Framebuffer, clips: &[Clip], bb: [f32; 4], mut paint: impl FnMut(&mut u32, f32, f32, f32)) {
        let lo = |v: f32| ((v.floor() as i64) - 1).max(0) as usize;
        let hi = |v: f32, end: usize| (((v.ceil() as i64) + 1).max(0) as usize).min(end);
        for y in lo(bb[1])..hi(bb[3], fb.height) {
            for x in lo(bb[0])..hi(bb[2], fb.width) {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                paint(&mut fb.pixels[y * fb.width + x], px, py, clip_coverage(clips, px, py));
            }
        }
    }

    fn plain_draw(fb: &mut Framebuffer, clips: &[Clip], bb: [f32; 4], dist: impl Fn(f32, f32) -> f32, fill: &Fill) {
        plain(fb, clips, bb, |dst, px, py, cc| {
            let cov = (0.5 - dist(px, py)).clamp(0.0, 1.0) * cc;
            if cov > 0.0 {
                blend(dst, fill.at(px, py), cov);
            }
        });
    }

    fn clip_of(r: Rect, radius: f32, s: f32) -> Clip {
        Clip { cx: (r.x + r.w * 0.5) * s, cy: (r.y + r.h * 0.5) * s, hx: r.w * 0.5 * s, hy: r.h * 0.5 * s, r: radius * s }
    }

    /// The per-pixel `shade_round` this file had before the row paths, as the reference.
    fn old_shade_round(fb: &mut Framebuffer, clips: &[Clip], sh: &Sdf, shader: &Shader, mode: Blend) {
        fb.round_rows(clips, fb.area(clips, sh.bb(0.0)), sh, None, |run, x, py, cov| {
            let run = run.iter_mut().enumerate().map(|(i, dst)| (dst, (x + i) as f32 + 0.5));
            match (shader, mode) {
                (Shader::Linear { stops, ox, oy, dx, dy }, Blend::Over) => {
                    let k = (py - oy) * dy;
                    run.for_each(|(dst, px)| blend(dst, stops.at((px - ox) * dx + k), cov))
                }
                (_, Blend::Over) => run.for_each(|(dst, px)| blend(dst, shader.at(px, py), cov)),
                _ => run.for_each(|(dst, px)| compose(dst, shader.at(px, py), cov, mode)),
            }
        });
    }

    /// Images against the formula of each pixel alone: 1:1 and scaled, whole, cut and faded, every alpha, channels above the alpha.
    #[test]
    fn image_rows_equal_single_pixels() {
        let any = |w: u32, h: u32| Image::new(w, h, (0..w * h).map(|i| i.wrapping_mul(2_654_435_761) ^ i << 13).collect::<Vec<_>>());
        let logo = Image::new(40, 24, (0..40 * 24u32).map(|i| if i % 40 < 20 { (0xff - i / 40 % 2) << 24 | i * 977 } else { (i % 3) * 0x4020_1008 }).collect::<Vec<_>>());
        let alphas = Image::new(256, 6, (0..256 * 6u32).map(|i| (i % 256) << 24 | [0u32, 1, 127, 128, 254, 255][i as usize / 256] * 0x0001_0101).collect::<Vec<_>>());
        let clip_sets = [
            vec![],
            vec![clip_of(Rect::new(-9.0, -9.0, 400.0, 99.0), 4.0, 1.0)],
            vec![clip_of(Rect::new(9.0, 6.0, 31.0, 19.0), 5.0, 1.0)],
            vec![clip_of(Rect::new(8.25, 5.5, 33.0, 16.75), 0.75, 1.0), clip_of(Rect::new(11.0, 2.0, 9.0, 40.0), 0.0, 1.0)],
            vec![Clip { cx: f32::NAN, cy: 9.0, hx: 9.0, hy: 9.0, r: 0.0 }],
        ];
        let mut drawn = 0;
        for img in [&any(12, 9), &any(1, 1), &any(33, 7), &logo, &alphas] {
            let (w, h) = (img.w as f32, img.h as f32);
            for d in [
                [5.0, 4.0, w, h],
                [-3.0, -2.0, w, h],
                [5.0004, 20.0, w, h],
                [4.25, 3.5, w * 1.6, h * 2.5],
                [-4.5, 2.25, w * 3.0, h * 4.0],
                [6.0, 5.0, w * 0.6, h * 0.5],
                [7.5, 6.0, 1e-30, h],
            ] {
                for (clips, op) in clip_sets.iter().flat_map(|c| [1.0f32, 0.996, 0.35, 1.5, 0.0, f32::NAN].map(|op| (c, op))) {
                    let mut fast = Framebuffer::new(270, 40);
                    for (i, p) in fast.pixels.iter_mut().enumerate() {
                        *p = (i as u32).wrapping_mul(40503) & 0x00ff_ffff;
                    }
                    let mut slow = Framebuffer::new(270, 40);
                    slow.pixels.copy_from_slice(&fast.pixels);
                    let [x, y, dw, dh] = d;
                    let one = dw == w && dh == h;
                    plain(&mut slow, clips, [x, y, x + dw, y + dh], |dst, px, py, cc| {
                        let (cx, cy) = if one { (x.round() + w * 0.5, y.round() + h * 0.5) } else { (x + dw * 0.5, y + dh * 0.5) };
                        let k = (0.5 - sd_round(px, py, cx, cy, dw * 0.5, dh * 0.5, 0.0)).clamp(0.0, 1.0) * cc * op.clamp(0.0, 1.0);
                        if !(k > 0.0) {
                            return;
                        }
                        let p = if one {
                            unpack(img.px[(py - y.round()) as usize * img.w as usize + (px - x.round()) as usize])
                        } else {
                            bilinear(img, (px - x) * (w / dw) - 0.5, (py - y) * (h / dh) - 0.5)
                        };
                        let ch = |s: f32, at: u32| ((s * k + (*dst >> at & 255) as f32 * (1.0 - p[0] / 255.0 * k)).round().clamp(0.0, 255.0) as u32) << at;
                        *dst = ch(p[1], 16) | ch(p[2], 8) | ch(p[3], 0);
                        drawn += 1;
                    });
                    fast.image(clips, img, Rect::new(x, y, dw, dh), op, 1.0);
                    assert_eq!(fast.pixels, slow.pixels, "{}x{} at {d:?} opacity {op} clips {}", img.w, img.h, clips.len());
                }
            }
        }
        assert!(drawn > 100_000, "{drawn}");
    }

    #[test]
    fn a_rounding_step_inside_a_one_colour_run_is_not_collapsed() {
        let stops = Stops::two(Color::rgba(173, 0, 0, 255), Color::rgba(174, 0, 0, 255));
        let (ox, dx) = (1_178_332.375f32, -4.2431565816514194e-07f32);
        let shader = Shader::Linear { stops, ox, oy: 0.0, dx, dy: 0.0 };
        let t0 = 0.4999842345714569f32;
        let t1 = 0.4999736249446869f32;
        assert_eq!(stops.at(t0), stops.at(t1), "the run ends share one colour");
        assert_eq!(Shader::stop_colour(&stops, t0).2, false, "the ends sit within the rounding margin");
        let sh = Sdf { ellipse: false, cx: 13.5, cy: 0.5, hx: 13.5, hy: 0.5, r: 0.0 };
        let (mut fast, mut slow) = (Framebuffer::new(27, 1), Framebuffer::new(27, 1));
        fast.clear(Color(0xff000000));
        slow.clear(Color(0xff000000));
        fast.shade_round(&[], &sh, &shader, Blend::Over);
        old_shade_round(&mut slow, &[], &sh, &shader, Blend::Over);
        assert_eq!(fast.pixels, slow.pixels);
        assert_eq!(fast.pixels[2] & 0x00ff_ffff, 0x00ae_0000, "the middle pixel rounds one step higher");
    }

    #[test]
    fn radial_focus_just_off_centre_uses_the_general_formula() {
        let stops = Stops::two(Color(0xff000000), Color(0xffffffff));
        let sh = Sdf { ellipse: false, cx: 32.0, cy: 32.0, hx: 30.0, hy: 30.0, r: 0.0 };
        let paint = Paint::Radial { stops, center: Point::new(32.0, 32.0), rx: 30.0, ry: 30.0, focus: Point::new(32.001, 32.0) };
        let shader = Shader::new(&paint, &sh, 1.0);
        let (fx, fy, irx, iry) = match &shader {
            Shader::Radial { fx, fy, irx, iry, .. } => (*fx, *fy, *irx, *iry),
            _ => unreachable!(),
        };
        let shortcut = Shader::Radial { stops, fx, fy, irx, iry, ex: 0.0, ey: 0.0, a: -1.0 };
        let (mut fast, mut slow, mut wrong) = (Framebuffer::new(64, 64), Framebuffer::new(64, 64), Framebuffer::new(64, 64));
        for (i, p) in fast.pixels.iter_mut().enumerate() {
            *p = 0xab00_0000 | (i as u32).wrapping_mul(2_654_435_761) & 0x00ff_ffff;
        }
        slow.pixels.copy_from_slice(&fast.pixels);
        wrong.pixels.copy_from_slice(&fast.pixels);
        fast.shade_round(&[], &sh, &shader, Blend::Over);
        old_shade_round(&mut slow, &[], &sh, &shader, Blend::Over);
        old_shade_round(&mut wrong, &[], &sh, &shortcut, Blend::Over);
        assert_eq!(fast.pixels, slow.pixels);
        assert_ne!(slow.pixels, wrong.pixels, "a small offset must not take the centred shortcut");
    }

    #[test]
    fn radial_centre_with_infinite_coordinates_matches_old() {
        let shape = Shape::Round(Rect::new(0.0, 0.0, 1.0, 1.0), 0.0);
        let paint = Paint::Radial {
            stops: Stops::two(Color(0xff000000), Color(0xffffffff)),
            center: Point::new(f32::MAX, 0.0),
            rx: 1.0,
            ry: 1.0,
            focus: Point::new(f32::MAX, 0.0),
        };
        let sh = Sdf::new(shape, 1.5);
        let shader = Shader::new(&paint, &sh, 1.5);
        let (mut fast, mut slow) = (Framebuffer::new(2, 2), Framebuffer::new(2, 2));
        fast.clear(Color(0xff000000));
        slow.clear(Color(0xff000000));
        fast.shade_round(&[], &sh, &shader, Blend::Over);
        old_shade_round(&mut slow, &[], &sh, &shader, Blend::Over);
        assert_eq!(fast.pixels, slow.pixels);
        assert_eq!(fast.pixels[0], 0);
    }

    #[test]
    fn mixed_alpha_chunk_leaves_zero_alpha_pixels_whole() {
        let stops = Stops::new(&[(0.0, Color(0x00000000)), (0.5, Color(0x00000000)), (0.6, Color(0xffffffff)), (1.0, Color(0xffffffff))]);
        let shape = Shape::Round(Rect::new(0.0, 0.0, 64.0, 1.0), 0.0);
        let sh = Sdf::new(shape, 1.0);
        let paint = Paint::Linear { stops, angle: 0.0 };
        let shader = Shader::new(&paint, &sh, 1.0);
        let (mut fast, mut slow) = (Framebuffer::new(64, 1), Framebuffer::new(64, 1));
        fast.pixels.fill(0x80112233);
        slow.pixels.copy_from_slice(&fast.pixels);
        fast.shade_round(&[], &sh, &shader, Blend::Over);
        old_shade_round(&mut slow, &[], &sh, &shader, Blend::Over);
        assert_eq!(fast.pixels, slow.pixels);
        assert_eq!(fast.pixels[1], 0x80112233);
    }

    #[test]
    fn random_shade_round_matches_the_old_per_pixel_pixels() {
        fn next(seed: &mut u64) -> u64 {
            *seed ^= *seed << 13;
            *seed ^= *seed >> 7;
            *seed ^= *seed << 17;
            *seed
        }
        fn below(seed: &mut u64, n: u32) -> u32 {
            (next(seed) % n as u64) as u32
        }
        fn unit(seed: &mut u64) -> f32 {
            (next(seed) >> 40) as f32 / 16_777_216.0
        }
        fn signed(seed: &mut u64, r: f32) -> f32 {
            (unit(seed) * 2.0 - 1.0) * r
        }
        fn maybe(seed: &mut u64, v: f32, specials: &[f32]) -> f32 {
            if below(seed, 16) == 0 {
                specials[below(seed, specials.len() as u32) as usize]
            } else {
                v
            }
        }
        let specials = [0.0f32, -0.0, 1.0, -1.0, 0.5, 1e30, -1e30, f32::MAX, f32::MIN, f32::INFINITY, f32::NEG_INFINITY, f32::NAN];
        let widths = [1usize, 2, 3, 4, 7, 8, 12, 15, 16, 17, 20, 23, 24, 25, 31, 32, 48, 63, 64, 65, 96, 128, 200, 255, 300];
        let modes = [Blend::Over, Blend::Add, Blend::Screen];
        let scales = [0.5f32, 0.75, 1.0, 1.25, 1.5, 2.0];
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        for case in 0..1200 {
            let w = widths[below(&mut seed, widths.len() as u32) as usize];
            let h = 1 + below(&mut seed, 4) as usize;
            let kind = case % 4;
            let mode = modes[(case / 4) % 3];
            let scale = scales[below(&mut seed, scales.len() as u32) as usize];
            let ns = 1 + below(&mut seed, 6) as usize;
            let equal = below(&mut seed, 6) == 0;
            let falling = below(&mut seed, 7) == 0;
            let mut entries = Vec::with_capacity(ns);
            for i in 0..ns {
                let p = if equal {
                    0.5
                } else if falling {
                    (ns - i) as f32 / ns as f32
                } else if below(&mut seed, 5) == 0 {
                    0.0
                } else if below(&mut seed, 5) == 0 {
                    1.0
                } else {
                    unit(&mut seed)
                };
                let alpha = match below(&mut seed, 5) {
                    0 => 0u32,
                    1 => 255u32,
                    _ => below(&mut seed, 256),
                };
                entries.push((p, Color((alpha << 24) | (next(&mut seed) as u32 & 0x00ff_ffff))));
            }
            let stops = Stops::new(&entries);
            let shape = Shape::Round(
                Rect::new(0.0, 0.0, w as f32 / scale, h as f32 / scale),
                if below(&mut seed, 2) == 0 { 0.0 } else { unit(&mut seed) * (w.min(h) as f32 * 0.5) / scale },
            );
            let sdf = Sdf::new(shape, scale);
            let paint = match kind {
                0 => Paint::Solid(Color(next(&mut seed) as u32)),
                1 => {
                    let angle = signed(&mut seed, 4.0);
                    Paint::Linear { stops, angle: maybe(&mut seed, angle, &specials) }
                }
                2 => {
                    let cx = signed(&mut seed, 64.0);
                    let cy = signed(&mut seed, 64.0);
                    let rx = 1.0 + unit(&mut seed) * 100.0;
                    let ry = 1.0 + unit(&mut seed) * 100.0;
                    let fx = signed(&mut seed, 64.0);
                    let fy = signed(&mut seed, 64.0);
                    Paint::Radial {
                        stops,
                        center: Point::new(maybe(&mut seed, cx, &specials), maybe(&mut seed, cy, &specials)),
                        rx: maybe(&mut seed, rx, &specials),
                        ry: maybe(&mut seed, ry, &specials),
                        focus: Point::new(maybe(&mut seed, fx, &specials), maybe(&mut seed, fy, &specials)),
                    }
                }
                _ => {
                    let cx = signed(&mut seed, 64.0);
                    let cy = signed(&mut seed, 64.0);
                    let start = signed(&mut seed, 8.0);
                    Paint::Conic {
                        stops,
                        center: Point::new(maybe(&mut seed, cx, &specials), maybe(&mut seed, cy, &specials)),
                        start: maybe(&mut seed, start, &specials),
                    }
                }
            };
            let shader = Shader::new(&paint, &sdf, scale);
            let nclips = match below(&mut seed, 5) {
                0..=2 => 0,
                3 => 1,
                _ => 2,
            };
            let mut clips = Vec::with_capacity(nclips);
            for _ in 0..nclips {
                let cx = signed(&mut seed, 64.0) + w as f32 * 0.5;
                let cy = signed(&mut seed, 16.0) + h as f32 * 0.5;
                let hx = unit(&mut seed) * w as f32 * 0.75;
                let hy = unit(&mut seed) * h as f32 * 0.75;
                let r = unit(&mut seed) * 8.0;
                clips.push(Clip {
                    cx: maybe(&mut seed, cx, &specials),
                    cy: maybe(&mut seed, cy, &specials),
                    hx: maybe(&mut seed, hx, &specials),
                    hy: maybe(&mut seed, hy, &specials),
                    r: maybe(&mut seed, r, &specials),
                });
            }
            let (mut fast, mut slow) = (Framebuffer::new(w, h), Framebuffer::new(w, h));
            for p in fast.pixels.iter_mut() {
                *p = next(&mut seed) as u32;
            }
            slow.pixels.copy_from_slice(&fast.pixels);
            fast.shade_round(&clips, &sdf, &shader, mode);
            old_shade_round(&mut slow, &clips, &sdf, &shader, mode);
            let clip_debug: Vec<_> = clips.iter().map(|c| (c.cx, c.cy, c.hx, c.hy, c.r)).collect();
            assert_eq!(
                fast.pixels, slow.pixels,
                "case {case} w {w} h {h} kind {kind} mode {mode:?} stops {entries:?} paint {paint:?} shape {shape:?} scale {scale} clips {clip_debug:?}"
            );
        }
    }

    #[test]
    fn linear_gradient_runs_match_the_per_pixel_pixels() {
        let stops = [
            Stops::two(Color(0xff112233), Color(0xff112233)),
            Stops::two(Color(0x00102030), Color(0x00000000)),
            Stops::two(Color(0x80c04020), Color(0x80c04020)),
            Stops::two(Color(0xff000000), Color(0xffffffff)),
            Stops::even(&[Color(0xffff0000), Color(0xff00ff00), Color(0xff0000ff)]),
            Stops::new(&[(0.2, Color(0xff000000)), (0.2, Color(0xffffffff)), (0.8, Color(0x8000ff00))]),
            Stops::new(&[(0.0, Color(0xff000000)), (0.0001, Color(0xffffffff)), (1.0, Color(0xff000000))]),
            Stops::new(&[(0.0, Color(0xff000000)), (0.5, Color(0xff010101)), (1.0, Color(0xff000000))]),
            Stops::new(&[]),
        ];
        let (ww, wh) = (140usize, 64usize);
        let sh = Sdf { ellipse: false, cx: 70.0, cy: 32.0, hx: 64.0, hy: 28.0, r: 8.0 };
        let clip_cases: [Vec<Clip>; 5] = [
            vec![],
            vec![Clip { cx: 70.0, cy: 32.0, hx: 40.0, hy: 18.0, r: 4.0 }],
            vec![Clip { cx: 40.0, cy: 25.0, hx: 24.0, hy: 20.0, r: 3.0 }, Clip { cx: 100.0, cy: 38.0, hx: 26.0, hy: 12.0, r: 0.0 }],
            vec![Clip { cx: 70.5, cy: 32.5, hx: 0.5, hy: 0.5, r: 0.0 }],
            vec![Clip { cx: 70.0, cy: 32.0, hx: 65.0, hy: 29.0, r: 8.0 }],
        ];
        let params = [
            (4.0, 4.0, 1.0 / 120.0, 0.0),
            (130.0, 4.0, -1.0 / 120.0, 0.0),
            (4.0, 4.0, 0.0, 1.0 / 60.0),
            (4.0, 4.0, 1.0 / 240.0, 1.0 / 240.0),
            (20.0, 20.0, 0.0, -0.01),
            (0.0, 0.0, 0.0, 0.0),
            (10.0, 10.0, 0.5, -0.3),
            (f32::NAN, 0.0, 1.0, 0.0),
        ];
        let modes = [Blend::Over, Blend::Add, Blend::Screen];
        for (si, s) in stops.iter().enumerate() {
            for (pi, &(ox, oy, dx, dy)) in params.iter().enumerate() {
                let shader = Shader::Linear { stops: *s, ox, oy, dx, dy };
                for (ci, clips) in clip_cases.iter().enumerate() {
                    for (mi, mode) in modes.iter().enumerate() {
                        let mut fast = Framebuffer::new(ww, wh);
                        for (i, p) in fast.pixels.iter_mut().enumerate() {
                            *p = (i as u32).wrapping_mul(2_654_435_761) & 0x00ff_ffff;
                        }
                        let mut slow = Framebuffer::new(ww, wh);
                        slow.pixels.copy_from_slice(&fast.pixels);
                        fast.shade_round(clips, &sh, &shader, *mode);
                        plain(&mut slow, clips, sh.bb(0.0), |dst, px, py, cc| {
                            let cov = (0.5 - sh.dist(px, py)).clamp(0.0, 1.0) * cc;
                            if cov > 0.0 {
                                compose(dst, shader.at(px, py), cov, *mode);
                            }
                        });
                        assert!(fast.pixels == slow.pixels, "stops {si} params {pi} clips {ci} mode {mi}");
                    }
                }
            }
        }
        let r = Rect::new(6.0, 4.0, 128.0, 56.0);
        let (c, focus) = (r.center(), Point::new(50.0, 25.0));
        for (si, s) in stops.iter().enumerate() {
            let paints = [
                Paint::Radial { stops: *s, center: c, rx: 60.0, ry: 30.0, focus: c },
                Paint::Radial { stops: *s, center: c, rx: 50.0, ry: 35.0, focus },
                Paint::Conic { stops: *s, center: c, start: 0.3 },
                Paint::Conic { stops: *s, center: Point::new(60.0, 35.0), start: -1.2 },
            ];
            for (pi, paint) in paints.iter().enumerate() {
                let shader = Shader::new(paint, &sh, 1.0);
                for (ci, clips) in clip_cases.iter().enumerate() {
                    for (mi, mode) in modes.iter().enumerate() {
                        let mut fast = Framebuffer::new(ww, wh);
                        for (i, p) in fast.pixels.iter_mut().enumerate() {
                            *p = (i as u32).wrapping_mul(2_654_435_761) & 0x00ff_ffff;
                        }
                        let mut slow = Framebuffer::new(ww, wh);
                        slow.pixels.copy_from_slice(&fast.pixels);
                        fast.shade_round(clips, &sh, &shader, *mode);
                        plain(&mut slow, clips, sh.bb(0.0), |dst, px, py, cc| {
                            let cov = (0.5 - sh.dist(px, py)).clamp(0.0, 1.0) * cc;
                            if cov > 0.0 {
                                compose(dst, shader.at(px, py), cov, *mode);
                            }
                        });
                        assert!(fast.pixels == slow.pixels, "radial/conic stops {si} paint {pi} clips {ci} mode {mi}");
                    }
                }
            }
        }
        for scale in [1.0f32, 2.0] {
            for angle in [0.0f32, std::f32::consts::FRAC_PI_2, 0.7, -0.4] {
                for mode in modes {
                    for (si, s) in stops.iter().enumerate() {
                        let shape = Shape::Round(Rect::new(4.0, 3.0, 24.0, 22.0), 5.0);
                        let paint = Paint::Linear { stops: *s, angle };
                        let clip = (Rect::new(6.0, 5.0, 20.0, 18.0), 3.0);
                        let (mut fast, mut slow, mut sc) = (Framebuffer::new(W, W), Framebuffer::new(W, W), Scene::new());
                        fast.clear(Color(0xff374b5a));
                        slow.clear(Color(0xff374b5a));
                        sc.clip_round(clip.0, clip.1);
                        sc.cmds.push(Cmd::Fill { shape, paint, feather: 0.0, blend: mode });
                        fast.replay(&sc, scale);
                        let sh = Sdf::new(shape, scale);
                        let shader = Shader::new(&paint, &sh, scale);
                        let clips = [clip_of(clip.0, clip.1, scale)];
                        plain(&mut slow, &clips, sh.bb(0.0), |dst, px, py, cc| {
                            let cov = (0.5 - sh.dist(px, py)).clamp(0.0, 1.0) * cc;
                            if cov > 0.0 {
                                compose(dst, shader.at(px, py), cov, mode);
                            }
                        });
                        assert!(fast.pixels == slow.pixels, "replay stops {si} angle {angle} scale {scale} mode {mode:?}");
                    }
                }
            }
        }
        // Rows that cross one, two and three stops, with and without clear ends.
        let row_widths = [24usize, 64, 65, 128, 129, 200];
        let row_angles = [("across", 0.0f32), ("slanted", 0.4), ("vertical", std::f32::consts::FRAC_PI_2)];
        let row_colors = [
            Color::rgba(255, 32, 32, 255),
            Color::rgba(32, 255, 32, 255),
            Color::rgba(32, 32, 255, 255),
            Color::rgba(255, 255, 32, 255),
            Color::rgba(32, 255, 255, 255),
        ];
        for n in [3usize, 4, 5] {
            for clear in [false, true] {
                let entries: Vec<(f32, Color)> = (0..n)
                    .map(|i| {
                        let c = row_colors[i];
                        let c = if clear && (i == 0 || i == n - 1) { Color(c.0 & 0x00ff_ffff) } else { c };
                        (i as f32 / (n - 1) as f32, c)
                    })
                    .collect();
                let stops = Stops::new(&entries);
                for w in row_widths {
                    let shape = Shape::Round(Rect::new(0.0, 0.0, w as f32, 1.0), 0.0);
                    let sh = Sdf::new(shape, 1.0);
                    for (angle_name, angle) in row_angles {
                        let paint = Paint::Linear { stops, angle };
                        let shader = Shader::new(&paint, &sh, 1.0);
                        let (mut fast, mut slow) = (Framebuffer::new(w, 1), Framebuffer::new(w, 1));
                        for (i, p) in fast.pixels.iter_mut().enumerate() {
                            *p = 0x8000_0000 | ((i as u32).wrapping_mul(2_654_435_761) & 0x00ff_ffff);
                        }
                        slow.pixels.copy_from_slice(&fast.pixels);
                        fast.shade_round(&[], &sh, &shader, Blend::Over);
                        old_shade_round(&mut slow, &[], &sh, &shader, Blend::Over);
                        assert!(fast.pixels == slow.pixels, "crossing stops {n} clear {clear} width {w} angle {angle_name}");
                    }
                }
            }
        }
    }

    const FRAME: usize = 128;

    /// The darkening before the row passes, one pixel at a time: the reference of the shadow tests.
    fn old_darken(dst: &mut u32, col: Color, cov: f32) {
        let a = col.alpha_f() * cov;
        if a <= 0.0 {
            return;
        }
        let ch = |s: u8, d: u32| (d as f32 * (1.0 - a * (1.0 - s as f32 / 255.0))).round() as u32;
        let (dr, dg, db) = ((*dst >> 16) & 255, (*dst >> 8) & 255, *dst & 255);
        *dst = (ch(col.r(), dr) << 16) | (ch(col.g(), dg) << 8) | ch(col.b(), db);
    }

    /// Rounded and elliptic shapes: thin, square-cornered, wider than the frame, and a radius over half the height.
    fn shapes() -> Vec<Shape> {
        vec![
            Shape::Round(Rect::new(20.0, 18.0, 60.0, 40.0), 8.0),
            Shape::Round(Rect::new(20.0, 18.0, 60.0, 40.0), 30.0),
            Shape::Round(Rect::new(5.0, 40.0, 90.0, 6.0), 3.0),
            Shape::Round(Rect::new(40.0, 10.0, 6.0, 50.0), 0.0),
            Shape::Round(Rect::new(-9.0, -7.0, 100.0, 90.0), 12.5),
            Shape::Ellipse(Rect::new(14.0, 20.0, 40.0, 24.0)),
            Shape::Ellipse(Rect::new(-10.0, 30.0, 120.0, 20.0)),
        ]
    }

    /// One command drawn over `bg` at scale `s`, inside a clip when one is given.
    fn painted(cmd: Cmd, clip: Option<(Rect, f32)>, s: f32, bg: u32) -> Framebuffer {
        let mut sc = Scene::new();
        if let Some((r, rad)) = clip {
            sc.clip_round(r, rad);
        }
        sc.cmds.push(cmd);
        if clip.is_some() {
            sc.pop_clip();
        }
        let mut fb = Framebuffer::new(FRAME, FRAME);
        fb.clear(Color(bg));
        fb.replay(&sc, s);
        fb
    }

    #[test]
    fn distance_rows_equal_the_per_pixel_distance() {
        for shape in shapes().into_iter().filter(|s| matches!(s, Shape::Round(..))) {
            for s in [1.0f32, 2.0] {
                let sh = Sdf::new(shape, s);
                for (lo, hi) in [(0usize, 64usize), (7, 8), (30, 50)] {
                    let cols = sh.cols(lo, hi);
                    let mut out = vec![0.0f32; hi - lo];
                    for y in 0..128 {
                        let py = y as f32 + 0.5;
                        sh.dists(&cols, lo, py, &mut out);
                        for (i, d) in out.iter().enumerate() {
                            let want = sh.dist((lo + i) as f32 + 0.5, py);
                            assert_eq!(d.to_bits(), want.to_bits(), "{shape:?} scale {s} pixel {},{y}", lo + i);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn darken_run_is_the_plain_darkening() {
        for col in [Color(0x80000000), Color(0xffff8000), Color(0x00000000), Color(0xff102030)] {
            for c in [0.0f32, 1e-4, 0.002, 0.3, 0.5, 1.0, f32::NAN] {
                for p in [0u32, 0x00ffffff, 0x00123456, 0x00fe01a0] {
                    let (mut want, mut got) = (p, [p]);
                    old_darken(&mut want, col, c);
                    darken_run(&mut got, col, &[c]);
                    assert_eq!(want, got[0], "{col:?} coverage {c} pixel {p:06x}");
                }
            }
        }
    }

    #[test]
    fn drop_shadows_equal_the_plain_pixels() {
        let bg = 0xff7f9fbf;
        let round_clip = Some((Rect::new(12.0, 10.0, 70.0, 45.0), 9.0));
        for shape in shapes() {
            for (sigma, s) in [(0.4f32, 1.0f32), (3.0, 1.0), (9.0, 2.0), (1.0, 1.5)] {
                for (clip, color) in [None, round_clip].into_iter().flat_map(|c| [Color(0xa0102030), Color(0x05000000), Color(0xff000000)].map(|col| (c, col))) {
                    let sg = (sigma * s).max(0.3);
                    let k = std::f32::consts::FRAC_1_SQRT_2 / sg;
                    let sh = Sdf::new(shape, s);
                    let fast = painted(Cmd::Shadow { shape, sigma, color }, clip, s, bg);
                    let mut want = Framebuffer::new(FRAME, FRAME);
                    want.clear(Color(bg));
                    let clips: Vec<Clip> = clip.iter().map(|(r, rad)| clip_of(*r, *rad, s)).collect();
                    plain(&mut want, &clips, sh.bb(sg * 3.5), |dst, px, py, cc| old_darken(dst, color, 0.5 * erfc(sh.dist(px, py) * k) * cc));
                    assert!(fast.pixels == want.pixels, "{shape:?} sigma {sigma} scale {s} clip {clip:?} color {color:?}");
                }
            }
        }
    }

    #[test]
    fn inner_shadows_equal_the_plain_pixels() {
        let bg = 0xff7f9fbf;
        let big = [Shape::Round(Rect::new(8.0, 6.0, 140.0, 120.0), 30.0), Shape::Ellipse(Rect::new(10.0, 10.0, 120.0, 100.0))];
        let round_clip = Some((Rect::new(12.0, 10.0, 70.0, 45.0), 9.0));
        for shape in shapes().into_iter().chain(big) {
            for offset in [Point::new(0.0, 0.0), Point::new(2.0, 4.0), Point::new(-3.0, 9.0)] {
                for (sigma, s) in [(0.4f32, 1.0f32), (3.0, 1.0), (9.0, 2.0)] {
                    for (clip, color) in [None, round_clip].into_iter().flat_map(|c| [Color(0xa0102030), Color(0x05000000), Color(0xff000000)].map(|col| (c, col))) {
                        let fast = painted(Cmd::InnerShadow { shape, offset, sigma, color }, clip, s, bg);
                        let k = std::f32::consts::FRAC_1_SQRT_2 / (sigma * s).max(0.3);
                        let (sh, moved) = (Sdf::new(shape, s), Sdf::new(shape.translated(offset), s));
                        let mut want = Framebuffer::new(FRAME, FRAME);
                        want.clear(Color(bg));
                        let clips: Vec<Clip> = clip.iter().map(|(r, rad)| clip_of(*r, *rad, s)).collect();
                        plain(&mut want, &clips, sh.bb(0.0), |dst, px, py, cc| {
                            let mask = (0.5 - sh.dist(px, py)).clamp(0.0, 1.0) * cc;
                            if mask > 0.0 {
                                old_darken(dst, color, mask * 0.5 * erfc(-moved.dist(px, py) * k));
                            }
                        });
                        assert!(fast.pixels == want.pixels, "{shape:?} {offset:?} sigma {sigma} scale {s} clip {clip:?} color {color:?}");
                    }
                }
            }
        }
    }

    /// Every byte, every channel strength, and every coverage at or past the cut: none of them changes.
    #[test]
    fn the_cut_leaves_every_byte_as_it_was() {
        for alpha in [1u32, 5, 16, 64, 128, 200, 255] {
            let z = cut_z(alpha as f32 / 255.0);
            for x in [z, z + 0.7, z + 3.0] {
                for s in 0..=255u32 {
                    let col = Color((alpha << 24) | (s << 16) | ((255 - s) << 8) | s);
                    for v in 0..=255u32 {
                        let p = (v << 16) | (v << 8) | v;
                        let mut q = p;
                        darken(&mut q, col, 0.5 * erfc(x));
                        assert_eq!(q, p, "alpha {alpha} at {x}, colour {col:?}, byte {v}");
                    }
                }
            }
        }
    }

    /// `erfc_row` against the plain `erfc`: runs of equal arguments, values around the cut, and non-finite ones.
    #[test]
    fn erfc_row_is_the_plain_erfc() {
        let z = cut_z(0.5);
        let mut xs = vec![0.0f32, 0.3, -0.3, 1.0, 1.0, 1.0, 2.5, 7.0, -9.0, f32::INFINITY, f32::NEG_INFINITY, f32::NAN, f32::NAN];
        xs.extend((0..200).map(|i| z + (i as f32 - 100.0) * 1e-4));
        xs.extend([z, z - 1e-6, z + 1e-6, 2.0 * z]);
        let mut row = xs.clone();
        erfc_row(&mut row, z);
        for (x, got) in xs.iter().zip(&row) {
            let want = if *x >= z { 0.0 } else { erfc(*x) };
            assert_eq!(got.to_bits(), want.to_bits(), "argument {x}");
        }
    }

    #[test]
    fn feathered_fills_equal_the_plain_pixels() {
        let bg = 0xff7f9fbf;
        let big = [Shape::Round(Rect::new(8.0, 6.0, 140.0, 120.0), 30.0), Shape::Ellipse(Rect::new(10.0, 10.0, 120.0, 100.0))];
        let round_clip = Some((Rect::new(12.0, 10.0, 70.0, 45.0), 9.0));
        for shape in shapes().into_iter().chain(big) {
            for feather in [0.5f32, 3.0, 12.0] {
                for s in [1.0f32, 2.0] {
                    for (clip, paint) in [None, round_clip].into_iter().flat_map(|c| [Paint::Solid(Color(0xc0ff8040)), Paint::Solid(Color(0x80102030))].map(|p| (c, p))) {
                        let fast = painted(Cmd::Fill { shape, paint, feather, blend: Blend::Over }, clip, s, bg);
                        let f = feather * s;
                        let sh = Sdf::new(shape, s);
                        let shader = Shader::new(&paint, &sh, s);
                        let mut want = Framebuffer::new(FRAME, FRAME);
                        want.clear(Color(bg));
                        let clips: Vec<Clip> = clip.iter().map(|(r, rad)| clip_of(*r, *rad, s)).collect();
                        plain(&mut want, &clips, sh.bb(0.0), |dst, px, py, cc| {
                            let d = sh.dist(px, py);
                            let cov = if f > 1.0 { smooth(-d / f) } else { (0.5 - d).clamp(0.0, 1.0) } * cc;
                            if cov > 0.0 {
                                compose(dst, shader.at(px, py), cov, Blend::Over);
                            }
                        });
                        assert!(fast.pixels == want.pixels, "{shape:?} feather {feather} scale {s} clip {clip:?} paint {paint:?}");
                    }
                }
            }
        }
    }

    /// A NaN feather takes the plain pass: the rounded span is exact only at feather 0 (the review's input: 41 pixels differ without it).
    #[test]
    fn nan_feather_on_a_rounded_fill_equals_the_plain_pixels() {
        let (bg, paint) = (0xff808080, Paint::Solid(Color(0xffffffff)));
        let shape = Shape::Round(Rect::new(8.3, 8.3, 40.0, 24.0), 0.0);
        let fast = painted(Cmd::Fill { shape, paint, feather: f32::NAN, blend: Blend::Over }, None, 1.0, bg);
        let sh = Sdf::new(shape, 1.0);
        let shader = Shader::new(&paint, &sh, 1.0);
        let mut want = Framebuffer::new(FRAME, FRAME);
        want.clear(Color(bg));
        plain(&mut want, &[], sh.bb(0.0), |dst, px, py, cc| {
            let cov = (0.5 - sh.dist(px, py)).clamp(0.0, 1.0) * cc;
            if cov > 0.0 {
                compose(dst, shader.at(px, py), cov, Blend::Over);
            }
        });
        let differ = fast.pixels.iter().zip(&want.pixels).filter(|(a, b)| a != b).count();
        assert_eq!(differ, 0, "{differ} pixels differ from the plain pass");
    }

    /// Half axes over 30000 px: the span search rounds differently from the plain pass (the review's input: 12 pixels differ by a level).
    #[test]
    fn huge_ellipse_equals_the_plain_pixels() {
        let (bg, paint) = (0xff000000, Paint::Solid(Color(0xffffffff)));
        let shape = Shape::Ellipse(Rect::new(-44285.336, 2.9957142, 88859.195, 89671.625));
        let mut sc = Scene::new();
        sc.cmds.push(Cmd::Fill { shape, paint, feather: 0.0, blend: Blend::Over });
        let mut fast = Framebuffer::new(400, 24);
        fast.clear(Color(bg));
        fast.replay(&sc, 1.0);
        let sh = Sdf::new(shape, 1.0);
        let shader = Shader::new(&paint, &sh, 1.0);
        let mut want = Framebuffer::new(400, 24);
        want.clear(Color(bg));
        plain(&mut want, &[], sh.bb(0.0), |dst, px, py, cc| {
            let cov = (0.5 - sh.dist(px, py)).clamp(0.0, 1.0) * cc;
            if cov > 0.0 {
                compose(dst, shader.at(px, py), cov, Blend::Over);
            }
        });
        let differ = fast.pixels.iter().zip(&want.pixels).filter(|(a, b)| a != b).count();
        assert_eq!(differ, 0, "{differ} pixels differ from the plain pass");
    }

    #[test]
    fn interior_paths_keep_the_per_pixel_pixels() {
        use std::f32::consts::PI;
        let (solid, clear, blue) = (Color(0xff204060), Color(0x80204060), Color(0x40c08040));
        let rects = [
            Rect::new(12.0, 10.0, 130.0, 105.0),
            Rect::new(10.25, 12.5, 133.0, 91.0),
            Rect::new(30.0, 15.0, 45.0, 120.0),
            Rect::new(20.0, 20.0, 7.0, 7.0),
            Rect::new(20.0, 20.0, 0.001, 90.0),
            Rect::new(20.0, 20.0, 0.0, 80.0),
            Rect::new(-25.0, -30.0, 130.0, 120.0),
            Rect::new(150.0, 120.0, 90.0, 90.0),
        ];
        let lines = [
            (Point::new(12.0, 20.0), Point::new(155.0, 110.0)),
            (Point::new(10.0, 70.0), Point::new(165.0, 70.0)),
            (Point::new(80.0, 5.0), Point::new(80.0, 140.0)),
            (Point::new(80.0, 70.0), Point::new(80.0, 70.0)),
            (Point::new(-20.0, 130.25), Point::new(190.0, 11.5)),
            (Point::new(-4000.0, 900.0), Point::new(5000.0, -700.0)),
        ];
        let trace = |n: usize, amp: f32, f: f32| (0..n).map(|i| Point::new(8.0 + i as f32 * 150.0 / n as f32, 70.0 + amp * (i as f32 * f).sin())).collect::<Vec<_>>();
        let polys = [
            trace(2, 30.0, 1.0),
            trace(40, 6.0, 0.7),
            trace(60, 90.0, 2.3),
            vec![Point::new(40.0, 40.0); 3],
            vec![Point::new(20.0, 20.0), Point::new(120.5, 20.0), Point::new(120.5, 90.25), Point::new(20.0, 90.25)],
            vec![Point::new(-3000.0, 60.0), Point::new(90.0, 75.5), Point::new(3000.0, -2000.0)],
            vec![Point::new(20.0, 20.0), Point::new(f32::NAN, 60.0), Point::new(90.0, 75.5), Point::new(120.0, 30.0)],
        ];
        let arcs = [(60.0f32, -PI, 0.0, 1.0f32), (3.0, 0.0, PI, 1.0), (40.0, 0.3, 2.0 * PI + 0.3, 6.0), (25.0, 1.0, -2.0, 0.5), (30.0, 2.3, 7.1, 30.0)];
        let check = |what: String, add: &dyn Fn(&mut Scene), plain: &dyn Fn(&mut Framebuffer, &[Clip], f32)| {
            let (round, strip) = ((Rect::new(7.0, 6.0, 101.0, 85.0), 5.0), (Rect::new(83.0, -9.0, 4.0, 300.0), 0.0));
            let (row, huge) = ((Rect::new(-5.0, 68.25, 400.0, 3.0), 0.0), (Rect::new(-1e30, -1e30, 2e30, 2e30), 0.0));
            let part = (Rect::new(25.5, 30.0, 70.0, 48.0), 0.0);
            let cases = [
                (1.0, vec![]),
                (1.0, vec![round]),
                (2.0, vec![]),
                (2.0, vec![round]),
                (1.5, vec![round]),
                (1.0, vec![strip]),
                (1.5, vec![row]),
                (1.0, vec![huge]),
                (1.0, vec![part, round]),
            ];
            for (s, clip) in cases {
                let new = || {
                    let mut fb = Framebuffer::new(180, 150);
                    fb.clear(Color(0xff374b5a));
                    fb
                };
                let (mut fast, mut slow, mut sc) = (new(), new(), Scene::new());
                for (r, k) in &clip {
                    sc.clip_round(*r, *k);
                }
                add(&mut sc);
                fast.replay(&sc, s);
                let clips: Vec<Clip> = clip.iter().map(|(r, k)| clip_of(*r, *k, s)).collect();
                plain(&mut slow, &clips, s);
                assert!(fast.pixels == slow.pixels, "{what} scale {s} clip {clip:?}");
            }
        };
        for r in rects {
            let scaled = |s: f32| (r.x * s, r.y * s, r.w * s, r.h * s, r.w * s * 0.5, r.h * s * 0.5);
            for (top, bottom) in [(solid, solid), (clear, clear), (solid, Color(0xffc08040)), (clear, blue)] {
                check(format!("ellipse {r:?} {top:?} {bottom:?}"), &|sc| sc.fill_ellipse(r, top, bottom), &|fb, clips, s| {
                    let (x, y, w, h, a, b) = scaled(s);
                    plain_draw(fb, clips, [x, y, x + w, y + h], |px, py| sd_ellipse(px, py, x + a, y + b, a, b), &Fill::grad(top, bottom, false, x, y, w, h));
                });
                check(format!("rect {r:?} {top:?} {bottom:?}"), &|sc| sc.fill_rect(r, top, bottom, true), &|fb, clips, s| {
                    let (x, y, w, h, a, b) = scaled(s);
                    plain_draw(fb, clips, [x, y, x + w, y + h], |px, py| sd_round(px, py, x + a, y + b, a, b, 0.0), &Fill::grad(top, bottom, true, x, y, w, h));
                });
            }
            for radius in [0.0f32, 0.7, 6.5, 80.0] {
                for (top, bottom, vertical) in [(clear, blue, true), (solid, solid, true), (solid, Color(0xffc08040), true), (solid, blue, false)] {
                    check(format!("round {r:?} {radius} {top:?} {bottom:?} {vertical}"), &|sc| sc.fill_round(r, radius, top, bottom, vertical), &|fb, clips, s| {
                        let (x, y, w, h, a, b) = scaled(s);
                        plain_draw(
                            fb,
                            clips,
                            [x, y, x + w, y + h],
                            |px, py| sd_round(px, py, x + a, y + b, a, b, radius * s),
                            &Fill::grad(top, bottom, vertical, x, y, w, h),
                        );
                    });
                }
                for (color, width) in [(clear, 2.5f32), (solid, 1.0), (clear, 20.0), (solid, 200.0)] {
                    check(format!("outline {r:?} {radius} {color:?} {width}"), &|sc| sc.stroke_round(r, radius, color, width), &|fb, clips, s| {
                        let ((x, y, w, h, a, b), hw) = (scaled(s), (width * s).max(1.0) * 0.5);
                        plain_draw(
                            fb,
                            clips,
                            [x - hw, y - hw, x + w + hw, y + h + hw],
                            |px, py| sd_round(px, py, x + a, y + b, a, b, radius * s).abs() - hw,
                            &Fill::Solid(color),
                        );
                    });
                }
                let stops = Stops::even(&[solid, blue, Color(0xffc08040)]);
                let paints = [
                    Paint::Solid(clear),
                    Paint::Linear { stops, angle: 1.1 },
                    Paint::Linear { stops, angle: 0.0 },
                    Paint::Radial { stops, center: r.center(), rx: 60.0, ry: 40.0, focus: Point::new(30.0, 30.0) },
                    Paint::Conic { stops, center: r.center(), start: 0.4 },
                ];
                for (paint, mode) in paints.iter().zip([Blend::Over, Blend::Over, Blend::Add, Blend::Over, Blend::Screen]) {
                    let shape = Shape::Round(r, radius);
                    check(
                        format!("paint {shape:?} {paint:?} {mode:?}"),
                        &|sc| sc.cmds.push(Cmd::Fill { shape, paint: *paint, feather: 0.0, blend: mode }),
                        &|fb, clips, s| {
                            let sh = Sdf::new(shape, s);
                            let shader = Shader::new(paint, &sh, s);
                            plain(fb, clips, sh.bb(0.0), |dst, px, py, cc| {
                                let cov = (0.5 - sh.dist(px, py)).clamp(0.0, 1.0) * cc;
                                if cov > 0.0 {
                                    compose(dst, shader.at(px, py), cov, mode);
                                }
                            });
                        },
                    );
                }
            }
            for width in [0.0f32, 1.0, 2.5, 20.0, 100.0] {
                check(format!("ring {r:?} {width}"), &|sc| sc.stroke_ellipse(r, clear, width), &|fb, clips, s| {
                    let (x, y, w, h, a, b) = scaled(s);
                    let hw = (width * s).max(1.0) * 0.5;
                    plain_draw(fb, clips, [x - hw, y - hw, x + w + hw, y + h + hw], |px, py| sd_ellipse(px, py, x + a, y + b, a, b).abs() - hw, &Fill::Solid(clear));
                });
            }
        }
        for (a, b) in lines {
            for (color, width) in [(clear, 0.0f32), (clear, 1.0), (clear, 2.5), (clear, 20.0), (clear, 100.0), (solid, 2.5), (solid, 20.0)] {
                check(format!("line {a:?} {b:?} {color:?} {width}"), &|sc| sc.line(a, b, color, width), &|fb, clips, s| {
                    let (a, b, hw) = (a.mul(s), b.mul(s), (width * s).max(1.0) * 0.5);
                    let bb = bounds(&[a, b]);
                    plain_draw(fb, clips, [bb[0] - hw, bb[1] - hw, bb[2] + hw, bb[3] + hw], |px, py| seg_dist(px, py, a, b) - hw, &Fill::Solid(color));
                });
            }
        }
        for pts in &polys {
            for (width, closed) in [(0.0f32, false), (2.5, true), (20.0, false)] {
                check(format!("poly {pts:?} {width} {closed}"), &|sc| sc.stroke_poly(pts.clone(), clear, width, closed), &|fb, clips, s| {
                    let pts: Vec<Point> = pts.iter().map(|p| p.mul(s)).collect();
                    let (bb, hw) = (bounds(&pts), (width * s).max(1.0) * 0.5);
                    plain_draw(fb, clips, [bb[0] - hw, bb[1] - hw, bb[2] + hw, bb[3] + hw], |px, py| poly_dist(&pts, closed, px, py) - hw, &Fill::Solid(clear));
                });
            }
        }
        for (r, from, to, width) in arcs {
            let c = Point::new(64.0, 70.0);
            check(format!("arc {r} {from} {to} {width}"), &|sc| sc.stroke_arc(c, r, from, to, clear, width), &|fb, clips, s| {
                let (c, r) = (c.mul(s), r * s);
                let steps = (((to - from).abs() * r / 2.0).ceil() as usize).clamp(4, 512);
                let pts: Vec<Point> = (0..=steps)
                    .map(|i| {
                        let a = from + (to - from) * i as f32 / steps as f32;
                        Point::new(c.x + r * a.cos(), c.y + r * a.sin())
                    })
                    .collect();
                let (bb, hw) = (bounds(&pts), (width * s).max(1.0) * 0.5);
                plain_draw(fb, clips, [bb[0] - hw, bb[1] - hw, bb[2] + hw, bb[3] + hw], |px, py| poly_dist(&pts, false, px, py) - hw, &Fill::Solid(clear));
            });
        }
    }

    #[test]
    fn fill_polys_keep_the_per_pixel_pixels() {
        let polys: [Vec<Point>; 11] = [
            vec![Point::new(20.0, 20.0), Point::new(120.5, 20.0), Point::new(120.5, 90.25), Point::new(20.0, 90.25)],
            (0..60).map(|i| Point::new(8.0 + i as f32 * 2.5, 70.0 + 90.0 * (i as f32 * 2.3).sin())).collect(),
            (0..40).map(|i| Point::new(8.0 + i as f32 * 4.0, 60.0 + 30.0 * (i as f32 * 0.7).sin())).collect(),
            vec![Point::new(20.0, 20.0), Point::new(60.0, 60.0), Point::new(20.0, 60.0), Point::new(60.0, 20.0)],
            vec![Point::new(40.0, 40.0), Point::new(40.0, 40.0), Point::new(150.0, 100.0)],
            vec![Point::new(-3000.0, 60.0), Point::new(90.0, 75.5), Point::new(3000.0, -2000.0)],
            vec![Point::new(10.0, 60.0), Point::new(170.0, 60.0), Point::new(90.0, 61.0)],
            vec![Point::new(20.0, 20.0), Point::new(f32::NAN, 60.0), Point::new(90.0, 75.5)],
            vec![Point::new(5e6, 0.0), Point::new(0.0, 5e6), Point::new(-5e6, 0.0)],
            // Past the limit `seg_dist` rounds by more than AA_GUARD; the last one tells which end a crossing is computed from.
            vec![Point::new(-3.49e6, -1.223e6), Point::new(185.2, 122.8), Point::new(-7.31e5, 3.594e6)],
            vec![Point::new(171.8, 21.8), Point::new(54.3, 39.7), Point::new(143.9, 14.1)],
        ];
        let (top, bottom) = (Color(0xff204060), Color(0xffc08040));
        for pts in &polys {
            for (s, clip) in [
                (1.0f32, None),
                (2.0, None),
                (1.5, Some(Rect::new(30.0, 25.0, 90.0, 70.0))),
                (1.0, Some(Rect::new(20.0, 30.0, f32::INFINITY, 60.5))),
            ] {
                for diagonal in [false, true] {
                    let mut sc = Scene::new();
                    if let Some(r) = clip {
                        sc.clip_round(r, 6.0);
                    }
                    sc.cmds.push(Cmd::FillPoly { pts: pts.clone(), top, bottom, diagonal });
                    let (mut fast, mut slow) = (Framebuffer::new(180, 150), Framebuffer::new(180, 150));
                    fast.clear(Color(0xff374b5a));
                    slow.clear(Color(0xff374b5a));
                    fast.replay(&sc, s);
                    let scaled: Vec<Point> = pts.iter().map(|p| p.mul(s)).collect();
                    let bb = bounds(&scaled);
                    let clips: Vec<Clip> = clip.map(|r| clip_of(r, 6.0, s)).into_iter().collect();
                    let fill = Fill::grad(top, bottom, !diagonal, bb[0], bb[1], bb[2] - bb[0], bb[3] - bb[1]);
                    plain_draw(&mut slow, &clips, bb, |px, py| poly_signed(&scaled, px, py), &fill);
                    assert!(fast.pixels == slow.pixels, "poly {pts:?} scale {s} clip {clip:?} diagonal {diagonal}");
                }
            }
        }
    }

    /// A row of a diagonal gradient equals its pixels blended one by one: opaque, see-through and clear ends, part coverage, geometry that gives NaN.
    #[test]
    fn a_diagonal_run_equals_the_pixel_blend() {
        let cols = [0xff304050u32, 0xfff0a010, 0x90c08040, 0x00ffffff].map(Color);
        for (i, &top) in cols.iter().enumerate() {
            for &bottom in cols.iter().filter(|&&c| c != top) {
                for (bx, bw) in [(4.0f32, 150.0f32), (20.3, 0.7), (-900.0, 3000.0), (f32::INFINITY, 9.0), (f32::NEG_INFINITY, f32::INFINITY)] {
                    let fill = Fill::grad(top, bottom, false, bx, 2.5, bw, 11.0);
                    for (x, n, cov) in [(0usize, 7usize, 1.0f32), (3, 8, 1.0), (5, 64, 0.37), (1, 65, 1.0), (2, 200, 0.004), (0, 200, 1.0)] {
                        let mut run: Vec<u32> = (0..n as u32).map(|v| v.wrapping_mul(2_654_435_761) & 0x00ff_ffff).collect();
                        let mut each = run.clone();
                        fill.diagonal_run(&mut run, x, 7.5, cov);
                        for (k, dst) in each.iter_mut().enumerate() {
                            blend(dst, fill.at((x + k) as f32 + 0.5, 7.5), cov);
                        }
                        assert!(run == each, "colour {i} to {bottom:?} box {bx} {bw} run {x} {n} {cov}");
                    }
                }
            }
        }
    }

    /// [`blend_run`] equals [`blend`] at full coverage for all 256 alphas and, per channel, every colour byte against every destination byte.
    #[test]
    fn a_run_blend_equals_the_pixel_blend() {
        for alpha in 0..=255u32 {
            for s in 0..=255u32 {
                // Across `s` each channel takes every colour value (s, 255 - s, s ^ 0x5a); across the run every destination value.
                let col = Color((alpha << 24) | (s << 16) | ((255 - s) << 8) | (s ^ 0x5a));
                let mut one: Vec<u32> = (0..256u32).map(|d| (d << 16) | ((255 - d) << 8) | (d ^ 0xa5)).collect();
                let mut each = one.clone();
                blend_run(&mut one, col);
                for dst in each.iter_mut() {
                    blend(dst, col, 1.0);
                }
                assert!(one == each, "{col:?}");
            }
        }
    }

    /// The baseline's pixel loop for an ellipse (259656d, `paint_fill_ellipse`): every pixel, with its own clip test.
    fn baseline_ellipse(fb: &mut Framebuffer, clips: &[Clip], r: Rect, fill: &Fill) {
        let (x, y, w, h) = (r.x, r.y, r.w, r.h);
        let (a, b) = (w * 0.5, h * 0.5);
        let (cx, cy) = (x + a, y + b);
        let (x0, y0, x1, y1) = fb.area(clips, [x, y, x + w, y + h]);
        let no_clip = clips_cover(clips, x0, y0, x1, y1);
        let (ea, eb) = (a.max(1e-3) as f64, b.max(1e-3) as f64);
        let m = ea.min(eb);
        let r_out = 1.0 + (0.5 + AA_GUARD) / m;
        let r_in = 1.0 - (0.5 + AA_GUARD) / m;
        let (r_out2, r_in2) = (r_out * r_out, if r_in > 0.0 { r_in * r_in } else { -1.0 });
        let (cx_f, cy_f) = (cx as f64, cy as f64);
        for yy in y0..y1 {
            let py = yy as f32 + 0.5;
            let ny = (py as f64 - cy_f) / eb;
            let ny2 = ny * ny;
            if ny2 >= r_out2 {
                continue;
            }
            let half_out = ea * (r_out2 - ny2).sqrt() + 1e-3;
            let Some((xl, xh)) = int_x_range(cx_f - half_out, cx_f + half_out, x0, x1) else {
                continue;
            };
            let inner = if r_in > 0.0 && ny2 < r_in2 {
                let half = ea * (r_in2 - ny2).sqrt() - 1e-3;
                if half > 0.0 {
                    int_x_range(cx_f - half, cx_f + half, xl, xh + 1)
                } else {
                    None
                }
            } else {
                None
            };
            let (il, ih) = inner.unwrap_or((usize::MAX, 0));
            for xx in xl..=xh {
                let px = xx as f32 + 0.5;
                let cov = if xx >= il && xx <= ih { 1.0 } else { (0.5 - sd_ellipse(px, py, cx, cy, a, b)).clamp(0.0, 1.0) };
                if cov > 0.0 {
                    fb.paint_fill(clips, no_clip, xx, yy, cov, fill);
                }
            }
        }
    }

    /// The baseline's pixel loop for an aligned rectangle (259656d, `fill_rect_aligned`): every pixel, with its own clip coverage.
    fn baseline_rect(fb: &mut Framebuffer, clips: &[Clip], x: f32, y: f32, w: f32, h: f32, fill: &Fill) {
        let x0 = ((x as i64).max(0) as usize).min(fb.width);
        let y0 = ((y as i64).max(0) as usize).min(fb.height);
        let x1 = (((x + w) as i64).max(0) as usize).min(fb.width);
        let y1 = (((y + h) as i64).max(0) as usize).min(fb.height);
        let (cx0, cy0, cx1, cy1) = clip_box(clips, fb.width, fb.height);
        let (x0, y0, x1, y1) = (x0.max(cx0), y0.max(cy0), x1.min(cx1), y1.min(cy1));
        for yi in y0..y1 {
            let py = yi as f32 + 0.5;
            for xi in x0..x1 {
                let px = xi as f32 + 0.5;
                let cov = clip_coverage(clips, px, py);
                if cov <= 0.0 {
                    continue;
                }
                blend(&mut fb.pixels[yi * fb.width + xi], fill.at(px, py), cov);
            }
        }
    }

    /// Ellipses cut by a round clip, by two clips and by an infinite edge, and rectangles 1 to 9 px wide: the same pixels as the baseline's loops.
    #[test]
    fn cut_shapes_and_narrow_rectangles_equal_the_baseline_loops() {
        let inf = f32::INFINITY;
        let clip_sets: Vec<Vec<Clip>> = vec![
            vec![Clip { cx: 40.0, cy: 36.0, hx: 22.0, hy: 24.0, r: 9.0 }],
            vec![Clip { cx: 44.0, cy: 40.0, hx: 26.0, hy: 40.0, r: 0.0 }, Clip { cx: 38.0, cy: 34.0, hx: 30.0, hy: 16.0, r: 7.0 }],
            vec![Clip { cx: 40.0, cy: 36.0, hx: inf, hy: 20.0, r: 6.0 }],
            vec![Clip { cx: 40.0, cy: inf, hx: 24.0, hy: inf, r: 5.0 }, Clip { cx: 36.0, cy: 40.0, hx: 20.0, hy: 30.0, r: 4.0 }],
        ];
        let fills = [
            Fill::Solid(Color(0xff204060)),
            Fill::Solid(Color(0x80204060)),
            Fill::grad(Color(0xff304050), Color(0xff102030), true, 4.0, 4.0, 60.0, 60.0),
            Fill::grad(Color(0x90304050), Color(0x40102030), false, 4.0, 4.0, 60.0, 60.0),
        ];
        let ellipses = [(10.0, 8.0, 40.0, 40.0), (4.0, 6.0, 12.0, 9.0), (20.0, 14.0, 24.0, 40.0), (30.0, 20.0, 8.0, 30.0)];
        let mut rects: Vec<(f32, f32, f32, f32)> = (1..=9).map(|w| (30.0, 6.0, w as f32, 40.0)).collect();
        rects.extend([(6.0, 4.0, 60.0, 50.0), (-3.0, 10.0, 14.0, 20.0)]);
        let base = || {
            let mut fb = Framebuffer::new(80, 80);
            for (i, p) in fb.pixels.iter_mut().enumerate() {
                *p = (i as u32).wrapping_mul(2_654_435_761) & 0x00ff_ffff;
            }
            fb
        };
        for (set, clips) in clip_sets.iter().enumerate() {
            for (f, fill) in fills.iter().enumerate() {
                for &r in &ellipses {
                    let (mut want, mut got) = (base(), base());
                    let rect = Rect::new(r.0, r.1, r.2, r.3);
                    baseline_ellipse(&mut want, clips, rect, fill);
                    got.paint_fill_ellipse(clips, rect, fill);
                    assert!(want.pixels == got.pixels, "ellipse {r:?} clip set {set} fill {f}");
                }
                for &(x, y, w, h) in &rects {
                    let (mut want, mut got) = (base(), base());
                    baseline_rect(&mut want, clips, x, y, w, h, fill);
                    got.fill_rect_aligned(clips, x, y, w, h, fill);
                    assert!(want.pixels == got.pixels, "rect {x} {y} {w} {h} clip set {set} fill {f}");
                }
            }
        }
    }

    /// A rectangle beside its clip's box draws nothing and does not panic.
    #[test]
    fn a_rectangle_outside_its_clip_box_draws_nothing() {
        let mut fb = Framebuffer::new(64, 64);
        fb.clear(Color(0xff000000));
        let mut sc = Scene::new();
        sc.clip_round(Rect::new(0.0, 0.0, 10.0, 10.0), 0.0);
        sc.fill_rect(Rect::new(40.0, 40.0, 10.0, 10.0), Color(0xffffffff), Color(0xffffffff), true);
        fb.replay(&sc, 1.0);
        assert!(fb.pixels.iter().all(|p| *p == 0));
    }

    /// Random polygons (convex, self-crossing, a hole by winding, 1 px thin, partly outside), solid and gradient fills, opaque
    /// and half clear, with no clip, a whole clip, a round clip and an elongated clip (its radius is half its height, so a stadium):
    /// the same pixels as the plain loop. The seed is fixed, so a failure repeats.
    #[test]
    fn random_fill_polys_keep_the_plain_loop_pixels() {
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut rnd = |lo: f32, hi: f32| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            lo + (hi - lo) * ((seed >> 40) as f32 / (1u64 << 24) as f32)
        };
        // The clips' far edges lie inside the 96 by 80 frame, so a run can cross them.
        let clip_sets: [Option<(Rect, f32)>; 4] = [
            None,
            Some((Rect::new(-10.0, -10.0, 200.0, 200.0), 0.0)),
            Some((Rect::new(12.0, 10.0, 60.0, 50.0), 6.0)),
            Some((Rect::new(6.0, 8.0, 84.0, 40.0), 20.0)),
        ];
        let colours = [
            (Color(0xff204060), Color(0xff204060)),
            (Color(0x80204060), Color(0x80204060)),
            (Color(0xff204060), Color(0xffc08040)),
            (Color(0x80204060), Color(0x40c08040)),
        ];
        for k in 0..60 {
            let pts: Vec<Point> = match k % 5 {
                0 => {
                    let (cx, cy, r) = (rnd(-10.0, 100.0), rnd(-10.0, 90.0), rnd(5.0, 70.0));
                    let n = 3 + (rnd(0.0, 6.0) as usize);
                    (0..n)
                        .map(|i| {
                            let a = i as f32 / n as f32 * std::f32::consts::TAU + rnd(0.0, 0.3);
                            Point::new(cx + r * a.cos(), cy + r * a.sin())
                        })
                        .collect()
                }
                1 => {
                    let n = 4 + (rnd(0.0, 6.0) as usize);
                    (0..n).map(|_| Point::new(rnd(-20.0, 110.0), rnd(-20.0, 95.0))).collect()
                }
                2 => {
                    let (x, y, w, h, m) = (rnd(0.0, 40.0), rnd(0.0, 30.0), rnd(20.0, 60.0), rnd(20.0, 50.0), rnd(3.0, 10.0));
                    // The outer square, then the inner one backwards: the inner square is a hole.
                    let (o, i) = ([(x, y), (x + w, y), (x + w, y + h), (x, y + h)], [(x + m, y + m), (x + w - m, y + m), (x + w - m, y + h - m), (x + m, y + h - m)]);
                    [o[0], o[1], o[2], o[3], o[0], i[0], i[3], i[2], i[1], i[0]].iter().map(|&(px, py)| Point::new(px, py)).collect()
                }
                4 => {
                    // Small boxes, narrower than the run threshold: the pixel loop.
                    let (cx, cy, r) = (rnd(0.0, 90.0), rnd(0.0, 75.0), rnd(2.0, 10.0));
                    let n = 3 + (rnd(0.0, 4.0) as usize);
                    (0..n)
                        .map(|i| {
                            let a = i as f32 / n as f32 * std::f32::consts::TAU;
                            Point::new(cx + r * a.cos(), cy + r * a.sin())
                        })
                        .collect()
                }
                _ => {
                    let a = (rnd(-5.0, 100.0), rnd(-5.0, 90.0));
                    let b = (a.0 + rnd(-80.0, 80.0), a.1 + rnd(-60.0, 60.0));
                    [a, b, (b.0 + 1.0, b.1), (a.0 + 1.0, a.1)].iter().map(|&(px, py)| Point::new(px, py)).collect()
                }
            };
            for s in [1.0f32, 1.5] {
                for (ci, clip) in clip_sets.iter().enumerate() {
                    for (fi, &(top, bottom)) in colours.iter().enumerate() {
                        let diagonal = (k + fi) % 2 == 1;
                        let mut sc = Scene::new();
                        if let Some((r, radius)) = clip {
                            sc.clip_round(*r, *radius);
                        }
                        sc.cmds.push(Cmd::FillPoly { pts: pts.clone(), top, bottom, diagonal });
                        let (mut fast, mut slow) = (Framebuffer::new(96, 80), Framebuffer::new(96, 80));
                        fast.clear(Color(0xff374b5a));
                        slow.clear(Color(0xff374b5a));
                        fast.replay(&sc, s);
                        let scaled: Vec<Point> = pts.iter().map(|p| p.mul(s)).collect();
                        let bb = bounds(&scaled);
                        let clips: Vec<Clip> = clip.map(|(r, radius)| clip_of(r, radius, s)).into_iter().collect();
                        let fill = Fill::grad(top, bottom, !diagonal, bb[0], bb[1], bb[2] - bb[0], bb[3] - bb[1]);
                        plain_draw(&mut slow, &clips, bb, |px, py| poly_signed(&scaled, px, py), &fill);
                        assert!(fast.pixels == slow.pixels, "random poly {k} {pts:?} scale {s} clip {ci} colours {fi} diagonal {diagonal}");
                    }
                }
            }
        }
    }

    /// One changed area replayed alone, for every command: the full frame's pixels inside it, the old ones outside.
    #[test]
    fn a_clipped_replay_equals_the_full_frame_inside_the_clip() {
        let (ink, soft) = (Color(0xffd0a040), Color(0x90204060));
        let r = Rect::new(20.0, 15.0, 91.0, 70.0);
        let (round, oval) = (Shape::Round(r, 9.0), Shape::Ellipse(r));
        let pts = vec![Point::new(22.0, 80.0), Point::new(60.0, 17.5), Point::new(75.0, 60.0), Point::new(110.0, 30.0)];
        let stops = Stops::two(ink, soft);
        let paint = Paint::Linear { stops, angle: 0.7 };
        let img = Arc::new(Image::new(91, 70, (0..91 * 70u32).map(|i| 0xff000000 | (i.wrapping_mul(40503) & 0xffffff)).collect::<Vec<_>>()));
        let cmds = [
            Cmd::FillEllipse { rect: r, top: ink, bottom: soft, diagonal: true },
            Cmd::StrokeEllipse { rect: r, color: soft, width: 5.0 },
            Cmd::FillRoundRect { rect: r, radius: 9.0, top: ink, bottom: soft, vertical: true },
            Cmd::StrokeRoundRect { rect: r, radius: 9.0, color: soft, width: 3.0 },
            Cmd::FillRect { rect: r, top: ink, bottom: soft, vertical: true },
            Cmd::FillRect { rect: Rect::new(20.25, 15.5, 80.0, 60.0), top: ink, bottom: soft, vertical: false },
            Cmd::Line { a: pts[0], b: pts[3], color: soft, width: 3.0 },
            Cmd::Line { a: Point::new(60.0, 5.0), b: Point::new(60.0, 140.0), color: ink, width: 1.0 },
            Cmd::FillPoly { pts: pts.clone(), top: ink, bottom: soft, diagonal: true },
            Cmd::StrokePoly { pts, color: soft, width: 2.0, closed: true },
            Cmd::StrokeArc { center: r.center(), radius: 30.0, from: 0.5, to: 5.0, color: ink, width: 6.0 },
            Cmd::Text { at: Point::new(22.0, 50.0), text: "Gain 12".into(), color: ink, size: 24.0, center: false },
            Cmd::Fill { shape: round, paint, feather: 0.0, blend: Blend::Over },
            Cmd::Fill { shape: oval, paint, feather: 0.0, blend: Blend::Over },
            Cmd::Fill { shape: round, paint, feather: 12.0, blend: Blend::Over },
            Cmd::Shadow { shape: round, sigma: 6.0, color: soft },
            Cmd::InnerShadow { shape: oval, offset: Point::new(2.0, 4.0), sigma: 5.0, color: soft },
            Cmd::Image { img: img.clone(), dest: r, opacity: 0.8 },
            Cmd::Image { img, dest: Rect::new(20.0, 15.0, 50.5, 90.0), opacity: 1.0 },
        ];
        let areas = [
            (Rect::new(30.0, 20.0, 40.0, 25.0), 0.0),
            (Rect::new(0.0, 0.0, 180.0, 150.0), 0.0),
            (Rect::new(60.0, 45.0, 1.0, 1.0), 0.0),
            (Rect::new(58.0, 0.0, 3.0, 150.0), 0.0),
            (Rect::new(0.0, 47.0, 180.0, 2.0), 0.0),
            (Rect::new(30.25, 20.5, 60.0, 40.5), 11.0),
            (Rect::new(150.0, 120.0, 20.0, 20.0), 0.0),
            (Rect::new(-50.0, -40.0, 90.0, 80.0), 0.0),
            (Rect::new(400.0, 20.0, 30.0, 30.0), 0.0),
            (Rect::new(-90.0, -90.0, 40.0, 40.0), 0.0),
            (Rect::new(70.0, 50.0, -20.0, -10.0), 0.0),
            (Rect::new(-1e30, 10.0, 2e30, 30.0), 0.0),
            (Rect::new(f32::NAN, 10.0, 30.0, 30.0), 0.0),
        ];
        let back = Color(0xff5a6b7c);
        for cmd in cmds {
            for s in [1.0f32, 1.5, 2.0] {
                let draw = |area: Option<(Rect, f32)>| {
                    let (mut fb, mut sc) = (Framebuffer::new(180, 150), Scene::new());
                    fb.clear(back);
                    if let Some((r, k)) = area {
                        sc.clip_round(r, k);
                    }
                    sc.cmds.push(cmd.clone());
                    fb.replay(&sc, s);
                    fb
                };
                let full = draw(None);
                assert!(full.pixels.iter().any(|p| *p != back.0 & 0xffffff), "{cmd:?} paints");
                for area in areas {
                    let (part, clip) = (draw(Some(area)), [clip_of(area.0, area.1, s)]);
                    for (i, p) in part.pixels.iter().enumerate() {
                        let cov = clip_coverage(&clip, (i % 180) as f32 + 0.5, (i / 180) as f32 + 0.5);
                        let (got, all, old) = (rgb(*p), rgb(full.pixels[i]), rgb(back.0));
                        // On the clip's soft edge the pixel is the mix of old and new, to one step of rounding.
                        let ok = (0..3).all(|c| {
                            if cov >= 1.0 {
                                return got[c] == all[c];
                            }
                            if cov <= 0.0 {
                                return got[c] == old[c];
                            }
                            (got[c] as f32 - (old[c] as f32 + (all[c] - old[c]) as f32 * cov)).abs() <= 1.0
                        });
                        assert!(ok, "{cmd:?} scale {s} area {area:?} pixel {},{}: {got:?}, full {all:?}, clip {cov}", i % 180, i / 180);
                    }
                }
            }
        }
    }

    /// Random numbers for the tests below (xorshift).
    struct Rnd(u64);
    impl Rnd {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn in_range(&mut self, lo: f32, hi: f32) -> f32 {
            lo + (hi - lo) * ((self.next() >> 40) as f32 / (1u64 << 24) as f32)
        }
        fn pick<T: Copy>(&mut self, of: &[T]) -> T {
            of[(self.next() >> 20) as usize % of.len()]
        }
        /// A frame of noise from one pixel up, so that blocks of pixels meet its right edge and its last row.
        fn frame(&mut self) -> Framebuffer {
            let mut fb = Framebuffer::new(self.in_range(1.0, 70.0) as usize, self.in_range(1.0, 50.0) as usize);
            for p in &mut fb.pixels {
                *p = self.next() as u32 & 0x00ff_ffff;
            }
            fb
        }
        /// Up to two clips: over a part of the frame, all of it, or without an end.
        fn clips(&mut self) -> Vec<(Rect, f32)> {
            (0..self.pick(&[0, 0, 1, 2]))
                .map(|_| {
                    let part = Rect::new(self.in_range(-10.0, 30.0), self.in_range(-10.0, 20.0), self.in_range(0.0, 60.0), self.in_range(0.0, 50.0));
                    let r = self.pick(&[part, part, Rect::new(-9.0, -9.0, 200.0, 200.0), Rect::new(part.x, part.y, f32::INFINITY, 40.0)]);
                    (r, self.pick(&[0.0, 3.5, 30.0]))
                })
                .collect()
        }
    }

    /// Draws `cmd` over noise and compares each byte with `slow`, the drawing of every pixel alone.
    fn same_as_plain(rnd: &mut Rnd, clips: Vec<(Rect, f32)>, cmd: Cmd, slow: impl FnOnce(&mut Framebuffer, &[Clip], f32)) {
        let (mut fast, s) = (rnd.frame(), rnd.pick(&[1.0f32, 1.0, 1.5, 2.0]));
        let mut want = Framebuffer::new(fast.width, fast.height);
        want.pixels.copy_from_slice(&fast.pixels);
        let mut sc = Scene::new();
        for &(r, k) in &clips {
            sc.clip_round(r, k);
        }
        sc.cmds.push(cmd.clone());
        fast.replay(&sc, s);
        slow(&mut want, &clips.iter().map(|&(r, k)| clip_of(r, k, s)).collect::<Vec<_>>(), s);
        let differ = fast.pixels.iter().zip(&want.pixels).filter(|(a, b)| a != b).count();
        assert_eq!(differ, 0, "{differ} pixels differ: {cmd:?} scale {s} clips {clips:?} frame {}x{}", fast.width, fast.height);
    }

    #[test]
    fn random_fills_equal_the_plain_pixels() {
        let mut rnd = Rnd(0x9e37_79b9_7f4a_7c15);
        for k in 0..6000 {
            let big = rnd.pick(&[6.0, 30.0, 90.0]);
            let mut r = Rect::new(rnd.in_range(-20.0, 40.0), rnd.in_range(-20.0, 30.0), rnd.in_range(0.0, big), rnd.in_range(0.0, big));
            if k % 3 == 0 {
                r = Rect::new(r.x.round(), r.y.round(), r.w.round(), r.h.round());
            }
            if k % 51 == 0 {
                r.w = 1e6;
            }
            let radius = rnd.pick(&[0.0, 2.5, 50.0]);
            let shape = if k % 2 == 0 { Shape::Ellipse(r) } else { Shape::Round(r, radius) };
            let stops: Vec<(f32, Color)> = (0..1 + k % 5)
                .map(|_| {
                    let alpha = rnd.pick(&[0u32, 255, 255, 90]);
                    (rnd.pick(&[0.0, 0.25, 0.5, 0.5, 0.8, 1.0]), Color(alpha << 24 | rnd.next() as u32 & 0x00ff_ffff))
                })
                .collect();
            let mut sorted = stops.clone();
            sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
            let stops = Stops::new(if k % 20 == 0 { &stops } else { &sorted });
            // A centre in the middle of a pixel has no angle there.
            let on_pixel = Point::new(r.x.round() + 5.5, r.y.round() + 4.5);
            let anywhere = Point::new(rnd.in_range(-50.0, 90.0), rnd.in_range(-50.0, 90.0));
            let center = rnd.pick(&[r.center(), on_pixel, anywhere]);
            let paints = [
                Paint::Solid(stops.first()),
                // Without an angle every position is NaN.
                Paint::Linear { stops, angle: if k % 17 == 0 { f32::NAN } else { rnd.in_range(-4.0, 4.0) } },
                Paint::Radial { stops, center, rx: rnd.in_range(0.0, 60.0), ry: rnd.in_range(0.0, 60.0), focus: r.center() },
                Paint::Conic { stops, center, start: rnd.in_range(-9.0, 9.0) },
                Paint::Conic { stops, center, start: rnd.pick(&[0.0, std::f32::consts::PI, -std::f32::consts::FRAC_PI_2, 1000.0]) },
            ];
            let (paint, blend) = (rnd.pick(&paints), rnd.pick(&[Blend::Over, Blend::Add, Blend::Screen]));
            let feather = rnd.pick(&[0.0, 0.0, 0.8, 1.5, 4.0, 13.0, 60.0, f32::INFINITY, f32::NAN]);
            let clips = rnd.clips();
            same_as_plain(&mut rnd, clips, Cmd::Fill { shape, paint, feather, blend }, |fb, clips, s| {
                let (sh, f) = (Sdf::new(shape, s), feather * s);
                let shader = Shader::new(&paint, &sh, s);
                plain(fb, clips, sh.bb(0.0), |dst, px, py, cc| {
                    let d = sh.dist(px, py);
                    let cov = if f > 1.0 { smooth(-d / f) } else { (0.5 - d).clamp(0.0, 1.0) } * cc;
                    if cov > 0.0 {
                        compose(dst, shader.at(px, py), cov, blend);
                    }
                });
            });
        }
    }

    #[test]
    fn random_lines_equal_the_plain_pixels() {
        fn dist(px: f32, py: f32, a: Point, b: Point) -> f32 {
            let (vx, vy, wx, wy) = (b.x - a.x, b.y - a.y, px - a.x, py - a.y);
            let l2 = vx * vx + vy * vy;
            let t = if l2 > 0.0 { ((wx * vx + wy * vy) / l2).clamp(0.0, 1.0) } else { 0.0 };
            let (dx, dy) = (wx - vx * t, wy - vy * t);
            (dx * dx + dy * dy).sqrt()
        }
        let mut rnd = Rnd(0x2545_f491_4f6c_dd1d);
        for k in 0..6000 {
            // Mostly steps of any length and direction, some level, upright or without a length, and some points far out.
            let mut at = Point::new(rnd.in_range(-10.0, 70.0), rnd.in_range(-10.0, 50.0));
            let reach = rnd.pick(&[0.01, 3.0, 12.0, 60.0]);
            let pts: Vec<Point> = (0..if k % 2 == 0 { 2 } else { 2 + k % 11 })
                .map(|_| {
                    let far = if rnd.next() % 97 == 0 { rnd.pick(&[1e3, 6.5e4, 7e4, 4e6]) } else { reach };
                    let step = Point::new(rnd.in_range(-far, far), rnd.in_range(-far, far));
                    let (x, y) = rnd.pick(&[(1.0, 1.0), (1.0, 1.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1e-4), (1e-4, 1.0), (0.0, 0.0)]);
                    at = Point::new(at.x + step.x * x, at.y + step.y * y);
                    if k % 3 == 0 {
                        at = Point::new(at.x.round(), at.y.round());
                    }
                    at
                })
                .collect();
            let color = Color(rnd.pick(&[0xffu32, 0x80, 0x01, 0x00]) << 24 | rnd.next() as u32 & 0x00ff_ffff);
            let (width, closed) = (rnd.pick(&[0.0, 1.0, 1.5, 4.0, 15.9, 16.0, 16.1, 30.0]), k % 4 == 1);
            let cmd = if k % 2 == 0 {
                Cmd::Line { a: pts[0], b: pts[1], color, width }
            } else {
                Cmd::StrokePoly { pts: pts.clone(), color, width, closed }
            };
            // `clip_factor` hides a line under a clip without an end; that is not measured here.
            let clips = rnd.clips().into_iter().filter(|c| c.0.w.is_finite()).collect();
            same_as_plain(&mut rnd, clips, cmd, |fb, clips, s| {
                let pts: Vec<Point> = pts.iter().map(|p| p.mul(s)).collect();
                let (bb, hw) = (bounds(&pts), (width * s).max(1.0) * 0.5);
                let segs = pts.iter().zip(pts[1..].iter().chain(&pts[..1])).take(if closed { pts.len() } else { pts.len() - 1 });
                plain_draw(
                    fb,
                    clips,
                    [bb[0] - hw, bb[1] - hw, bb[2] + hw, bb[3] + hw],
                    |px, py| segs.clone().map(|(&a, &b)| dist(px, py, a, b)).fold(f32::MAX, f32::min) - hw,
                    &Fill::Solid(color),
                );
            });
        }
    }

    /// The colours of a conic gradient rest on this: an estimate is never as far from the position `atan2` gives as
    /// `positions` says. The platform's `atan2` is part of the check.
    #[test]
    fn conic_estimates_stay_well_within_their_bound() {
        let mut rnd = Rnd(0x1234_5678_9abc_def1);
        let stops = Stops::even(&[Color(0xff000000), Color(0xffffffff)]);
        let mut worst = 0.0f32;
        for k in 0..20_000 {
            let reach = rnd.pick(&[1.0, 40.0, 3000.0, 1e6]);
            let (cx, cy, x, py) = (rnd.in_range(-reach, reach), rnd.in_range(-reach, reach), (k * 7) % 4000, (k % 3000) as f32 + 0.5);
            let (cx, cy) = if k % 5 == 0 { (cx.round() + 0.5, cy.round() + 0.5) } else { (cx, cy) };
            let turn = rnd.pick(&[0.0, 3.2, 10.0, 1000.0]);
            let start = rnd.in_range(-turn, turn);
            let mut ts = [0.0f32; CHUNK];
            let off = Shader::Conic { stops, cx, cy, start }.positions(x, py, &mut ts);
            for (j, t) in ts.into_iter().enumerate() {
                let px = (x + j) as f32 + 0.5;
                if (px, py) == (cx, cy) {
                    assert!(t.is_nan());
                    continue;
                }
                let exact = ((py - cy).atan2(px - cx) - start).rem_euclid(std::f32::consts::TAU) / std::f32::consts::TAU;
                let d = (t - exact).abs();
                worst = worst.max(d.min(1.0 - d) / off);
            }
        }
        assert!(worst < 0.5, "an estimate is off by {worst} of its bound");
    }
}
