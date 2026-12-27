use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use quote::ToTokens;
use syn::{
    Attribute, File, ImplItem, Item, ItemMacro, ItemMod, Meta, TraitItem, UseTree, Visibility,
};

const BEGIN_API: &str = "<!-- BEGIN:GENERATED api -->";
const BEGIN_INDEX: &str = "<!-- BEGIN:GENERATED index -->";
const END_MARK: &str = "<!-- END:GENERATED -->";

const INDEX_TOKEN_BUDGET: usize = 1500;
const MODULE_TOKEN_BUDGET: usize = 3000;
/// The one page a small model reads to add a GUI.
const ADD_EDITOR_TOKEN_BUDGET: usize = 1500;
const MAX_DOC_CHARS: usize = 100;

const ALL_CRATES: &[&str] = &[
    "openplugin",
    "openplugin-core",
    "openplugin-dsp",
    "openplugin-dri",
    "openplugin-targets",
    "openplugin-host",
    "openplugin-device",
    "openplugin-testing",
    "openplugin-port",
];

struct PageSpec {
    page: &'static str,
    crate_dir: &'static str,
    summary: &'static str,
    include_root: bool,
    modules: &'static [&'static str],
    include_all_pub_mods: bool,
    extract_macro_exports: bool,
}

const PAGES: &[PageSpec] = &[
    PageSpec {
        page: "core-plugin",
        crate_dir: "openplugin-core",
        summary: "Plugin trait, descriptors, layouts, identity, state, session data, presets, foreign state",
        include_root: true,
        modules: &[
            "layout",
            "identity",
            "state",
            "session_data",
            "preset",
            "foreign_state",
            "build",
        ],
        include_all_pub_mods: false,
        extract_macro_exports: false,
    },
    PageSpec {
        page: "core-rt-midi",
        crate_dir: "openplugin-core",
        summary: "Plane/seqlock/SPSC/worker, smoothers, channels, MIDI/MPE/expression, ARA",
        include_root: false,
        modules: &[
            "plane",
            "seqlock",
            "spsc",
            "worker",
            "smooth",
            "ramp",
            "channels",
            "denormal",
            "midi",
            "mpe",
            "expression",
            "notify",
            "ara",
        ],
        include_all_pub_mods: false,
        extract_macro_exports: false,
    },
    PageSpec {
        page: "core-editor",
        crate_dir: "openplugin-core",
        summary: "Editor trait, EditorHost, damage, accessibility, gestures, keys",
        include_root: false,
        modules: &["editor"],
        include_all_pub_mods: false,
        extract_macro_exports: false,
    },
    PageSpec {
        page: "dsp-base-util",
        crate_dir: "openplugin-dsp",
        summary: "Rate, gain/pan/M-S, PCM, dither, bypass, delay, windows, SIMD, surround",
        include_root: false,
        modules: &[
            "rate",
            "utility",
            "bass_mono",
            "musical",
            "pitch",
            "pcm",
            "dither",
            "bypass",
            "delta",
            "gain_comp",
            "delay",
            "windows",
            "window",
            "noise",
            "simd",
            "downmix",
            "surround_adapter",
        ],
        include_all_pub_mods: false,
        extract_macro_exports: false,
    },
    PageSpec {
        page: "dsp-filters",
        crate_dir: "openplugin-dsp",
        summary: "Biquad, SVF, matched EQ, Butterworth, crossover, FIR, resample, oversample",
        include_root: false,
        modules: &[
            "biquad",
            "svf",
            "matched",
            "filters",
            "crossover",
            "linear_phase",
            "iir_halfband",
            "resample",
            "fir_design",
            "fir_phase",
            "halfband_min",
            "oversampling",
        ],
        include_all_pub_mods: false,
        extract_macro_exports: false,
    },
    PageSpec {
        page: "dsp-dynamics",
        crate_dir: "openplugin-dsp",
        summary: "Envelopes, compressor/gate, limiter, clipper, de-esser, dyn EQ, multiband",
        include_root: false,
        modules: &[
            "envelope",
            "gain_computer",
            "upward",
            "limiter",
            "true_peak",
            "clipper",
            "transient",
            "deesser",
            "dynamic_eq",
            "multiband",
            "dynamics",
        ],
        include_all_pub_mods: false,
        extract_macro_exports: false,
    },
    PageSpec {
        page: "dsp-metering",
        crate_dir: "openplugin-dsp",
        summary: "True-peak, peak/RMS/VU, PPM, K-meter, scope, BS.1770/R128 loudness",
        include_root: false,
        modules: &["true_peak_meter", "meter", "ppm", "kmeter", "overs", "weighting", "scope", "loudness"],
        include_all_pub_mods: false,
        extract_macro_exports: false,
    },
    PageSpec {
        page: "dsp-time-reverb",
        crate_dir: "openplugin-dsp",
        summary: "Mod delay, LFO, chorus/flanger/phaser, ER, FDN, plate, convolution",
        include_root: false,
        modules: &[
            "interp",
            "moddelay",
            "lfo",
            "chorus",
            "flanger",
            "phaser",
            "delay_pitch",
            "early",
            "fdn",
            "plate",
            "convolve",
            "partitioned",
        ],
        include_all_pub_mods: false,
        extract_macro_exports: false,
    },
    PageSpec {
        page: "dsp-spectral",
        crate_dir: "openplugin-dsp",
        summary: "STFT/OLA, spectrum, spectral repair, declick/dehum/depop/dereverb/WPE, vocoder, pitch",
        include_root: false,
        modules: &[
            "stft",
            "spectrum",
            "spectral_repair",
            "declick",
            "dehum",
            "depop",
            "dereverb",
            "reverb_time",
            "wpe",
            "vocoder",
            "pitch_detect",
        ],
        include_all_pub_mods: false,
        extract_macro_exports: false,
    },
    PageSpec {
        page: "dsp-synth",
        crate_dir: "openplugin-dsp",
        summary: "ADSR/AHDSR, PolyBLEP, wavetables, voice allocation and glide",
        include_root: false,
        modules: &["adsr", "blosc", "wavetable", "voice", "voice_alloc", "oscillator"],
        include_all_pub_mods: false,
        extract_macro_exports: false,
    },
    PageSpec {
        page: "dsp-analog-phys-neural",
        crate_dir: "openplugin-dsp",
        summary: "ADAA, saturation, ladder/Korg35, WDF, tape, pluck/waveguide/modal, neural",
        include_root: false,
        modules: &[
            "adaa",
            "harmonics",
            "saturation",
            "ladder",
            "korg35",
            "wdf",
            "tape",
            "pluck",
            "waveguide",
            "modal",
            "neural",
            "phys_common",
        ],
        include_all_pub_mods: false,
        extract_macro_exports: false,
    },
    PageSpec {
        page: "dri",
        crate_dir: "openplugin-dri",
        summary: "Panel, GUI checker, SceneCanvas, controls, DesignEditor, Cocoa/Win32/X11 views",
        include_root: true,
        modules: &[
            "canvas",
            "check",
            "controls",
            "design_editor",
            "hit",
            "panel",
            "render",
            "styles",
            "cocoa",
            "win32",
            "x11",
        ],
        include_all_pub_mods: false,
        extract_macro_exports: false,
    },
    PageSpec {
        page: "targets",
        crate_dir: "openplugin-targets",
        summary: "export_clap!, export_lv2!, export_shell!, export_ara!, LV2 TTL generation",
        include_root: true,
        modules: &["lv2"],
        include_all_pub_mods: false,
        extract_macro_exports: true,
    },
    PageSpec {
        page: "host",
        crate_dir: "openplugin-host",
        summary: "In-process HostSession, parameter plane, gated state, rendering",
        include_root: true,
        modules: &[],
        include_all_pub_mods: false,
        extract_macro_exports: false,
    },
    PageSpec {
        page: "device",
        crate_dir: "openplugin-device",
        summary: "Audio devices: list, play, record",
        include_root: true,
        modules: &[],
        include_all_pub_mods: false,
        extract_macro_exports: false,
    },
    PageSpec {
        page: "testing",
        crate_dir: "openplugin-testing",
        summary: "Conformance suite, allocation check, RNG, benchmarks",
        include_root: true,
        modules: &["alloc", "bench", "rng"],
        include_all_pub_mods: false,
        extract_macro_exports: true,
    },
    PageSpec {
        page: "port",
        crate_dir: "openplugin-port",
        summary: "Plugin scanner, state capture, null-tester, and project scaffolder",
        include_root: true,
        modules: &[],
        include_all_pub_mods: true,
        extract_macro_exports: false,
    },
];

