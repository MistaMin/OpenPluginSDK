//! Paint a GoodLookin DRI [`Scene`](goodlookindri::scene::Scene) into the pixels an [`openplugin_core::Editor`]
//! returns from `render`.
//!
//! [`SceneCanvas::frame`] does the bookkeeping the lit tier needs, then
//! rasterises with `goodlookindri-shell`'s software renderer, which knows every
//! command: the original shapes, the multi-stop and radial fills, soft and inner
//! shadows, and the image blits the lit knobs are made of.
//!
//! - It tells GoodLookin DRI the backing scale before painting, so lit sprites
//!   and panel grain are baked at device resolution and stay sharp.
//! - It tells it the colour the knobs stand on, so their reflections and
//!   bounced light match the plate.
//! - It keeps the scene and the framebuffer between frames and only
//!   reallocates when the size changes.
//! - [`SceneCanvas::frame_layered`] keeps a static layer (the plate, printed
//!   legends, screws) as pixels and repaints only what moves on top of it. A
//!   GoodLookin DRI 0.2 plate is shaded per pixel and is by far the most
//!   expensive part of a frame (about 16 ms for 240 × 160 points at 2×, 300 ms
//!   for 1080 × 700), against well under a millisecond for a cached lit knob.
//! - [`SceneCanvas::frame_damaged`] goes one step further: given the rectangles
//!   that changed, it restores the cached layer under each, replays the moving
//!   parts clipped to it, and leaves every other pixel as it was. The pixels
//!   equal a full [`SceneCanvas::frame_layered`] frame, provided the rectangles
//!   cover everything that differs from the last frame.
//! - [`SceneCanvas::frame_parts`] is the same for an editor that leaves out the parts
//!   outside the damage: it tells `paint` what is really repainted ([`Repaint`]).
//!
//! ```ignore
//! fn render(&mut self, scale: f32) -> Frame<'_> {
//!     let (gain, warm) = (self.gain, self.warm);
//!     self.canvas.frame(scale, |dl| {
//!         draw_faceplate(dl, 240.0, 160.0, "Navy");
//!         draw_knob(dl, 60.0, 70.0, 28.0, gain, "GAIN", "0.0 dB", "Brit", Color::RED);
//!     })
//! }
//! ```

use std::cell::Cell;
use std::sync::{Mutex, MutexGuard};

use goodlookindri::color::Color as GlColor;
use goodlookindri::{draw, hardware};
use goodlookindri_shell::Framebuffer;
use goodlookindri::scene::{Cmd, Point, Rect, Scene};
use openplugin_core::editor::DamageRect;
use openplugin_core::Frame;

use crate::canvas::DrawList;

/// GoodLookin DRI keeps the knob scale, the knob floor colour and the device scale
/// process-wide. A frame sets them, paints and rasterises under this lock, so two
/// canvases on different threads (a snapshot tool, tests) cannot bake a sprite at the
/// other's scale. Editors paint on the main thread, where it is never contended.
static PAINT: Mutex<()> = Mutex::new(());

thread_local! {
    /// This thread holds [`PAINT`]. The mutex would wait for ever on a second lock.
    static PAINTING: Cell<bool> = const { Cell::new(false) };
}

