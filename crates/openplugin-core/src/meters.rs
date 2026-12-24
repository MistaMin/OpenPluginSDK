//! Editor-facing audio meter snapshot published from the audio thread.

use crate::editor::Editor;
use crate::seqlock::Seqlock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Levels the audio thread publishes for an editor. Decibels, not linear gain.
/// Reduction is positive attenuation from the dynamics envelope.
///
/// `true_peak_db`, the loudness fields, `correlation`, and `sidechain_db` are
/// whatever the plugin last published. `correlation` runs from -1 to 1.
/// `clip` bit 0 is left and bit 1 is right. Wider buses use [`crate::BusMeters`].
///
/// More fields may come: start from [`MeterFrame::SILENT`] and set the ones
/// you publish.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct MeterFrame {
    /// Input level per channel (left, right), dBFS.
    pub input_db: [f32; 2],
    /// Output level per channel (left, right), dBFS.
    pub output_db: [f32; 2],
    /// Gain reduction in dB, positive for attenuation; 0 when nothing is reduced.
    pub reduction_db: f32,
    /// True-peak level per channel (left, right), dBTP.
    pub true_peak_db: [f32; 2],
    /// Short-term loudness, LUFS.
    pub short_loudness_db: f32,
    /// Integrated loudness, LUFS.
    pub integrated_loudness_db: f32,
    /// Stereo correlation, -1 (out of phase) to 1 (mono).
    pub correlation: f32,
    /// Sidechain input level per channel (left, right), dBFS.
    pub sidechain_db: [f32; 2],
    /// Clip indicators: bit 0 left, bit 1 right.
    pub clip: u8,
}

impl MeterFrame {
    /// Every level at -100 dB, no reduction, correlation 0, no clip: what an
    /// editor shows before the audio thread has published anything.
    ///
    /// ```
    /// use openplugin_core::MeterFrame;
    /// let mut frame = MeterFrame::SILENT;
    /// frame.input_db = [-12.0, -12.5];
    /// frame.reduction_db = 3.0;
    /// assert_eq!(MeterFrame::default().clip, 0);
    /// ```
    pub const SILENT: Self = Self {
        input_db: [-100.0, -100.0],
        output_db: [-100.0, -100.0],
        reduction_db: 0.0,
        true_peak_db: [-100.0, -100.0],
        short_loudness_db: -100.0,
        integrated_loudness_db: -100.0,
        correlation: 0.0,
        sidechain_db: [-100.0, -100.0],
        clip: 0,
    };
}

impl Default for MeterFrame {
    fn default() -> Self {
        Self::SILENT
    }
}

/// Levels for [`crate::Plugin::meters`], filled in `process`. Never allocates.
///
/// It holds the highest level since the last [`Levels::frame`], so a block
/// that the host cut into pieces loses no peak. The levels are sample peaks;
/// a sample that is not a number counts as silence.
///
/// ```
/// use openplugin_core::Levels;
/// let mut levels = Levels::default();
/// let (mut left, mut right) = ([0.5f32; 64], [0.0f32; 64]);
/// levels.input(&[&mut left, &mut right], 64);
/// levels.reduction(3.0);
/// let frame = levels.frame();
/// assert!((frame.input_db[0] + 6.02).abs() < 0.01);
/// assert_eq!((frame.input_db[1], frame.reduction_db), (-100.0, 3.0));
/// ```
#[derive(Debug, Default)]
pub struct Levels {
    held: MeterFrame,
    /// `held` was handed out: the next level starts over.
    read: AtomicBool,
}

impl Levels {
    /// The level going in. Call it first in `process`, before the audio changes.
    ///
    /// One channel fills both sides; of more than two, the first two count.
    pub fn input(&mut self, io: &[&mut [f32]], frames: usize) {
        let peaks = peaks(io, frames);
        let held = self.held();
        held.input_db = max2(held.input_db, peaks.map(to_db));
    }

    /// The level going out. Call it last in `process`. A side that passes
    /// 0 dBFS sets its [`MeterFrame::clip`] bit.
    pub fn output(&mut self, io: &[&mut [f32]], frames: usize) {
        let peaks = peaks(io, frames);
        let held = self.held();
        held.output_db = max2(held.output_db, peaks.map(to_db));
        held.clip |= u8::from(peaks[0] > 1.0) | (u8::from(peaks[1] > 1.0) << 1);
    }

    /// The gain reduction of this block in dB, 0 or more. Kept like the levels:
    /// the largest since the last [`Self::frame`]. A plugin without gain
    /// reduction never calls it.
    pub fn reduction(&mut self, db: f32) {
        let held = self.held();
        if db.is_finite() {
            held.reduction_db = held.reduction_db.max(db);
        }
    }

    /// What [`crate::Plugin::meters`] returns.
    pub fn frame(&self) -> MeterFrame {
        self.read.store(true, Ordering::Relaxed);
        self.held
    }