/// Extra hand-curated module pages listed in docs/INDEX.md.
const EXTRA_INDEX_PAGES: &[(&str, &str)] = &[
    ("dri-scene", "Hand-curated GoodLookin DRI scene, controls, and text API"),
];

#[derive(Clone, Debug)]
struct ItemEntry {
    name: String,
    kind: ItemKind,
    doc: String,
    tags: Vec<String>,
    deprecated: bool,
    hidden: bool,
    required_methods: Vec<String>,
    provided_methods: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ItemKind {
    Struct,
    Enum,
    Trait,
    Fn,
    Type,
    Const,
    Static,
    Macro,
    Mod,
}

impl ItemKind {
    fn short(self) -> &'static str {
        match self {
            ItemKind::Struct => "struct",
            ItemKind::Enum => "enum",
            ItemKind::Trait => "trait",
            ItemKind::Fn => "fn",
            ItemKind::Type => "type",
            ItemKind::Const => "const",
            ItemKind::Static => "static",
            ItemKind::Macro => "macro",
            ItemKind::Mod => "mod",
        }
    }
}

#[derive(Default)]
struct ModInfo {
    doc: String,
    tags: Vec<String>,
    hidden: bool,
    deprecated: bool,
    is_pub: bool,
    items: Vec<ItemEntry>,
}

struct CrateIndex {
    name: String,
    root_items: Vec<ItemEntry>,
    /// Modules keyed by top-level module name (e.g. `biquad`, `layout`, `editor`).
    modules: BTreeMap<String, ModInfo>,
    /// `#[macro_export]` macros discovered across all modules (including hidden ones).
    macro_exports: Vec<ItemEntry>,
    /// Re-exports from crate root: (exported_name -> (source_mod, source_name, attrs_info)).
    root_reexports: Vec<Reexport>,
    /// Inline module declarations that had `#[doc(hidden)]` or `#[cfg(test)]` skipped.
    has_missing_docs_lint: bool,
    has_module_header: bool,
}

#[derive(Clone, Debug)]
struct Reexport {
    source_mod: String,
    source_name: String,
    exported_name: String,
    hidden: bool,
    deprecated: bool,
    tags: Vec<String>,
    skip: bool,
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let cmd = args.get(1).map(String::as_str).unwrap_or("help");
    let mut only: Option<String> = None;
    let mut i = 2;
    while i < args.len() {
        if args[i] == "--only" {
            if let Some(p) = args.get(i + 1) {
                only = Some(p.clone());
                i += 2;
                continue;
            }
            eprintln!("error: --only requires a page name");
            std::process::exit(2);
        }
        eprintln!("error: unknown argument: {}", args[i]);
        std::process::exit(2);
    }

