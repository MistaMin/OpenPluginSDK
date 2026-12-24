//! Checks the audio-thread calls that [`conformance`](crate::conformance()) does not guard.

use std::panic::{catch_unwind, AssertUnwindSafe};

use openplugin_core::{Expression, NoteRef, ParamFlags, Plugin};

use crate::alloc;
use crate::conformance::panic_message;
use crate::rig::{Rig, NOTE};
use crate::rng::Rng;

const BLOCK: usize = 512;
const BLOCKS: usize = 32;
/// A drain that takes longer than this never ends.
const MAX_ENDS: usize = 4096;

/// The first fault of each method.
struct Calls(Vec<(&'static str, String)>);

impl Calls {
    fn fault(&mut self, name: &'static str, text: String) {
        if self.0.iter().all(|(known, _)| *known != name) {
            self.0.push((name, text));
        }
    }

    fn call<R>(&mut self, name: &'static str, f: impl FnOnce() -> R) -> Option<R> {
        let (result, counts) = alloc::measure(|| catch_unwind(AssertUnwindSafe(f)));
        match &result {
            Err(payload) => self.fault(name, format!("panicked: {}", panic_message(&**payload))),
            Ok(_) if counts.allocs + counts.frees > 0 => {
                self.fault(name, format!("made {} allocations and {} frees in one call", counts.allocs, counts.frees));
            }
            Ok(_) => {}
        }
        result.ok()
    }
}

/// Check that the calls a host makes around `process` on the audio thread make no allocation, no
/// free and no panic.
///
/// The `no_alloc` and `no_panic` checks of [`conformance`](crate::conformance()) cover `process`,
/// parameters, transport, notes and MIDI. This one covers the rest of what the CLAP, LV2, VST3,
/// Audio Unit and AAX shells call there: `latency`, `meters`, `bus_meters` and `tail` after every
/// block, `set_host_bypass`, `note_on_ref`, `note_off_ref`, `note_expression`,
/// `param_modulation`, `pull_note_end`, and the two 64-bit process calls.
///
/// Plays 32 blocks of 512 frames of noise at 48 kHz in the default layout, with every parameter
/// at a new random value in each fourth block. A call is made only when a host may make it:
/// notes with a note input, the expressions the plugin lists (or the three of MPE), modulation
/// of parameters flagged for it, 64-bit audio with [`Plugin::supports_f64`]. Each faulty method
/// gives one message, for its first fault.
///
/// Needs [`install_allocator!`](crate::install_allocator) in the test binary, and is an error
/// without it.
///
/// ```
/// # use example_editor::EditorGain as MyPlugin;
/// openplugin_testing::install_allocator!();
///
/// openplugin_testing::check_audio_calls(MyPlugin::default).unwrap();
/// ```
pub fn check_audio_calls<P: Plugin>(make: impl Fn() -> P) -> Result<(), Vec<String>> {
    if !alloc::is_installed() {
        return Err(vec![
            "the counting allocator is not in this binary: add `openplugin_testing::install_allocator!();` at the top level of the test file".to_string(),
        ]);
    }
    let mut rig = Rig::new(make(), 48_000.0, BLOCK);
    let params = rig.plugin.info().params;
    let notes = rig.plugin.note_ports().input;
    let listed = rig.plugin.note_expressions();
    let mpe = rig.plugin.mpe_input().is_some();
    let expressions: Vec<Expression> = (0..Expression::COUNT as i64)
        .filter_map(Expression::from_id)
        .filter(|&e| listed.contains(e) || (mpe && matches!(e, Expression::Tuning | Expression::Brightness | Expression::Pressure)))
        .collect();
    let mut rng = Rng::new(0x0BE0_5EED);
    let input = rig.noise(rng.next_u64(), BLOCK * BLOCKS);
    let mut calls = Calls(Vec::new());

    for block in 0..BLOCKS {
        let plugin = &mut rig.plugin;
        // A note sounds for two blocks, so its release and its end fall between the notes.
        let note = NOTE.with_id((block / 4) as i32);
        if block % 4 == 0 {
            for (index, _) in params.iter().enumerate().filter(|(_, p)| !p.flags.contains(ParamFlags::READ_ONLY)) {
                let value = params[index].from_normalized(rng.unit());
                calls.call("set_param_index", || plugin.set_param_index(index, value));
            }
            calls.call("set_host_bypass", || plugin.set_host_bypass(block % 8 == 4));
            if notes {
                calls.call("note_on_ref", || plugin.note_on_ref(0, note, 100));
                for &expression in &expressions {
                    let (low, high) = expression.range();
                    let value = rng.range(low, high);
                    calls.call("note_expression", || plugin.note_expression(0, note, expression, value));
                }
            }
            for (index, p) in params.iter().enumerate().filter(|(_, p)| p.flags.contains(ParamFlags::MODULATABLE)) {
                let amount = 0.25 * (p.max - p.min);
                calls.call("param_modulation", || plugin.param_modulation(0, index, NoteRef::ALL, amount));
                if notes && p.flags.contains(ParamFlags::POLY_MODULATION) {
                    calls.call("param_modulation", || plugin.param_modulation(0, index, note, amount));
                }
            }
        }
        if notes && block % 4 == 2 {
            calls.call("note_off_ref", || plugin.note_off_ref(0, note, 64));
        }
        rig.load(&input, block * BLOCK, BLOCK);
        calls.call("process", || rig.process(BLOCK));
        after_block(&mut calls, &mut rig.plugin);
    }

    if rig.plugin.supports_f64() {
        let mut io: Vec<Vec<f64>> = rig.io.iter().map(|c| c.iter().map(|&s| f64::from(s)).collect()).collect();
        let mut io: Vec<&mut [f64]> = io.iter_mut().map(Vec::as_mut_slice).collect();
        let side = vec![vec![0.0f64; BLOCK]; rig.layout.sidechain_channels()];
        let side: Vec<&[f64]> = side.iter().map(Vec::as_slice).collect();
        let side = rig.layout.sidechain.map(|_| side.as_slice());
        calls.call("process_f64", || rig.plugin.process_f64(&mut io, BLOCK));
        after_block(&mut calls, &mut rig.plugin);
        calls.call("process_buses_f64", || rig.plugin.process_buses_f64(&mut io, side, BLOCK));
        after_block(&mut calls, &mut rig.plugin);
    }
    if calls.0.is_empty() {
        return Ok(());
    }
    Err(calls.0.into_iter().map(|(name, text)| format!("{name} {text}")).collect())
}

/// What the shells ask after every block.
fn after_block<P: Plugin>(calls: &mut Calls, plugin: &mut P) {
    calls.call("latency", || plugin.latency());
    calls.call("meters", || plugin.meters());
    calls.call("bus_meters", || plugin.bus_meters());
    calls.call("tail", || plugin.tail());
    for _ in 0..MAX_ENDS {
        if calls.call("pull_note_end", || plugin.pull_note_end()).flatten().is_none() {
            return;
        }
    }
    calls.fault("pull_note_end", format!("never returned None in {MAX_ENDS} calls"));
}

#[cfg(test)]
mod tests {
    /// This test binary has no counting allocator.
    #[test]
    fn without_the_allocator_it_is_an_error() {
        let faults = super::check_audio_calls(example_editor::EditorGain::default).unwrap_err();
        assert!(faults.len() == 1 && faults[0].contains("install_allocator!"), "{faults:?}");
    }
}
