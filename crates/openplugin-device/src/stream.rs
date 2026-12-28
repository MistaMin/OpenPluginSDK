//! The part of a stream that is the same on every system: its status, and the
//! guard between the system's audio thread and the caller's callback.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use crate::{StreamFormat, sys};

/// An open stream. Dropping it stops the device; the callback does not run
/// again once the drop returns.
///
/// Drop it outside every callback. Inside its own, the audio thread cannot wait
/// for itself: the callback never runs again, but on some systems the device
/// stays open and silent until the program ends. Inside another stream's, macOS
/// can hang when streams open at the same moment.
pub struct Stream {
    /// `None` only during the drop.
    inner: Option<sys::Stream>,
    format: StreamFormat,
    status: Arc<Status>,
}

impl Stream {
    pub(crate) fn new(inner: sys::Stream, format: StreamFormat, status: Arc<Status>) -> Self {
        Self { inner: Some(inner), format, status }
    }

    /// The format the callback runs at.
    pub fn format(&self) -> StreamFormat {
        self.format
    }

    /// `false` once the device is gone or runs at another rate, the system
    /// stopped the stream, or the callback panicked. It never turns `true`
    /// again: drop the stream and open a new one. This happens in normal use,
    /// for example when a person changes the rate of the device.
    pub fn is_running(&self) -> bool {
        self.status.is_running()
    }

    /// How often the system reported that samples were late or lost. An input can
    /// count a few while the device starts.
    pub fn glitches(&self) -> u64 {
        self.status.glitches.load(Ordering::Relaxed)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let inner = self.inner.take();
        if self.status.runs_here() {
            self.status.stop();
            // Freeing it would free the callback that is running.
            std::mem::forget(inner);
        }
    }
}

impl std::fmt::Debug for Stream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Stream")
            .field("format", &self.format)
            .field("running", &self.is_running())
            .field("glitches", &self.glitches())
            .finish()
    }
}

/// Written by the audio thread, read by [`Stream`].
pub(crate) struct Status {
    running: AtomicBool,
    glitches: AtomicU64,
    /// The thread that runs or frees the callback now, 0 when none does.
    inside: AtomicUsize,
}

impl Status {
    pub(crate) fn new() -> Self {
        Self { running: AtomicBool::new(true), glitches: AtomicU64::new(0), inside: AtomicUsize::new(0) }
    }

    pub(crate) fn is_running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }

    /// The device is gone or the callback cannot go on.
    pub(crate) fn stop(&self) {
        self.running.store(false, Ordering::Release);
    }

    /// Whether this thread is inside this stream's callback. Relaxed is enough:
    /// only this thread writes its own number.
    pub(crate) fn runs_here(&self) -> bool {
        self.inside.load(Ordering::Relaxed) == sys::thread_number()
    }

    /// Run or free the callback in `work`.
    pub(crate) fn enter<R>(&self, work: impl FnOnce() -> R) -> R {
        self.inside.store(sys::thread_number(), Ordering::Relaxed);
        let result = work();
        self.inside.store(0, Ordering::Relaxed);
        result
    }

    /// Hand `blocks` to the callback until the stream stops. A panic stops it
    /// and gives `false`.
    pub(crate) fn run<T>(&self, blocks: impl Iterator<Item = T>, callback: impl FnMut(T)) -> bool {
        let done = self.enter(|| catch_unwind(AssertUnwindSafe(|| blocks.take_while(|_| self.is_running()).for_each(callback))).is_ok());
        if !done {
            self.stop();
        }
        done
    }

    /// The system reported late or lost samples.
    pub(crate) fn glitch(&self) {
        self.glitches.fetch_add(1, Ordering::Relaxed);
    }

    /// How many times [`Self::glitch`] has run. The Windows loop tests read it.
    #[cfg(all(test, windows))]
    pub(crate) fn glitch_count(&self) -> u64 {
        self.glitches.load(Ordering::Relaxed)
    }
}

type OutputCallback = Box<dyn FnMut(&mut [f32]) + Send>;
type InputCallback = Box<dyn FnMut(&[f32]) + Send>;

/// Makes the callback side once the format is final. Called exactly once, off
/// the audio thread, before the device starts.
pub(crate) type BuildOutput<'a> = Box<dyn FnOnce(StreamFormat) -> OutputSide + 'a>;
/// As [`BuildOutput`], for a stream that records.
pub(crate) type BuildInput<'a> = Box<dyn FnOnce(StreamFormat) -> InputSide + 'a>;

/// The caller's output callback behind its guard. A platform file calls
/// [`OutputSide::render`] and never the callback itself.
pub(crate) struct OutputSide {
    callback: OutputCallback,
    status: Arc<Status>,
    max_samples: usize,
}

impl OutputSide {
    pub(crate) fn new(format: StreamFormat, status: Arc<Status>, callback: OutputCallback) -> Self {
        Self { callback, status, max_samples: max_samples(format) }
    }

    /// Fill the system's interleaved buffer, any number of whole frames. Does
    /// not allocate, lock or unwind.
    pub(crate) fn render(&mut self, out: &mut [f32]) {
        out.fill(0.0);
        if !self.status.is_running() {
            return;
        }
        if !self.status.run(out.chunks_mut(self.max_samples), &mut self.callback) {
            out.fill(0.0);
            return;
        }
        for sample in out {
            if !sample.is_finite() {
                *sample = 0.0;
            }
        }
    }
}

/// A system's audio thread may free the callback, and with it the last owner of
/// its own [`Stream`], whose drop must not wait for this thread.
impl Drop for OutputSide {
    fn drop(&mut self) {
        self.status.enter(|| self.callback = Box::new(|_| ()));
    }
}

