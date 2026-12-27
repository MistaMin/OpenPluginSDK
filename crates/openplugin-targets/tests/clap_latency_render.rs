//! A latency that changes while a CLAP host renders or plays, with a host that
//! does what REAPER 7.86 was traced doing with `request_restart`: its main
//! thread deactivates and activates the plugin while its audio threads go on,
//! and every block that comes in that time passes the plugin by. The plugin
//! must not lose a block that way: the input would be in the file, or in the
//! speakers, as it came.
//!
//! The host here is one thread and no clock runs, so the outcome does not
//! depend on the machine: each `prepare` counts as 20 ms, and the host passes
//! over as many blocks as fit in that time.

mod common;

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use common::clap_host::{mark_main_thread, ChangeHost, Events};
use openplugin_core::{Category, ParamInfo, Plugin, PluginInfo, Unit};
use openplugin_targets::clap_abi::*;
use openplugin_targets::ClapAdapter;

const FRAMES: usize = 64;
const STEP: usize = 20;
const BLOCKS: usize = 400;
/// What one `prepare` counts for. Real plugins took 12 and 180 ms.
const PREPARE: Duration = Duration::from_millis(20);
const RATE: f64 = 48_000.0;
const MAX: usize = 256;

static PARAMS: [ParamInfo; 1] = [ParamInfo::new("lookahead", "Lookahead", 0.0, MAX as f32, 0.0, Unit::None).with_steps(MAX as u32 + 1)];
static INFO: PluginInfo = PluginInfo::new("com.opengrid.test.lookahead", "Lookahead", "Test", "0.1.0", Category::Delay, &PARAMS);

/// Half the input, delayed by the lookahead it reports. Its delay line lives as long as nobody
/// calls `prepare` or `reset`.
struct Lookahead {
    delay: usize,
    line: Vec<Vec<f32>>,
    pos: usize,
    prepared: Arc<AtomicU32>,
}

impl Plugin for Lookahead {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, _: f32, _: usize, channels: usize) {
        self.prepared.fetch_add(1, Ordering::SeqCst);
        self.line = vec![vec![0.0; MAX + 1]; channels];
        self.pos = 0;
    }
    fn reset(&mut self) {
        self.line.iter_mut().for_each(|line| line.fill(0.0));
    }
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        if id == "lookahead" {
            self.delay = PARAMS[0].clamp(value).round() as usize;
        }
        id == "lookahead"
    }
    fn param(&self, id: &str) -> Option<f32> {
        (id == "lookahead").then_some(self.delay as f32)
    }
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        let start = self.pos;
        for (channel, line) in io.iter_mut().zip(&mut self.line) {
            let size = line.len();
            for (i, sample) in channel.iter_mut().take(frames).enumerate() {
                let pos = (start + i) % size;
                line[pos] = *sample;
                *sample = 0.5 * line[(pos + size - self.delay) % size];
            }
        }
        self.pos = (start + frames) % (MAX + 1);
    }
    fn latency(&self) -> usize {
        self.delay
    }
}

struct Rig {
    host: Box<ChangeHost>,
    _clap: Box<clap_host>,
    adapter: ClapAdapter<Lookahead>,
    prepared: Arc<AtomicU32>,
    frame: usize,
    answered: u32,
}

fn input(frame: usize) -> f32 {
    ((frame * 7919) % 1009) as f32 / 1009.0 + 0.1
}

