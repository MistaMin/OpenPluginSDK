//! Format-bridge helpers: parameter value mirror and wait-free gesture queue.

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use super::{Editor, Gesture};

/// Remembers the last value given to an editor per parameter, so a bridge
/// that polls values calls [`Editor::param_changed`] only on a change.
#[doc(hidden)]
pub struct ValueMirror {
    seen: Vec<u32>,
    primed: bool,
}

impl ValueMirror {
    pub fn new(count: usize) -> Self {
        Self { seen: vec![0; count], primed: false }
    }

    /// Forget every value, so the next [`Self::update`] reports all of them.
    pub fn invalidate(&mut self) {
        self.primed = false;
    }

    /// Report `value(index)` for every index whose bits changed.
    pub fn update(&mut self, editor: &mut dyn Editor, value: impl Fn(usize) -> Option<f32>) {
        let all = !self.primed;
        for (index, seen) in self.seen.iter_mut().enumerate() {
            let Some(v) = value(index) else { continue };
            if !v.is_finite() {
                continue;
            }
            if all || v.to_bits() != *seen {
                *seen = v.to_bits();
                editor.param_changed(index, v);
            }
        }
        self.primed = true;
    }
}

/// Fixed-capacity gesture queue with one producer and one consumer that may
/// each be on any thread. Both ends take `&self`, so the queue can live in an
/// `Arc` shared by the editor (producer, main thread) and the audio thread or
/// a parameter flush (consumer). Push and pop are wait-free and do not
/// allocate. A full queue rejects the gesture.
#[doc(hidden)]
pub struct GestureQueue {
    words: Box<[AtomicU32]>,
    values: Box<[AtomicU32]>,
    head: AtomicUsize,
    tail: AtomicUsize,
}

const KIND_BEGIN: u32 = 1;
const KIND_PERFORM: u32 = 2;
const KIND_END: u32 = 3;
const INDEX_MASK: u32 = 0x00ff_ffff;

impl GestureQueue {
    /// Room for `capacity` gestures (at least one).
    pub fn new(capacity: usize) -> Self {
        let slots = capacity.max(1) + 1;
        Self {
            words: (0..slots).map(|_| AtomicU32::new(0)).collect(),
            values: (0..slots).map(|_| AtomicU32::new(0)).collect(),
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
        }
    }

    /// Producer side. False when full or when the index does not fit 24 bits.
    pub fn push(&self, gesture: Gesture) -> bool {
        let (kind, index, value) = match gesture {
            Gesture::Begin(i) => (KIND_BEGIN, i, 0.0),
            Gesture::Perform(i, v) => (KIND_PERFORM, i, v),
            Gesture::End(i) => (KIND_END, i, 0.0),
        };
        if index > INDEX_MASK {
            return false;
        }
        let head = self.head.load(Ordering::Relaxed);
        let next = (head + 1) % self.words.len();
        if next == self.tail.load(Ordering::Acquire) {
            return false;
        }
        self.words[head].store((kind << 24) | index, Ordering::Relaxed);
        self.values[head].store(value.to_bits(), Ordering::Relaxed);
        self.head.store(next, Ordering::Release);
        true
    }

    /// Consumer side.
    pub fn pop(&self) -> Option<Gesture> {
        let tail = self.tail.load(Ordering::Relaxed);
        if tail == self.head.load(Ordering::Acquire) {
            return None;
        }
        let word = self.words[tail].load(Ordering::Relaxed);
        let value = f32::from_bits(self.values[tail].load(Ordering::Relaxed));
        self.tail.store((tail + 1) % self.words.len(), Ordering::Release);
        let index = word & INDEX_MASK;
        Some(match word >> 24 {
            KIND_BEGIN => Gesture::Begin(index),
            KIND_PERFORM => Gesture::Perform(index, value),
            _ => Gesture::End(index),
        })
    }

    pub fn is_empty(&self) -> bool {
        self.tail.load(Ordering::Acquire) == self.head.load(Ordering::Acquire)
    }
}
