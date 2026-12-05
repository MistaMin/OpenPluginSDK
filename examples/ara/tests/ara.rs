//! The worked example against a simulated ARA host: the model is fed through
//! `openplugin::core::ara::entry` (what the format entries call), the plugin is
//! called as a format entry calls it. The native proofs (`native/ara`) run the
//! same plugin through the real VST3, Audio Unit and CLAP shells.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use example_ara::{decode_count, decode_peak, report, AraExample};
use openplugin::core::ara::entry::{self, Host, RegionFields, SourceFields};
use openplugin::core::ara::{DocumentKey, Role, SourceKey};
use openplugin::prelude::*;

const RATE: f64 = 48_000.0;
const BLOCK: usize = 256;

/// The host's audio: per source key, one channel. The test changes it as a
/// host whose user edits a source's samples.
struct Audio(Mutex<Vec<(u64, Vec<f32>)>>);

impl Host for Audio {
    fn read(&self, source: SourceKey, start: u64, out: &mut [&mut [f32]]) -> bool {
        let audio = self.0.lock().unwrap();
        let Some((_, data)) = audio.iter().find(|(k, _)| *k == source.0) else { return false };
        for channel in out.iter_mut() {
            let n = channel.len();
            channel.copy_from_slice(&data[start as usize..start as usize + n]);
        }
        true
    }
    fn data_changed(&self) {}
}

fn sine(amplitude: f32, hz: f32, frames: usize) -> Vec<f32> {
    (0..frames).map(|i| amplitude * (std::f32::consts::TAU * hz * i as f32 / RATE as f32).sin()).collect()
}

fn source(key: u64, id: &str, frames: usize) -> SourceFields {
    SourceFields { key, persistent_id: id.into(), sample_rate: RATE, sample_count: frames as u64, channels: 1, ..Default::default() }
}

fn region(key: u64, source: u64, song: f64, from: f64, length: f64, name: &str) -> RegionFields {
    RegionFields {
        key,
        source,
        sequence: 1,
        start_in_song: song,
        duration_in_song: length,
        start_in_source: from,
        duration_in_source: length,
        name: Some(name.into()),
        ..Default::default()
    }
}

/// `frames` samples of the left output from song sample `from`, playing.
fn render(plugin: &mut AraExample, from: i64, frames: usize) -> Vec<f32> {
    let mut out = Vec::with_capacity(frames);
    let mut position = from;
    while out.len() < frames {
        let n = BLOCK.min(frames - out.len());
        let (mut l, mut r) = (vec![0.5f32; n], vec![0.5f32; n]);
        let mut transport = Transport::default();
        transport.playing = true;
        transport.sample_pos = position;
        plugin.set_transport(&transport);
        plugin.process(&mut [&mut l, &mut r], n);
        assert_eq!(l, r, "a mono source plays on both channels");
        out.extend_from_slice(&l);
        position += n as i64;
    }
    out
}

/// What the plugin must play: each (song start, source start, length) of
/// `audio`, scaled by `gain`, silence elsewhere.
fn expected(frames: usize, plays: &[(&[f32], f64, f64, f64, f32)]) -> Vec<f32> {
    let mut out = vec![0.0f32; frames];
    for &(audio, song, from, length, gain) in plays {
        let s0 = (song * RATE).round() as usize;
        let s1 = ((song + length) * RATE).round() as usize;
        let f0 = (from * RATE).round() as usize;
        for (t, out) in out.iter_mut().enumerate().take(s1.min(frames)).skip(s0) {
            if let Some(x) = audio.get(t - s0 + f0) {
                *out += x * gain;
            }
        }
    }
    out
}