impl Rig {
    fn new() -> Self {
        mark_main_thread();
        let host = ChangeHost::new(true);
        let clap = Box::new(host.clap_host());
        let prepared = Arc::new(AtomicU32::new(0));
        let plugin = Lookahead { delay: 0, line: Vec::new(), pos: 0, prepared: prepared.clone() };
        let adapter = unsafe { ClapAdapter::with_host(plugin, &*clap) };
        let mut rig = Self { host, _clap: clap, adapter, prepared, frame: 0, answered: 0 };
        rig.activate(FRAMES as u32);
        rig
    }
    fn activate(&mut self, max_frames: u32) {
        self.host.in_activate.store(true, Ordering::SeqCst);
        assert!(self.adapter.activate(RATE, 1, max_frames));
        self.host.in_activate.store(false, Ordering::SeqCst);
    }
    fn deactivate(&mut self) {
        let p = self.adapter.as_plugin();
        unsafe { (*p).deactivate.unwrap()(p) };
    }
    fn offline(&self, offline: bool) {
        let p = self.adapter.as_plugin();
        unsafe {
            let ext = (*p).get_extension.unwrap()(p, EXT_RENDER.as_ptr() as *const _) as *const clap_plugin_render;
            assert!((*ext).set.unwrap()(p, if offline { RENDER_OFFLINE } else { RENDER_REALTIME }));
        }
    }
    fn latency(&self) -> u32 {
        let p = self.adapter.as_plugin();
        unsafe {
            let ext = (*p).get_extension.unwrap()(p, EXT_LATENCY.as_ptr() as *const _) as *const clap_plugin_latency;
            (*ext).get.unwrap()(p)
        }
    }
    fn restarts(&self) -> u32 {
        self.host.count(&self.host.restarts)
    }
    /// One block through the plugin, with the lookahead set at its start, or passed over.
    fn block(&mut self, lookahead: Option<usize>, skipped: bool) -> Vec<f32> {
        let mut left: Vec<f32> = (0..FRAMES).map(|i| input(self.frame + i)).collect();
        self.frame += FRAMES;
        if skipped {
            return left;
        }
        let mut right = left.clone();
        let mut rows = [left.as_mut_ptr(), right.as_mut_ptr()];
        let buffer =
            |rows: &mut [*mut f32; 2]| clap_audio_buffer { data32: rows.as_mut_ptr(), data64: std::ptr::null_mut(), channel_count: 2, latency: 0, constant_mask: 0 };
        let (audio_in, mut audio_out) = (buffer(&mut rows), buffer(&mut rows));
        let events = lookahead.map(|value| Events::new(&[(0, value as f64)]));
        let process = clap_process {
            steady_time: 0,
            frames_count: FRAMES as u32,
            transport: std::ptr::null(),
            audio_inputs: &audio_in,
            audio_outputs: &mut audio_out,
            audio_inputs_count: 1,
            audio_outputs_count: 1,
            in_events: events.as_ref().map_or(std::ptr::null(), |e| e.list()),
            out_events: std::ptr::null(),
        };
        let p = self.adapter.as_plugin();
        assert_eq!(unsafe { (*p).process.unwrap()(p, &process) }, PROCESS_CONTINUE);
        left
    }
    /// The host's answer to a request it has not answered yet; how long the plugin was away.
    fn answer(&mut self) -> Option<Duration> {
        if self.restarts() == self.answered {
            return None;
        }
        self.answered = self.restarts();
        let before = self.prepared.load(Ordering::SeqCst);
        self.deactivate();
        self.activate(FRAMES as u32);
        Some(PREPARE * (self.prepared.load(Ordering::SeqCst) - before))
    }
    /// `BLOCKS` blocks with a step of the lookahead, each taking the host `block`. Returns the
    /// output and how many blocks passed the plugin by.
    fn run(&mut self, block: Duration, from: usize, to: usize) -> (Vec<f32>, usize) {
        let (mut out, mut away, mut lost) = (Vec::new(), 0usize, 0);
        for i in 0..BLOCKS {
            let step = match i {
                0 => Some(from),
                STEP => Some(to),
                _ => None,
            };
            lost += usize::from(away > 0);
            out.extend(self.block(step, away > 0));
            away = away.saturating_sub(1);
            if let Some(time) = self.answer() {
                away = (time.as_nanos() / block.as_nanos()) as usize;
            }
        }
        (out, lost)
    }
}

/// The input at half level, delayed by `from` before the step and by `to` after it.
fn wanted(start: usize, from: usize, to: usize) -> Vec<f32> {
    (0..BLOCKS * FRAMES)
        .map(|i| {
            let delay = if i < STEP * FRAMES { from } else { to };
            if i < delay && start == 0 { 0.0 } else { 0.5 * input(start + i - delay) }
        })
        .collect()
}

