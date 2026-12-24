//! Control-rate pieces that do not depend on the host's block size.

/// Cuts blocks into pieces that end on every `period`-th sample since [`ControlGrid::reset`], so
/// that work done once per piece (filter coefficients, a gain curve) lands on the same samples
/// whatever block sizes the host sends. An `i % 16` counted from the start of the block does not:
/// a host with blocks of 17 then gets another result than one with blocks of 512.
///
/// A smoother stepped once per piece runs at the rate `sample_rate / period`: build its
/// coefficient with that rate. No method allocates, so all are safe on the audio thread.
///
/// ```
/// use openplugin_core::ControlGrid;
/// let mut grid = ControlGrid::new(16);
/// let mut block = [1.0f32; 40];
/// let (mut at, mut gain, mut updates) = (0, 0.0, Vec::new());
/// while let Some((len, due)) = grid.step(block.len() - at) {
///     if due {
///         gain = 0.5; // the costly part: once every 16 samples
///         updates.push(at);
///     }
///     for s in &mut block[at..at + len] {
///         *s *= gain;
///     }
///     at += len;
/// }
/// assert_eq!(updates, [0, 16, 32]);
/// // 8 samples of the last period are left, so the next block starts with them.
/// assert_eq!(grid.step(40), Some((8, false)));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ControlGrid {
    period: usize,
    /// Samples until the next update; 0 means it is due.
    left: usize,
}

impl ControlGrid {
    /// A grid with an update every `period` samples (0 counts as 1). The first piece is due.
    pub const fn new(period: usize) -> Self {
        Self { period: if period == 0 { 1 } else { period }, left: 0 }
    }

    /// Start again: the next piece is due. Call it where the plugin clears its other state.
    pub fn reset(&mut self) {
        self.left = 0;
    }

    /// The next piece of a block that has `remaining` samples left: its length (1 to `period`), and
    /// whether the controls are due before it. `None` at the end of the block. Channels processed
    /// one after the other each need their own copy of the grid for the block.
    pub fn step(&mut self, remaining: usize) -> Option<(usize, bool)> {
        if remaining == 0 {
            return None;
        }
        let due = self.left == 0;
        if due {
            self.left = self.period;
        }
        let len = self.left.min(remaining);
        self.left -= len;
        Some((len, due))
    }
}

#[cfg(test)]
mod tests {
    use super::ControlGrid;

    /// A low-pass whose cutoff follows a sweep, updated on the grid; returns the samples at which it updated.
    fn sweep(block: usize) -> (Vec<u32>, Vec<usize>) {
        let mut grid = ControlGrid::new(16);
        let (mut coeff, mut z) = (0.0f32, 0.0f32);
        let mut out: Vec<f32> = (0..2_048).map(|i| ((i * 37) % 101) as f32 / 50.0 - 1.0).collect();
        let mut updates = Vec::new();
        let mut done = 0;
        for io in out.chunks_mut(block) {
            let mut at = 0;
            while let Some((len, due)) = grid.step(io.len() - at) {
                if due {
                    updates.push(done + at);
                    coeff = 0.5 + 0.4 * ((done + at) as f32 * 0.01).sin();
                }
                for s in &mut io[at..at + len] {
                    z += coeff * (*s - z);
                    *s = z;
                }
                at += len;
            }
            assert_eq!(at, io.len(), "the pieces add up to the block");
            done += at;
        }
        (out.into_iter().map(f32::to_bits).collect(), updates)
    }

    #[test]
    fn updates_and_output_do_not_depend_on_the_block_size() {
        let (reference, updates) = sweep(512);
        assert_eq!(updates, (0..2_048).step_by(16).collect::<Vec<_>>());
        for block in [1, 17, 64] {
            assert_eq!(sweep(block), (reference.clone(), updates.clone()), "block {block}");
        }
    }

    #[test]
    fn the_first_piece_after_reset_is_due() {
        let mut grid = ControlGrid::new(16);
        assert_eq!(grid.step(5), Some((5, true)));
        assert_eq!(grid.step(5), Some((5, false)));
        assert_eq!(grid.step(0), None);
        grid.reset();
        assert_eq!(grid.step(100), Some((16, true)));
        assert_eq!(ControlGrid::new(0).step(3), Some((1, true)), "a period of 0 counts as 1");
    }
}