/// Holds [`PAINT`] until it is dropped.
pub(crate) struct PaintLock(#[allow(dead_code)] MutexGuard<'static, ()>);

impl Drop for PaintLock {
    fn drop(&mut self) {
        PAINTING.set(false);
    }
}

pub(crate) fn paint_lock() -> PaintLock {
    assert!(!PAINTING.replace(true), "paint lock taken twice on one thread: with_paint inside a frame closure, or a canvas call inside with_paint");
    PaintLock(PAINT.lock().unwrap_or_else(|poisoned| poisoned.into_inner()))
}

/// Runs `f` under the paint lock, with GoodLookin DRI set to `scale` as a frame would set it.
/// For building scenes between frames. `f` must not call a canvas, and no frame closure may call this.
pub(crate) fn with_paint<R>(scale: f32, f: impl FnOnce() -> R) -> R {
    let _paint = paint_lock();
    let scale = if scale.is_finite() { scale.clamp(0.25, 4.0) } else { 2.0 };
    draw::set_knob_scale(scale);
    hardware::set_device_scale(scale);
    f()
}

/// A reusable drawing surface of a size in points ([`Self::resize`] changes it).
///
/// GoodLookin DRI keeps its knob scale, floor colour and device scale process-wide, so a
/// frame paints and rasterises under one process-wide lock. Editors paint on the main
/// thread, where it is never contended; a canvas painting on another thread at the same
/// time (a snapshot tool) waits for the frame in progress.
///
/// The scale passed to a frame is clamped to 0.25..=4 (a non-finite scale draws at 2), and
/// lowered further when the frame would pass 64 Mi pixels. Pixels are `0x00RRGGBB`, top row
/// first, `round(points × scale)` wide and high. A frame allocates only when the pixel
/// size changes, apart from what the paint closures allocate for their scenes.
///
/// ```
/// use openplugin_dri::{draw_faceplate, draw_knob, Color, SceneCanvas};
///
/// let mut canvas = SceneCanvas::new(240.0, 160.0);
/// let frame = canvas.frame(1.0, |dl| {
///     draw_faceplate(dl, 240.0, 160.0, "Navy");
///     draw_knob(dl, 60.0, 70.0, 28.0, 0.5, "GAIN", "0.0 dB", "Brit", Color::RED);
/// });
/// assert_eq!((frame.width, frame.height), (240, 160));
/// assert_eq!(frame.pixels.len(), 240 * 160);
/// ```
pub struct SceneCanvas {
    width: f32,
    height: f32,
    list: DrawList,
    framebuffer: Framebuffer,
    background: GlColor,
    /// The static layer's pixels, and what they were made for: (key, w, h, scale bits).
    layer: Vec<u32>,
    layer_for: Option<(u64, usize, usize, u32)>,
    /// The framebuffer holds the last complete layered frame.
    layered: bool,
    /// Pixels saved around a damaged rectangle while it is repainted.
    ring: Vec<(usize, u32)>,
    /// Where each command of the moving parts can paint (see [`reach_of`]), for the next partial repaint.
    reach: Vec<Option<[f32; 4]>>,
    /// Boxes, in device pixels, that may hold pixels a partial repaint left stale.
    pending: Vec<[f32; 4]>,
}

/// A rectangle in device pixels, `x0..x1` by `y0..y1`.
type PixelRect = (usize, usize, usize, usize);

/// What a frame repaints. [`SceneCanvas::frame_parts`] hands it to its `paint` closure, which
/// draws the parts that it [touches](Repaint::touches).
///
/// This is often more than the damage the editor reported: rectangles grow to whole pixels, near
/// ones are repainted as one, and a new size or scale repaints everything.
pub struct Repaint {
    /// What is restored and repainted, after rounding, merging and joining. `None`: the whole frame.
    rects: Option<Vec<PixelRect>>,
    /// The scale `begin` returned.
    scale: f32,
}

impl Repaint {
    /// Whether the whole frame is repainted: draw every part.
    pub fn is_full(&self) -> bool {
        self.rects.is_none()
    }

    /// Whether a part with this reach, in points, has to be drawn. The reach is everything the
    /// part paints, shadows and glows included.
    pub fn touches(&self, part: &DamageRect) -> bool {
        let Some(rects) = &self.rects else { return true };
        if !part.is_finite() {
            return true;
        }
        let s = self.scale;
        let (x0, y0) = ((part.x * s).floor(), (part.y * s).floor());
        let (x1, y1) = (((part.x + part.w) * s).ceil(), ((part.y + part.h) * s).ceil());
        rects.iter().any(|r| x0 <= r.2 as f32 && r.0 as f32 <= x1 && y0 <= r.3 as f32 && r.1 as f32 <= y1)
    }
}

/// More disjoint rectangles than this are joined, the nearest first.
const MAX_PIXEL_RECTS: usize = 6;
/// Past this share of the frame, a full repaint is cheaper than clipped ones.
const FULL_SHARE: f64 = 0.6;
/// How far the clip reaches past the pixel edges, in device pixels. Pixel
/// centres sit half a pixel inside, so this keeps them at full coverage
/// whatever the rounding of `pixels / scale * scale`.
const CLIP_SLACK: f32 = 0.01;
/// The side of a tile, in device pixels: a partial repaint works one tile at a time.
const TILE: usize = 64;
/// More stale boxes than this are joined into one.
const MAX_PENDING: usize = 16;

impl SceneCanvas {
    /// `width` and `height` in points: the editor's size. Values below 1 (and NaN) become 1.
    /// Allocates nothing large until the first frame.
    pub fn new(width: f32, height: f32) -> Self {
        Self {
            width: width.max(1.0),
            height: height.max(1.0),
            list: DrawList::new(),
            framebuffer: Framebuffer::new(1, 1),
            background: GlColor(0xff10_1214),
            layer: Vec::new(),
            layer_for: None,
            layered: false,
            ring: Vec::new(),
            reach: Vec::new(),
            pending: Vec::new(),
        }
    }

    /// Forget the static layer, so the next [`Self::frame_layered`] paints it again.
    pub fn invalidate_layer(&mut self) {
        self.layer_for = None;
    }

    /// What shows where nothing is painted. Opaque; alpha is ignored.
    pub fn set_background(&mut self, rgb: u32) {
        self.background = GlColor(0xff00_0000 | (rgb & 0x00ff_ffff));
    }

    /// The size in points, as set by [`Self::new`] or [`Self::resize`].
    pub fn size(&self) -> (f32, f32) {
        (self.width, self.height)
    }

    /// Draw at a new size in points. The next frame has the new pixel size,
    /// and the static layer is dropped so [`Self::frame_layered`] paints it
    /// again at that size. The same size changes nothing.
    pub fn resize(&mut self, width: f32, height: f32) {
        let (width, height) = (width.max(1.0), height.max(1.0));
        if (width, height) != (self.width, self.height) {
            self.width = width;
            self.height = height;
            self.invalidate_layer();
        }
    }

    /// Paint with `paint` at `scale` device pixels per point and return the
    /// pixels (`0x00RRGGBB`, top row first). The [`DrawList`] starts empty
    /// every frame; its `scene` is what is rasterised.
    pub fn frame(&mut self, scale: f32, paint: impl FnOnce(&mut DrawList)) -> Frame<'_> {
        let _paint = paint_lock();
        let (scale, w, h) = self.begin(scale);
        self.layered = false;
        self.framebuffer.clear(self.background);
        self.list.clear();
        paint(&mut self.list);
        crate::record::parts(&self.list.scene);
        self.framebuffer.replay(&self.list.scene, scale);
        Frame::new(&self.framebuffer.pixels, w, h)
    }

    /// [`Self::frame`] in two layers. `layer` paints what does not move (the
    /// plate, legends, screws). It runs, and is rasterised, only when `key`,
    /// the size or the scale changed since the last time, or after
    /// [`Self::invalidate_layer`]; otherwise its pixels are reused. `paint`
    /// paints the moving parts on top, every frame. Put anything that changes
    /// the static look into `key` (a theme, a plate code, a disabled state).
    pub fn frame_layered(&mut self, scale: f32, key: u64, layer: impl FnOnce(&mut DrawList), paint: impl FnOnce(&mut DrawList)) -> Frame<'_> {
        self.frame_damaged(scale, key, layer, paint, None)
    }

    /// [`Self::frame_layered`] that repaints only `damage`, in points:
    ///
    /// * `None`: everything, as [`Self::frame_layered`].
    /// * `Some(&[])`: nothing changed. The last frame is returned and neither
    ///   closure runs.
    /// * `Some(rects)`: for each rectangle (rounded outwards to whole device
    ///   pixels) the cached layer is restored and `paint`'s scene is replayed
    ///   clipped to it. `paint` runs once; pixels outside the rectangles are
    ///   not touched.
    ///
    /// The result is pixel-identical to a full frame when the rectangles
    /// cover every pixel that differs from the previous frame (anti-aliased
    /// edges, shadows and glows included). Whatever makes this impossible (a
    /// new size, scale, `key`, an invalidated layer, a [`Self::frame`] in
    /// between, large rectangles) falls back to a full frame.
    ///
    /// `paint` must draw every part; an editor that leaves parts out uses
    /// [`Self::frame_parts`].
    pub fn frame_damaged(
        &mut self,
        scale: f32,
        key: u64,
        layer: impl FnOnce(&mut DrawList),
        paint: impl FnOnce(&mut DrawList),
        damage: Option<&[DamageRect]>,
    ) -> Frame<'_> {
        self.frame_parts(scale, key, layer, |dl, _| paint(dl), damage)
    }

    /// [`Self::frame_damaged`] for an editor that skips parts: `paint` is told what is really
    /// repainted. Give every part a reach, draw the parts whose reach [`Repaint::touches`], and
    /// leave out the others. Ask the [`Repaint`], not your own damage list: the frame may repaint
    /// more than you reported, and a part you leave out there is gone from the picture.
    ///
    /// ```
    /// use openplugin_dri::{draw_faceplate, draw_knob, Color, DamageRect, SceneCanvas};
    ///
    /// let knobs = [(60.0, 0.2, DamageRect::new(10.0, 0.0, 100.0, 120.0)),
    ///              (180.0, 0.8, DamageRect::new(130.0, 0.0, 100.0, 120.0))];
    /// let mut canvas = SceneCanvas::new(240.0, 120.0);
    /// let mut draw = |scale: f32, damage: Option<&[DamageRect]>| {
    ///     let mut drawn = 0;
    ///     canvas.frame_parts(scale, 0, |dl| draw_faceplate(dl, 240.0, 120.0, "Navy"), |dl, repaint| {
    ///         for (x, value, _) in knobs.iter().filter(|k| repaint.touches(&k.2)) {
    ///             draw_knob(dl, *x, 50.0, 28.0, *value, "GAIN", "", "Brit", Color::RED);
    ///             drawn += 1;
    ///         }
    ///     }, damage);
    ///     drawn
    /// };
    /// assert_eq!(draw(1.0, None), 2);
    /// assert_eq!(draw(1.0, Some(&[knobs[0].2])), 1);
    /// assert_eq!(draw(2.0, Some(&[knobs[0].2])), 2, "a new scale repaints everything");
    /// ```
    pub fn frame_parts(
        &mut self,
        scale: f32,
        key: u64,
        layer: impl FnOnce(&mut DrawList),
        paint: impl FnOnce(&mut DrawList, &Repaint),
        damage: Option<&[DamageRect]>,
    ) -> Frame<'_> {
        let _paint = paint_lock();
        let (scale, w, h) = self.begin(scale);
        let wanted = (key, w, h, scale.to_bits());
        let layer_ready = self.layer_for == Some(wanted);
        let partial = match damage {
            Some(rects) if layer_ready && self.layered => pixel_rects(rects, scale, w, h),
            _ => None,
        };
        if let Some(rects) = &partial {
            if rects.is_empty() {
                return Frame::new(&self.framebuffer.pixels, w, h);
            }
        } else if !layer_ready {
            self.layered = false;
            self.framebuffer.clear(self.background);
            self.list.clear();
            layer(&mut self.list);
            crate::record::layer(&self.list.scene);
            self.framebuffer.replay(&self.list.scene, scale);
            self.layer.clear();
            self.layer.extend_from_slice(&self.framebuffer.pixels);
            self.layer_for = Some(wanted);
        } else {
            self.framebuffer.pixels.copy_from_slice(&self.layer);
        }
        // The last frame's moving parts, to compare with this frame's. The floor colour a plate
        // recorded stays on the list for the knobs.
        let last = std::mem::take(&mut self.list.scene.cmds);
        self.list.clear();
        let repaint = Repaint { rects: partial, scale };
        // A paint that panics leaves its list half built: the next frame must then be a full one.
        self.layered = false;
        paint(&mut self.list, &repaint);
        match repaint.rects {
            None => {
                crate::record::parts(&self.list.scene);
                self.framebuffer.replay(&self.list.scene, scale);
                self.reach = self.list.scene.cmds.iter().map(|c| reach_of(c, scale)).collect();
                self.pending.clear();
            }
            Some(rects) => self.repaint_tiles(&last, &rects, scale),
        }
        self.layered = true;
        Frame::new(&self.framebuffer.pixels, w, h)
    }

    /// Restores the layer under each rectangle and replays the whole list inside it: the repaint of a list that pops
    /// more clips than it pushes, as it has always been done.
    fn replay_whole(&mut self, rects: &[PixelRect], scale: f32) {
        let width = self.framebuffer.width;
        let height = self.framebuffer.height;
        let clip = |r: &PixelRect| Cmd::ClipRound {
            rect: Rect::new(
                (r.0 as f32 - CLIP_SLACK) / scale,
                (r.1 as f32 - CLIP_SLACK) / scale,
                ((r.2 - r.0) as f32 + 2.0 * CLIP_SLACK) / scale,
                ((r.3 - r.1) as f32 + 2.0 * CLIP_SLACK) / scale,
            ),
            radius: 0.0,
        };
        self.list.scene.cmds.insert(0, clip(&rects[0]));
        self.list.scene.cmds.push(Cmd::PopClip);
        for r in rects {
            let &(x0, y0, x1, y1) = r;
            for y in y0..y1 {
                let row = y * width;
                self.framebuffer.pixels[row + x0..row + x1].copy_from_slice(&self.layer[row + x0..row + x1]);
            }
            // The clip reaches a hair past the rectangle, so the ring of pixels around it can
            // pick up a trace of paint. Put the ring back exactly as it was.
            self.ring.clear();
            let (rx0, ry0) = (x0.saturating_sub(1), y0.saturating_sub(1));
            let (rx1, ry1) = ((x1 + 1).min(width), (y1 + 1).min(height));
            for y in ry0..ry1 {
                for x in rx0..rx1 {
                    if x < x0 || x >= x1 || y < y0 || y >= y1 {
                        self.ring.push((y * width + x, self.framebuffer.pixels[y * width + x]));
                    }
                }
            }
            self.list.scene.cmds[0] = clip(r);
            self.framebuffer.replay(&self.list.scene, scale);
            for &(i, v) in &self.ring {
                self.framebuffer.pixels[i] = v;
            }
        }
        self.list.scene.cmds.pop();
        self.list.scene.cmds.remove(0);
    }

    /// The partial repaint of [`Self::frame_parts`]. `last` holds the moving parts of the frame before (their reach is
    /// in `self.reach`); this frame's are in `self.list`. A tile inside `rects` is painted again when a box that changed,
    /// or that may hold stale pixels, reaches it. Every other pixel keeps its value.
    fn repaint_tiles(&mut self, last: &[Cmd], rects: &[PixelRect], scale: f32) {
        let size = (self.framebuffer.width, self.framebuffer.height);
        if !balanced(&self.list.scene.cmds) {
            // An extra PopClip pops the damage clip, so the commands after it paint outside every rectangle. Only the
            // whole list in each rectangle gives those pixels their values, and any of them may be stale afterwards.
            self.replay_whole(rects, scale);
            self.reach = self.list.scene.cmds.iter().map(|c| reach_of(c, scale)).collect();
            self.pending = vec![[0.0, 0.0, size.0 as f32, size.1 as f32]];
            return;
        }
        let tw = size.0.div_ceil(TILE);
        let cmds = &self.list.scene.cmds;
        // A command that changed, in its old place or its new one, contributes its box. So does every command
        // after a changed clip or font: what it paints depends on them.
        let mut reaches = Vec::with_capacity(cmds.len());
        let mut changed = Vec::new();
        let mut after_state = false;
        // Comparing an image must stay far cheaper than painting the rectangles.
        let limit = 8 * rects.iter().map(|r| (r.2 - r.0) * (r.3 - r.1)).sum::<usize>();
        for i in 0..last.len().max(cmds.len()) {
            let (old, new) = (last.get(i), cmds.get(i));
            let old_reach = self.reach.get(i).copied().flatten();
            if let (Some(a), Some(b)) = (old, new) {
                if !after_state && same(a, b, limit) {
                    reaches.push(old_reach);
                    continue;
                }
            }
            if let Some(a) = old {
                changed.extend(old_reach);
                after_state |= sets_state(a);
            }
            if let Some(b) = new {
                let reach = reach_of(b, scale);
                changed.extend(reach);
                after_state |= sets_state(b);
                reaches.push(reach);
            }
        }
        let mut dirty = vec![false; tw * size.1.div_ceil(TILE)];
        for &b in self.pending.iter().chain(&changed) {
            mark(&mut dirty, tw, size, b);
        }
        for &(x0, y0, x1, y1) in rects {
            // One piece per rectangle: the box of its dirty tiles. Each replay has a fixed cost, so many small pieces cost
            // more than the whole rectangle did; a clean pixel in the box still gets the value it has.
            let mut piece: Option<PixelRect> = None;
            for ty in y0 / TILE..=(y1 - 1) / TILE {
                for tx in x0 / TILE..=(x1 - 1) / TILE {
                    if dirty[ty * tw + tx] {
                        let t = (x0.max(tx * TILE), y0.max(ty * TILE), x1.min((tx + 1) * TILE), y1.min((ty + 1) * TILE));
                        piece = Some(piece.map_or(t, |p| (p.0.min(t.0), p.1.min(t.1), p.2.max(t.2), p.3.max(t.3))));
                    }
                }
            }
            if let Some(piece) = piece {
                replay_piece(&mut self.framebuffer, &self.layer, &mut self.ring, cmds, &reaches, piece, scale);
            }
        }
        // A box inside `rects` is painted now, all of it. Any other stays pending until a frame covers it.
        let mut pending: Vec<[f32; 4]> = self.pending.iter().chain(&changed).copied().filter(|b| !painted(*b, size, rects)).collect();
        if pending.len() > MAX_PENDING {
            pending = vec![join(&pending)];
        }
        self.pending = pending;
        self.reach = reaches;
    }

    /// Clamp the scale, tell GoodLookin DRI about it, and size the framebuffer.
    fn begin(&mut self, scale: f32) -> (f32, usize, usize) {
        let scale = capped_scale(scale, self.width, self.height);
        draw::set_knob_scale(scale);
        hardware::set_device_scale(scale);
        let w = (self.width * scale).round().max(1.0) as usize;
        let h = (self.height * scale).round().max(1.0) as usize;
        if self.framebuffer.width != w || self.framebuffer.height != h {
            self.framebuffer = Framebuffer::new(w, h);
        }
        (scale, w, h)
    }

    /// The scene of the last frame (for tests, or a second backend).
    #[doc(hidden)]
    pub fn last_scene(&self) -> &goodlookindri::scene::Scene {
        &self.list.scene
    }
}

