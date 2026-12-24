# Recipe: New plugin

Minimal exportable Gain plugin using `openplugin::prelude::*`, the three format export macros, and the conformance suite.

See [../modules/core-plugin.md](../modules/core-plugin.md), [../modules/targets.md](../modules/targets.md), and [../modules/testing.md](../modules/testing.md).

## 1. `Cargo.toml`

Build as `cdylib` (CLAP/LV2), `staticlib` (native VST3/AU/AAX shells), and `rlib` (tests/tools):

```toml
[lib]
crate-type = ["cdylib", "staticlib", "rlib"]

[dependencies]
openplugin = "1"

[dev-dependencies]
openplugin-testing = "1"
```

## 2. `src/lib.rs`

```rust
use openplugin::prelude::*;

static PARAMS: [ParamInfo; 1] = [
    ParamInfo::new("gain", "Gain", -24.0, 24.0, 0.0, Unit::Db).with_taper(Taper::Linear),
];

static INFO: PluginInfo = PluginInfo::new(
    "com.example.gain",
    "Gain",
    "Example",
    "1.0.0",
    Category::Utility,
    &PARAMS,
);

pub struct GainPlugin {
    gain_db: f32,
    linear: f32,
}

impl Default for GainPlugin {
    fn default() -> Self {
        Self { gain_db: 0.0, linear: 1.0 }
    }
}

impl Plugin for GainPlugin {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }

    fn state_is_parameters_only(&self) -> bool {
        true
    }

    fn note_ports(&self) -> NotePorts {
        NotePorts { input: false, output: false }
    }

    fn prepare(&mut self, _sample_rate: f32, _max_block: usize, _channels: usize) {
        self.linear = 10.0_f32.powf(self.gain_db / 20.0);
    }

    fn reset(&mut self) {}

    fn set_param(&mut self, id: &str, value: f32) -> bool {
        if id != "gain" {
            return false;
        }
        self.gain_db = PARAMS[0].clamp(value);
        self.linear = 10.0_f32.powf(self.gain_db / 20.0);
        true
    }

    fn param(&self, id: &str) -> Option<f32> {
        (id == "gain").then_some(self.gain_db)
    }

    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        for ch in io.iter_mut() {
            for s in &mut ch[..frames] {
                *s *= self.linear;
            }
        }
    }
}

export_clap!(GainPlugin);
export_lv2!(GainPlugin);
export_shell!(GainPlugin);

fn main() {
    assert!(clap_entry.init.is_some());
    assert!(!lv2_descriptor(0).is_null());
    assert!(unsafe { op_shell_abi_version() } > 0);

    let mut plugin = GainPlugin::default();
    plugin.prepare(48_000.0, 64, 2);
    assert!(plugin.set_param("gain", 6.0));
    let mut buffer = vec![vec![0.25_f32; 64], vec![0.25_f32; 64]];
    plugin.process(&mut ChannelsMut::new(&mut buffer), 64);
    assert!((buffer[0][0] - 0.25 * 10.0_f32.powf(6.0 / 20.0)).abs() < 1e-5);
}
```

## 3. `tests/conformance.rs`

`install_allocator!()` installs the counting global allocator so `Check::NoAlloc` runs instead of being skipped. Use `Options::quick()` for debug builds and `Default::default()` in release builds.

```rust
use openplugin::prelude::*;
use openplugin_testing::{conformance, Options};

# static PARAMS: [ParamInfo; 1] = [
#     ParamInfo::new("gain", "Gain", -24.0, 24.0, 0.0, Unit::Db).with_taper(Taper::Linear),
# ];
# static INFO: PluginInfo = PluginInfo::new(
#     "com.example.gain",
#     "Gain",
#     "Example",
#     "1.0.0",
#     Category::Utility,
#     &PARAMS,
# );
# struct GainPlugin { gain_db: f32, linear: f32 }
# impl Default for GainPlugin {
#     fn default() -> Self { Self { gain_db: 0.0, linear: 1.0 } }
# }
# impl Plugin for GainPlugin {
#     fn info(&self) -> &'static PluginInfo { &INFO }
#     fn state_is_parameters_only(&self) -> bool { true }
#     fn note_ports(&self) -> NotePorts { NotePorts { input: false, output: false } }
#     fn prepare(&mut self, _: f32, _: usize, _: usize) {}
#     fn reset(&mut self) {}
#     fn set_param(&mut self, id: &str, value: f32) -> bool {
#         if id != "gain" { return false; }
#         self.gain_db = PARAMS[0].clamp(value);
#         self.linear = 10.0_f32.powf(self.gain_db / 20.0);
#         true
#     }
#     fn param(&self, id: &str) -> Option<f32> { (id == "gain").then_some(self.gain_db) }
#     fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
#         for ch in io.iter_mut() { for s in &mut ch[..frames] { *s *= self.linear; } }
#     }
# }
openplugin_testing::install_allocator!();

// Mark this `#[test]` in `tests/conformance.rs`.
fn conforms() {
    conformance(GainPlugin::default, Options::quick()).assert_pass();
}

# fn main() { conforms(); }
```

## 4. Build bundles

```bash
./scripts/build_plugin.sh \
  --manifest-path path/to/Cargo.toml \
  --name "Gain" \
  --bundle-id com.example.gain \
  --manufacturer "Example" \
  --au-subtype Gain \
  --au-manufacturer Exmp \
  --formats clap,lv2,vst3,au,aax
```

Notes:
- Keep `note_ports()` returning `false`/`false` for audio effects; the default requests note input.
- Return `state_is_parameters_only() -> true` only when `save_state` always returns `None`.
- To add a GUI, pass `editor = make_editor` to each export macro and write one line. It shows every parameter, in one section per group ([add-editor.md](add-editor.md)):

```rust
# use openplugin::prelude::*;
# static PARAMS: [ParamInfo; 1] = [ParamInfo::new("gain", "Gain", -24.0, 24.0, 0.0, Unit::Db)];
# static INFO: PluginInfo = PluginInfo::new("com.example.gain", "Gain", "Example", "1.0.0", Category::Utility, &PARAMS);
pub fn make_editor(host: EditorHost) -> Option<Box<dyn Editor>> {
    openplugin::dri::panel::Panel::new(&INFO).open(host)
}
```
