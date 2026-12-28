//! The standalone window: one plugin on the machine's audio output and MIDI
//! input, and its editor in a window, driven together.

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use openplugin_core::{Editor, EditorFactory, EditorHost, Gesture, Plugin};
use openplugin_host::HostSession;

use crate::{MidiHandle, Player};

/// What an audio output calls for every block: interleaved samples to fill.
/// It allocates nothing and takes no lock.
pub type Callback = Box<dyn FnMut(&mut [f32]) + Send>;

/// What the window calls before every tick of the editor.
pub type Poll = Box<dyn FnMut(&mut dyn Editor)>;

/// A plugin joined to an audio output by [`engine`]. `S` is the open stream.
pub struct Engine<S> {
    /// The plugin's session, shared with the audio callback. `None` when the
    /// plugin refused the sample rate.
    pub session: Option<Arc<HostSession>>,
    /// The sending end of the callback's MIDI queue.
    pub midi: Option<MidiHandle>,
    /// [`Player::notes_off`] of the callback's player.
    pub notes_off: Option<Arc<AtomicBool>>,
    /// The open stream. `None` when there is no output: the audio is silent.
    pub stream: Option<S>,
}

/// Joins `plugin` to an audio output. Allocates; not for the audio thread.
///
/// `open` opens the output. It calls its argument with the device's sample
/// rate, channel count and largest block, gets the [`Callback`] to run on the
/// audio thread, and returns the stream, or `None` when there is no device.
/// The plugin is prepared with the device's numbers. [`run`] passes
/// `openplugin_device::open_output` here; a test passes a stand-in.
///
/// With no device the plugin is prepared for 48 kHz and never runs. When the
/// plugin refuses the rate, the callback writes silence and
/// [`Engine::session`] is `None`. The callback's player holds the session:
/// the plugin is dropped only after the callback is.
///
/// ```
/// use openplugin_core::{Category, Plugin, PluginInfo};
/// use openplugin_standalone::engine;
///
/// static INFO: PluginInfo = PluginInfo::new("com.example.beep", "Beep", "Example", "1.0.0", Category::Utility, &[]);
///
/// struct Beep;
/// impl Plugin for Beep {
///     fn info(&self) -> &'static PluginInfo { &INFO }
///     fn prepare(&mut self, _: f32, _: usize, _: usize) {}
///     fn reset(&mut self) {}
///     fn set_param(&mut self, _: &str, _: f32) -> bool { false }
///     fn param(&self, _: &str) -> Option<f32> { None }
///     fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
///         for channel in io { channel[..frames].fill(0.25); }
///     }
/// }
///
/// // A device stand-in: 44.1 kHz, 2 channels, at most 256 frames a block.
/// let mut engine = engine(Box::new(Beep), |build| Some(build(44_100.0, 2, 256)));
/// let mut block = [0.0f32; 8];
/// (engine.stream.as_mut().unwrap())(&mut block);
/// assert_eq!(block, [0.25; 8]);
/// ```
pub fn engine<S>(plugin: Box<dyn Plugin>, open: impl FnOnce(&mut dyn FnMut(f64, u16, u32) -> Callback) -> Option<S>) -> Engine<S> {
    type Shared = (Arc<HostSession>, Option<MidiHandle>, Arc<AtomicBool>);
    fn shared(player: &mut Player) -> Shared {
        (player.session(), player.midi_handle(), player.notes_off())
    }
    let mut plugin = Some(plugin);
    let mut made: Option<Shared> = None;
    let stream = open(&mut |sample_rate, channels, max_frames| match plugin.take().and_then(|plugin| Player::new(plugin, sample_rate, max_frames as usize).ok()) {
        Some(mut player) => {
            made = Some(shared(&mut player));
            let channels = usize::from(channels);
            Box::new(move |output: &mut [f32]| player.process(output, channels, None))
        }
        None => Box::new(|output: &mut [f32]| output.fill(0.0)),
    });
    if let Some(plugin) = plugin {
        // No device asked for a callback: the editor still gets an engine to show.
        made = Player::new(plugin, 48_000.0, 512).ok().map(|mut player| shared(&mut player));
    }
    let (session, midi, notes_off) = match made {
        Some((session, midi, notes_off)) => (Some(session), midi, Some(notes_off)),
        None => (None, None, None),
    };
    Engine { session, midi, notes_off, stream }
}