    let root = workspace_root();
    match cmd {
        "generate" => {
            if let Err(e) = run_generate(&root, only.as_deref()) {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        }
        "check" => {
            if let Err(e) = run_check(&root, only.as_deref()) {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        }
        _ => {
            eprintln!("usage: op-docgen <generate|check> [--only <page>]");
            std::process::exit(2);
        }
    }
}

fn workspace_root() -> PathBuf {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .expect("tools/docgen must live two levels under workspace root")
        .to_path_buf()
}

fn token_estimate(text: &str) -> usize {
    text.chars().count().div_ceil(4)
}

fn run_generate(root: &Path, only: Option<&str>) -> Result<(), String> {
    let crates = load_all_crates(root)?;
    let mut generated_any = false;
    for spec in PAGES {
        if let Some(filter) = only {
            if spec.page != filter {
                continue;
            }
        }
        let ci = crates
            .get(spec.crate_dir)
            .ok_or_else(|| format!("missing crate {}", spec.crate_dir))?;
        let block = render_page_block(spec, ci);
        let md_path = root.join("docs/modules").join(format!("{}.md", spec.page));
        update_marked_file(&md_path, BEGIN_API, &block)?;
        let full = fs::read_to_string(&md_path)
            .map_err(|e| format!("read {}: {e}", md_path.display()))?;
        println!(
            "generated docs/modules/{}.md (~{}t)",
            spec.page,
            token_estimate(&full)
        );
        generated_any = true;
    }
    if let Some(filter) = only {
        if !generated_any {
            return Err(format!("unknown page: {filter}"));
        }
    } else {
        let index_block = render_index_block(root)?;
        let index_path = root.join("docs/INDEX.md");
        update_marked_file(&index_path, BEGIN_INDEX, &index_block)?;
        let full = fs::read_to_string(&index_path)
            .map_err(|e| format!("read {}: {e}", index_path.display()))?;
        println!("generated docs/INDEX.md (~{}t)", token_estimate(&full));
    }
    Ok(())
}

fn run_check(root: &Path, only: Option<&str>) -> Result<(), String> {
    let crates = load_all_crates(root)?;
    let mut errors: Vec<String> = Vec::new();
    let mut checked_any = false;

    // 1. Check crate headers & #![deny(missing_docs)]
    for &c in ALL_CRATES {
        let ci = crates
            .get(c)
            .ok_or_else(|| format!("missing crate index for {c}"))?;
        if !ci.has_missing_docs_lint {
            errors.push(format!("{c}/src/lib.rs is missing #![deny(missing_docs)]"));
        }
        if !ci.has_module_header {
            errors.push(format!(
                "{c}/src/lib.rs is missing top //! Module: header block"
            ));
        }
    }

    // 2. Check generated module pages drift + token budget
    for spec in PAGES {
        if let Some(filter) = only {
            if spec.page != filter {
                continue;
            }
        }
        checked_any = true;
        let ci = crates
            .get(spec.crate_dir)
            .ok_or_else(|| format!("missing crate {}", spec.crate_dir))?;
        let expected = render_page_block(spec, ci);
        let md_path = root.join("docs/modules").join(format!("{}.md", spec.page));
        let full = fs::read_to_string(&md_path)
            .map_err(|e| format!("read {}: {e}", md_path.display()))?;
        match extract_marked_block(&full, BEGIN_API) {
            Some(actual) => {
                if actual.trim() != expected.trim() {
                    errors.push(format!(
                        "docs/modules/{}.md generated block is out of date (run `cargo run -p op-docgen -- generate`)",
                        spec.page
                    ));
                }
            }
            None => errors.push(format!(
                "docs/modules/{}.md is missing {BEGIN_API} / {END_MARK} markers",
                spec.page
            )),
        }
        let tokens = token_estimate(&full);
        if tokens > MODULE_TOKEN_BUDGET {
            errors.push(format!(
                "docs/modules/{}.md exceeds budget: ~{tokens}t > {MODULE_TOKEN_BUDGET}t",
                spec.page
            ));
        }
    }

    if let Some(filter) = only {
        if !checked_any {
            return Err(format!("unknown page: {filter}"));
        }
    } else {
        // Also check hand-curated module pages' budgets
        for &(page, _) in EXTRA_INDEX_PAGES {
            let md_path = root.join("docs/modules").join(format!("{page}.md"));
            let full = fs::read_to_string(&md_path)
                .map_err(|e| format!("read {}: {e}", md_path.display()))?;
            let tokens = token_estimate(&full);
            if tokens > MODULE_TOKEN_BUDGET {
                errors.push(format!(
                    "docs/modules/{page}.md exceeds budget: ~{tokens}t > {MODULE_TOKEN_BUDGET}t"
                ));
            }
        }

        // 3. Check docs/INDEX.md drift + budget
        let index_path = root.join("docs/INDEX.md");
        let index_full = fs::read_to_string(&index_path)
            .map_err(|e| format!("read {}: {e}", index_path.display()))?;
        let expected_index = render_index_block(root)?;
        match extract_marked_block(&index_full, BEGIN_INDEX) {
            Some(actual) => {
                if actual.trim() != expected_index.trim() {
                    errors.push(
                        "docs/INDEX.md generated table is out of date (run `cargo run -p op-docgen -- generate`)"
                            .to_string(),
                    );
                }
            }
            None => errors.push(format!(
                "docs/INDEX.md is missing {BEGIN_INDEX} / {END_MARK} markers"
            )),
        }
        let index_tokens = token_estimate(&index_full);
        if index_tokens > INDEX_TOKEN_BUDGET {
            errors.push(format!(
                "docs/INDEX.md exceeds budget: ~{index_tokens}t > {INDEX_TOKEN_BUDGET}t"
            ));
        }

        let recipe = fs::read_to_string(root.join("docs/recipes/add-editor.md")).unwrap_or_default();
        let recipe_tokens = token_estimate(&recipe);
        if recipe_tokens > ADD_EDITOR_TOKEN_BUDGET {
            errors.push(format!(
                "docs/recipes/add-editor.md exceeds budget: ~{recipe_tokens}t > {ADD_EDITOR_TOKEN_BUDGET}t"
            ));
        }

        // 4. Completeness check across mapped crates
        check_completeness(&crates, &mut errors);

        // 5. Link check
        check_links(root, &mut errors);
    }

    if errors.is_empty() {
        println!("op-docgen check: OK");
        Ok(())
    } else {
        for e in &errors {
            eprintln!("FAIL: {e}");
        }
        Err(format!("{} check failure(s)", errors.len()))
    }
}

fn check_completeness(crates: &BTreeMap<String, CrateIndex>, errors: &mut Vec<String>) {
    // Map crate -> set of mapped module names + whether root is mapped + macro_exports mapped
    let mut mapped_mods: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    let mut mapped_all_mods: BTreeSet<&str> = BTreeSet::new();
    let mut mapped_root: BTreeSet<&str> = BTreeSet::new();
    let mut mapped_macros: BTreeSet<&str> = BTreeSet::new();

    for spec in PAGES {
        if spec.include_root {
            mapped_root.insert(spec.crate_dir);
        }
        if spec.include_all_pub_mods {
            mapped_all_mods.insert(spec.crate_dir);
        }
        if spec.extract_macro_exports {
            mapped_macros.insert(spec.crate_dir);
        }
        for &m in spec.modules {
            mapped_mods.entry(spec.crate_dir).or_default().insert(m);
        }
    }

    for (crate_name, ci) in crates {
        if crate_name == "openplugin" {
            continue;
        }
        if !ci.root_items.is_empty() && !mapped_root.contains(crate_name.as_str()) {
            let unmapped: Vec<&str> = ci
                .root_items
                .iter()
                .filter(|it| !it.hidden && !it.deprecated)
                .map(|it| it.name.as_str())
                .collect();
            if !unmapped.is_empty() {
                errors.push(format!(
                    "{crate_name} has unmapped root pub item(s): {}",
                    unmapped.join(", ")
                ));
            }
        }
        if !mapped_all_mods.contains(crate_name.as_str()) {
            let mset = mapped_mods.get(crate_name.as_str());
            for (mod_name, info) in &ci.modules {
                if !info.is_pub || info.hidden || info.deprecated {
                    continue;
                }
                let is_mapped = mset.is_some_and(|s| s.contains(mod_name.as_str()));
                if !is_mapped {
                    errors.push(format!(
                        "{crate_name}::{mod_name} is a visible pub module not mapped to any docs/modules/*.md page"
                    ));
                }
            }
        }
        // Check root re-exports from private modules (like openplugin-dsp::phys_common)
        for rx in &ci.root_reexports {
            if rx.skip || rx.hidden || rx.deprecated {
                continue;
            }
            if rx.source_mod == "crate" || rx.source_mod == "self" {
                continue;
            }
            if let Some(mi) = ci.modules.get(&rx.source_mod) {
                if !mi.is_pub {
                    let covered_as_root = mapped_root.contains(crate_name.as_str());
                    let covered_as_mod = mapped_mods
                        .get(crate_name.as_str())
                        .is_some_and(|s| s.contains(rx.source_mod.as_str()));
                    if !covered_as_root && !covered_as_mod {
                        errors.push(format!(
                            "{crate_name}::{} (re-exported from private module `{}`) is not mapped",
                            rx.exported_name, rx.source_mod
                        ));
                    }
                }
            }
        }
        if !ci.macro_exports.is_empty() && !mapped_macros.contains(crate_name.as_str()) {
            let names: Vec<&str> = ci
                .macro_exports
                .iter()
                .filter(|m| !m.hidden && !m.deprecated)
                .map(|m| m.name.as_str())
                .collect();
            if !names.is_empty() {
                errors.push(format!(
                    "{crate_name} has unmapped #[macro_export] macro(s): {}",
                    names.join(", ")
                ));
            }
        }
    }
}

fn check_links(root: &Path, errors: &mut Vec<String>) {
    let mut files = vec![root.join("AGENTS.md"), root.join("docs/INDEX.md")];
    for dir in ["docs/modules", "docs/recipes"] {
        let p = root.join(dir);
        if let Ok(entries) = fs::read_dir(&p) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().is_some_and(|e| e == "md") {
                    files.push(path);
                }
            }
        }
    }
    files.sort();
    for file in files {
        let Ok(text) = fs::read_to_string(&file) else {
            errors.push(format!("cannot read {}", file.display()));
            continue;
        };
        let parent = file.parent().unwrap_or(root);
        let rel = file.strip_prefix(root).unwrap_or(&file);
        for target in extract_markdown_links(&text) {
            if target.starts_with("http://")
                || target.starts_with("https://")
                || target.starts_with('#')
                || target.starts_with("mailto:")
            {
                continue;
            }
            let file_part = target.split('#').next().unwrap_or("");
            if file_part.is_empty() {
                continue;
            }
            if !parent.join(file_part).exists() {
                errors.push(format!(
                    "{}: broken link `{target}`",
                    rel.display()
                ));
            }
        }
    }
}

