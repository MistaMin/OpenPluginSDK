# Recipe: Conformance testing and builds

Run host-behaviour conformance checks, allocation detection, and micro-benchmarks with `openplugin-testing`, then package and validate every plugin format.

See [../modules/testing.md](../modules/testing.md), [../TESTING_PLUGINS.md](../TESTING_PLUGINS.md), and [../BUILD.md](../BUILD.md).

## Dependencies

Add `openplugin-testing` under `[dev-dependencies]` (or enable `features = ["testing"]` on `openplugin`). Nothing from it ships in the plugin binary.

```toml
[dev-dependencies]
openplugin-testing = "0.3"
```

## Conformance and benchmark smoke test

`openplugin_testing::install_allocator!()` installs the counting `#[global_allocator]` required by `Check::NoAlloc`. A Rust binary allows only one global allocator, so place it once at crate root in your test binary (or omit it if your binary already defines one, in which case `Check::NoAlloc` is reported as skipped).

```rust
use openplugin::prelude::{Category, ParamInfo, Plugin, PluginInfo, Unit};
use openplugin_testing::bench::{bench, BenchOptions};
use openplugin_testing::{conformance, Options};

openplugin_testing::install_allocator!();

static PARAMS: [ParamInfo; 1] =
    [ParamInfo::new("gain", "Gain", -24.0, 24.0, 0.0, Unit::Db)];
static INFO: PluginInfo =
    PluginInfo::new("com.example.gain", "Gain", "Example", "1.0.0", Category::Utility, &PARAMS);

#[derive(Default)]
struct Gain {
    db: f32,
}

impl Plugin for Gain {
    fn info(&self) -> &'static PluginInfo { &INFO }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}

    fn set_param(&mut self, id: &str, value: f32) -> bool {
        if id != "gain" {
            return false;
        }
        self.db = PARAMS[0].clamp(value);
        true
    }

    fn param(&self, id: &str) -> Option<f32> {
        (id == "gain").then_some(self.db)
    }

    fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
        let g = 10f32.powf(self.db / 20.0);
        for ch in io {
            for s in &mut ch[..frames] {
                *s *= g;
            }
        }
    }
}

fn main() {
    let opts = Options {
        sample_rates: vec![48_000.0],
        block_sizes: vec![64],
        ..Options::quick()
    };
    conformance(Gain::default, opts).assert_pass();

    let bench_opts = BenchOptions {
        sample_rates: vec![48_000.0],
        block_sizes: vec![64],
        channel_counts: Some(vec![2]),
        warmup_blocks: 4,
        iterations: 16,
        ..BenchOptions::quick()
    };
    let report = bench(Gain::default, &bench_opts);
    assert!(!report.cases.is_empty());
}
```

Use `Options::default()` with `--release` for the full rate and block-size sweep. `Check::Locks` is always reported as skipped; use a sanitizer or profiler to detect mutex contention on the audio thread.

## Build and validate

Run the test suite, build multi-format bundles into `dist/`, and run the format validators:

```bash
# 1. Run conformance and unit tests
cargo test --release

# 2. Build CLAP, LV2, VST3, AU and AAX bundles (add --archs universal for arm64 + x86_64)
scripts/build_plugin.sh \
  --manifest-path Cargo.toml \
  --name "Example Gain" --bundle-id com.example.gain --manufacturer Example \
  --au-subtype ExGn --au-manufacturer OpGd \
  --ttl-bin lv2_ttl --editor --tail \
  --vst3-sdk /path/to/vst3sdk --au-sdk /path/to/AudioUnitSDK --aax-sdk /path/to/aax-sdk \
  --out dist --work-dir build/openplugin

# 3. Validate CLAP
clap-validator validate "dist/Example Gain.clap"

# 4. Validate Audio Unit (after installing into ~/Library/Audio/Plug-Ins/Components)
auval -strict -v aufx ExGn OpGd

# 5. Validate VST3 and Audio Unit with pluginval
pluginval --strictness-level 10 --skip-gui-tests --validate "dist/Example Gain.vst3"
pluginval --strictness-level 10 --skip-gui-tests --validate ~/Library/Audio/Plug-Ins/Components/Example\ Gain.component

# 6. Validate LV2 (run inside the .lv2 bundle so TTL paths resolve)
(cd dist/Example_Gain.lv2 && lv2_validate manifest.ttl Example_Gain.ttl)
```
