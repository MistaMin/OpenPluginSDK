# OpenPluginSDK: instructions for coding agents

A pure-Rust audio plugin SDK targeting CLAP, LV2, VST3, Audio Unit, and AAX.

## Reading rule (always follow first)

1. Read [docs/INDEX.md](docs/INDEX.md) first.
2. Open only the 1–2 `docs/modules/<mod>.md` or `docs/recipes/<name>.md` pages that match your task.
3. Open `.rs` source files only when the docs do not answer your question.

## Core rules

- **Rust wherever possible.** C++ only inside `native/`, where a format SDK requires it. No JUCE or code ported from JUCE/incompatible licences. Write DSP from cited papers or standards.
- **Audio thread.** Zero heap allocation, zero locks, zero panics; flush denormals; compute for the actual host sample rate.
- **Platform isolation.** Follow [docs/PLATFORMS.md](docs/PLATFORMS.md): each platform's code lives in its own files (`cocoa.rs`, `win32.rs`, `x11/`, `sys/{macos,linux,windows}.rs`, `native/`). Never rewrite shared files for a single platform; add behind `#[cfg]`.
- **1.0 compatibility.** Keep all existing public root and submodule paths under default features (`docs/VERSIONING.md`). New trait methods get defaults preserving existing behaviour.
- **Worktrees.** Work only in your assigned worktree and branch; never edit the main checkout. Quote every shell path (paths contain spaces). No `rm -rf` outside your own build directory.
- **Commits.** Plain style `area: what changed`. No `Co-Authored-By` trailers and no mention of AI/agents.

## Verification commands

- `cargo run -p op-docgen -- check` (docs drift, token budgets, API completeness, links, crate headers)
- `cargo test -p example-recipes` and `cargo test --doc -p example-recipes`
- `cargo test --workspace --no-fail-fast`
- `cargo fmt --all --check` (settings in `rustfmt.toml`)
- `cargo +1.100.0 clippy --workspace --all-targets -- -D warnings`
- `cargo +1.85.0 check --workspace`
- After touching `native/`: build the shell and run `ctest` ([docs/BUILD.md](docs/BUILD.md)).
