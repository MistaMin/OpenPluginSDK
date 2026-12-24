//! Task recipes from `docs/recipes`, compiled as doc tests.
//!
//! Each recipe is attached to one module below under `#[cfg(doctest)]` so
//! `cargo test --doc -p example-recipes` compiles and runs every Rust snippet.
//!
//! ```text
//! cargo test -p example-recipes
//! cargo test --doc -p example-recipes
//! ```

macro_rules! recipes {
    ($($module:ident => $file:literal),+ $(,)?) => {
        $(
            #[cfg(doctest)]
            #[doc = include_str!(concat!("../../../docs/recipes/", $file))]
            pub mod $module {}
        )+

        /// Every recipe: its file name in `docs/recipes` and its markdown text.
        pub const RECIPES: &[(&str, &str)] = &[
            $(($file, include_str!(concat!("../../../docs/recipes/", $file)))),+
        ];
    };
}

recipes! {
    new_plugin => "new-plugin.md",
    add_editor => "add-editor.md",
    custom_editor => "custom-editor.md",
    dsp_eq_comp => "dsp-eq-comp.md",
    state_and_presets => "state-and-presets.md",
    midi_and_mpe => "midi-and-mpe.md",
    conformance_and_build => "conformance-and-build.md",
}

/// Returns the info strings of fenced code blocks in `markdown`.
pub fn fenced_blocks(markdown: &str) -> Vec<&str> {
    let mut blocks = Vec::new();
    let mut inside = false;
    for line in markdown.lines() {
        if let Some(info) = line.trim_start().strip_prefix("```") {
            if !inside {
                blocks.push(info.trim());
            }
            inside = !inside;
        }
    }
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::path::Path;

    #[test]
    fn every_recipe_file_is_listed_in_lib() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/recipes");
        let on_disk: BTreeSet<String> = std::fs::read_dir(&dir)
            .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".md"))
            .collect();
        let listed: BTreeSet<String> = RECIPES.iter().map(|(f, _)| (*f).to_string()).collect();
        assert_eq!(on_disk, listed, "docs/recipes and recipes! in lib.rs differ");
    }

    #[test]
    fn index_links_every_recipe() {
        let index_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/INDEX.md");
        let index = std::fs::read_to_string(&index_path).unwrap();
        for (file, _) in RECIPES {
            assert!(
                index.contains(&format!("(recipes/{file})")),
                "docs/INDEX.md does not link recipes/{file}"
            );
        }
    }

    #[test]
    fn no_bare_or_unchecked_rust_fences() {
        for (file, text) in RECIPES {
            for info in fenced_blocks(text) {
                assert!(!info.is_empty(), "{file}: bare ``` fence is compiled as Rust; use ```rust, ```toml, ```bash, or ```text");
                assert!(
                    !info.contains("ignore") && !info.contains("no_run"),
                    "{file}: unchecked Rust fence ```{info}"
                );
            }
        }
    }
}
