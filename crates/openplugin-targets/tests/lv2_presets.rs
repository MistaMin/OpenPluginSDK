//! LV2 factory presets in `manifest.ttl` per the LV2 presets extension: `pset:Preset`,
//! `rdfs:label`, `lv2:appliesTo`, `lv2:port` with `lv2:symbol` and clamped `pset:value`.
//! With no presets the TTL bytes are unchanged.

use openplugin_core::{Category, ParamInfo, Plugin, PluginInfo, Unit};
use openplugin_targets::lv2::{manifest_ttl, symbol};

struct LvBank;

static PARAMS: [ParamInfo; 3] = [
    ParamInfo::new("gain", "Gain", -24.0, 24.0, 0.0, Unit::Db),
    ParamInfo::new("mode", "Mode", 0.0, 2.0, 1.0, Unit::Choice),
    ParamInfo::new("amount", "Amount", 0.0, 1.0, 0.5, Unit::None),
];
static INFO: PluginInfo = PluginInfo::new("test.lv2.presets", "LV2 Bank", "Tests", "1", Category::Utility, &PARAMS);

impl Plugin for LvBank {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        true
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn process(&mut self, _: &mut [&mut [f32]], _: usize) {}
    fn save_state(&mut self) -> Option<Vec<u8>> {
        None
    }
    fn load_state(&mut self, _: &[u8]) -> bool {
        false
    }
    fn preset_count(&self) -> usize {
        4
    }
    fn preset_name(&self, index: usize) -> &'static str {
        match index {
            0 => "Soft",
            1 => "Loud \"Max\"",
            2 => "Short",
            3 => "Clamped",
            _ => "",
        }
    }
    fn preset_values(&self, index: usize) -> Option<&'static [f32]> {
        match index {
            0 => Some(&[-12.0, 0.0, 0.25]),
            1 => Some(&[9.0, 2.0, 1.0]),
            2 => Some(&[1.0]), // wrong length: omitted rather than half-applied by a host
            3 => Some(&[f32::NAN, 99.0, -3.0]),
            _ => None,
        }
    }
}

struct NonePreset;

impl Plugin for NonePreset {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        true
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn process(&mut self, _: &mut [&mut [f32]], _: usize) {}
    fn save_state(&mut self) -> Option<Vec<u8>> {
        None
    }
    fn load_state(&mut self, _: &[u8]) -> bool {
        false
    }
    fn preset_count(&self) -> usize {
        1
    }
    fn preset_name(&self, _: usize) -> &'static str {
        "Missing"
    }
    fn preset_values(&self, _: usize) -> Option<&'static [f32]> {
        None
    }
}

struct Plain;

static PLAIN_PARAMS: [ParamInfo; 2] = [ParamInfo::new("gain", "Gain", -12.0, 12.0, 0.0, Unit::Db), ParamInfo::new("mix", "Mix", 0.0, 1.0, 1.0, Unit::None)];
static PLAIN_INFO: PluginInfo = PluginInfo::new("test.lv2.plain", "Plain", "Tests", "1", Category::Utility, &PLAIN_PARAMS);

impl Plugin for Plain {
    fn info(&self) -> &'static PluginInfo {
        &PLAIN_INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        true
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn process(&mut self, _: &mut [&mut [f32]], _: usize) {}
    fn save_state(&mut self) -> Option<Vec<u8>> {
        None
    }
    fn load_state(&mut self, _: &[u8]) -> bool {
        false
    }
}

struct PresetBlock {
    label: String,
    applies_to: String,
    ports: Vec<(String, f32)>,
}

