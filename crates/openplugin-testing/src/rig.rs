//! One plugin instance with the buffers and calls a host gives it, for the opt-in checks.

use openplugin_core::{Channels, ChannelsMut, IoConfig, NoteRef, Plugin, SessionData};

use crate::rng::Rng;

/// The note a plugin with a note input is given.
pub(crate) const NOTE: NoteRef = NoteRef::midi(0, 60);

/// Input for a whole run: every channel is as long as the run.
pub(crate) struct Signal {
    main: Vec<Vec<f32>>,
    side: Vec<Vec<f32>>,
}

impl Signal {
    /// Silence every channel from frame `from` on.
    pub fn mute(&mut self, from: usize) {
        for channel in self.main.iter_mut().chain(&mut self.side) {
            channel[from..].fill(0.0);
        }
    }
}

/// An instance in its default layout.
pub(crate) struct Rig<P: Plugin> {
    pub plugin: P,
    pub max_block: usize,
    /// Main-bus buffers, `max_block` long each.
    pub io: Vec<Vec<f32>>,
    side: Vec<Vec<f32>>,
    pub layout: IoConfig,
}

impl<P: Plugin> Rig<P> {
    /// Default layout, `prepare_layout`, `reset` and empty session data, as every format does it.
    pub fn new(plugin: P, sample_rate: f32, max_block: usize) -> Self {
        let max_block = max_block.max(1);
        let layout = plugin.supported_layouts().first().copied().unwrap_or(IoConfig::STEREO);
        let buffers = |channels: usize| vec![vec![0.0f32; max_block]; channels];
        let mut rig = Self { plugin, max_block, io: buffers(layout.main_channels().max(1)), side: buffers(layout.sidechain_channels()), layout };
        rig.plugin.set_layout(layout);
        rig.plugin.set_offline(false);
        rig.prepare(sample_rate);
        rig.plugin.reset();
        rig.plugin.set_session_data(SessionData::new());
        rig
    }

    /// `prepare_layout` alone, with no `reset`.
    pub fn prepare(&mut self, sample_rate: f32) {
        self.plugin.prepare_layout(sample_rate, self.max_block, self.layout);
    }

    pub fn inputs(&self) -> usize {
        self.layout.input_channels()
    }

    /// Noise at -12 dBFS, different on every channel.
    pub fn noise(&self, seed: u64, frames: usize) -> Signal {
        let mut rng = Rng::new(seed);
        let mut channels = |n: usize| (0..n).map(|_| (0..frames).map(|_| 0.25 * rng.bipolar()).collect()).collect();
        Signal { main: channels(self.inputs()), side: channels(self.side.len()) }
    }

    /// `main` for the main inputs, with silence on the sidechain. An input without a channel in
    /// `main` is silent too.
    pub fn signal(&self, main: Vec<Vec<f32>>, frames: usize) -> Signal {
        Signal { main, side: vec![vec![0.0; frames]; self.side.len()] }
    }

    /// An empty output for [`Rig::block`].
    pub fn output(&self) -> Vec<Vec<f32>> {
        vec![Vec::new(); self.layout.output_channels()]
    }

    /// Play a held note if the plugin has a note input. Effects ignore it.
    pub fn note_on(&mut self) {
        if self.plugin.note_ports().input {
            self.plugin.note_on_ref(0, NOTE, 100);
        }
    }

    /// Release the note of [`Rig::note_on`].
    pub fn note_off(&mut self) {
        if self.plugin.note_ports().input {
            self.plugin.note_off_ref(0, NOTE, 64);
        }
    }

    /// Process `frames` of `input` in blocks of `max_block` and append the output to `out`.
    pub fn play(&mut self, input: &Signal, frames: std::ops::Range<usize>, out: &mut [Vec<f32>]) {
        for from in frames.clone().step_by(self.max_block) {
            self.block(input, from, self.max_block.min(frames.end - from), out);
        }
    }

    /// Copy `frames` samples of `input` from `from` into the buffers.
    pub fn load(&mut self, input: &Signal, from: usize, frames: usize) {
        for (c, buffer) in self.io.iter_mut().enumerate() {
            match input.main.get(c) {
                Some(source) => buffer[..frames].copy_from_slice(&source[from..from + frames]),
                None => buffer[..frames].fill(0.0),
            }
        }
        for (buffer, source) in self.side.iter_mut().zip(&input.side) {
            buffer[..frames].copy_from_slice(&source[from..from + frames]);
        }
    }

    /// Process `frames` samples of `input` from `from` and append the output to `out`.
    fn block(&mut self, input: &Signal, from: usize, frames: usize, out: &mut [Vec<f32>]) {
        self.load(input, from, frames);
        self.process(frames);
        for (to, buffer) in out.iter_mut().zip(&self.io) {
            to.extend_from_slice(&buffer[..frames]);
        }
    }

    /// One `process` call on [`Rig::io`] as it is.
    pub fn process(&mut self, frames: usize) {
        let mut io = ChannelsMut::new(&mut self.io);
        let side = Channels::new(&self.side);
        match self.layout.sidechain {
            Some(_) => self.plugin.process_buses(&mut io, Some(&side), frames),
            None => self.plugin.process(&mut io, frames),
        }
        if self.plugin.note_ports().output {
            // A host always empties the queue. The bound stops a plugin that never says `None`.
            let _ = (0..4096).find(|_| self.plugin.pull_midi().is_none());
            let _ = (0..4096).find(|_| self.plugin.pull_midi_long().is_none());
        }
    }

    /// Play all of `input` with a held note. `next` gives each block's length, and `before` is
    /// called with the plugin and the block's number before each block.
    pub fn render(&mut self, input: &Signal, frames: usize, mut next: impl FnMut() -> usize, mut before: impl FnMut(&mut P, usize)) -> Vec<Vec<f32>> {
        let mut out = self.output();
        self.note_on();
        let (mut done, mut index) = (0, 0);
        while done < frames {
            let n = next().clamp(1, self.max_block).min(frames - done);
            before(&mut self.plugin, index);
            self.block(input, done, n, &mut out);
            done += n;
            index += 1;
        }
        out
    }
}

/// The first sample that is not finite, as an error that names `what` was going on.
pub(crate) fn all_finite(what: &str, out: &[Vec<f32>]) -> Result<(), String> {
    for (c, channel) in out.iter().enumerate() {
        if let Some(i) = channel.iter().position(|s| !s.is_finite()) {
            return Err(format!("{what}, the output is {} at channel {c}, sample {i}", channel[i]));
        }
    }
    Ok(())
}
