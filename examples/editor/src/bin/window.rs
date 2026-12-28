//! The plugin as a standalone application: `window`. The editor in a window,
//! the audio on the default output (an effect with no input: silence), the
//! first MIDI input. The window closes with its close button.
use example_editor::{make_editor, EditorGain};

fn main() {
    std::process::exit(openplugin_standalone::run(example_editor::INFO.name, Box::new(EditorGain::default()), make_editor));
}
