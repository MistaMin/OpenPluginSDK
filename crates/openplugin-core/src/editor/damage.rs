//! Editor geometry: damage rectangles, dirty-region tracking, and resize bounds.

/// A rectangle of the editor in points, origin top left. What [`super::Editor::damage`]
/// reports.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
///
/// ```
/// use openplugin_core::editor::DamageRect;
/// let a = DamageRect::new(0.0, 0.0, 10.0, 10.0);
/// let b = DamageRect::new(10.0, 0.0, 5.0, 5.0);
/// assert!(a.touches(&b));
/// assert_eq!(a.union(&b), DamageRect::new(0.0, 0.0, 15.0, 10.0));
/// assert!(DamageRect::default().is_empty());
/// ```
pub struct DamageRect {
    /// Left edge, points.
    pub x: f32,
    /// Top edge, points.
    pub y: f32,
    /// Width, points.
    pub w: f32,
    /// Height, points.
    pub h: f32,
}

impl DamageRect {
    /// A rectangle at (`x`, `y`), `w` by `h` points. Not checked: see
    /// [`Self::is_finite`] and [`Self::is_empty`].
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    /// From an `(x, y, w, h)` tuple.
    pub const fn from_tuple(r: (f32, f32, f32, f32)) -> Self {
        Self { x: r.0, y: r.1, w: r.2, h: r.3 }
    }

    /// The same rectangle grown by `margin` points on every side.
    pub fn expanded(&self, margin: f32) -> Self {
        Self { x: self.x - margin, y: self.y - margin, w: self.w + 2.0 * margin, h: self.h + 2.0 * margin }
    }

    /// The smallest rectangle holding both.
    pub fn union(&self, other: &Self) -> Self {
        let (x0, y0) = (self.x.min(other.x), self.y.min(other.y));
        let (x1, y1) = ((self.x + self.w).max(other.x + other.w), (self.y + self.h).max(other.y + other.h));
        Self { x: x0, y: y0, w: x1 - x0, h: y1 - y0 }
    }

    /// Whether the two share area or touch.
    pub fn touches(&self, other: &Self) -> bool {
        self.x <= other.x + other.w && other.x <= self.x + self.w && self.y <= other.y + other.h && other.y <= self.y + self.h
    }

    /// All four numbers are finite.
    pub fn is_finite(&self) -> bool {
        self.x.is_finite() && self.y.is_finite() && self.w.is_finite() && self.h.is_finite()
    }

    /// No area.
    pub fn is_empty(&self) -> bool {
        !(self.w > 0.0 && self.h > 0.0)
    }
}

/// Collects what an editor has to repaint, for [`super::Editor::damage`] and
/// [`super::Editor::render`]. It starts as "everything" (nothing was drawn yet).
/// [`Self::add`] marks a rectangle, [`Self::add_all`] the whole editor, and
/// the editor calls [`Self::clear`] once a frame has drawn what it held.
///
/// Main thread. [`Self::add`] may allocate while the list grows to its
/// limit of 16 rectangles, past which it becomes "everything".
///
/// ```
/// use openplugin_core::editor::{DamageRect, DamageTracker};
/// let mut damage = DamageTracker::new();
/// assert!(damage.pending().is_none()); // nothing drawn yet: everything
/// damage.clear();
/// damage.add(DamageRect::new(4.0, 4.0, 20.0, 8.0));
/// assert_eq!(damage.pending().map(|r| r.len()), Some(1));
/// damage.add(DamageRect::new(f32::NAN, 0.0, 1.0, 1.0)); // not finite: everything
/// assert!(damage.pending().is_none());
/// ```
#[derive(Clone, Debug)]
pub struct DamageTracker {
    everything: bool,
    rects: Vec<DamageRect>,
}

impl Default for DamageTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl DamageTracker {
    /// More rectangles than this become "everything": a long list costs more than it saves.
    const MAX_RECTS: usize = 16;

    /// A tracker with everything marked. Does not allocate.
    pub fn new() -> Self {
        Self { everything: true, rects: Vec::new() }
    }

    /// The whole editor needs repainting.
    pub fn add_all(&mut self) {
        self.everything = true;
        self.rects.clear();
    }

    /// Mark `rect` (points). Empty rectangles are ignored; a non-finite one
    /// marks everything.
    pub fn add(&mut self, rect: DamageRect) {
        if self.everything {
            return;
        }
        if !rect.is_finite() {
            self.add_all();
            return;
        }
        if rect.is_empty() {
            return;
        }
        let mut rect = rect;
        // Fold in every rectangle it touches, so the list stays disjoint.
        while let Some(i) = self.rects.iter().position(|r| r.touches(&rect)) {
            rect = rect.union(&self.rects.swap_remove(i));
        }
        self.rects.push(rect);
        if self.rects.len() > Self::MAX_RECTS {
            self.add_all();
        }
    }