/// The most pixels a frame may have: 256 MB of framebuffer, and as much again for the layer.
const MAX_PIXELS: f32 = 64.0 * 1024.0 * 1024.0;

/// The scale a frame is drawn at: 1 to 4, lowered for a design too large for [`MAX_PIXELS`].
fn capped_scale(scale: f32, width: f32, height: f32) -> f32 {
    // Below 1.0 too: a window smaller than the design on a 1x screen is drawn at its own size, not
    // drawn larger and shrunk by the view without filtering, which drops rows and columns of pixels.
    let scale = if scale.is_finite() { scale.clamp(0.25, 4.0) } else { 2.0 };
    scale.min((MAX_PIXELS / (width * height).max(1.0)).sqrt())
}

/// `damage` in device pixels: rounded outwards, cut to the frame, merged where
/// they touch, and joined until no more than [`MAX_PIXEL_RECTS`] remain. `None`
/// when a full repaint is the better choice (a rectangle is not finite, or
/// together they cover most of the frame).
fn pixel_rects(damage: &[DamageRect], scale: f32, width: usize, height: usize) -> Option<Vec<PixelRect>> {
    let mut out: Vec<PixelRect> = Vec::new();
    let area = |r: &PixelRect| (r.2 - r.0) * (r.3 - r.1);
    let join = |a: PixelRect, b: PixelRect| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3));
    // Adds a rectangle, as one with every rectangle it touches.
    let add = |out: &mut Vec<PixelRect>, mut r: PixelRect| {
        while let Some(i) = out.iter().position(|o| r.0 <= o.2 && o.0 <= r.2 && r.1 <= o.3 && o.1 <= r.3) {
            r = join(r, out.swap_remove(i));
        }
        out.push(r);
    };
    for d in damage {
        if !d.is_finite() {
            return None;
        }
        let x0 = (d.x * scale).floor().clamp(0.0, width as f32) as usize;
        let y0 = (d.y * scale).floor().clamp(0.0, height as f32) as usize;
        let x1 = ((d.x + d.w) * scale).ceil().clamp(0.0, width as f32) as usize;
        let y1 = ((d.y + d.h) * scale).ceil().clamp(0.0, height as f32) as usize;
        if x1 <= x0 || y1 <= y0 {
            continue;
        }
        add(&mut out, (x0, y0, x1, y1));
    }
    while out.len() > MAX_PIXEL_RECTS {
        // The pair whose bounding box wastes the fewest pixels.
        let (mut i, mut j, mut least) = (0, 1, usize::MAX);
        for a in 0..out.len() {
            for b in a + 1..out.len() {
                let extra = area(&join(out[a], out[b])).saturating_sub(area(&out[a]) + area(&out[b]));
                if extra < least {
                    (i, j, least) = (a, b, extra);
                }
            }
        }
        let b = out.swap_remove(j); // j > i, so `i` still names the same rectangle
        let a = out.swap_remove(i);
        add(&mut out, join(a, b));
    }
    if out.iter().map(area).sum::<usize>() as f64 > FULL_SHARE * (width * height) as f64 {
        return None;
    }
    // A stable order, so the same damage always paints the same way.
    out.sort_unstable();
    Some(out)
}