fn extract_markdown_links(text: &str) -> Vec<String> {
    let mut links = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    let mut in_fence = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
            i += line.len() + 1;
            continue;
        }
        if !in_fence {
            let mut pos = 0;
            while let Some(open) = line[pos..].find("](") {
                let start = pos + open + 2;
                if let Some(close) = line[start..].find(')') {
                    let target = line[start..start + close].trim();
                    if !target.is_empty() && !target.contains(' ') {
                        links.push(target.to_string());
                    }
                    pos = start + close + 1;
                } else {
                    break;
                }
            }
        }
        i += line.len() + 1;
        let _ = (bytes, i);
    }
    links
}

fn update_marked_file(path: &Path, begin: &str, new_block: &str) -> Result<(), String> {
    let content = fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let Some(b_idx) = content.find(begin) else {
        return Err(format!("{} missing {begin}", path.display()));
    };
    let after_begin = b_idx + begin.len();
    let Some(e_rel) = content[after_begin..].find(END_MARK) else {
        return Err(format!("{} missing {END_MARK}", path.display()));
    };
    let e_idx = after_begin + e_rel;
    let mut out = String::with_capacity(content.len() + new_block.len());
    out.push_str(&content[..after_begin]);
    out.push('\n');
    out.push_str(new_block.trim_end());
    out.push('\n');
    out.push_str(&content[e_idx..]);
    fs::write(path, out).map_err(|e| format!("write {}: {e}", path.display()))
}

fn extract_marked_block<'a>(content: &'a str, begin: &str) -> Option<&'a str> {
    let b_idx = content.find(begin)?;
    let after_begin = b_idx + begin.len();
    let e_rel = content[after_begin..].find(END_MARK)?;
    Some(&content[after_begin..after_begin + e_rel])
}

fn render_index_block(root: &Path) -> Result<String, String> {
    let mut out = String::new();
    out.push_str("| Module page | Covers | Tokens |\n");
    out.push_str("|---|---|---:|\n");
    for spec in PAGES {
        let p = root.join("docs/modules").join(format!("{}.md", spec.page));
        let text = fs::read_to_string(&p).map_err(|e| format!("read {}: {e}", p.display()))?;
        let tokens = token_estimate(&text);
        out.push_str(&format!(
            "| [{}](modules/{}.md) | {} | ~{tokens}t |\n",
            spec.page, spec.page, spec.summary
        ));
    }
    for &(page, summary) in EXTRA_INDEX_PAGES {
        let p = root.join("docs/modules").join(format!("{page}.md"));
        let text = fs::read_to_string(&p).map_err(|e| format!("read {}: {e}", p.display()))?;
        let tokens = token_estimate(&text);
        out.push_str(&format!(
            "| [{page}](modules/{page}.md) | {summary} | ~{tokens}t |\n"
        ));
    }
    Ok(out)
}