/// Makes the editor of the plugin in `session` and what the window runs
/// before each tick. `None` when `make` makes no editor.
///
/// A gesture stores the parameter in the session, in plain units. The
/// [`Poll`] hands the editor every parameter that changed in the session
/// since the last tick, whoever changed it, and the newest meter levels.
/// With no session the editor is made with [`EditorHost::detached`].
pub fn editor_for(session: Option<&Arc<HostSession>>, make: EditorFactory) -> Option<(Box<dyn Editor>, Poll)> {
    let Some(session) = session else {
        return make(EditorHost::detached()).map(|editor| (editor, Box::new(|_: &mut dyn Editor| {}) as Poll));
    };
    let gestures = Arc::clone(session);
    let mut editor = make(EditorHost::new(move |gesture| {
        if let Gesture::Perform(index, plain) = gesture {
            gestures.store_param(index as usize, plain);
        }
    }))?;
    editor.bind(session.editor_state());
    let mut shown: Vec<f32> = (0..session.param_count()).map(|index| session.load_param(index)).collect();
    for (index, plain) in shown.iter().enumerate() {
        editor.param_changed(index, *plain);
    }
    let levels = session.meter_relay();
    let session = Arc::clone(session);
    let poll: Poll = Box::new(move |editor| {
        for (index, last) in shown.iter_mut().enumerate() {
            let now = session.load_param(index);
            if now.to_bits() != last.to_bits() {
                *last = now;
                editor.param_changed(index, now);
            }
        }
        levels.show(editor);
    });
    Some((editor, poll))
}

/// Runs `plugin` as a standalone application: its editor in a window titled
/// `title`, its audio on the machine's default output, and the first MIDI
/// input as its keyboard. Returns the exit code when the window closes; on
/// macOS the process ends inside the call. Main thread.
///
/// The sample rate, the channel count and the block size come from the
/// device. No audio input is opened: an effect gets silence. With no output
/// device, or a rate the plugin refuses, the window opens and the audio is
/// silent. An output or a MIDI input that goes away stays away until the
/// next start. Returns 1 when `make` makes no editor or no window opens.
///
/// ```no_run
/// # use openplugin_core::{Editor, EditorHost, Plugin};
/// # fn my_plugin() -> Box<dyn Plugin> { unimplemented!() }
/// # fn make_editor(_: EditorHost) -> Option<Box<dyn Editor>> { None }
/// std::process::exit(openplugin_standalone::run("My Plugin", my_plugin(), make_editor));
/// ```
#[cfg(any(target_os = "macos", windows, target_os = "linux"))]
pub fn run(title: &str, plugin: Box<dyn Plugin>, make: EditorFactory) -> i32 {
    use openplugin_device::{midi_inputs, open_midi_input, open_output, StreamRequest};
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::atomic::Ordering;

    let mut engine = engine(plugin, |build| {
        open_output(&StreamRequest::default(), |format| build(format.sample_rate, format.channels, format.max_frames))
            .map_err(|error| eprintln!("openplugin: no audio output, the window stays silent: {error}"))
            .ok()
    });
    let midi_input = engine.midi.take().and_then(|mut queue| {
        let port = midi_inputs().ok()?.into_iter().next()?;
        open_midi_input(&port.id, move |message| {
            // One to three bytes; the queue takes three.
            let mut three = [0u8; 3];
            let length = message.len().min(3);
            three[..length].copy_from_slice(&message[..length]);
            if length > 0 {
                queue.send(three);
            }
        })
        .ok()
    });
    let Some((editor, mut poll)) = editor_for(engine.session.as_ref(), make) else { return 1 };

    // The MIDI input first: its callback feeds the stream's player.
    let devices = Rc::new(RefCell::new((midi_input, engine.stream)));
    let watched = Rc::clone(&devices);
    let notes_off = engine.notes_off;
    let mut ticks = 0u32;
    let poll: Poll = Box::new(move |editor| {
        ticks += 1;
        // About once a second: asking a system for its devices is not free.
        if ticks % 30 == 0 {
            if let Ok(mut devices) = watched.try_borrow_mut() {
                if devices.0.as_ref().is_some_and(|input| !input.is_connected()) {
                    devices.0 = None;
                    if let Some(notes_off) = &notes_off {
                        notes_off.store(true, Ordering::Release);
                    }
                }
                if devices.1.as_ref().is_some_and(|stream| !stream.is_running()) {
                    devices.1 = None;
                }
            }
        }
        poll(editor);
    });
    // The stream stops here, on every way out; the plugin goes after it,
    // because the stream's callback holds the session.
    let at_close = Box::new(move || {
        if let Ok(mut devices) = devices.try_borrow_mut() {
            devices.0 = None;
            devices.1 = None;
        }
    });
    crate::sys::run_window(title, editor, poll, at_close)
}
