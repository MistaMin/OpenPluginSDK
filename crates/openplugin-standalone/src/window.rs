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
            callback_for(Some(player), channels)
        }
        None => callback_for(None, channels),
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

/// The callback of `player` on a device with `channels` channels; silence with no player.
fn callback_for(player: Option<Player>, channels: u16) -> Callback {
    let channels = usize::from(channels);
    match player {
        Some(mut player) => Box::new(move |output: &mut [f32]| player.process(output, channels, None)),
        None => Box::new(|output: &mut [f32]| output.fill(0.0)),
    }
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

/// An open stream or MIDI input, as the window watches it.
trait Device {
    /// False for good once the device is gone or has stopped.
    fn alive(&self) -> bool;
}

/// Which of the MIDI ports with these names is the keyboard: the first one,
/// but not the "Midi Through" port that Linux lists before every keyboard.
fn keyboard<'a>(mut names: impl Iterator<Item = &'a str>) -> Option<usize> {
    names.position(|name| !name.contains("Midi Through"))
}

/// [`run`] with the devices and the window as arguments: `open` opens the
/// output as for [`engine`], `open_midi` the MIDI input that feeds the queue
/// it gets, and `window` shows the editor until it closes and then runs the
/// closing step it was given.
fn play<S: Device + 'static, M: Device + 'static>(
    plugin: Box<dyn Plugin>,
    make: EditorFactory,
    mut open: impl FnMut(&mut dyn FnMut(f64, u16, u32) -> Callback) -> Option<S> + 'static,
    mut open_midi: impl FnMut(MidiHandle) -> Option<M> + 'static,
    window: impl FnOnce(Box<dyn Editor>, Poll, Box<dyn FnOnce()>) -> i32,
) -> i32 {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::atomic::Ordering;

    let mut engine = engine(plugin, &mut open);
    if engine.stream.is_none() {
        eprintln!("openplugin: no audio output; the window is silent until there is one");
    }
    let midi = engine.midi.take().and_then(&mut open_midi);
    let Some((editor, mut poll)) = editor_for(engine.session.as_ref(), make) else { return 1 };

    let devices = Rc::new(RefCell::new((midi, engine.stream)));
    let watched = Rc::clone(&devices);
    let (session, mut notes_off) = (engine.session, engine.notes_off);
    let mut ticks = 0u32;
    let poll: Poll = Box::new(move |editor| {
        ticks += 1;
        // About once a second: asking a system for its devices is not free.
        if ticks % 30 == 0 {
            if let Ok(mut devices) = watched.try_borrow_mut() {
                let (midi, stream) = &mut *devices;
                if midi.as_ref().is_some_and(|input| !input.alive()) {
                    *midi = None;
                    if let Some(notes_off) = &notes_off {
                        notes_off.store(true, Ordering::Release);
                    }
                }
                if stream.as_ref().is_some_and(|stream| !stream.alive()) {
                    // The MIDI input first: its callback feeds the stream's player.
                    *midi = None;
                    *stream = None;
                }
                if let (None, Some(session)) = (&stream, &session) {
                    // No stream runs, so the session may be prepared for the device as it is now.
                    let mut made = None;
                    *stream = open(&mut |sample_rate, channels, max_frames| {
                        let mut player = Player::with_session(Arc::clone(session), sample_rate, max_frames as usize).ok();
                        made = player.as_mut().map(|player| (player.midi_handle(), player.notes_off()));
                        callback_for(player, channels)
                    });
                    if let (Some(_), Some((queue, flag))) = (&stream, made) {
                        *midi = None;
                        *midi = queue.and_then(&mut open_midi);
                        notes_off = Some(flag);
                    }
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
    window(editor, poll, at_close)
}

#[cfg(any(target_os = "macos", windows, target_os = "linux"))]
impl Device for openplugin_device::Stream {
    fn alive(&self) -> bool {
        self.is_running()
    }
}

#[cfg(any(target_os = "macos", windows, target_os = "linux"))]
impl Device for openplugin_device::MidiInput {
    fn alive(&self) -> bool {
        self.is_connected()
    }
}

/// Runs `plugin` as a standalone application: its editor in a window titled
/// `title`, its audio on the machine's default output, and the first MIDI
/// input as its keyboard. Returns the exit code when the window closes; on
/// macOS the process ends inside the call. Main thread.
///
/// The sample rate, the channel count and the block size come from the
/// device. No audio input is opened: an effect gets silence. With no output
/// device, or a rate the plugin refuses, the window opens and the audio is
/// silent. An output that stops, because it was unplugged or its rate
/// changed, is opened again within about a second and tried
/// each second until it opens; the plugin is prepared for the new rate and
/// keeps its parameter values. A new default device is not followed while
/// the old one lives, and after a first rate the plugin refuses the output
/// is not opened again. A MIDI input that goes away alone stays away
/// until the next start. Returns 1 when `make` makes no editor or no window
/// opens.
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

    let open = |build: &mut dyn FnMut(f64, u16, u32) -> Callback| {
        open_output(&StreamRequest::default(), |format| build(format.sample_rate, format.channels, format.max_frames)).ok()
    };
    let open_midi = |mut queue: MidiHandle| {
        let ports = midi_inputs().ok()?;
        let port = &ports[keyboard(ports.iter().map(|port| port.name.as_str()))?];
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
    };
    play(plugin, make, open, open_midi, |editor, poll, at_close| crate::sys::run_window(title, editor, poll, at_close))
}

#[cfg(test)]
mod tests {
    use super::*;
    use openplugin_core::{Category, Frame, ParamInfo, PluginInfo, Unit};
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use std::sync::Mutex;

    static PARAMS: [ParamInfo; 1] = [ParamInfo::new("level", "Level", 0.0, 1.0, 0.5, Unit::None)];
    static INFO: PluginInfo = PluginInfo::new("com.example.standalone.steady", "Steady", "Test", "0.1.0", Category::Utility, &PARAMS);

    /// What happened, in order: device stops, plugin drops and `prepare` calls.
    type Log = Arc<Mutex<Vec<String>>>;

    /// Plays its level on every sample.
    struct Steady {
        level: f32,
        log: Log,
    }

    impl Drop for Steady {
        fn drop(&mut self) {
            self.log.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push("plugin dropped".into());
        }
    }

    impl Plugin for Steady {
        fn info(&self) -> &'static PluginInfo {
            &INFO
        }
        fn prepare(&mut self, sample_rate: f32, max_block: usize, _: usize) {
            self.log.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push(format!("prepare {sample_rate} {max_block}"));
        }
        fn reset(&mut self) {}
        fn set_param(&mut self, id: &str, value: f32) -> bool {
            if id == "level" {
                self.level = value;
            }
            id == "level"
        }
        fn param(&self, id: &str) -> Option<f32> {
            (id == "level").then_some(self.level)
        }
        fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
            for channel in io {
                channel[..frames].fill(self.level);
            }
        }
    }

    thread_local! {
        static HOST: RefCell<Option<EditorHost>> = const { RefCell::new(None) };
    }

    struct Blank;

    impl Editor for Blank {
        fn size(&self) -> (u32, u32) {
            (8, 8)
        }
        fn param_changed(&mut self, _: usize, _: f32) {}
        fn render(&mut self, _: f32) -> Frame<'_> {
            Frame::new(&[], 0, 0)
        }
    }

    fn make_blank(host: EditorHost) -> Option<Box<dyn Editor>> {
        HOST.with_borrow_mut(|slot| *slot = Some(host));
        Some(Box::new(Blank))
    }

    /// A stream or MIDI input that is no device: it holds what a real one
    /// holds, says it is alive while `alive` says so, and logs its drop.
    struct Fake<T> {
        _held: T,
        name: &'static str,
        alive: Rc<Cell<bool>>,
        log: Log,
    }

    impl<T> Device for Fake<T> {
        fn alive(&self) -> bool {
            self.alive.get()
        }
    }

    impl<T> Drop for Fake<T> {
        fn drop(&mut self) {
            self.log.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push(format!("{} stopped", self.name));
        }
    }

    /// The newest callback a fake stream holds, for the test to call.
    type Current = Rc<RefCell<Option<Callback>>>;

    fn one_block(current: &Current) -> [f32; 4] {
        let mut block = [9.0f32; 4];
        (current.borrow_mut().as_mut().expect("a callback"))(&mut block);
        block
    }

    fn second(poll: &mut Poll, editor: &mut dyn Editor) {
        for _ in 0..30 {
            poll(editor);
        }
    }

    #[test]
    fn the_keyboard_is_not_the_through_port_of_linux() {
        assert_eq!(keyboard(["Midi Through Port-0", "Keystation 49"].into_iter()), Some(1));
        assert_eq!(keyboard(["IAC Driver Bus 1", "Keystation 49"].into_iter()), Some(0));
        assert_eq!(keyboard(["Midi Through Port-0"].into_iter()), None);
        assert_eq!(keyboard([].into_iter()), None);
    }

    #[test]
    fn closing_stops_the_stream_before_the_plugin_goes() {
        let log = Log::default();
        let alive = Rc::new(Cell::new(true));
        let (stream_log, stream_alive, midi_log, midi_alive, seen) = (log.clone(), alive.clone(), log.clone(), alive.clone(), log.clone());
        let code = play(
            Box::new(Steady { level: 0.5, log: log.clone() }),
            make_blank,
            move |build| Some(Fake { _held: build(48_000.0, 2, 64), name: "stream", alive: stream_alive.clone(), log: stream_log.clone() }),
            move |queue| Some(Fake { _held: queue, name: "midi", alive: midi_alive.clone(), log: midi_log.clone() }),
            move |mut editor, mut poll, at_close| {
                second(&mut poll, editor.as_mut());
                at_close();
                // The editor and the poll are still here, as on macOS, where the process ends now.
                assert_eq!(seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner())[1..], ["midi stopped", "stream stopped"]);
                3
            },
        );
        assert_eq!(code, 3);
        HOST.with_borrow_mut(|slot| *slot = None);
        assert_eq!(*log.lock().unwrap_or_else(|poisoned| poisoned.into_inner()), ["prepare 48000 64", "midi stopped", "stream stopped", "plugin dropped"]);
    }

    #[test]
    fn the_window_opens_with_no_device() {
        let reached = Rc::new(Cell::new(false));
        let window_reached = reached.clone();
        let code = play(
            Box::new(Steady { level: 0.5, log: Log::default() }),
            make_blank,
            |_| None::<Fake<Callback>>,
            |_| None::<Fake<MidiHandle>>,
            move |mut editor, mut poll, at_close| {
                window_reached.set(true);
                second(&mut poll, editor.as_mut());
                HOST.with_borrow(|host| host.clone()).unwrap().perform(0, 0.25);
                second(&mut poll, editor.as_mut());
                at_close();
                0
            },
        );
        assert!(reached.get(), "the window was not opened");
        assert_eq!(code, 0);
    }

    #[test]
    fn a_stopped_output_is_opened_again_at_the_new_rate_with_the_same_values() {
        let log = Log::default();
        let alive = Rc::new(Cell::new(true));
        let current = Current::default();
        let opens = Rc::new(Cell::new(0));
        let midi_opens = Rc::new(Cell::new(0));
        let (stream_log, stream_alive, stream_current, stream_opens) = (log.clone(), alive.clone(), current.clone(), opens.clone());
        let (midi_log, midi_alive, midi_count) = (log.clone(), alive.clone(), midi_opens.clone());
        let seen = log.clone();
        play(
            Box::new(Steady { level: 0.5, log: log.clone() }),
            make_blank,
            move |build| {
                stream_opens.set(stream_opens.get() + 1);
                // The first device runs at 48 kHz; the second try finds none; then one at 44.1 kHz.
                let (rate, max_frames) = match stream_opens.get() {
                    1 => (48_000.0, 64),
                    2 => return None,
                    _ => (44_100.0, 128),
                };
                *stream_current.borrow_mut() = Some(build(rate, 2, max_frames));
                stream_alive.set(true);
                Some(Fake { _held: (), name: "stream", alive: stream_alive.clone(), log: stream_log.clone() })
            },
            move |queue| {
                midi_count.set(midi_count.get() + 1);
                Some(Fake { _held: queue, name: "midi", alive: midi_alive.clone(), log: midi_log.clone() })
            },
            |mut editor, mut poll, at_close| {
                assert_eq!(one_block(&current), [0.5; 4]);
                HOST.with_borrow(|host| host.clone()).unwrap().perform(0, 0.75);
                assert_eq!(one_block(&current), [0.75; 4]);
                second(&mut poll, editor.as_mut());
                assert_eq!(opens.get(), 1, "a running stream is left alone");

                alive.set(false); // the person changes the device's rate
                *current.borrow_mut() = None;
                second(&mut poll, editor.as_mut());
                assert_eq!((opens.get(), current.borrow().is_some()), (2, false), "tried once, and there was no device");
                second(&mut poll, editor.as_mut());
                assert_eq!((opens.get(), midi_opens.get()), (3, 2), "tried again a second later, and the MIDI input with it");
                assert_eq!(seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner())[1..], ["midi stopped", "stream stopped", "prepare 44100 128"]);
                assert_eq!(one_block(&current), [0.75; 4], "the value of before the change");
                at_close();
                0
            },
        );
    }
}
