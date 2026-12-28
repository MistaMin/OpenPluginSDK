# openplugin-standalone

The standalone OpenPluginSDK target: `run` shows the plugin's editor in a window and plays the plugin on the machine's default audio output, with the first MIDI input. Underneath: `Player` around `HostSession`, a MIDI input queue, and a headless device stand-in for tests.

Part of [OpenPluginSDK](https://github.com/MistaMin/OpenPluginSDK), a Rust audio plugin SDK without JUCE. See the repository README for an overview and examples.

Licensed under MIT OR Apache-2.0.