    /// What is marked: `None` for everything, otherwise the rectangles (none
    /// at all when nothing changed).
    pub fn pending(&self) -> Option<&[DamageRect]> {
        if self.everything { None } else { Some(&self.rects) }
    }

    /// Nothing is marked.
    pub fn is_clean(&self) -> bool {
        !self.everything && self.rects.is_empty()
    }

    /// A frame drew everything marked.
    pub fn clear(&mut self) {
        self.everything = false;
        self.rects.clear();
    }
}

/// The sizes an editor can take, in points. [`SizeRange::fixed`] is the
/// default for every editor.
///
/// Bounds out of order or below 1 x 1 are read as in order and at least
/// 1 x 1; an aspect with a zero side is ignored.
///
/// ```
/// use openplugin_core::editor::SizeRange;
/// let range = SizeRange::between((400, 300), (1200, 900)).with_aspect(4, 3);
/// assert_eq!(range.clamp(2000, 2000), (1200, 900));
/// assert!(range.can_resize_horizontally());
/// assert!(SizeRange::fixed(600, 400).is_fixed());
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SizeRange {
    /// Smallest width and height, points.
    pub min: (u32, u32),
    /// Largest width and height, points.
    pub max: (u32, u32),
    /// Width and height of the shape to keep (3, 2 for 3:2), or `None` for any shape.
    pub aspect: Option<(u32, u32)>,
}

impl SizeRange {
    /// One size only.
    pub const fn fixed(width: u32, height: u32) -> Self {
        Self { min: (width, height), max: (width, height), aspect: None }
    }

    /// Any size from `min` to `max`, in any shape.
    pub const fn between(min: (u32, u32), max: (u32, u32)) -> Self {
        Self { min, max, aspect: None }
    }

    /// The same range, keeping the shape `width`:`height`.
    pub const fn with_aspect(mut self, width: u32, height: u32) -> Self {
        self.aspect = Some((width, height));
        self
    }

    /// Bounds in order and at least 1 x 1, whatever was written.
    fn bounds(&self) -> ((u32, u32), (u32, u32)) {
        let min = (self.min.0.max(1), self.min.1.max(1));
        (min, (self.max.0.max(min.0), self.max.1.max(min.1)))
    }

    /// The editor takes one size only.
    pub fn is_fixed(&self) -> bool {
        let (min, max) = self.bounds();
        min == max
    }

    /// The width can change.
    pub fn can_resize_horizontally(&self) -> bool {
        let (min, max) = self.bounds();
        min.0 < max.0
    }

    /// The height can change.
    pub fn can_resize_vertically(&self) -> bool {
        let (min, max) = self.bounds();
        min.1 < max.1
    }

    /// The shape to keep, if both numbers are set.
    pub fn aspect_ratio(&self) -> Option<(u32, u32)> {
        self.aspect.filter(|a| a.0 > 0 && a.1 > 0)
    }

    /// Whether `width` x `height` is inside the bounds (the shape is a hint).
    pub fn contains(&self, width: u32, height: u32) -> bool {
        let (min, max) = self.bounds();
        (min.0..=max.0).contains(&width) && (min.1..=max.1).contains(&height)
    }

    /// The size nearest to a request that the editor can take. Without an
    /// aspect each side is held to its bounds. With one, the result has that
    /// shape (to a point) and the area nearest to the request, inside both
    /// bounds. Clamping a result again changes nothing.
    pub fn clamp(&self, width: u32, height: u32) -> (u32, u32) {
        let (min, max) = self.bounds();
        let Some((aw, ah)) = self.aspect_ratio() else {
            return (width.clamp(min.0, max.0), height.clamp(min.1, max.1));
        };
        let (aw, ah) = (f64::from(aw), f64::from(ah));
        // The size is `s * (aw, ah)`; find `s` for the requested area, inside both bounds.
        let wanted = (f64::from(width.max(1)) * f64::from(height.max(1)) / (aw * ah)).sqrt();
        let low = (f64::from(min.0) / aw).max(f64::from(min.1) / ah);
        let high = (f64::from(max.0) / aw).min(f64::from(max.1) / ah).max(low);
        let s = wanted.clamp(low, high);
        // Width decides; height follows from it, so a result is its own fixed point.
        let w = ((s * aw).round() as u32).clamp(min.0, max.0);
        let h = ((f64::from(w) * ah / aw).round() as u32).clamp(min.1, max.1);
        (w, h)
    }
}
