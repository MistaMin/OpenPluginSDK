//! The licence texts that go along with a plugin's release, and a check of the licences.
//!
//! MIT, BSD and Apache ask that their text is shipped with the program, and a plugin contains
//! dozens of crates. [`collect`] asks cargo which ones, starting at the plugin and following its
//! normal dependencies on macOS, Windows and Linux, and gives back one text with all of their licences.
//! It fails when a crate has a licence that is not on the list, or no text. See "Licences" in
//! `docs/BUILD.md`. This is a tool, not legal advice.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Deserialize;

/// The licences that pass without `allow`.
///
/// ```
/// assert!(openplugin_port::licenses::ALLOWED.contains(&"MIT"));
/// ```
pub const ALLOWED: [&str; 10] = ["MIT", "Apache-2.0", "BSD-2-Clause", "BSD-3-Clause", "ISC", "Zlib", "Unicode-3.0", "Unlicense", "CC0-1.0", "0BSD"];

/// Where plugins run. Without this list cargo also names crates for UEFI or the web, which no
/// plugin contains.
const PLATFORMS: [&str; 5] = ["aarch64-apple-darwin", "x86_64-apple-darwin", "x86_64-pc-windows-msvc", "x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu"];

/// What a release needs that is not a crate, so [`collect`] cannot see it.
///
/// ```
/// assert!(openplugin_port::licenses::NOT_COVERED.contains("fonts"));
/// ```
pub const NOT_COVERED: &str = "\
Not in this file, because they are not crates:
  - fonts, such as those of GoodLookin DRI (crates/goodlookindri/shell/fonts/*/OFL.txt)
  - the Rust standard library, CLAP (MIT) and LV2 (ISC)
  - the VST3, Audio Unit, AAX and ARA SDKs, whose texts the build copies into the bundles
";

/// The licences of the crates in the plugin at `manifest` as one text, or all faults, one per line.
///
/// Every crate needs a licence of [`ALLOWED`] or `allow`: one of them for `A OR B` and for the old
/// `A/B`, both for `A AND B`. An exception (`WITH`) only gives more rights, so it does not count.
/// `crate:NAME` in `allow` lets that crate through as it is: one of your own, or one that names
/// only a licence file, which you have read. The plugin itself is left out.
///
/// The texts are the files `LICENSE*`, `COPYING*`, `NOTICE*` and the like in the crate's folder.
/// For a crate from a path or from git, also in the folders above it, up to the first with a
/// licence and at most to the one with `.git`.
///
/// Runs `cargo metadata --locked`, so the versions are those of the plugin's `Cargo.lock`.
///
/// ```no_run
/// use std::path::Path;
///
/// match openplugin_port::licenses::collect(Path::new("my-plugin/Cargo.toml"), &[], &[]) {
///     Ok(text) => std::fs::write("THIRD_PARTY_LICENSES.txt", text).unwrap(),
///     Err(faults) => eprintln!("{faults}"),
/// }
/// ```
pub fn collect(manifest: &Path, features: &[String], allow: &[String]) -> Result<String, String> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut command = Command::new(cargo);
    command.args(["metadata", "--format-version", "1", "--locked", "--manifest-path"]).arg(manifest);
    for platform in PLATFORMS {
        command.args(["--filter-platform", platform]);
    }
    if !features.is_empty() {
        command.arg("--features").arg(features.join(","));
    }
    let output = command.output().map_err(|e| format!("cannot run cargo: {e}"))?;
    if !output.status.success() {
        return Err(format!("cargo metadata failed: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    let metadata = serde_json::from_slice(&output.stdout).map_err(|e| format!("cannot read cargo's answer: {e}"))?;
    texts(&metadata, allow)
}

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
    resolve: Resolve,
}

#[derive(Deserialize)]
struct Package {
    id: String,
    name: String,
    version: String,
    license: Option<String>,
    license_file: Option<PathBuf>,
    /// `None` for a path.
    source: Option<String>,
    manifest_path: PathBuf,
}

#[derive(Deserialize)]
struct Resolve {
    root: Option<String>,
    nodes: Vec<Node>,
}

#[derive(Deserialize)]
struct Node {
    id: String,
    deps: Vec<Dep>,
}

#[derive(Deserialize)]
struct Dep {
    pkg: String,
    dep_kinds: Vec<DepKind>,
}

#[derive(Deserialize)]
struct DepKind {
    /// `None` for a normal dependency, else `dev` or `build`.
    kind: Option<String>,
}

fn texts(metadata: &Metadata, allow: &[String]) -> Result<String, String> {
    let root = metadata.resolve.root.as_deref().ok_or("the manifest is that of a workspace: give the plugin's own")?;
    let nodes: HashMap<&str, &Node> = metadata.resolve.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let mut inside = HashSet::from([root]);
    let mut open = vec![root];
    while let Some(node) = open.pop().and_then(|id| nodes.get(id)) {
        for dep in &node.deps {
            if dep.dep_kinds.iter().any(|k| k.kind.is_none()) && inside.insert(&dep.pkg) {
                open.push(&dep.pkg);
            }
        }
    }
    let mut crates: Vec<&Package> = metadata.packages.iter().filter(|p| p.id != root && inside.contains(p.id.as_str())).collect();
    crates.sort_by_key(|p| (&p.name, &p.version));

    let plugin = metadata.packages.iter().find(|p| p.id == root).map_or("this plugin", |p| &p.name);
    let mut list = format!("{plugin} contains these crates. Their licences follow.\n\n");
    let mut faults = Vec::new();
    // Each text once, with the files that hold it.
    let mut files: Vec<(String, Vec<String>)> = Vec::new();
    for package in crates {
        let name = format!("{} {}", package.name, package.version);
        let let_through = allow.iter().any(|a| a.strip_prefix("crate:") == Some(&package.name));
        let license = match &package.license {
            Some(license) => license.clone(),
            None if package.license_file.is_some() => "see its licence file".into(),
            None => "no licence given".into(),
        };
        let _ = writeln!(list, "{name}: {license}");
        let found = files_of(package);
        if !let_through {
            match &package.license {
                Some(license) if passes(license, allow) => {}
                Some(license) => faults.push(format!("{name}: the licence {license:?} is not allowed; --allow adds one")),
                None if package.license_file.is_some() => {
                    faults.push(format!("{name}: names only a licence file; read it, then pass --allow crate:{}", package.name));
                }
                None => faults.push(format!("{name}: gives no licence")),
            }
            if !found.iter().any(|(file, _)| is_license(file)) {
                faults.push(format!("{name}: no licence text in {}", folder(package).display()));
            }
        }
        for (file, text) in found {
            let holder = format!("{name}, {file}");
            match files.iter_mut().find(|(known, _)| *known == text) {
                Some((_, holders)) => holders.push(holder),
                None => files.push((text, vec![holder])),
            }
        }
    }
    if !faults.is_empty() {
        return Err(faults.join("\n"));
    }
    let line = "=".repeat(80);
    for (text, holders) in files {
        let _ = write!(list, "\n{line}\n{}\n{line}\n\n{text}\n", holders.join("\n"));
    }
    Ok(list)
}

fn folder(package: &Package) -> &Path {
    package.manifest_path.parent().unwrap_or(Path::new(""))
}

/// `NOTICE` goes along with a licence and is none.
fn is_license(file: &str) -> bool {
    !file.to_ascii_uppercase().starts_with("NOTICE")
}

/// The licence and notice files of a crate, by name.
fn files_of(package: &Package) -> Vec<(String, String)> {
    let read = |path: &Path| {
        let text = String::from_utf8_lossy(&std::fs::read(path).ok()?).replace("\r\n", "\n");
        let text = text.trim().to_owned();
        (!text.is_empty()).then_some(text)
    };
    let own = folder(package);
    let mut found = Vec::new();
    // The file the crate names may have any name.
    if let Some(file) = &package.license_file {
        found.extend(read(&own.join(file)).map(|text| (file.display().to_string(), text)));
    }
    // Above a crate from the registry are other crates, and then the home folder.
    let ours = package.source.as_ref().is_none_or(|s| s.starts_with("git+"));
    let above = if ours { own.ancestors().position(|d| d.join(".git").exists()).unwrap_or(0) } else { 0 };
    for dir in own.ancestors().take(above + 1) {
        let mut names: Vec<String> = std::fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|e| e.file_name().into_string().ok()).collect();
        names.sort();
        for name in names {
            let upper = name.to_ascii_uppercase();
            let wanted = ["LICENSE", "LICENCE", "UNLICENSE", "COPYING", "COPYRIGHT", "NOTICE"].iter().any(|w| upper.starts_with(w));
            if wanted && package.license_file.as_deref() != Some(Path::new(&name)) {
                found.extend(read(&dir.join(&name)).map(|text| (name, text)));
            }
        }
        if found.iter().any(|(file, _)| is_license(file)) {
            break;
        }
    }
    found
}

/// Whether a licence expression can be met with the allowed licences alone.
fn passes(expression: &str, allow: &[String]) -> bool {
    let spaced = expression.replace('(', " ( ").replace(')', " ) ").replace('/', " OR ");
    let mut words: Vec<&str> = spaced.split_whitespace().rev().collect();
    either(&mut words, allow) == Some(true) && words.is_empty()
}

/// `A OR B`. The words are in reverse, so `pop` takes the next one. `None` when it is no expression.
fn either(words: &mut Vec<&str>, allow: &[String]) -> Option<bool> {
    let mut ok = both(words, allow)?;
    while take(words, "OR") {
        ok |= both(words, allow)?;
    }
    Some(ok)
}

/// `A AND B`, which binds tighter than `OR`.
fn both(words: &mut Vec<&str>, allow: &[String]) -> Option<bool> {
    let mut ok = one(words, allow)?;
    while take(words, "AND") {
        ok &= one(words, allow)?;
    }
    Some(ok)
}

/// One licence, with or without an exception, or an expression in parentheses.
fn one(words: &mut Vec<&str>, allow: &[String]) -> Option<bool> {
    let word = words.pop()?;
    if word == "(" {
        let ok = either(words, allow)?;
        return (words.pop()? == ")").then_some(ok);
    }
    if take(words, "WITH") {
        words.pop()?;
    }
    Some(ALLOWED.contains(&word) || allow.iter().any(|a| a == word))
}

/// Whether the next word is `word`, which is then taken.
fn take(words: &mut Vec<&str>, word: &str) -> bool {
    let next = words.last() == Some(&word);
    if next {
        words.pop();
    }
    next
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A folder with this test's files, removed at the end.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str, files: &[(&str, &str)]) -> Self {
            let dir = std::env::temp_dir().join(format!("openplugin-port-licenses-{name}-{}", std::process::id()));
            for (file, text) in files {
                let path = dir.join(file);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, text).unwrap();
            }
            Self(dir)
        }

        /// What cargo says of a plugin with these crates: name, folder, `license`, kind of dependency.
        /// A folder under `registry` is a crate from the registry.
        fn metadata(&self, crates: &[(&str, &str, Option<&str>, Option<&str>)]) -> Metadata {
            let package = |name: &str, folder: &str, license: Option<&str>| {
                json!({
                    "id": name, "name": name, "version": "1.0.0", "license": license,
                    "license_file": (name == "file-only").then_some("LEGAL.txt"),
                    "source": folder.starts_with("registry").then_some("registry+https://example.com"),
                    "manifest_path": self.0.join(folder).join("Cargo.toml"),
                })
            };
            let mut packages = vec![package("plugin", "plugin", None)];
            packages.extend(crates.iter().map(|c| package(c.0, c.1, c.2)));
            let deps: Vec<_> = crates.iter().map(|c| json!({ "pkg": c.0, "dep_kinds": [{ "kind": c.3 }] })).collect();
            let mut nodes = vec![json!({ "id": "plugin", "deps": deps })];
            nodes.extend(crates.iter().map(|c| json!({ "id": c.0, "deps": [] })));
            serde_json::from_value(json!({ "packages": packages, "resolve": { "root": "plugin", "nodes": nodes } })).unwrap()
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn expressions() {
        for (expression, expected) in [
            ("MIT", true),
            ("GPL-3.0", false),
            ("MIT OR GPL-3.0", true),
            ("GPL-3.0 OR MIT", true),
            ("MIT AND GPL-3.0", false),
            ("(MIT OR Apache-2.0) AND Unicode-3.0", true),
            ("GPL-3.0 AND MIT OR ISC", true),
            ("GPL-3.0 AND (MIT OR ISC)", false),
            ("MIT/Apache-2.0", true),
            ("Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT", true),
            ("GPL-2.0 WITH Classpath-exception-2.0", false),
            // Not expressions.
            ("", false),
            ("MIT Apache-2.0", false),
            ("MIT OR", false),
            ("(MIT", false),
            ("MIT)", false),
            ("MIT WITH", false),
        ] {
            assert_eq!(passes(expression, &[]), expected, "{expression:?}");
        }
        assert!(passes("MPL-2.0", &["MPL-2.0".into()]));
    }

    #[test]
    fn only_normal_dependencies_and_each_text_once() {
        let f = Folder::new(
            "once",
            &[
                ("registry/a/LICENSE", "The text.\r\nIts end.\r\n"),
                ("registry/b/LICENCE.md", "The text.\nIts end."),
                ("registry/b/NOTICE", "A notice."),
                ("registry/tests/LICENSE", "Not in the program."),
            ],
        );
        let text = texts(
            &f.metadata(&[
                ("b", "registry/b", Some("Apache-2.0"), None),
                ("a", "registry/a", Some("MIT"), None),
                ("tests", "registry/tests", Some("GPL-3.0"), Some("dev")),
                ("builds", "registry/builds", None, Some("build")),
            ]),
            &[],
        )
        .unwrap();
        assert!(text.contains("a 1.0.0: MIT\nb 1.0.0: Apache-2.0\n"), "{text}");
        assert!(text.contains("a 1.0.0, LICENSE\nb 1.0.0, LICENCE.md\n"), "{text}");
        assert_eq!((text.matches("The text.\nIts end.").count(), text.matches("A notice.").count()), (1, 1), "{text}");
        assert!(!text.contains("tests 1.0.0") && !text.contains("Not in the program") && !text.contains("builds"), "{text}");
    }

    #[test]
    fn faults_name_the_crate() {
        let f = Folder::new(
            "faults",
            &[
                // The text above the registry's crates is not theirs.
                ("registry/LICENSE", "Somebody else's."),
                ("registry/copyleft/COPYING", "The GPL."),
                ("registry/file-only/LEGAL.txt", "Own words."),
                ("registry/silent/LICENSE", "A text."),
                ("registry/notice/NOTICE", "Only a notice."),
            ],
        );
        let metadata = f.metadata(&[
            ("copyleft", "registry/copyleft", Some("GPL-3.0"), None),
            ("file-only", "registry/file-only", None, None),
            ("no-text", "registry/no-text", Some("MIT"), None),
            ("notice", "registry/notice", Some("Apache-2.0"), None),
            ("silent", "registry/silent", None, None),
        ]);
        let faults = texts(&metadata, &[]).unwrap_err();
        let faults: Vec<&str> = faults.lines().collect();
        assert_eq!(faults.len(), 5, "{faults:?}");
        for (fault, expected) in faults.iter().zip([
            "copyleft 1.0.0: the licence \"GPL-3.0\" is not allowed",
            "file-only 1.0.0: names only a licence file",
            "no-text 1.0.0: no licence text in ",
            "notice 1.0.0: no licence text in ",
            "silent 1.0.0: gives no licence",
        ]) {
            assert!(fault.starts_with(expected), "{fault}");
        }

        let allow = ["GPL-3.0", "crate:file-only", "crate:no-text", "crate:notice", "crate:silent"].map(String::from);
        let text = texts(&metadata, &allow).unwrap();
        assert!(text.contains("The GPL.") && text.contains("Own words.") && text.contains("Only a notice."), "{text}");
        assert!(!text.contains("Somebody else's"), "{text}");
    }

    #[test]
    fn a_crate_from_a_path_takes_the_nearest_text_above_it() {
        let f = Folder::new(
            "path",
            &[
                ("LICENSE", "Outside of the checkout."),
                ("repo/.git/HEAD", ""),
                ("repo/LICENSE", "Of the checkout."),
                ("repo/crates/ui/LICENSE", "Of the user interface."),
                ("repo/crates/ui/shell/NOTICE", "Of the shell."),
                ("bare/.git/HEAD", ""),
                ("bare/crate/Cargo.toml", ""),
            ],
        );
        let text = |folder| texts(&f.metadata(&[("x", folder, Some("MIT"), None)]), &[]);
        let shell = text("repo/crates/ui/shell").unwrap();
        assert!(shell.contains("Of the shell.") && shell.contains("Of the user interface.") && !shell.contains("Of the checkout."), "{shell}");
        assert!(text("repo/crates/other").unwrap().contains("Of the checkout."));
        assert!(text("bare/crate").unwrap_err().contains("no licence text"));
    }

    #[test]
    fn the_sdk_passes() {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/gain/Cargo.toml");
        let text = collect(&manifest, &[], &[]).unwrap();
        for name in ["openplugin-core", "goodlookindri-shell"] {
            assert!(text.contains(&format!("\n{name} ")), "{name} is missing");
        }
        assert!(!text.contains("\nopenplugin-testing "), "a dev-dependency");
        assert!(text.contains("\nrustix "), "only on Linux");
        assert!(collect(&manifest.with_file_name("none.toml"), &[], &[]).unwrap_err().contains("cargo metadata failed"));
    }
}