/// The caller's input callback behind its guard.
pub(crate) struct InputSide {
    callback: InputCallback,
    status: Arc<Status>,
    max_samples: usize,
}

impl InputSide {
    pub(crate) fn new(format: StreamFormat, status: Arc<Status>, callback: InputCallback) -> Self {
        Self { callback, status, max_samples: max_samples(format) }
    }

    /// Hand the system's interleaved samples on, any number of whole frames.
    /// Does not allocate, lock or unwind.
    pub(crate) fn deliver(&mut self, input: &[f32]) {
        if !self.status.is_running() {
            return;
        }
        self.status.run(input.chunks(self.max_samples), &mut self.callback);
    }
}

/// As for [`OutputSide`].
impl Drop for InputSide {
    fn drop(&mut self) {
        self.status.enter(|| self.callback = Box::new(|_| ()));
    }
}

fn max_samples(format: StreamFormat) -> usize {
    (format.max_frames as usize * usize::from(format.channels)).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FORMAT: StreamFormat = StreamFormat { sample_rate: 48_000.0, channels: 2, max_frames: 4 };

    #[test]
    fn a_long_buffer_arrives_in_silent_blocks_of_whole_frames() {
        let status = Arc::new(Status::new());
        let (send, sizes) = std::sync::mpsc::channel();
        let mut side = OutputSide::new(
            FORMAT,
            status,
            Box::new(move |out| {
                assert!(out.iter().all(|&sample| sample == 0.0));
                send.send(out.len()).unwrap();
                out.fill(0.5);
            }),
        );
        let mut buffer = [9.0f32; 22];
        side.render(&mut buffer);
        assert_eq!(sizes.try_iter().collect::<Vec<_>>(), [8, 8, 6]);
        assert_eq!(buffer, [0.5; 22]);
        side.render(&mut []);
        assert_eq!(sizes.try_iter().count(), 0);
    }

    #[test]
    fn a_panic_gives_silence_and_the_callback_never_runs_again() {
        let status = Arc::new(Status::new());
        let mut calls = 0;
        let mut side = OutputSide::new(
            FORMAT,
            Arc::clone(&status),
            Box::new(move |out| {
                calls += 1;
                out.fill(1.0);
                assert_eq!(calls, 1, "called after a panic, or the panic of this test");
            }),
        );
        let mut buffer = [9.0f32; 8];
        side.render(&mut buffer);
        assert!(status.is_running());
        for _ in 0..2 {
            side.render(&mut buffer);
            assert_eq!(buffer, [0.0; 8]);
            assert!(!status.is_running());
        }
    }

    #[test]
    fn a_status_knows_when_its_own_callback_runs_on_this_thread() {
        let (status, other) = (Arc::new(Status::new()), Arc::new(Status::new()));
        let (own, foreign) = (Arc::clone(&status), Arc::clone(&other));
        let mut blocks = 0;
        let mut side = OutputSide::new(
            FORMAT,
            Arc::clone(&status),
            Box::new(move |_| {
                blocks += 1;
                assert_eq!(blocks, 1, "called after the stop");
                assert!(own.runs_here() && !foreign.runs_here());
                own.stop();
            }),
        );
        assert!(!status.runs_here());
        side.render(&mut [9.0; 24]);
        assert!(!status.runs_here());

        let own = Arc::clone(&other);
        InputSide::new(FORMAT, Arc::clone(&other), Box::new(move |_| panic!("{}", own.runs_here()))).deliver(&[0.0; 8]);
        assert!(!other.runs_here() && !other.is_running());
    }

    #[test]
    fn a_status_knows_when_its_callback_is_freed_on_this_thread() {
        struct Own(Arc<Status>, std::sync::mpsc::Sender<bool>);
        impl Drop for Own {
            fn drop(&mut self) {
                self.1.send(self.0.runs_here()).unwrap();
            }
        }
        let status = Arc::new(Status::new());
        let (send, freed_inside) = std::sync::mpsc::channel();
        let (output, input) = (Own(Arc::clone(&status), send.clone()), Own(Arc::clone(&status), send));
        drop(OutputSide::new(FORMAT, Arc::clone(&status), Box::new(move |_| assert!(output.0.is_running()))));
        drop(InputSide::new(FORMAT, Arc::clone(&status), Box::new(move |_| assert!(input.0.is_running()))));
        assert_eq!(freed_inside.try_iter().collect::<Vec<_>>(), [true, true]);
        assert!(!status.runs_here());
    }

    #[test]
    fn samples_that_are_not_finite_play_as_silence() {
        let mut side = OutputSide::new(FORMAT, Arc::new(Status::new()), Box::new(|out| out.copy_from_slice(&[f32::NAN, 0.25, f32::INFINITY, f32::NEG_INFINITY])));
        let mut buffer = [9.0f32; 4];
        side.render(&mut buffer);
        assert_eq!(buffer, [0.0, 0.25, 0.0, 0.0]);
    }

    #[test]
    fn input_arrives_in_order_and_a_panic_stops_it() {
        let status = Arc::new(Status::new());
        let (send, blocks) = std::sync::mpsc::channel();
        let mut side = InputSide::new(
            FORMAT,
            Arc::clone(&status),
            Box::new(move |input| {
                assert!(input[0] < 8.0, "the panic of this test");
                send.send(input.to_vec()).unwrap();
            }),
        );
        side.deliver(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 7.5, 0.5, 0.25]);
        assert_eq!(blocks.try_iter().collect::<Vec<_>>(), [vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 7.5], vec![0.5, 0.25]]);
        side.deliver(&[8.0, 0.0]);
        assert!(!status.is_running());
        side.deliver(&[1.0, 1.0]);
        assert_eq!(blocks.try_iter().count(), 0);
    }
}
