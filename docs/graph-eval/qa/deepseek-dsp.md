# Graph QA: dsp

Source used: `/Volumes/Developer 2/Dependencies/OpenPluginSDK-targets/graph-eval/graphs/graph-dsp.json` (slice `dsp`, 400 nodes, 1179 edges). No other repository files were opened.

## Q1: Which crate defines the Plugin trait, and what file and line is it at?

Not in the graph. The graph's only trait nodes are `openplugin-dsp::surround_adapter::LinkedDetector`, `openplugin-dsp::pitch_detect::PitchDetector`, `openplugin-dsp::stft::SpectralProcessor`, `openplugin-dsp::stft::StereoSpectralProcessor`, and `openplugin-dsp::wdf::WdfPort`; there is no `Plugin` trait node, and the slice contains only the `openplugin-dsp` crate.

## Q2: Which macro exports a CLAP plugin, and which crate defines it?

Not in the graph. The graph has no macro nodes at all (`macro` is absent from node kinds), no node id containing `clap`, and no macro-export relationship.

## Q3: What is the only direct crate dependency of openplugin-host?

Not in the graph. The graph contains only the `openplugin-dsp` crate node, with no `openplugin-host` crate node and no crate-level `depends_on` edges.
