# Recipe: State and presets

Persist plugin state with OPCH/OPST snapshots, parse factory presets with `PresetBank`, pin parameter IDs so saved projects survive table changes, and load heavy assets off the audio thread.

See [../modules/core-plugin.md](../modules/core-plugin.md), [../modules/core-rt-midi.md](../modules/core-rt-midi.md), and [../VERSIONING.md](../VERSIONING.md).

## 1. Identity pinning, `OPCH` sessions, and factory presets

Pin numeric IDs with `ParamInfo::with_host_id` so CLAP, VST3, and Audio Unit do not depend on table order, and snapshots encode as id-keyed `OPST` v2 (`state_is_keyed`). Verify pins with `identity::check_pins`, wrap the `OPST` plane and opaque chunk with `encode_session` / `decode_session`, and parse embedded text presets at startup with `preset::parse` / `PresetBank::parse_all`.

```rust
use openplugin::core::identity::{check_pins, state_is_keyed};
use openplugin::core::preset::{self, PresetBank};
use openplugin::core::state::{decode_session, encode_session, restore_params};
use openplugin::prelude::*;

static PARAMS: [ParamInfo; 2] = [
    ParamInfo::new("gain", "Gain", -24.0, 24.0, 0.0, Unit::Db).with_host_id(10),
    ParamInfo::new("cutoff", "Cutoff", 20.0, 20_000.0, 1_000.0, Unit::Hz).with_host_id(20),
];
static INFO: PluginInfo =
    PluginInfo::new("com.example.filter", "Filter", "Example", "1.0.0", Category::Eq, &PARAMS);

#[derive(Default)]
struct Filter {
    gain: f32,
    cutoff: f32,
    chunk: Vec<u8>,
}

impl Plugin for Filter {
    fn info(&self) -> &'static PluginInfo { &INFO }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        match id {
            "gain" => self.gain = PARAMS[0].clamp(v),
            "cutoff" => self.cutoff = PARAMS[1].clamp(v),
            _ => return false,
        }
        true
    }
    fn param(&self, id: &str) -> Option<f32> {
        match id {
            "gain" => Some(self.gain),
            "cutoff" => Some(self.cutoff),
            _ => None,
        }
    }
    fn process(&mut self, _: &mut [&mut [f32]], _: usize) {}
    fn save_state(&mut self) -> Option<Vec<u8>> {
        Some(encode_session(&INFO, &[self.gain, self.cutoff], &self.chunk))
    }
    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some(session) = decode_session(&INFO, bytes) else { return false; };
        self.chunk = session.chunk;
        restore_params(self, &session.values)
    }
}

assert!(state_is_keyed(INFO.params));
assert_eq!(check_pins(&Filter::default()), []);

let mut src = Filter { gain: -3.0, cutoff: 4_000.0, chunk: b"ir-v1".to_vec() };
let saved = src.save_state().unwrap();

let mut dst = Filter::default();
assert!(dst.load_state(&saved));
assert_eq!((dst.gain, dst.cutoff, dst.chunk.as_slice()), (-3.0, 4_000.0, b"ir-v1".as_slice()));
assert!(!dst.load_state(&saved[..saved.len() - 1]));

let one = preset::parse(&INFO, "name = Warm\ncutoff = 8 kHz\n", "warm").unwrap();
assert_eq!(one.values, vec![0.0, 8_000.0]);

let (bank, errors) = PresetBank::parse_all(&INFO, &[("Bright.preset", "gain = 3 dB\ncutoff = 12 kHz")]);
assert!(errors.is_empty());
assert_eq!(bank.name(0), "Bright");
assert_eq!(bank.values(0), Some(&[3.0, 12_000.0][..]));
```

## 2. Load heavy assets off the audio thread

Impulse responses and lookup tables must not be allocated or dropped inside `process`. Use `openplugin::core::worker::loader`: submit work from the main thread, poll the `Slot` at the top of `process` (lock-free, no allocation, no drop), and drop `Slot` on the main thread when the plugin is destroyed.

```rust
use openplugin::core::worker::loader;
use std::time::Duration;

let (mut loader, mut slot) = loader::<Vec<f32>>(vec![0.0; 4], 4);
loader.submit(|| vec![1.0, 0.5, 0.25, 0.0]).unwrap(); // main thread
loader.wait_idle(Duration::from_secs(5));

if slot.poll() {
    // audio thread: swaps pointers and returns the old Vec to the worker to drop
    assert_eq!(slot.get(), &[1.0, 0.5, 0.25, 0.0]);
}
// Drop `slot` on the main thread when the plugin instance is destroyed.
```

## Common pitfalls

- **Chunk lifetime:** Hosts read `state_is_parameters_only` once at creation. If `save_state` ever returns `Some`, return `Some` even on a fresh instance before `prepare`.
- **Reordering unpinned tables:** Do not reorder or insert before existing parameters unless they carry pins.
- **Bounded queues:** `Loader::submit` returns `Err(QueueFull)` instead of blocking; keep the old value if `Slot::poll` returns `false`.