    /// The frame to add to: a new one when the last was handed out.
    fn held(&mut self) -> &mut MeterFrame {
        if std::mem::take(self.read.get_mut()) {
            self.held = MeterFrame::SILENT;
        }
        &mut self.held
    }
}

/// The highest finite sample of the left and right channel, linear.
fn peaks(io: &[&mut [f32]], frames: usize) -> [f32; 2] {
    let peak = |channel: &[f32]| {
        // Not a number compares false; infinity is above `MAX`.
        channel.iter().take(frames).map(|s| s.abs()).fold(0.0, |top, s| if s > top && s <= f32::MAX { s } else { top })
    };
    match io {
        [] => [0.0; 2],
        [mono] => [peak(mono); 2],
        [left, right, ..] => [peak(left), peak(right)],
    }
}

/// Linear to dBFS, -100 at the least.
fn to_db(peak: f32) -> f32 {
    if peak > 1e-5 {
        20.0 * peak.log10()
    } else {
        -100.0
    }
}

fn max2(a: [f32; 2], b: [f32; 2]) -> [f32; 2] {
    [a[0].max(b[0]), a[1].max(b[1])]
}

/// Levels from the audio thread to one editor; one editor per instance. What the editor has not
/// taken yet is kept: later blocks are merged into it, so a peak can be shown twice but is never
/// lost. For the format bridges; not part of the 1.0 surface.
pub struct MeterRelay {
    /// A count that moves with every push, and the frame of that count. The count moves on a merge
    /// too: it then names one frame that never changes, so a count the editor saw proves that it
    /// has that frame.
    held: Seqlock<(u64, MeterFrame)>,
    /// The count the editor took last.
    seen: AtomicU64,
}

impl Default for MeterRelay {
    fn default() -> Self {
        Self::new()
    }
}

impl MeterRelay {
    /// Nothing pushed yet.
    pub fn new() -> Self {
        Self { held: Seqlock::new((0, MeterFrame::SILENT)), seen: AtomicU64::new(0) }
    }

    /// Audio thread, one caller at a time. No lock, no allocation. `Seqlock::read` cannot spin
    /// here: this thread is the only one that publishes.
    pub fn push(&self, frame: MeterFrame) {
        let (count, held) = self.held.read();
        let next = if self.seen.load(Ordering::Relaxed) == count { frame } else { merge(held, frame) };
        self.held.publish((count.wrapping_add(1), next));
    }

    /// The editor's thread, one caller. `None` when nothing was pushed since the last call.
    pub fn take(&self) -> Option<MeterFrame> {
        let (count, frame) = self.peek();
        if self.seen.load(Ordering::Relaxed) == count {
            return None;
        }
        self.mark(count);
        Some(frame)
    }

    /// Hand `editor` what is new, if anything: the bridges call it before each tick.
    pub fn show(&self, editor: &mut dyn Editor) {
        if let Some(frame) = self.take() {
            editor.meters_changed(&frame);
        }
    }

    fn peek(&self) -> (u64, MeterFrame) {
        self.held.read()
    }

    fn mark(&self, count: u64) {
        self.seen.store(count, Ordering::Relaxed);
    }
}