/// Where a command can paint, in device pixels: `[x0, y0, x1, y1]`, a little larger than what it paints (the
/// rasteriser paints a pixel past its box, and a stroke half its width further). `None` for a command that paints
/// nothing. A box that is not finite stands for the whole frame.
fn reach_of(cmd: &Cmd, s: f32) -> Option<[f32; 4]> {
    let boxed = |r: &Rect, pad: f32| Some([r.x * s - pad, r.y * s - pad, (r.x + r.w) * s + pad, (r.y + r.h) * s + pad]);
    let hw = |width: f32| (width * s).max(1.0) * 0.5;
    let hull = |pts: &[Point], pad: f32| {
        let mut b = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
        for p in pts {
            let (x, y) = (p.x * s, p.y * s);
            if !(x.is_finite() && y.is_finite()) {
                return Some([f32::NAN; 4]);
            }
            b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
        }
        (!pts.is_empty()).then_some([b[0] - pad, b[1] - pad, b[2] + pad, b[3] + pad])
    };
    match cmd {
        Cmd::FillEllipse { rect, .. } | Cmd::FillRoundRect { rect, .. } | Cmd::FillRect { rect, .. } => boxed(rect, 2.0),
        Cmd::StrokeEllipse { rect, width, .. } | Cmd::StrokeRoundRect { rect, width, .. } => boxed(rect, hw(*width) + 2.0),
        Cmd::Line { a, b, width, .. } => hull(&[*a, *b], hw(*width) + 2.0),
        Cmd::FillPoly { pts, .. } => hull(pts, 2.0),
        Cmd::StrokePoly { pts, width, .. } => hull(pts, hw(*width) + 2.0),
        Cmd::StrokeArc { center, radius, width, .. } => {
            let r = radius.abs() * s + hw(*width) + 2.0;
            Some([center.x * s - r, center.y * s - r, center.x * s + r, center.y * s + r])
        }
        Cmd::Text { at, text, size, center, .. } => {
            // A glyph stays within about its size of the baseline. An ASCII advance is at most two sizes.
            // shortcut: non-ASCII text repaints its whole row, measure the advances when such text is drawn often.
            let px = size.abs() * s + 1.0;
            let width = if text.is_ascii() { text.len() as f32 * 2.0 * px } else { 1.0e6 };
            let (x0, x1) = if *center {
                (at.x * s - width * 0.5, at.x * s + width * 0.5)
            } else {
                (at.x * s, at.x * s + width)
            };
            Some([x0 - 3.0 * px, at.y * s - 3.0 * px, x1 + 3.0 * px, at.y * s + 3.0 * px])
        }
        Cmd::Fill { shape, feather, .. } => boxed(&shape.rect(), 2.0 + feather.max(0.0) * s),
        Cmd::Shadow { shape, sigma, .. } => boxed(&shape.rect(), (sigma * s).max(0.3) * 3.5 + 2.0),
        Cmd::InnerShadow { shape, .. } => boxed(&shape.rect(), 2.0),
        Cmd::Image { dest, .. } => boxed(dest, 2.0),
        Cmd::ClipRound { .. } | Cmd::PopClip | Cmd::Font(_) => None,
        _ => Some([f32::NAN; 4]),
    }
}

/// Whether two commands paint the same. An image is the same when its pixels are: a paint that builds its picture
/// again each time has a new id every frame, and the same picture painted the same way is no change. Pixels are
/// compared up to `limit`: a larger picture counts as changed, which costs a repaint of the damage, never a wrong pixel.
fn same(a: &Cmd, b: &Cmd, limit: usize) -> bool {
    match (a, b) {
        (Cmd::Image { img: x, dest: dx, opacity: ox }, Cmd::Image { img: y, dest: dy, opacity: oy }) => {
            dx == dy
                && ox == oy
                && (x.id == y.id || (x.w == y.w && x.h == y.h && (std::sync::Arc::ptr_eq(&x.px, &y.px) || (x.px.len() <= limit && x.px[..] == y.px[..]))))
        }
        _ => a == b,
    }
}

/// Whether no `PopClip` comes before its `ClipRound`. A pop with nothing to pop would take the damage clip itself.
fn balanced(cmds: &[Cmd]) -> bool {
    let mut depth = 0usize;
    cmds.iter().all(|c| match c {
        Cmd::ClipRound { .. } => {
            depth += 1;
            true
        }
        Cmd::PopClip => match depth.checked_sub(1) {
            Some(d) => {
                depth = d;
                true
            }
            None => false,
        },
        _ => true,
    })
}

/// Whether a command changes the clip or the font that the commands after it paint with.
fn sets_state(cmd: &Cmd) -> bool {
    !matches!(
        cmd,
        Cmd::FillEllipse { .. }
            | Cmd::StrokeEllipse { .. }
            | Cmd::FillRoundRect { .. }
            | Cmd::StrokeRoundRect { .. }
            | Cmd::FillRect { .. }
            | Cmd::Line { .. }
            | Cmd::FillPoly { .. }
            | Cmd::StrokePoly { .. }
            | Cmd::StrokeArc { .. }
            | Cmd::Text { .. }
            | Cmd::Fill { .. }
            | Cmd::Shadow { .. }
            | Cmd::InnerShadow { .. }
            | Cmd::Image { .. }
    )
}

fn finite(r: [f32; 4]) -> bool {
    r.iter().all(|v| v.is_finite())
}

/// The pixels a device-pixel box touches, cut to the frame; `None` when it touches none.
fn span(r: [f32; 4], (w, h): (usize, usize)) -> Option<PixelRect> {
    let (x0, y0) = (r[0].floor().clamp(0.0, w as f32) as usize, r[1].floor().clamp(0.0, h as f32) as usize);
    let (x1, y1) = (r[2].ceil().clamp(0.0, w as f32) as usize, r[3].ceil().clamp(0.0, h as f32) as usize);
    (x0 < x1 && y0 < y1).then_some((x0, y0, x1, y1))
}

/// Marks the tiles that a box touches; a box that is not finite touches them all.
fn mark(dirty: &mut [bool], tw: usize, size: (usize, usize), r: [f32; 4]) {
    if !finite(r) {
        dirty.fill(true);
    } else if let Some((x0, y0, x1, y1)) = span(r, size) {
        for ty in y0 / TILE..=(y1 - 1) / TILE {
            for tx in x0 / TILE..=(x1 - 1) / TILE {
                dirty[ty * tw + tx] = true;
            }
        }
    }
}

