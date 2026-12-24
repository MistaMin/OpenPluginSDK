//! A short number for a long output.

/// FNV-1a, 64 bits, over little-endian bytes: a fingerprint of a render, to see whether a change
/// that should only make the code faster also changed its output.
///
/// Compare digests from one machine and one compiler only. `sin`, `exp` and the like differ in
/// their last bit between systems, so do not keep digests in the repository. Not for
/// cryptography.
///
/// ```
/// use openplugin_testing::Digest;
///
/// let mut digest = Digest::new();
/// digest.samples(&[1.0]);
/// assert_eq!(digest.finish(), 0x4b72_477f_9c5c_2f98);
/// ```
#[derive(Clone, Debug)]
pub struct Digest(u64);

impl Digest {
    /// The digest of nothing.
    pub fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    /// Add `bytes`. Two calls give the same digest as one call with both joined.
    pub fn bytes(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 = (self.0 ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
        }
    }

    /// Add the bits of every sample, four bytes each, lowest first. So 0.0 and -0.0 differ.
    pub fn samples(&mut self, samples: &[f32]) {
        for sample in samples {
            self.bytes(&sample.to_bits().to_le_bytes());
        }
    }

    /// The digest of everything added so far.
    pub fn finish(&self) -> u64 {
        self.0
    }
}

impl Default for Digest {
    fn default() -> Self {
        Self::new()
    }
}