fn render_page_block(spec: &PageSpec, ci: &CrateIndex) -> String {
    let mut out = String::new();
    let mut deprecated: Vec<String> = Vec::new();
    let mut root_consts: Vec<String> = Vec::new();

    if spec.extract_macro_exports && !ci.macro_exports.is_empty() {
        out.push_str("### Export macros\n\n");
        for m in &ci.macro_exports {
            if m.hidden {
                continue;
            }
            if m.deprecated {
                deprecated.push(format!("`{}!`", m.name));
                continue;
            }
            out.push_str(&format_item_line(m, true));
        }
        out.push('\n');
    }

    if spec.include_root && !ci.root_items.is_empty() {
        out.push_str(&format!("### Crate root (`{}`)\n\n", ci.name.replace('-', "_")));
        for it in &ci.root_items {
            if it.hidden {
                continue;
            }
            if it.deprecated {
                deprecated.push(format!("`{}`", it.name));
                continue;
            }
            if it.kind == ItemKind::Const {
                root_consts.push(format!("`{}`", it.name));
                continue;
            }
            out.push_str(&format_item_line(it, false));
        }
        if !root_consts.is_empty() {
            out.push_str(&format!("- Constants: {}\n", root_consts.join(", ")));
        }
        out.push('\n');
    }

    let mod_names: Vec<String> = if spec.include_all_pub_mods {
        ci.modules
            .iter()
            .filter(|(_, m)| m.is_pub && !m.hidden)
            .map(|(k, _)| k.clone())
            .collect()
    } else {
        spec.modules.iter().map(|s| (*s).to_string()).collect()
    };

    for mname in mod_names {
        let Some(mi) = ci.modules.get(&mname) else {
            continue;
        };
        if mi.hidden {
            continue;
        }
        if mi.deprecated {
            deprecated.push(format!("`{mname}`"));
            continue;
        }
        // For private modules (e.g. `phys_common`), only emit the items actually re-exported at root.
        let items_to_show: Vec<&ItemEntry> = if mi.is_pub {
            mi.items.iter().filter(|it| !it.hidden).collect()
        } else {
            let exported_names: BTreeSet<&str> = ci
                .root_reexports
                .iter()
                .filter(|rx| !rx.skip && !rx.hidden && rx.source_mod == mname)
                .map(|rx| rx.source_name.as_str())
                .collect();
            mi.items
                .iter()
                .filter(|it| !it.hidden && exported_names.contains(it.name.as_str()))
                .collect()
        };

        if items_to_show.is_empty() {
            continue;
        }

        let tag_str = format_tags(&mi.tags);
        if mi.is_pub {
            out.push_str(&format!("### `{mname}`{tag_str}\n"));
        } else {
            out.push_str(&format!("### root re-exports (`{mname}`){tag_str}\n"));
        }
        if !mi.doc.is_empty() {
            out.push_str(&format!("{}\n", mi.doc));
        }
        out.push('\n');

        let mut consts: Vec<String> = Vec::new();
        let mut fns: Vec<String> = Vec::new();
        let mut other_types: Vec<&ItemEntry> = Vec::new();
        let mut mod_items: Vec<&ItemEntry> = Vec::new();

        for it in items_to_show {
            if it.deprecated {
                deprecated.push(format!("`{mname}::{}`", it.name));
                continue;
            }
            match it.kind {
                ItemKind::Const => consts.push(format!("`{}`", it.name)),
                ItemKind::Fn => fns.push(format_compact_fn(it)),
                ItemKind::Mod => mod_items.push(it),
                _ => other_types.push(it),
            }
        }

        for it in other_types {
            out.push_str(&format_item_line(it, false));
        }
        for it in mod_items {
            out.push_str(&format_item_line(it, false));
        }
        if !fns.is_empty() {
            out.push_str(&format!("- Functions: {}\n", fns.join(", ")));
        }
        if !consts.is_empty() {
            out.push_str(&format!("- Constants: {}\n", consts.join(", ")));
        }
        out.push('\n');
    }

    if !deprecated.is_empty() {
        out.push_str(&format!(
            "Deprecated (kept for 1.x): {}\n",
            deprecated.join(", ")
        ));
    }

    out.trim_end().to_string()
}

fn format_compact_fn(it: &ItemEntry) -> String {
    let tags = format_tags(&it.tags);
    format!("`{}`{tags}", it.name)
}

fn format_tags(tags: &[String]) -> String {
    if tags.is_empty() {
        String::new()
    } else {
        format!(" {}", tags.iter().map(|t| format!("[{t}]")).collect::<Vec<_>>().join(" "))
    }
}

