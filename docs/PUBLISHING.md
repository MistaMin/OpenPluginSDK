# Publishing to crates.io

Nothing here has been run for real. Every crate in `crates/` is ready to publish except for one prerequisite: GoodLookin DRI is not on crates.io yet.

## Prerequisite: GoodLookin DRI

`openplugin-dri` depends on two crates whose source is in this repository under `crates/goodlookindri`:

| Crate                | Version | Source                                    |
|----------------------|---------|-------------------------------------------|
| `goodlookindri`      | 0.2.1   | `crates/goodlookindri`                    |
| `goodlookindri-shell`| 0.2.1   | `crates/goodlookindri/shell`              |

GoodLookin DRI stays its own project, with its own repository ([MistaMin/GoodLookinDri](https://github.com/MistaMin/GoodLookinDri)), version, licence and Rust 1.80 / legacy macOS support. `crates/goodlookindri` is a git subtree of that repository: it keeps its own workspace (so the SDK workspace excludes it) and its own tests, which CI runs. The workspace `Cargo.toml` names both crates by path and version.

- Bring in a new GoodLookin DRI release: `git subtree pull --prefix=crates/goodlookindri https://github.com/MistaMin/GoodLookinDri <tag>`, then change the two versions in the workspace `Cargo.toml` if they moved, and run the tests.
- Send a DRI change made here back to its repository: `git subtree push --prefix=crates/goodlookindri https://github.com/MistaMin/GoodLookinDri <branch>`, and open a pull request there. Keep commits that touch `crates/goodlookindri` free of other changes, so they split out cleanly.

Before publishing to crates.io, `goodlookindri`, then `goodlookindri-shell`, go up first; the path entries keep their `version`, so the SDK crates then package against the registry copies.

`openplugin-targets` and `openplugin` reach GoodLookin DRI only through `openplugin-dri`, so the whole chain waits on this step.

## Publish order

Each crate must be on the registry, and visible in the index, before the next one is packaged.

| # | Crate                | Depends on (inside the SDK)                            | Dry run today                                              |
|---|----------------------|--------------------------------------------------------|------------------------------------------------------------|
| 1 | `openplugin-core`    | none                                                   | passes (38 files, 177 KiB, 45 KiB compressed)              |
| 2 | `openplugin-dsp`     | core                                                   | blocked: `openplugin-core` is not on crates.io yet         |
| 3 | `openplugin-host`     | core                                                   | blocked: `openplugin-core` is not on crates.io yet         |
| 4 | `openplugin-device`  | none                                                   | not run yet                                                |
| 5 | `openplugin-dri`     | core, `goodlookindri`, `goodlookindri-shell`           | blocked: GoodLookin DRI and `openplugin-core` not published |
| 6 | `openplugin-standalone` | core, host, device, dri                              | blocked: SDK crates above not published                    |
| 7 | `openplugin-binaural` | core, dsp                                             | blocked: `openplugin-core` is not on crates.io yet         |
| 8 | `openplugin-targets` | core, dsp, dri, host                                   | blocked: SDK crates above not published                    |
| 9 | `openplugin`         | core, dsp, dri, targets, host                          | blocked: SDK crates above not published                    |

`dsp` and `host` do not depend on each other and can swap places. `targets` depends on `dsp` (the ARA shells resample with its kernel), so `dsp` must be published before `targets`. `openplugin-binaural` depends on core and dsp, is not a dependency of any other SDK crate, and has the different licence `(MIT OR Apache-2.0) AND Apache-2.0` for its Apache-2.0 SADIE II data (`NOTICE` and `data/LICENSE` travel with it).

Every blocker above is an unpublished dependency. Metadata, package contents and package size were checked and need nothing more: each package holds `Cargo.toml`, `README.md`, `src/` and, where present, `tests/` (6 to 38 files). `openplugin-binaural` also holds `NOTICE`, `data/` and its example.

## What each crate carries

All nine crates inherit `version`, `edition`, `rust-version`, `repository`, `homepage`, `authors`, `keywords` and `categories` from the workspace, and set `description`, `documentation` (docs.rs) and `readme` (`crates/<name>/README.md`). All but `openplugin-binaural`, which sets its own, inherit `license` too. Examples are `publish = false`.

Before publishing, copy both licence texts (`LICENSE-MIT`, `LICENSE-APACHE`) from the repository root into the folder of each crate, and `NOTICE` into those of `openplugin-core` and `openplugin-dsp`, which hold the code it names. crates.io takes a package without them because `license` is set, but `openplugin-port licenses` ([BUILD.md](BUILD.md#licences)) then fails for every plugin that takes the SDK from crates.io.

## Version

The version is the pre-release `1.0.0-beta.2`. Cargo does not pick pre-releases for `openplugin = "1.0"`; users write `openplugin = "1.0.0-beta.2"`. The roadmap's 1.0 item (frozen API, changelog) is a separate step from getting the crates on the registry.

## Commands

Check the tree first. From the repository root, on a clean checkout of the release commit:

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo +1.85.0 check --workspace --all-targets --locked
```

Log in once (this stores a token; use an account that owns the crate names):

```sh
cargo login
```

Then, after `goodlookindri` and `goodlookindri-shell` 0.2.0 are on crates.io, publish in order. Each `cargo publish` waits until the crate shows up in the index, so the next one resolves. Do a dry run for a crate first if you want to see its package:

```sh
cargo publish --dry-run -p openplugin-core
cargo publish -p openplugin-core

cargo publish -p openplugin-dsp
cargo publish -p openplugin-host
cargo publish -p openplugin-device
cargo publish -p openplugin-binaural
cargo publish -p openplugin-dri
cargo publish -p openplugin-standalone
cargo publish -p openplugin-targets
cargo publish -p openplugin
```

A dry run of the crates that depend on another one only works once the crates before it are published, because cargo resolves the packaged manifest against the registry. After the last one, check that a fresh project builds:

```sh
cargo new check-openplugin && cd check-openplugin
cargo add openplugin@1.0.0-beta.2
cargo build
```

A published version cannot be replaced. If something is wrong, `cargo yank --version 1.0.0-beta.2 <crate>` hides it from new projects, and the fix goes out as the next version.