fn unquote(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next().unwrap() {
                'n' => out.push('\n'),
                '\\' => out.push('\\'),
                '"' => out.push('"'),
                other => out.push(other),
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn parse_presets(ttl: &str) -> Vec<PresetBlock> {
    let mut out = Vec::new();
    for chunk in ttl.split("\n\n").skip(1) {
        if !chunk.contains("a pset:Preset") {
            continue;
        }
        let after = chunk.split("rdfs:label \"").nth(1).unwrap();
        let mut raw = String::new();
        let mut esc = false;
        for c in after.chars() {
            if esc {
                raw.push('\\');
                raw.push(c);
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                break;
            } else {
                raw.push(c);
            }
        }
        let applies = chunk.split("lv2:appliesTo <").nth(1).unwrap().split('>').next().unwrap().to_string();
        let mut ports = Vec::new();
        for p in chunk.split("[ lv2:symbol \"").skip(1) {
            let sym = p.split('"').next().unwrap().to_string();
            let val = p.split("pset:value ").nth(1).unwrap().split(" ]").next().unwrap().parse::<f32>().unwrap();
            ports.push((sym, val));
        }
        out.push(PresetBlock { label: unquote(&raw), applies_to: applies, ports });
    }
    out
}

#[test]
fn presets_are_pset_presets_in_order_with_clamped_values() {
    let ttl = manifest_ttl(&LvBank, "liblvbank", false);
    assert!(ttl.contains("@prefix pset: <http://lv2plug.in/ns/ext/presets#> ."));
    assert!(!ttl.contains("Short"), "wrong-length preset is never published half-applied");
    assert!(!ttl.contains("NaN") && !ttl.contains("inf"), "non-finite never enters TTL");

    let blocks = parse_presets(&ttl);
    assert_eq!(blocks.len(), 3);
    assert_eq!(blocks[0].label, "Soft");
    assert_eq!(blocks[1].label, "Loud \"Max\"");
    assert_eq!(blocks[2].label, "Clamped");

    let uri = blocks[0].applies_to.clone();
    assert!(ttl.contains(&format!("<{uri}>\n    a lv2:Plugin")), "appliesTo is the plugin URI");
    for b in &blocks {
        assert_eq!(b.applies_to, uri);
        assert_eq!(b.ports.len(), 3, "every parameter port listed");
    }
    let want_syms: Vec<String> = PARAMS.iter().map(|p| symbol(p.id)).collect();
    assert_eq!(blocks[0].ports.iter().map(|(s, _)| s.clone()).collect::<Vec<_>>(), want_syms);
    assert_eq!(blocks[0].ports.iter().map(|(_, v)| *v).collect::<Vec<_>>(), vec![-12.0, 0.0, 0.25]);
    assert_eq!(blocks[1].ports.iter().map(|(_, v)| *v).collect::<Vec<_>>(), vec![9.0, 2.0, 1.0]);
    // Clamped: NaN -> default 0.0 for gain, 99 -> max 2.0 for mode, -3 -> min 0.0 for amount.
    assert_eq!(blocks[2].ports.iter().map(|(_, v)| *v).collect::<Vec<_>>(), vec![0.0, 2.0, 0.0]);

    // Preset subject order in the file is declaration order.
    let p0 = ttl.find("#preset_0>").unwrap();
    let p1 = ttl.find("#preset_1>").unwrap();
    assert!(p0 < p1);
    assert!(ttl.contains(&format!("<{uri}#preset_0>\n    a pset:Preset ;")));

    // Only `None` values: no presets at all in manifest -> same as no presets.
    let only_none = manifest_ttl(&NonePreset, "libnone", false);
    assert!(!only_none.contains("pset"));
    assert_eq!(only_none, manifest_ttl(&SameInfoNoPresets, "libnone", false), "only presets differ -> identical TTL");
}

struct SameInfoNoPresets;
impl Plugin for SameInfoNoPresets {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        true
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn process(&mut self, _: &mut [&mut [f32]], _: usize) {}
    fn save_state(&mut self) -> Option<Vec<u8>> {
        None
    }
    fn load_state(&mut self, _: &[u8]) -> bool {
        false
    }
}

#[test]
fn a_plugin_with_an_editor_keeps_its_presets() {
    let without = manifest_ttl(&LvBank, "liblvbank", false);
    let presets = &without[without.find("#preset_0>").expect("a first preset")..];
    assert!(manifest_ttl(&LvBank, "liblvbank", true).ends_with(presets));
}

#[test]
fn no_presets_manifest_bytes_are_unchanged() {
    for with_ui in [false, true] {
        let got = manifest_ttl(&Plain, "libplain", with_ui);
        assert!(!got.contains("pset") && !got.contains("Preset"));
        let ext = if cfg!(target_os = "macos") {
            "dylib"
        } else if cfg!(target_os = "windows") {
            "dll"
        } else {
            "so"
        };
        let prefix = "@prefix lv2:  <http://lv2plug.in/ns/lv2core#> .\n@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .\n@prefix ui:   <http://lv2plug.in/ns/extensions/ui#> .\n\n";
        // Linux lists its editor twice: plain and with control ports.
        let uis: &[(&str, &str)] = if cfg!(target_os = "macos") {
            &[("ui", "CocoaUI")]
        } else if cfg!(target_os = "windows") {
            &[("ui", "WindowsUI")]
        } else {
            &[("ui", "X11UI"), ("ui_ports", "X11UI")]
        };
        let mut want = format!("{prefix}<test.lv2.plain>\n    a lv2:Plugin ;\n    lv2:binary <libplain.{ext}> ;\n    rdfs:seeAlso <libplain.ttl> .\n");
        for (id, class) in uis.iter().filter(|_| with_ui) {
            want += &format!("\n<test.lv2.plain#{id}>\n    a ui:{class} ;\n    ui:binary <libplain.{ext}> ;\n    rdfs:seeAlso <libplain.ttl> .\n");
        }
        assert_eq!(got, want, "no-preset manifest.ttl differs from pre-preset bytes");
    }
}