fn format_item_line(it: &ItemEntry, is_macro_bang: bool) -> String {
    let suffix = if is_macro_bang { "!" } else { "" };
    let tags = format_tags(&it.tags);
    let mut line = if it.doc.is_empty() {
        format!("- `{}{suffix}` ({}){tags}\n", it.name, it.kind.short())
    } else {
        format!(
            "- `{}{suffix}` ({}){tags} — {}\n",
            it.name,
            it.kind.short(),
            it.doc
        )
    };
    if it.kind == ItemKind::Trait && (!it.required_methods.is_empty() || !it.provided_methods.is_empty()) {
        if !it.required_methods.is_empty() {
            line.push_str(&format!(
                "  - Required: {}\n",
                it.required_methods
                    .iter()
                    .map(|m| format!("`{m}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if !it.provided_methods.is_empty() {
            line.push_str(&format!(
                "  - Provided: {}\n",
                it.provided_methods
                    .iter()
                    .map(|m| format!("`{m}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
    line
}

fn load_all_crates(root: &Path) -> Result<BTreeMap<String, CrateIndex>, String> {
    let mut map = BTreeMap::new();
    for &c in ALL_CRATES {
        let idx = parse_crate(root, c)?;
        map.insert(c.to_string(), idx);
    }
    Ok(map)
}

fn parse_crate(root: &Path, crate_dir: &str) -> Result<CrateIndex, String> {
    let src_dir = root.join("crates").join(crate_dir).join("src");
    let lib_rs = src_dir.join("lib.rs");
    let source = fs::read_to_string(&lib_rs).map_err(|e| format!("read {}: {e}", lib_rs.display()))?;
    let has_module_header = source.starts_with("//! Module:")
        || source.lines().take(5).any(|l| l.starts_with("//! Module:"));
    let file: File = syn::parse_file(&source).map_err(|e| format!("parse {}: {e}", lib_rs.display()))?;

    let has_missing_docs_lint = file.attrs.iter().any(|attr| {
        if attr.path().is_ident("deny") || attr.path().is_ident("forbid") {
            attr.meta.to_token_stream().to_string().contains("missing_docs")
        } else {
            false
        }
    });

    let mut idx = CrateIndex {
        name: crate_dir.to_string(),
        root_items: Vec::new(),
        modules: BTreeMap::new(),
        macro_exports: Vec::new(),
        root_reexports: Vec::new(),
        has_missing_docs_lint,
        has_module_header,
    };

    let mut seen_mod_names: BTreeSet<String> = BTreeSet::new();

    for item in &file.items {
        match item {
            Item::Mod(m) => {
                let name = m.ident.to_string();
                let info = inspect_attrs(&m.attrs);
                if info.skip {
                    continue;
                }
                // Handle cfg-gated duplicate module declarations (e.g. openplugin-port's `au`).
                if seen_mod_names.contains(&name) {
                    continue;
                }
                let is_pub = is_public(&m.vis);
                let mod_path = resolve_mod_file(&src_dir, m);

                let mut minfo = ModInfo {
                    doc: info.doc,
                    tags: info.tags,
                    hidden: info.hidden,
                    deprecated: info.deprecated,
                    is_pub,
                    items: Vec::new(),
                };

                if let Some((_, inline_items)) = &m.content {
                    collect_module_items(
                        &src_dir,
                        inline_items,
                        &mut minfo,
                        &mut idx.macro_exports,
                        true,
                    )?;
                } else if let Some(path) = mod_path {
                    if let Ok(mod_src) = fs::read_to_string(&path) {
                        if let Ok(mod_file) = syn::parse_file(&mod_src) {
                            if minfo.doc.is_empty() {
                                minfo.doc = extract_first_doc_sentence(&mod_file.attrs);
                            }
                            let mod_dir = path.parent().unwrap_or(&src_dir).to_path_buf();
                            let mod_base_dir = if path.file_name().is_some_and(|n| n == "mod.rs") {
                                mod_dir.clone()
                            } else {
                                mod_dir.join(&name)
                            };
                            collect_module_items(
                                &mod_base_dir,
                                &mod_file.items,
                                &mut minfo,
                                &mut idx.macro_exports,
                                false,
                            )?;
                            // Special handling for `simd.rs` macro-generated ISA modules.
                            if crate_dir == "openplugin-dsp" && name == "simd" {
                                add_simd_macro_mods(&mod_file.items, &mut minfo);
                            }
                        }
                    }
                }
                seen_mod_names.insert(name.clone());
                idx.modules.insert(name, minfo);
            }
            Item::Use(u) => {
                if !is_public(&u.vis) {
                    continue;
                }
                let info = inspect_attrs(&u.attrs);
                if info.skip {
                    continue;
                }
                flatten_use_tree(&u.tree, Vec::new(), &info, &mut idx.root_reexports);
            }
            Item::Macro(m) => {
                if let Some(entry) = parse_macro_export(m) {
                    idx.macro_exports.push(entry);
                }
            }
            other => {
                if let Some(entry) = parse_pub_item(other) {
                    if !entry.hidden {
                        idx.root_items.push(entry);
                    }
                }
            }
        }
    }

    // Pull items re-exported into crate root from PRIVATE modules into `root_items`
    // (handles Wave 1 splitting `openplugin-core/src/lib.rs` into private submodules).
    let mut existing_root: BTreeSet<String> = idx.root_items.iter().map(|i| i.name.clone()).collect();
    let reexports = idx.root_reexports.clone();
    for rx in reexports {
        if rx.skip || rx.hidden {
            continue;
        }
        let Some(mi) = idx.modules.get(&rx.source_mod) else {
            continue;
        };
        if mi.is_pub {
            continue;
        }
        // Only merge into `root_items` if the private module isn't explicitly mapped as its own module.
        let explicitly_mapped = PAGES.iter().any(|p| {
            p.crate_dir == crate_dir && p.modules.iter().any(|&m| m == rx.source_mod)
        });
        if explicitly_mapped {
            continue;
        }
        if let Some(found) = mi.items.iter().find(|it| it.name == rx.source_name) {
            if !existing_root.contains(&rx.exported_name) {
                let mut cloned = found.clone();
                cloned.name = rx.exported_name.clone();
                if rx.deprecated {
                    cloned.deprecated = true;
                }
                for t in rx.tags {
                    if !cloned.tags.contains(&t) {
                        cloned.tags.push(t);
                    }
                }
                existing_root.insert(cloned.name.clone());
                idx.root_items.push(cloned);
            }
        }
    }

    Ok(idx)
}

fn add_simd_macro_mods(items: &[Item], minfo: &mut ModInfo) {
    let existing: BTreeSet<String> = minfo.items.iter().map(|i| i.name.clone()).collect();
    for item in items {
        if let Item::Macro(m) = item {
            if m.mac.path.is_ident("isa_module") {
                let tokens = m.mac.tokens.to_string();
                if let Some(name) = tokens.split(',').next().map(str::trim) {
                    if !name.is_empty() && !existing.contains(name) {
                        let tag = match name {
                            "neon" => vec!["aarch64".to_string()],
                            "sse2" | "avx" => vec!["x86_64".to_string()],
                            _ => Vec::new(),
                        };
                        minfo.items.push(ItemEntry {
                            name: name.to_string(),
                            kind: ItemKind::Mod,
                            doc: format!("SIMD kernels ({name})"),
                            tags: tag,
                            deprecated: false,
                            hidden: false,
                            required_methods: Vec::new(),
                            provided_methods: Vec::new(),
                        });
                    }
                }
            }
        }
    }
}

fn collect_module_items(
    sub_dir: &Path,
    items: &[Item],
    minfo: &mut ModInfo,
    macro_exports: &mut Vec<ItemEntry>,
    _inline: bool,
) -> Result<(), String> {
    let mut priv_mods: BTreeMap<String, Vec<ItemEntry>> = BTreeMap::new();
    let mut mod_reexports: Vec<Reexport> = Vec::new();
    for item in items {
        match item {
            Item::Macro(m) => {
                if let Some(entry) = parse_macro_export(m) {
                    macro_exports.push(entry);
                }
            }
            Item::Use(u) => {
                if !is_public(&u.vis) {
                    continue;
                }
                let uinfo = inspect_attrs(&u.attrs);
                if uinfo.skip || uinfo.hidden {
                    continue;
                }
                flatten_use_tree(&u.tree, Vec::new(), &uinfo, &mut mod_reexports);
            }
            Item::Mod(sub) => {
                let sinfo = inspect_attrs(&sub.attrs);
                if sinfo.skip || sinfo.hidden {
                    continue;
                }
                let sname = sub.ident.to_string();
                if is_public(&sub.vis) {
                    let mut doc = sinfo.doc;
                    if doc.is_empty() {
                        if let Some(p) = resolve_mod_file(sub_dir, sub) {
                            if let Ok(s) = fs::read_to_string(&p) {
                                if let Ok(f) = syn::parse_file(&s) {
                                    doc = extract_first_doc_sentence(&f.attrs);
                                }
                            }
                        }
                    }
                    minfo.items.push(ItemEntry {
                        name: sname,
                        kind: ItemKind::Mod,
                        doc,
                        tags: sinfo.tags,
                        deprecated: sinfo.deprecated,
                        hidden: false,
                        required_methods: Vec::new(),
                        provided_methods: Vec::new(),
                    });
                } else {
                    // Collect items from private submodules so `pub use sub::Item;` stays documented.
                    let mut sub_info = ModInfo::default();
                    if let Some((_, inline_items)) = &sub.content {
                        collect_module_items(sub_dir, inline_items, &mut sub_info, macro_exports, true)?;
                    } else if let Some(p) = resolve_mod_file(sub_dir, sub) {
                        if let Ok(s) = fs::read_to_string(&p) {
                            if let Ok(f) = syn::parse_file(&s) {
                                let nested_dir = if p.file_name().is_some_and(|n| n == "mod.rs") {
                                    p.parent().unwrap_or(sub_dir).to_path_buf()
                                } else {
                                    p.parent().unwrap_or(sub_dir).join(&sname)
                                };
                                collect_module_items(&nested_dir, &f.items, &mut sub_info, macro_exports, false)?;
                            }
                        }
                    }
                    priv_mods.insert(sname, sub_info.items);
                }
            }
            Item::Impl(imp) => {
                let _ = imp.items.iter().filter(|ii| matches!(ii, ImplItem::Fn(_))).count();
            }
            other => {
                if let Some(entry) = parse_pub_item(other) {
                    minfo.items.push(entry);
                }
            }
        }
    }
    let mut existing: BTreeSet<String> = minfo.items.iter().map(|i| i.name.clone()).collect();
    for rx in mod_reexports {
        if rx.skip || rx.hidden {
            continue;
        }
        let Some(sub_items) = priv_mods.get(&rx.source_mod) else {
            continue;
        };
        if let Some(found) = sub_items.iter().find(|it| it.name == rx.source_name && !it.hidden) {
            if !existing.contains(&rx.exported_name) {
                let mut cloned = found.clone();
                cloned.name = rx.exported_name.clone();
                if rx.deprecated {
                    cloned.deprecated = true;
                }
                for t in rx.tags {
                    if !cloned.tags.contains(&t) {
                        cloned.tags.push(t);
                    }
                }
                existing.insert(cloned.name.clone());
                minfo.items.push(cloned);
            }
        }
    }
    Ok(())
}

fn resolve_mod_file(parent_dir: &Path, m: &ItemMod) -> Option<PathBuf> {
    for attr in &m.attrs {
        if attr.path().is_ident("path") {
            if let Meta::NameValue(nv) = &attr.meta {
                if let syn::Expr::Lit(expr_lit) = &nv.value {
                    if let syn::Lit::Str(s) = &expr_lit.lit {
                        let p = parent_dir.join(s.value());
                        if p.exists() {
                            return Some(p);
                        }
                    }
                }
            }
        }
    }
    let name = m.ident.to_string();
    let direct = parent_dir.join(format!("{name}.rs"));
    if direct.exists() {
        return Some(direct);
    }
    let nested = parent_dir.join(&name).join("mod.rs");
    if nested.exists() {
        return Some(nested);
    }
    None
}

fn parse_macro_export(m: &ItemMacro) -> Option<ItemEntry> {
    let is_exported = m.attrs.iter().any(|a| a.path().is_ident("macro_export"));
    if !is_exported {
        return None;
    }
    let ident = m.ident.as_ref()?;
    let info = inspect_attrs(&m.attrs);
    if info.skip {
        return None;
    }
    Some(ItemEntry {
        name: ident.to_string(),
        kind: ItemKind::Macro,
        doc: info.doc,
        tags: info.tags,
        deprecated: info.deprecated,
        hidden: info.hidden,
        required_methods: Vec::new(),
        provided_methods: Vec::new(),
    })
}

fn parse_pub_item(item: &Item) -> Option<ItemEntry> {
    let (vis, name, kind, attrs, req, prov) = match item {
        Item::Struct(s) => (&s.vis, s.ident.to_string(), ItemKind::Struct, &s.attrs, vec![], vec![]),
        Item::Enum(e) => (&e.vis, e.ident.to_string(), ItemKind::Enum, &e.attrs, vec![], vec![]),
        Item::Trait(t) => {
            let mut req = Vec::new();
            let mut prov = Vec::new();
            for ti in &t.items {
                if let TraitItem::Fn(f) = ti {
                    if f.default.is_some() {
                        prov.push(f.sig.ident.to_string());
                    } else {
                        req.push(f.sig.ident.to_string());
                    }
                }
            }
            (&t.vis, t.ident.to_string(), ItemKind::Trait, &t.attrs, req, prov)
        }
        Item::Fn(f) => (&f.vis, f.sig.ident.to_string(), ItemKind::Fn, &f.attrs, vec![], vec![]),
        Item::Type(t) => (&t.vis, t.ident.to_string(), ItemKind::Type, &t.attrs, vec![], vec![]),
        Item::Const(c) => (&c.vis, c.ident.to_string(), ItemKind::Const, &c.attrs, vec![], vec![]),
        Item::Static(s) => (&s.vis, s.ident.to_string(), ItemKind::Static, &s.attrs, vec![], vec![]),
        _ => return None,
    };
    if !is_public(vis) {
        return None;
    }
    let info = inspect_attrs(attrs);
    if info.skip {
        return None;
    }
    Some(ItemEntry {
        name,
        kind,
        doc: info.doc,
        tags: info.tags,
        deprecated: info.deprecated,
        hidden: info.hidden,
        required_methods: req,
        provided_methods: prov,
    })
}

fn is_public(vis: &Visibility) -> bool {
    matches!(vis, Visibility::Public(_))
}

struct AttrInfo {
    doc: String,
    tags: Vec<String>,
    hidden: bool,
    deprecated: bool,
    skip: bool,
}

fn inspect_attrs(attrs: &[Attribute]) -> AttrInfo {
    let mut hidden = false;
    let mut deprecated = false;
    let mut skip = false;
    let mut tags = Vec::new();

    for attr in attrs {
        if attr.path().is_ident("doc") {
            let s = attr.meta.to_token_stream().to_string();
            if s.contains("hidden") && !s.contains('=') {
                hidden = true;
            }
        } else if attr.path().is_ident("deprecated") {
            deprecated = true;
        } else if attr.path().is_ident("cfg") {
            let raw = attr.meta.to_token_stream().to_string();
            let compact = raw.replace(' ', "");
            if compact == "cfg(test)" || compact.contains("feature=\"automation\"") {
                skip = true;
            } else if compact.contains("target_os=\"macos\"") {
                push_unique(&mut tags, "macos");
            } else if compact.contains("target_os=\"linux\"") {
                push_unique(&mut tags, "linux");
            } else if compact.contains("windows") && !compact.contains("not(") {
                push_unique(&mut tags, "windows");
            } else if let Some(rest) = compact.split("feature=\"").nth(1) {
                if let Some(feat) = rest.split('"').next() {
                    push_unique(&mut tags, &format!("feature: {feat}"));
                }
            }
        }
    }

    let doc = extract_first_doc_sentence(attrs);
    AttrInfo {
        doc,
        tags,
        hidden,
        deprecated,
        skip,
    }
}

fn push_unique(v: &mut Vec<String>, s: &str) {
    if !v.iter().any(|x| x == s) {
        v.push(s.to_string());
    }
}

fn extract_first_doc_sentence(attrs: &[Attribute]) -> String {
    let mut raw = String::new();
    for attr in attrs {
        if attr.path().is_ident("doc") {
            if let Meta::NameValue(nv) = &attr.meta {
                if let syn::Expr::Lit(expr_lit) = &nv.value {
                    if let syn::Lit::Str(s) = &expr_lit.lit {
                        let line = s.value();
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            if !raw.is_empty() {
                                break;
                            }
                            continue;
                        }
                        if trimmed.starts_with("```") {
                            break;
                        }
                        if !raw.is_empty() {
                            raw.push(' ');
                        }
                        raw.push_str(trimmed);
                    }
                }
            }
        }
    }
    first_sentence(&raw)
}

fn first_sentence(text: &str) -> String {
    let normalized: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() {
        return String::new();
    }
    let mut end = normalized.len();
    let chars: Vec<(usize, char)> = normalized.char_indices().collect();
    for i in 0..chars.len() {
        let (idx, ch) = chars[i];
        if ch == '.' || ch == '!' || ch == '?' {
            let next_is_space_or_end = i + 1 == chars.len() || chars[i + 1].1 == ' ';
            if next_is_space_or_end {
                end = idx + ch.len_utf8();
                break;
            }
        }
    }
    let sentence = normalized[..end].trim().trim_end_matches('.');
    // Strip markdown doc links like `[`Foo`]` -> `` `Foo` `` and `[Foo](...)` -> `Foo`.
    let cleaned = strip_md_links(sentence);
    truncate_chars(&cleaned, MAX_DOC_CHARS)
}

fn strip_md_links(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(open) = rest.find('[') {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 1..];
        if let Some(close) = after_open.find(']') {
            let label = &after_open[..close];
            let after_close = &after_open[close + 1..];
            if after_close.starts_with('(') {
                if let Some(paren_end) = after_close.find(')') {
                    out.push_str(label);
                    rest = &after_close[paren_end + 1..];
                    continue;
                }
            }
            out.push_str(label);
            rest = after_close;
        } else {
            out.push('[');
            rest = after_open;
        }
    }
    out.push_str(rest);
    out
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    if let Some(sp) = out.rfind(' ') {
        if sp > max / 2 {
            out.truncate(sp);
        }
    }
    out.push('…');
    out
}

fn flatten_use_tree(tree: &UseTree, prefix: Vec<String>, info: &AttrInfo, out: &mut Vec<Reexport>) {
    match tree {
        UseTree::Path(p) => {
            let mut next = prefix;
            next.push(p.ident.to_string());
            flatten_use_tree(&p.tree, next, info, out);
        }
        UseTree::Name(n) => {
            let name = n.ident.to_string();
            let source_mod = prefix.first().cloned().unwrap_or_default();
            out.push(Reexport {
                source_mod,
                source_name: name.clone(),
                exported_name: name,
                hidden: info.hidden,
                deprecated: info.deprecated,
                tags: info.tags.clone(),
                skip: info.skip,
            });
        }
        UseTree::Rename(r) => {
            let source_mod = prefix.first().cloned().unwrap_or_default();
            out.push(Reexport {
                source_mod,
                source_name: r.ident.to_string(),
                exported_name: r.rename.to_string(),
                hidden: info.hidden,
                deprecated: info.deprecated,
                tags: info.tags.clone(),
                skip: info.skip,
            });
        }
        UseTree::Group(g) => {
            for item in &g.items {
                flatten_use_tree(item, prefix.clone(), info, out);
            }
        }
        UseTree::Glob(_) => {}
    }
}
