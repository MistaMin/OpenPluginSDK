# `openplugin-standalone`: Standalone audio engine

## Purpose

`Player` owns one `openplugin_host::HostSession` and renders audio callbacks: interleaved `f32` output of any number of frames and device channels, optional interleaved `f32` input with its own channel count, and a MIDI input queue. `StandIn` is a headless device stand-in for tests. This crate opens no audio or MIDI device yet.

**Cargo feature:** crate `openplugin-standalone`; not a dependency of `openplugin-host` or the format entries.

## Example

```rust
use openplugin_core::{Category, Plugin, PluginInfo};
use openplugin_standalone::Player;

static INFO: PluginInfo = PluginInfo::new("com.example.thru", "Thru", "Example", "1.0.0", Category::Utility, &[]);

struct Thru;
impl Plugin for Thru {
    fn info(&self) -> &'static PluginInfo { &INFO }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool { false }
    fn param(&self, _: &str) -> Option<f32> { None }
    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        for channel in io { for sample in &mut channel[..frames] { *sample *= 0.5; } }
    }
}

let mut player = Player::new(Box::new(Thru), 48_000.0, 64).unwrap();
let mut midi = player.midi_handle().unwrap();
assert!(midi.send([0x90, 60, 100]));

let input = [1.0f32; 8]; // stereo interleaved: 4 frames
let mut output = [0.0f32; 8];
player.process(&mut output, 2, Some((&input, 2)));
assert_eq!(output[0], 0.5);
```

## Channel rule

Plugin channel `n` goes to device channel `n`. A mono plugin plays on the first two device channels. Further device channels are silent. Missing input channels are silence.

## Key methods

- **Player:** `new(plugin, sample_rate, max_block)`, `midi_handle()`, `process(output, output_channels, input)`.
- **MIDI:** `MidiHandle::send([u8; 3]) -> bool` and `MidiHandle::dropped() -> u64`. A full queue refuses the message and counts it.
- **Stand-in:** `StandIn::new(seed, max_callback)` and `StandIn::run(...)` call the player with callback sizes that vary by the seed, collect the output, and run a hook before and after each callback.

## Pitfalls

- **Build off the audio thread:** `Player::new` allocates and prepares the plugin. `Player::process` allocates nothing, takes no lock and catches plugin panics.
- **Callback size:** `process` cuts any callback into blocks of at most the prepared largest block. A 0-frame callback does nothing; a 1-frame callback works.
- **Non-finite samples:** a plugin panic or a refused block writes silence; a non-finite output sample becomes `0.0`.
- **MIDI queue:** one producer handle; `midi_handle()` returns `None` after the first call. Messages are delivered at offset 0 before the next block.
- **Transport:** stopped with no tempo. There is no play button yet.

## API

<!-- BEGIN:GENERATED api -->
### Crate root (`openplugin_standalone`)

- `Player` (struct) — The standalone audio callback: one plugin, its scratch buffers and the MIDI queue
- `MidiHandle` (struct) — The sending end of the MIDI queue
- `StandIn` (struct) — A headless device stand-in for tests
<!-- END:GENERATED -->