/// Whether a box is painted now: it touches no pixel of the frame, or all of its pixels lie in one of `rects`.
fn painted(r: [f32; 4], size: (usize, usize), rects: &[PixelRect]) -> bool {
    if !finite(r) {
        return false;
    }
    match span(r, size) {
        None => true,
        Some((x0, y0, x1, y1)) => rects.iter().any(|q| q.0 <= x0 && x1 <= q.2 && q.1 <= y0 && y1 <= q.3),
    }
}

/// One box around all of `boxes`; not finite when one of them is not.
fn join(boxes: &[[f32; 4]]) -> [f32; 4] {
    if !boxes.iter().all(|b| finite(*b)) {
        return [f32::NAN; 4];
    }
    boxes
        .iter()
        .fold([f32::MAX, f32::MAX, f32::MIN, f32::MIN], |a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])
}

/// Paints one piece of a tile afresh: the layer, then the commands that reach it, clipped to it. The pixels
/// around it keep their values.
fn replay_piece(fb: &mut Framebuffer, layer: &[u32], ring: &mut Vec<(usize, u32)>, cmds: &[Cmd], reaches: &[Option<[f32; 4]>], piece: PixelRect, scale: f32) {
    let (width, height) = (fb.width, fb.height);
    let (x0, y0, x1, y1) = piece;
    for y in y0..y1 {
        let row = y * width;
        fb.pixels[row + x0..row + x1].copy_from_slice(&layer[row + x0..row + x1]);
    }
    // The clip reaches a hair past the piece, so the ring of pixels around it can pick up a trace
    // of paint. Put the ring back exactly as it was.
    ring.clear();
    for y in y0.saturating_sub(1)..(y1 + 1).min(height) {
        for x in x0.saturating_sub(1)..(x1 + 1).min(width) {
            if x < x0 || x >= x1 || y < y0 || y >= y1 {
                ring.push((y * width + x, fb.pixels[y * width + x]));
            }
        }
    }
    let mut scene = Scene::new();
    scene.cmds.push(Cmd::ClipRound {
        rect: Rect::new(
            (x0 as f32 - CLIP_SLACK) / scale,
            (y0 as f32 - CLIP_SLACK) / scale,
            ((x1 - x0) as f32 + 2.0 * CLIP_SLACK) / scale,
            ((y1 - y0) as f32 + 2.0 * CLIP_SLACK) / scale,
        ),
        radius: 0.0,
    });
    for (cmd, reach) in cmds.iter().zip(reaches) {
        let hit = reach.is_some_and(|r| !finite(r) || (r[0] < x1 as f32 && r[2] > x0 as f32 && r[1] < y1 as f32 && r[3] > y0 as f32));
        if hit || sets_state(cmd) {
            scene.cmds.push(cmd.clone());
        }
    }
    scene.cmds.push(Cmd::PopClip);
    fb.replay(&scene, scale);
    for &(i, v) in ring.iter() {
        fb.pixels[i] = v;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{draw_faceplate, draw_knob, Color, KnobTier};

    #[test]
    fn an_oversized_surface_is_drawn_at_a_lower_scale() {
        let side = 16384.0 * capped_scale(2.0, 16384.0, 16384.0);
        assert!(side * side <= MAX_PIXELS && side >= 8000.0, "{side}");
        let scale = capped_scale(4.0, 16384.0, 2000.0);
        assert!(16384.0 * scale * 2000.0 * scale <= MAX_PIXELS * 1.001, "{scale}");
        // A design of ordinary size keeps the scale it asked for.
        assert_eq!(capped_scale(2.0, 1200.0, 800.0), 2.0);
        assert_eq!(capped_scale(9.0, 1200.0, 800.0), 4.0);
        assert_eq!(capped_scale(f32::NAN, 1200.0, 800.0), 2.0);
    }

    #[test]
    fn a_window_smaller_than_the_design_is_drawn_at_its_own_size() {
        let mut canvas = SceneCanvas::new(1180.0, 880.0);
        let frame = canvas.frame(0.9, |dl| draw_faceplate(dl, 1180.0, 880.0, "Navy"));
        assert_eq!((frame.width, frame.height), (1062, 792));
    }

    #[test]
    fn lit_knob_reaches_the_pixels() {
        let mut canvas = SceneCanvas::new(120.0, 120.0);
        let lit = canvas
            .frame(2.0, |dl| {
                draw_faceplate(dl, 120.0, 120.0, "Navy");
                draw_knob(dl, 60.0, 50.0, 30.0, 0.5, "GAIN", "0 dB", "Brit", Color::RED);
            })
            .pixels
            .to_vec();
        let images = |scene: &goodlookindri::scene::Scene| scene.cmds.iter().filter(|c| matches!(c, goodlookindri::scene::Cmd::Image { .. })).count();
        let lit_images = images(canvas.last_scene());
        assert_eq!(lit.len(), 240 * 240);

        let classic = canvas
            .frame(2.0, |dl| {
                dl.set_knob_tier(KnobTier::Classic);
                draw_faceplate(dl, 120.0, 120.0, "Navy");
                draw_knob(dl, 60.0, 50.0, 30.0, 0.5, "GAIN", "0 dB", "Brit", Color::RED);
            })
            .pixels
            .to_vec();
        // The lit tier is the default: one sprite more than the classic drawing.
        assert_eq!(lit_images, images(canvas.last_scene()) + 1);
        // Same plate, different knob: the knob area differs, a corner does not.
        let at = |px: &[u32], x: usize, y: usize| px[y * 240 + x];
        assert_eq!(at(&lit, 4, 230), at(&classic, 4, 230));
        let differs = (80..140).any(|y| (90..150).any(|x| at(&lit, x, y) != at(&classic, x, y)));
        assert!(differs, "the lit and classic knobs are drawn differently");
    }

    #[test]
    fn layered_frame_matches_a_full_frame_and_reuses_the_layer() {
        let paint_knob = |dl: &mut DrawList| draw_knob(dl, 60.0, 50.0, 30.0, 0.7, "GAIN", "3 dB", "Brit", Color::RED);
        let mut full = SceneCanvas::new(120.0, 120.0);
        let expected = full
            .frame(2.0, |dl| {
                draw_faceplate(dl, 120.0, 120.0, "Navy");
                paint_knob(dl);
            })
            .pixels
            .to_vec();
        let mut layered = SceneCanvas::new(120.0, 120.0);
        let mut layer_runs = 0;
        for _ in 0..3 {
            let got = layered.frame_layered(
                2.0,
                7,
                |dl| {
                    layer_runs += 1;
                    draw_faceplate(dl, 120.0, 120.0, "Navy");
                },
                paint_knob,
            );
            assert!(got.pixels == expected.as_slice(), "same pixels as one full frame");
        }
        assert_eq!(layer_runs, 1, "the layer is painted once");
        layered.frame_layered(1.0, 7, |_| layer_runs += 1, |_| {});
        layered.frame_layered(1.0, 8, |_| layer_runs += 1, |_| {});
        layered.invalidate_layer();
        layered.frame_layered(1.0, 8, |_| layer_runs += 1, |_| {});
        assert_eq!(layer_runs, 4, "a new scale, a new key and an invalidation repaint it");
    }

    /// What the moving parts look like at one step of the damage tests: a lit knob that turns,
    /// and a text label elsewhere that changes with a counter.
    fn moving_parts(knob: f32, label: u32) -> impl Fn(&mut DrawList) {
        move |dl| {
            draw_knob(dl, 60.0, 50.0, 30.0, knob, "GAIN", &format!("{knob:.2}"), "Brit", Color::RED);
            let mut s = goodlookindri::scene::Scene::new();
            s.text(goodlookindri::scene::Point::new(150.0, 100.0), format!("N{label}"), GlColor(0xffffffff), 14.0, true);
            dl.append(s);
        }
    }

    const KNOB_BOX: DamageRect = DamageRect::new(10.0, 0.0, 100.0, 120.0);
    const LABEL_BOX: DamageRect = DamageRect::new(120.0, 80.0, 60.0, 30.0);

    #[test]
    fn damaged_frames_equal_full_frames_in_every_step() {
        // Steps: (knob, label, damage). A step that changes only one part damages only that part.
        let steps: [(f32, u32, Option<Vec<DamageRect>>); 9] = [
            (0.2, 0, None),
            (0.2, 0, Some(vec![])),
            (0.7, 0, Some(vec![KNOB_BOX])),
            (0.7, 1, Some(vec![LABEL_BOX])),
            (0.4, 2, Some(vec![KNOB_BOX, LABEL_BOX])),
            (0.4, 2, Some(vec![DamageRect::new(0.0, 0.0, 0.0, 0.0)])),
            // Fractional edges and a rectangle hanging off the frame.
            (0.9, 3, Some(vec![DamageRect::new(10.3, -5.0, 99.4, 121.7), LABEL_BOX.expanded(0.37)])),
            // Not finite or too large: a full repaint, still the same pixels.
            (0.1, 3, Some(vec![DamageRect::new(f32::NAN, 0.0, 1.0, 1.0)])),
            (0.5, 3, Some(vec![DamageRect::new(0.0, 0.0, 120.0, 120.0)])),
        ];
        for scale in [1.0f32, 1.5, 2.0, 2.37] {
            let mut full = SceneCanvas::new(200.0, 120.0);
            let mut part = SceneCanvas::new(200.0, 120.0);
            let plate = |dl: &mut DrawList| draw_faceplate(dl, 200.0, 120.0, "Navy");
            let mut painted = 0;
            for (i, (knob, label, damage)) in steps.iter().enumerate() {
                let want = full.frame_layered(scale, 3, plate, moving_parts(*knob, *label)).pixels.to_vec();
                let got = part.frame_damaged(
                    scale,
                    3,
                    plate,
                    |dl| {
                        painted += 1;
                        moving_parts(*knob, *label)(dl)
                    },
                    damage.as_deref(),
                );
                assert!(got.pixels == want.as_slice(), "scale {scale}, step {i}: damage-only differs from a full repaint");
            }
            assert_eq!(painted, steps.len() - 2, "an empty damage list paints nothing");
        }
    }

    /// Small coloured parts, each drawn only when `touches` says so. Box and colour of each.
    fn draw_boxes(dl: &mut DrawList, boxes: &[(DamageRect, u32)], touches: impl Fn(&DamageRect) -> bool) {
        let mut s = goodlookindri::scene::Scene::new();
        for (b, rgb) in boxes.iter().filter(|(b, _)| touches(b)) {
            let ink = GlColor(0xff00_0000 | rgb);
            s.fill_round(Rect::new(b.x, b.y, b.w, b.h).reduced(1.0, 1.0), 3.0, ink, ink, true);
        }
        dl.append(s);
    }

    /// Changes the parts `changed`, repaints only them through `frame_parts`, and compares with a
    /// full frame. Returns how many parts were drawn, and whether the whole frame was repainted.
    fn parts_equal_a_full_frame(size: (f32, f32), scale: f32, boxes: &[DamageRect], changed: &[usize]) -> (usize, bool) {
        let plate = |dl: &mut DrawList| draw_faceplate(dl, size.0, size.1, "Navy");
        let mut now: Vec<(DamageRect, u32)> = boxes.iter().map(|b| (*b, 0x40a0e0)).collect();
        let mut canvas = SceneCanvas::new(size.0, size.1);
        canvas.frame_parts(scale, 1, plate, |dl, repaint| draw_boxes(dl, &now, |b| repaint.touches(b)), None);
        for &i in changed {
            now[i].1 = 0xe08040;
        }
        let damage: Vec<DamageRect> = changed.iter().map(|&i| boxes[i]).collect();
        let (mut drawn, mut full) = (0, false);
        let paint = |dl: &mut DrawList, repaint: &Repaint| {
            drawn = now.iter().filter(|(b, _)| repaint.touches(b)).count();
            full = repaint.is_full();
            draw_boxes(dl, &now, |b| repaint.touches(b));
        };
        let got = canvas.frame_parts(scale, 1, plate, paint, Some(&damage)).pixels.to_vec();
        let mut fresh = SceneCanvas::new(size.0, size.1);
        let want = fresh.frame_layered(scale, 1, plate, |dl| draw_boxes(dl, &now, |_| true));
        let wrong = got.iter().zip(want.pixels).filter(|(a, b)| a != b).count();
        assert_eq!(wrong, 0, "scale {scale}, {} parts changed: wrong pixels", changed.len());
        (drawn, full)
    }

    #[test]
    fn any_number_of_rectangles_gives_the_pixels_of_a_full_frame() {
        // A grid of 12 by 5 parts, 8 points apart.
        let boxes: Vec<DamageRect> = (0..60).map(|i| DamageRect::new((i % 12) as f32 * 20.0 + 4.0, (i / 12) as f32 * 20.0 + 4.0, 12.0, 12.0)).collect();
        for scale in [1.0, 1.5, 2.37] {
            for count in [1usize, 6, 7, 40] {
                // Spread over the grid: 7 and 60 have no common factor, so no part comes twice.
                let changed: Vec<usize> = (0..count).map(|i| i * 7 % 60).collect();
                let (drawn, full) = parts_equal_a_full_frame((240.0, 104.0), scale, &boxes, &changed);
                assert!(drawn >= count);
                if count <= 6 {
                    assert!(!full && drawn == count, "{count} rectangles are repainted as they are, {drawn} parts drawn");
                }
            }
        }
    }

    #[test]
    fn a_seventh_rectangle_does_not_repaint_the_whole_frame() {
        // Two far groups of four. The last part lies between two of the first group and touches
        // no damage, but the joined box covers it: `touches` must know the box.
        let mut boxes: Vec<DamageRect> = [(4.0, 4.0), (40.0, 4.0), (4.0, 40.0), (40.0, 40.0), (304.0, 104.0), (340.0, 104.0), (304.0, 140.0), (340.0, 140.0)]
            .iter()
            .map(|&(x, y)| DamageRect::new(x, y, 10.0, 10.0))
            .collect();
        boxes.push(DamageRect::new(22.0, 4.0, 10.0, 10.0));
        boxes.push(DamageRect::new(150.0, 80.0, 10.0, 10.0));
        for scale in [1.0, 2.0] {
            let (drawn, full) = parts_equal_a_full_frame((360.0, 160.0), scale, &boxes, &[0, 1, 2, 3, 4, 5, 6, 7]);
            assert!(!full, "eight small rectangles are cheaper than a whole frame");
            assert_eq!(drawn, 9, "the eight that changed and the one inside a joined box, not the far one");
        }
    }

    #[test]
    fn a_part_in_the_empty_corner_of_merged_rectangles_is_drawn() {
        // The first two meet at one corner and become their bounding box, which holds the third.
        let boxes = [
            DamageRect::new(20.0, 20.0, 30.0, 30.0),
            DamageRect::new(50.0, 50.0, 30.0, 30.0),
            DamageRect::new(58.0, 26.0, 16.0, 16.0),
            DamageRect::new(150.0, 26.0, 16.0, 16.0),
        ];
        for scale in [1.0, 2.0] {
            assert_eq!(parts_equal_a_full_frame((200.0, 120.0), scale, &boxes, &[0, 1]), (3, false));
        }
    }

    #[test]
    fn with_paint_bakes_knobs_as_a_frame_at_that_scale_does() {
        use goodlookindri::scene::Cmd;
        let knob = |dl: &mut DrawList| draw_knob(dl, 40.0, 40.0, 20.0, 0.3, "A", "1", "Mtl", Color::WHITE);
        let image = |cmds: &[Cmd]| {
            cmds.iter().find_map(|c| match c {
                Cmd::Image { img, .. } => Some((img.w, img.h)),
                _ => None,
            })
        };
        // 9 is more than a canvas draws at: both stop at 4.
        for scale in [1.0, 2.5, 9.0, f32::NAN] {
            let mut canvas = SceneCanvas::new(80.0, 80.0);
            canvas.frame(scale, knob);
            let between = with_paint(scale, || {
                let mut dl = DrawList::new();
                knob(&mut dl);
                image(&dl.scene().cmds)
            });
            assert!(between.is_some() && between == image(&canvas.last_scene().cmds), "scale {scale}: {between:?}");
        }
    }

    #[test]
    #[should_panic(expected = "paint lock taken twice")]
    fn a_second_paint_lock_on_one_thread_panics_instead_of_waiting_for_ever() {
        with_paint(1.0, || with_paint(1.0, || ()));
    }

    #[test]
    fn damage_that_misses_a_change_shows_in_the_comparison() {
        // The comparison above can fail: a rectangle that leaves out the knob keeps the old knob.
        let mut part = SceneCanvas::new(200.0, 120.0);
        let plate = |dl: &mut DrawList| draw_faceplate(dl, 200.0, 120.0, "Navy");
        part.frame_damaged(2.0, 3, plate, moving_parts(0.2, 0), None);
        let got = part.frame_damaged(2.0, 3, plate, moving_parts(0.8, 0), Some(&[LABEL_BOX])).pixels.to_vec();
        let mut full = SceneCanvas::new(200.0, 120.0);
        let want = full.frame_layered(2.0, 3, plate, moving_parts(0.8, 0)).pixels.to_vec();
        assert!(got != want);
    }

    #[test]
    fn damage_falls_back_to_a_full_frame_when_the_cache_is_gone() {
        let mut canvas = SceneCanvas::new(200.0, 120.0);
        let plate = |dl: &mut DrawList| draw_faceplate(dl, 200.0, 120.0, "Navy");
        // Nothing painted yet: an empty damage list must not return a blank frame.
        let first = canvas.frame_damaged(2.0, 3, plate, moving_parts(0.5, 0), Some(&[])).pixels.to_vec();
        let mut full = SceneCanvas::new(200.0, 120.0);
        assert!(first == full.frame_layered(2.0, 3, plate, moving_parts(0.5, 0)).pixels);
        // A plain frame in between replaces the layered pixels.
        canvas.frame(2.0, |_| {});
        let again = canvas.frame_damaged(2.0, 3, plate, moving_parts(0.5, 0), Some(&[LABEL_BOX])).pixels.to_vec();
        assert!(again == first);
    }

    #[test]
    fn resize_repaints_the_layer_at_the_new_size() {
        let mut canvas = SceneCanvas::new(60.0, 40.0);
        canvas.set_background(0x000000);
        let mut runs = 0;
        let plate = |dl: &mut DrawList| draw_faceplate(dl, 60.0, 40.0, "Navy");
        let small = canvas
            .frame_layered(
                1.0,
                1,
                |dl| {
                    runs += 1;
                    plate(dl)
                },
                |_| {},
            )
            .pixels
            .to_vec();
        assert_eq!(small.len(), 60 * 40);
        canvas.resize(120.0, 80.0);
        assert_eq!(canvas.size(), (120.0, 80.0));
        let plate_big = |dl: &mut DrawList| draw_faceplate(dl, 120.0, 80.0, "Navy");
        let big = canvas.frame_layered(
            1.0,
            1,
            |dl| {
                runs += 1;
                plate_big(dl)
            },
            |_| {},
        );
        assert_eq!((big.width, big.height), (120, 80));
        // The plate covers the larger surface: its far corner is painted, not background.
        assert_ne!(big.pixels[119 + 79 * 120], 0, "painted at the new size");
        assert_eq!(runs, 2, "a new size repaints the layer");
        // The same size again keeps the layer.
        canvas.resize(120.0, 80.0);
        canvas.frame_layered(1.0, 1, |_| runs += 1, |_| {});
        assert_eq!(runs, 2);
        // Back to the first size: repainted, and the pixels equal the first frame.
        canvas.resize(60.0, 40.0);
        let again = canvas
            .frame_layered(
                1.0,
                1,
                |dl| {
                    runs += 1;
                    plate(dl)
                },
                |_| {},
            )
            .pixels
            .to_vec();
        assert_eq!(runs, 3);
        assert!(again == small);
    }

    /// A knob at the top left, and a label and a clipped bar on the right, each changed in turn. A frame whose damage
    /// covers its changes equals a full frame at every scale. A frame that leaves the knob out keeps the old knob, and
    /// the next frame that damages it paints the new one.
    #[test]
    fn partial_frames_equal_full_frames_after_each_kind_of_change() {
        let (w, h) = (320.0f32, 200.0f32);
        let plate = |dl: &mut DrawList| draw_faceplate(dl, w, h, "Navy");
        let parts = |knob: f32, label: u32, clip: f32| {
            move |dl: &mut DrawList| {
                draw_knob(dl, 50.0, 50.0, 28.0, knob, "GAIN", "", "Brit", Color::RED);
                let mut s = goodlookindri::scene::Scene::new();
                s.clip_round(Rect::new(180.0, 120.0, clip, 40.0), 6.0);
                s.fill_round(Rect::new(170.0, 130.0, 120.0, 20.0), 4.0, GlColor(0xff40a0e0), GlColor(0xff2060a0), true);
                s.pop_clip();
                s.text(goodlookindri::scene::Point::new(250.0, 150.0), format!("N{label}"), GlColor(0xffffffff), 14.0, true);
                dl.append(s);
            }
        };
        // Wide enough for the knob's halo: a change to the knob must lie inside the damage it reports.
        let knob = DamageRect::new(0.0, 0.0, 100.0, 120.0);
        let label = DamageRect::new(215.0, 125.0, 70.0, 50.0);
        let bar = DamageRect::new(160.0, 110.0, 150.0, 60.0);
        let text = DamageRect::new(170.0, 100.0, 150.0, 100.0);
        let all = vec![knob, label, bar, text];
        // (knob, label, clip, damage, whether the frame must equal a full one)
        type Step = (f32, u32, f32, Option<Vec<DamageRect>>, bool);
        let steps: [Step; 8] = [
            (0.2, 0, 120.0, None, true),
            (0.7, 0, 120.0, Some(vec![knob]), true),
            (0.7, 1, 120.0, Some(vec![label]), true),
            (0.7, 1, 60.0, Some(vec![bar]), true),
            (0.9, 1, 60.0, Some(vec![label]), false),
            (0.9, 1, 60.0, Some(vec![knob]), true),
            (0.9, 1, 60.0, Some(all.clone()), true),
            (0.4, 2, 120.0, Some(all), true),
        ];
        for scale in [1.0f32, 1.5, 2.0] {
            let mut part = SceneCanvas::new(w, h);
            for (i, (k, l, c, damage, exact)) in steps.iter().enumerate() {
                let got = part.frame_damaged(scale, 3, plate, parts(*k, *l, *c), damage.as_deref()).pixels.to_vec();
                if *exact {
                    let mut full = SceneCanvas::new(w, h);
                    let want = full.frame_layered(scale, 3, plate, parts(*k, *l, *c)).pixels.to_vec();
                    let (fw, bad) = (part.framebuffer.width, (0..want.len()).filter(|&j| got[j] != want[j]).collect::<Vec<_>>());
                    assert!(
                        bad.is_empty(),
                        "scale {scale}, step {i}: {} pixels differ, from ({}, {}) to ({}, {})",
                        bad.len(),
                        bad.first().map_or(0, |j| j % fw),
                        bad.first().map_or(0, |j| j / fw),
                        bad.last().map_or(0, |j| j % fw),
                        bad.last().map_or(0, |j| j / fw),
                    );
                }
            }
        }
    }

    /// A tile that no change reaches is not painted again: a pixel set by hand in it survives a frame that damages it,
    /// while the knob that changed next to it is painted.
    #[test]
    fn a_tile_that_no_change_reaches_is_not_painted_again() {
        // A 400 by 200 frame keeps both damaged rectangles under the share that repaints everything.
        let plate = |dl: &mut DrawList| draw_faceplate(dl, 400.0, 200.0, "Navy");
        let mut part = SceneCanvas::new(400.0, 200.0);
        part.frame_damaged(1.0, 3, plate, moving_parts(0.2, 0), None);
        // Pixel (340, 150) lies in the tile at column 5, row 2: nothing that changes reaches it.
        let at = 150 * 400 + 340;
        part.framebuffer.pixels[at] = 0x0012_3456;
        let damage = [DamageRect::new(0.0, 0.0, 120.0, 120.0), DamageRect::new(320.0, 128.0, 64.0, 56.0)];
        let got = part.frame_damaged(1.0, 3, plate, moving_parts(0.7, 0), Some(&damage[..])).pixels.to_vec();
        let mut full = SceneCanvas::new(400.0, 200.0);
        let want = full.frame_layered(1.0, 3, plate, moving_parts(0.7, 0)).pixels.to_vec();
        assert_eq!(got[at], 0x0012_3456, "the clean tile was painted again");
        assert!(got.iter().zip(&want).enumerate().all(|(i, (g, w))| i == at || g == w), "a pixel differs from the full frame");
    }

    #[test]
    fn an_extra_pop_clip_is_seen() {
        let clip = Cmd::ClipRound { rect: Rect::new(0.0, 0.0, 1.0, 1.0), radius: 0.0 };
        assert!(balanced(&[clip.clone(), Cmd::PopClip]));
        assert!(!balanced(&[Cmd::PopClip]));
        assert!(!balanced(&[clip.clone(), Cmd::PopClip, Cmd::PopClip]));
    }

    /// The narrow VU meter's scale arc has a negative radius. Its box must hold the arc that the rasteriser paints.
    #[test]
    fn a_narrow_vu_meter_repaints_like_a_full_frame() {
        let meter = |level: f32| move |dl: &mut DrawList| crate::controls::draw_vu_meter(dl, 20.0, 20.0, 40.0, 100.0, level, crate::MeterStyle::AnalogVu);
        let damage = [DamageRect::new(0.0, 0.0, 200.0, 200.0)];
        let mut part = SceneCanvas::new(400.0, 200.0);
        for (i, level) in [-20.0f32, -14.0, -8.0, -2.0, 4.0].into_iter().enumerate() {
            let got = part.frame_damaged(2.0, 1, |_| {}, meter(level), (i > 0).then_some(&damage[..])).pixels.to_vec();
            let want = SceneCanvas::new(400.0, 200.0).frame(2.0, meter(level)).pixels.to_vec();
            assert!(got == want, "level {level}: {} pixels differ", got.iter().zip(&want).filter(|(g, w)| g != w).count());
        }
    }

    /// Characters wider than two sizes each: their glyphs run past the box that an ASCII row would get.
    #[test]
    fn a_row_of_wide_characters_repaints_like_a_full_frame() {
        let face = goodlookindri_shell::text::register(goodlookindri_shell::text::bundled::INTER_REGULAR).unwrap();
        assert!(goodlookindri_shell::text::width_in(face, "\u{1F850}", 14.0) > 2.0 * 14.0, "the test needs a wide character");
        let row = "\u{1F850}".repeat(16);
        let scene = |color: u32| {
            let mut s = Scene::new();
            s.font(face);
            s.text(Point::new(4.0, 50.0), row.as_str(), GlColor(color), 14.0, false);
            s
        };
        let damage = [DamageRect::new(0.0, 30.0, 640.0, 30.0)];
        let mut part = SceneCanvas::new(640.0, 60.0);
        for (i, color) in [0xffff_ffffu32, 0xffff_4020, 0xff20_ff40, 0xff20_40ff].into_iter().enumerate() {
            let got = part.frame_damaged(1.0, 1, |_| {}, |dl| dl.append(scene(color)), (i > 0).then_some(&damage[..])).pixels.to_vec();
            let want = SceneCanvas::new(640.0, 60.0).frame(1.0, |dl| dl.append(scene(color))).pixels.to_vec();
            assert!(got == want, "colour {color:#x}: {} pixels differ", got.iter().zip(&want).filter(|(g, w)| g != w).count());
        }
    }

    /// A paint that panics leaves its list half built. The frame after it must not trust that list.
    #[test]
    fn a_frame_after_a_caught_panic_is_a_full_frame() {
        let square = |color: u32| {
            let mut s = Scene::new();
            s.fill_rect(Rect::new(40.0, 20.0, 40.0, 40.0), GlColor(color), GlColor(color), true);
            s
        };
        let damage = [DamageRect::new(0.0, 0.0, 100.0, 100.0)];
        let mut part = SceneCanvas::new(200.0, 100.0);
        part.frame_damaged(1.0, 1, |_| {}, |dl| dl.append(square(0xffff_0000)), None);
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            part.frame_damaged(
                1.0,
                1,
                |_| {},
                |dl| {
                    dl.append(square(0xff00_ff00));
                    panic!("the paint fails after its first part");
                },
                Some(&damage[..]),
            );
        }));
        assert!(caught.is_err());
        let got = part.frame_damaged(1.0, 1, |_| {}, |dl| dl.append(square(0xff00_ff00)), Some(&damage[..])).pixels.to_vec();
        let want = SceneCanvas::new(200.0, 100.0).frame(1.0, |dl| dl.append(square(0xff00_ff00))).pixels.to_vec();
        assert!(got == want, "{} pixels differ", got.iter().zip(&want).filter(|(g, w)| g != w).count());
    }

    /// A picture built again each frame: the same pixels, or one pixel changed, in a small picture and a large one.
    /// The damage is a small box inside the picture, so the large one is over the comparison's limit.
    #[test]
    fn a_rebuilt_picture_repaints_like_a_full_frame() {
        let picture = |side: u32, px: &std::sync::Arc<[u32]>| {
            let image = goodlookindri::scene::Image::new(side, side, px.clone());
            let mut s = Scene::new();
            s.cmds.push(Cmd::Image { img: std::sync::Arc::new(image), dest: Rect::new(100.0, 100.0, side as f32, side as f32), opacity: 1.0 });
            s
        };
        let damage = [DamageRect::new(100.0, 100.0, 20.0, 20.0)];
        for side in [16u32, 300] {
            let base: std::sync::Arc<[u32]> = (0..side * side).map(|i| 0xff00_0000 | (i.wrapping_mul(2_654_435_761) >> 8)).collect();
            let mut edited = base.to_vec();
            edited[10 * side as usize + 10] = 0xffff_0000;
            let edited: std::sync::Arc<[u32]> = edited.into();
            let mut part = SceneCanvas::new(400.0, 400.0);
            part.frame_damaged(1.0, 1, |_| {}, |dl| dl.append(picture(side, &base)), None);
            for (i, px) in [&base, &base, &edited, &edited, &base].into_iter().enumerate() {
                let got = part.frame_damaged(1.0, 1, |_| {}, |dl| dl.append(picture(side, px)), Some(&damage[..])).pixels.to_vec();
                let want = SceneCanvas::new(400.0, 400.0).frame(1.0, |dl| dl.append(picture(side, px))).pixels.to_vec();
                assert!(got == want, "side {side}, frame {i}: {} pixels differ", got.iter().zip(&want).filter(|(g, w)| g != w).count());
            }
        }
        // The same 32 pixels as an 8x4 picture, then as a 4x8 one, in the same place and size on screen.
        let px: std::sync::Arc<[u32]> = (0..32u32).map(|i| 0xff00_0000 | (i.wrapping_mul(2_654_435_761) >> 8)).collect();
        let shape = |w: u32, h: u32| {
            let image = goodlookindri::scene::Image::new(w, h, px.clone());
            let mut s = Scene::new();
            s.cmds.push(Cmd::Image { img: std::sync::Arc::new(image), dest: Rect::new(100.0, 100.0, 8.0, 8.0), opacity: 1.0 });
            s
        };
        let mut part = SceneCanvas::new(400.0, 400.0);
        part.frame_damaged(1.0, 1, |_| {}, |dl| dl.append(shape(8, 4)), None);
        let got = part.frame_damaged(1.0, 1, |_| {}, |dl| dl.append(shape(4, 8)), Some(&damage[..])).pixels.to_vec();
        let want = SceneCanvas::new(400.0, 400.0).frame(1.0, |dl| dl.append(shape(4, 8))).pixels.to_vec();
        assert!(got == want, "a picture rebuilt as 4x8 repaints like a full frame: {} pixels differ", got.iter().zip(&want).filter(|(g, w)| g != w).count());
    }

    #[test]
    fn frame_follows_the_scale() {
        let mut canvas = SceneCanvas::new(50.0, 20.0);
        canvas.set_background(0x123456);
        let f = canvas.frame(1.0, |_| {});
        assert_eq!((f.width, f.height), (50, 20));
        assert!(f.pixels.iter().all(|p| *p == 0x123456));
        let f = canvas.frame(3.0, |_| {});
        assert_eq!((f.width, f.height), (150, 60));
        let f = canvas.frame(f32::NAN, |_| {});
        assert_eq!((f.width, f.height), (100, 40));
    }
}