/// The louder of two frames; what is not a peak comes from the newer one. Every field is named, so
/// that a new one in [`MeterFrame`] does not compile until it is decided here.
fn merge(old: MeterFrame, new: MeterFrame) -> MeterFrame {
    MeterFrame {
        input_db: max2(old.input_db, new.input_db),
        output_db: max2(old.output_db, new.output_db),
        reduction_db: old.reduction_db.max(new.reduction_db),
        true_peak_db: max2(old.true_peak_db, new.true_peak_db),
        sidechain_db: max2(old.sidechain_db, new.sidechain_db),
        clip: old.clip | new.clip,
        short_loudness_db: new.short_loudness_db,
        integrated_loudness_db: new.integrated_loudness_db,
        correlation: new.correlation,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// Every peak at `db`, and the newest-wins fields at `stamp`.
    fn level(db: f32, stamp: f32) -> MeterFrame {
        MeterFrame {
            input_db: [db; 2],
            output_db: [db; 2],
            true_peak_db: [db; 2],
            sidechain_db: [db; 2],
            short_loudness_db: stamp,
            integrated_loudness_db: stamp,
            correlation: stamp,
            ..MeterFrame::SILENT
        }
    }

    #[test]
    fn levels_are_sample_peaks_in_db() {
        let mut levels = Levels::default();
        assert_eq!(levels.frame(), MeterFrame::SILENT);
        let (mut left, mut right) = ([0.0f32; 32], [0.0f32; 32]);
        left[7] = -0.5;
        right[3] = 1.5;
        right[20] = f32::NAN;
        right[21] = f32::NEG_INFINITY;
        levels.input(&[&mut left, &mut right], 32);
        levels.output(&[&mut left, &mut right], 32);
        let frame = levels.frame();
        assert!((frame.input_db[0] + 6.02).abs() < 0.01, "{frame:?}");
        assert!((frame.output_db[1] - 3.52).abs() < 0.01, "{frame:?}");
        assert_eq!((frame.clip, frame.reduction_db), (0b10, 0.0));
        // Only the frames of the block count, and more frames than samples are no panic.
        levels.output(&[&mut left, &mut right], 3);
        assert_eq!(levels.frame(), MeterFrame::SILENT);
        levels.output(&[&mut left], 64);
        let frame = levels.frame();
        assert_eq!(frame.output_db[0], frame.output_db[1], "one channel fills both sides");
        levels.output(&[], 64);
        assert_eq!(levels.frame(), MeterFrame::SILENT);
    }

    #[test]
    fn levels_keep_the_loudest_until_they_are_read() {
        let mut levels = Levels::default();
        for (gain, reduction) in [(0.1f32, 1.0), (2.0, 6.0), (0.2, 2.0), (0.1, f32::NAN)] {
            levels.reduction(reduction);
            levels.input(&[&mut [gain / 2.0]], 1);
            levels.output(&[&mut [gain]], 1);
        }
        let frame = levels.frame();
        assert_eq!((frame.input_db, frame.reduction_db, frame.clip), ([0.0; 2], 6.0, 0b11));
        assert!((frame.output_db[0] - 6.02).abs() < 0.01, "{frame:?}");
        assert_eq!(levels.frame(), frame, "reading twice changes nothing");
        // Whichever call comes first starts over, and the next one does not.
        levels.reduction(2.0);
        levels.output(&[&mut [0.5]], 1);
        let frame = levels.frame();
        assert_eq!((frame.input_db, frame.reduction_db, frame.clip), ([-100.0; 2], 2.0, 0));
        assert!((frame.output_db[0] + 6.02).abs() < 0.01, "{frame:?}");
    }

    #[test]
    fn a_push_between_the_read_and_the_mark_is_not_lost() {
        let relay = MeterRelay::new();
        assert!(relay.take().is_none());
        relay.push(level(-40.0, 0.0));
        let (count, _) = relay.peek(); // the editor reads,
        relay.push(level(0.0, 0.0)); // a loud block arrives,
        relay.mark(count); // and the editor marks what it read.
        relay.push(level(-40.0, 0.0));
        assert_eq!(relay.take().unwrap().output_db, [0.0; 2]);
        assert!(relay.take().is_none());
    }

    #[test]
    fn a_merge_keeps_the_peaks_and_the_newest_of_the_rest() {
        let relay = MeterRelay::new();
        relay.push(MeterFrame { reduction_db: 9.0, clip: 0b01, ..level(-3.0, -20.0) });
        relay.push(MeterFrame { reduction_db: 1.0, clip: 0b10, ..level(-30.0, -25.0) });
        assert_eq!(relay.take(), Some(MeterFrame { reduction_db: 9.0, clip: 0b11, ..level(-3.0, -25.0) }));
        // What was taken is gone.
        relay.push(level(-50.0, 0.0));
        assert_eq!(relay.take(), Some(level(-50.0, 0.0)));
    }

    #[test]
    fn a_peak_anywhere_between_two_takes_is_shown() {
        for place in 0..1000 {
            let relay = MeterRelay::new();
            let mut loudest = -100.0f32;
            for block in 0..1000 {
                relay.push(level(if block == place { -1.0 } else { -60.0 }, 0.0));
                if block % 25 == 24 {
                    loudest = loudest.max(relay.take().unwrap().output_db[0]);
                }
            }
            assert_eq!(loudest, -1.0, "a peak in block {place}");
        }
    }

    /// Each round pushes one peak, a little higher than the last, and then quiet blocks until the
    /// editor has shown it. A lost peak never shows, and the round runs out of time.
    #[test]
    fn two_threads_lose_no_peak_and_tear_no_frame() {
        const ROUNDS: u32 = 5_000;
        let relay = MeterRelay::new();
        let shown = AtomicU64::new(0);
        let done = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let mut stamp = 0.0;
                let mut push = |db: f32| {
                    stamp += 1.0;
                    relay.push(MeterFrame { reduction_db: db, ..level(db, stamp) });
                };
                'rounds: for round in 1..=ROUNDS {
                    push(round as f32);
                    let start = Instant::now();
                    while shown.load(Ordering::Acquire) < u64::from(round) {
                        push(0.0);
                        if start.elapsed() > Duration::from_secs(20) {
                            break 'rounds;
                        }
                    }
                }
                done.store(true, Ordering::Release);
            });
            while !done.load(Ordering::Acquire) {
                let Some(f) = relay.take() else { continue };
                let peaks = [f.input_db, f.output_db, f.true_peak_db, f.sidechain_db, [f.reduction_db; 2]];
                assert!(peaks.iter().all(|p| *p == peaks[0]), "torn: {f:?}");
                assert!(f.short_loudness_db == f.correlation && f.integrated_loudness_db == f.correlation, "torn: {f:?}");
                shown.fetch_max(peaks[0][0] as u64, Ordering::AcqRel);
            }
        });
        assert_eq!(shown.load(Ordering::Acquire), u64::from(ROUNDS), "a peak was lost");
    }
}