/// Renders until the output is `want` (the table reaches the audio thread
/// through the worker), or 10 seconds.
fn until_plays(plugin: &mut AraExample, frames: usize, want: &[f32]) {
    let start = Instant::now();
    loop {
        let got = render(plugin, 0, frames);
        let worst = got.iter().zip(want).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        if worst < 1e-6 {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "the plugin never played what it should (off by {worst})");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn analyses_each_source_once_and_plays_back_per_region() {
    let target = 10f32.powf(-6.0 / 20.0);
    let frames = 3 * RATE as usize;
    let a = sine(0.5, 440.0, RATE as usize);
    let b = sine(0.25, 660.0, RATE as usize);
    let peak = |x: &[f32]| x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    let (peak_a, peak_b) = (peak(&a), peak(&b));

    // A document with two sources and two regions; the instance plays both.
    let doc = DocumentKey(0xE1A0_0001);
    let host = Arc::new(Audio(Mutex::new(vec![(1, a.clone()), (2, b.clone())])));
    entry::open(doc, Some(host.clone()));
    entry::editing(doc, true);
    entry::source_set(doc, source(1, "take-a", a.len()));
    entry::source_set(doc, source(2, "take-b", b.len()));
    entry::region_set(doc, region(11, 1, 0.5, 0.25, 0.5, "R1"));
    entry::region_set(doc, region(12, 2, 2.0, 0.5, 0.25, "R2"));
    entry::editing(doc, false);
    entry::source_samples(doc, 1, true);
    entry::source_samples(doc, 2, true);
    let id = entry::link_new();
    entry::link_bind(id, doc, 7, 7);
    entry::link_assign(id, Role::PlaybackRenderer, &[11, 12], &[]);
    let mut plugin = AraExample::default();
    plugin.prepare(RATE as f32, BLOCK, 2);
    plugin.set_ara(entry::link(id).unwrap());
    until_plays(
        &mut plugin,
        frames,
        &expected(frames, &[(&a, 0.5, 0.25, 0.5, target / peak_a), (&b, 2.0, 0.5, 0.25, target / peak_b)]),
    );
    assert!(report().contains("measured=2 clips=2"), "{}", report());
    let data = entry::link(id).unwrap().document().unwrap();
    assert_eq!(data.source_data(SourceKey(1)).and_then(decode_peak), Some(peak_a), "the result is in the archive");
    assert_eq!(data.data().and_then(decode_count), Some(2));

    // A second instance on the same document analyses nothing again.
    let id2 = entry::link_new();
    entry::link_bind(id2, doc, 7, 6);
    entry::link_assign(id2, Role::EditorRenderer, &[], &[1]);
    let mut editor = AraExample::default();
    editor.prepare(RATE as f32, BLOCK, 2);
    editor.set_ara(entry::link(id2).unwrap());
    assert!(report().contains("measured=2 clips=2"), "{}", report());
    assert!(report().contains("link roles=-EV playback=- editor=R1,R2 view=- document=2"), "{}", report());
    // Not a playback renderer: it passes its input through.
    let start = Instant::now();
    loop {
        let (mut l, mut r) = ([0.5f32; 64], [0.5f32; 64]);
        editor.process(&mut [&mut l, &mut r], 64);
        if l == [0.5; 64] {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    // The host moves R1 and removes R2: the playback follows.
    entry::editing(doc, true);
    entry::region_set(doc, region(11, 1, 1.0, 0.25, 0.5, "R1"));
    entry::region_remove(doc, 12);
    entry::editing(doc, false);
    until_plays(&mut plugin, frames, &expected(frames, &[(&a, 1.0, 0.25, 0.5, target / peak_a)]));

    // The host changes take A's samples: the peak stored for them is old, so
    // they are measured again and the new peak replaces it.
    let a2 = sine(0.75, 550.0, RATE as usize);
    let peak_a2 = peak(&a2);
    host.0.lock().unwrap()[0].1 = a2.clone();
    entry::source_samples(doc, 1, true);
    until_plays(&mut plugin, frames, &expected(frames, &[(&a2, 1.0, 0.25, 0.5, target / peak_a2)]));
    assert!(report().contains("measured=3 "), "measured again: {}", report());
    let data = entry::link(id).unwrap().document().unwrap();
    assert_eq!(data.source_data(SourceKey(1)).and_then(decode_peak), Some(peak_a2), "the new result is in the archive");

    // The archive, then the session again with other audio under the same
    // persistent ID: the stored peak is used, nothing is measured.
    let archive = entry::store(doc, true, &[SourceKey(1), SourceKey(2)]).unwrap();
    let quieter = sine(0.125, 440.0, RATE as usize);
    let doc2 = DocumentKey(0xE1A0_0002);
    entry::open(doc2, Some(Arc::new(Audio(Mutex::new(vec![(21, quieter.clone())])))));
    entry::editing(doc2, true);
    entry::source_set(doc2, source(21, "take-a", quieter.len()));
    entry::region_set(doc2, region(31, 21, 0.0, 0.0, 1.0, "S1"));
    let mut map = |persistent: &str| (persistent == "take-a").then_some(SourceKey(21));
    assert!(entry::restore(doc2, true, &archive, &mut map));
    entry::editing(doc2, false);
    entry::source_samples(doc2, 21, true);
    let id3 = entry::link_new();
    entry::link_bind(id3, doc2, 7, 7);
    entry::link_assign(id3, Role::PlaybackRenderer, &[31], &[]);
    let mut reopened = AraExample::default();
    reopened.prepare(RATE as f32, BLOCK, 2);
    reopened.set_ara(entry::link(id3).unwrap());
    until_plays(&mut reopened, frames, &expected(frames, &[(&quieter, 0.0, 0.0, 1.0, target / peak_a2)]));
    assert!(report().contains("measured=3 "), "nothing measured again: {}", report());
    assert!(report().contains("link roles=PEV playback=S1 editor=- view=- document=3"), "{}", report());

    // Instances go: their links leave the report.
    drop((plugin, editor, reopened));
    for link in [id, id2, id3] {
        entry::link_free(link);
    }
    assert!(!report().contains("link "), "{}", report());
    entry::close(doc);
    entry::close(doc2);
}