#[test]
fn a_render_stays_processed_when_the_latency_changes() {
    // 20 times faster than real time.
    let block = Duration::from_secs_f64(FRAMES as f64 / RATE / 20.0);
    let mut rig = Rig::new();
    rig.offline(true);
    let (out, lost) = rig.run(block, 0, 100);
    assert_eq!(lost, 0, "blocks of the render went past the plugin");
    assert!(out == wanted(0, 0, 100), "the output is not the plugin's from the first sample to the last");
    assert_eq!(rig.restarts(), 0, "a render asks for no restart");

    // The render is over: the next block asks, and the host learns the latency.
    rig.offline(false);
    rig.block(None, false);
    assert_eq!(rig.restarts(), 1);
    assert!(rig.answer().is_some());
    assert_eq!(rig.host.count(&rig.host.latency_changed), 1);
    assert_eq!(rig.latency(), 100);
}

#[test]
fn a_render_that_ends_on_the_old_latency_asks_for_nothing() {
    let mut rig = Rig::new();
    rig.offline(true);
    rig.block(Some(100), false);
    rig.offline(false);
    // REAPER moves the setting back to where the edit cursor is with the first block.
    rig.block(Some(0), false);
    rig.block(None, false);
    assert_eq!(rig.restarts(), 0);
}

#[test]
fn playback_stays_processed_when_the_latency_changes() {
    let mut rig = Rig::new();
    let (out, lost) = rig.run(Duration::from_secs_f64(FRAMES as f64 / RATE), 0, 100);
    assert_eq!(lost, 0, "blocks of the playback went past the plugin");
    assert!(out == wanted(0, 0, 100), "the restart must not clear what the plugin holds");
    assert_eq!(rig.restarts(), 1, "the host was asked once");
    assert_eq!(rig.host.count(&rig.host.latency_changed), 1, "and learned the new latency");
    assert_eq!(rig.latency(), 100);
}

#[test]
fn a_late_latency_the_host_read_after_the_render_is_corrected() {
    let mut rig = Rig::new();
    rig.offline(true);
    rig.block(Some(100), false);
    rig.offline(false);
    // REAPER reads the latency here, before the first block moves the setting back.
    assert_eq!(rig.latency(), 100);
    rig.block(Some(0), false);
    assert_eq!(rig.restarts(), 1, "the host compensates for 100 samples, the plugin has none");
    assert!(rig.answer().is_some());
    assert_eq!(rig.host.count(&rig.host.latency_changed), 1);
    // A host that does not read it again is not asked for ever.
    rig.block(None, false);
    assert_eq!(rig.restarts(), 1);
}

#[test]
fn a_change_taken_back_before_the_host_answers_does_not_prepare_again() {
    let mut rig = Rig::new();
    let prepared = rig.prepared.load(Ordering::SeqCst);
    rig.block(Some(100), false);
    rig.block(Some(0), false);
    assert!(rig.answer().is_some());
    assert_eq!(rig.prepared.load(Ordering::SeqCst), prepared);
    assert_eq!(rig.host.count(&rig.host.latency_changed), 0, "the host has this latency already");
}

#[test]
fn every_other_activation_prepares_the_plugin() {
    let mut rig = Rig::new();
    let mut prepared = rig.prepared.load(Ordering::SeqCst);
    let mut check = |rig: &Rig, why: &str| {
        prepared += 1;
        assert_eq!(rig.prepared.load(Ordering::SeqCst), prepared, "{why}");
    };
    // The host's own restart.
    rig.deactivate();
    rig.activate(FRAMES as u32);
    check(&rig, "nobody asked for it");
    // The answer to a request, with another block size.
    rig.block(Some(100), false);
    assert_eq!(rig.restarts(), 1);
    rig.deactivate();
    rig.activate(2 * FRAMES as u32);
    check(&rig, "the block size changed");
    assert_eq!(rig.latency(), 100);
    // The host's own restart after an answered request.
    rig.deactivate();
    rig.activate(2 * FRAMES as u32);
    check(&rig, "the request was answered before");
}
