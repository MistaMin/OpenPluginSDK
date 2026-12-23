//! Editor-facing audio meter snapshot published from the audio thread.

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
/// that the host cut into pieces loses no peak.
#[derive(Debug, Default)]
pub struct Levels {
    // filled by package C
    _private: (),
}

impl Levels {
    /// The level going in. Call it first in `process`, before the audio changes.
    pub fn input(&mut self, _io: &[&mut [f32]], _frames: usize) {
        // filled by package C
    }

    /// The level going out. Call it last in `process`.
    pub fn output(&mut self, _io: &[&mut [f32]], _frames: usize) {
        // filled by package C
    }

    /// The gain reduction of this block in dB, 0 or more. Kept like the levels:
    /// the largest since the last [`Self::frame`]. A plugin without gain
    /// reduction never calls it.
    pub fn reduction(&mut self, _db: f32) {
        // filled by package C
    }

    /// What [`crate::Plugin::meters`] returns.
    pub fn frame(&self) -> MeterFrame {
        // filled by package C
        MeterFrame::SILENT
    }
}
