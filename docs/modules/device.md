# `openplugin-device`: Audio devices of the machine

## Purpose

Lists the machine's audio devices and runs one for a standalone plugin: CoreAudio on macOS, WASAPI on Windows, ALSA on Linux. MIDI inputs use CoreMIDI, winmm and the ALSA sequencer. The system calls are declared by hand in `src/sys/` and `src/midi_sys/`; the crate has no dependencies. `openplugin-standalone` is the only SDK crate that uses it.

## Example

```rust
use openplugin_device::{open_output, StreamRequest};

let stream = open_output(&StreamRequest::default(), |format| {
    let mut player = MyPlayer::new(format.sample_rate, format.max_frames); // may allocate
    move |out: &mut [f32]| player.fill(out) // audio thread: must not
})?;
assert!(stream.is_running()); // false: device gone, open a new stream
```

## Pitfalls

- **The format comes from the device.** `build` gets it before the first block. `block_frames` is a wish; size buffers from `StreamFormat::max_frames`, and expect a different number of frames in each callback.
- **An input and an output are two streams with two clocks.** Joining them needs a queue.
- **Dropping the `Stream` stops the sound.** Keep it.
- **Recording needs the user's permission** on macOS; `open_input` asks, `inputs` does not.

## MIDI input

```rust
use openplugin_device::open_midi_input;

let ports = openplugin_device::midi_inputs()?;
if let Some(port) = ports.first() {
    let input = open_midi_input(&port.id, |message| {
        let _status = message[0]; // one to three bytes
    })?;
    assert!(input.is_connected()); // false: the device is gone, or the callback panicked
}
```

## MIDI pitfalls

- **A message is one to three bytes and starts with a status byte.** System exclusive is left out, including a long one split across several events. It is not turned into notes.
- **The callback runs on the system's MIDI thread.** It must return, and it must not allocate, lock or block. Drop an input outside every MIDI callback. Dropping a different input from inside a callback hangs on macOS. Dropping an input from inside its own callback does not wait: the callback is not called again, and the port stays open until the program ends. A panic makes `is_connected` false, and the callback is not called again. Call `is_connected` from outside the callback. Ask it regularly: a device that leaves and returns between two calls is not noticed. Once a call has seen it gone, `is_connected` stays false.
- **macOS asks the source whether it is still there.** `is_connected` is false when the source is offline or gone, and opening that id is `UnknownDevice`. This does not depend on which MIDI client the program created first. A source that stays listed and sends nothing is not noticed. The client's run loop keeps the port list current.
- **Windows has no virtual MIDI ports.** The id is the port's name, with a counter when two share a name, because the port number changes when a device is plugged in. An open input remembers the device interface path as well, so two devices with one name stay distinct after the first is unplugged. If that path cannot be read at open, the id is the match. A later list of the same name whose path cannot be read still counts as the open input. `is_connected` is false when a complete list no longer contains it, or the callback panicked. One failed caps call leaves the stored state alone.
- **A Linux id is the client name and the port name.** The client and port numbers change. A port that goes away is announced by the system client. A port that stays and sends nothing is not noticed. A port that does not allow routing is not listed.

<!-- BEGIN:GENERATED api -->
### Crate root (`openplugin_device`)

- `DeviceInfo` (struct) — One audio device, as `outputs` or `inputs` lists it
- `StreamRequest` (struct) — What to open
- `StreamFormat` (struct) — What a stream really runs at
- `DeviceError` (enum) — Why a device call failed
- `outputs` (fn) — The devices that play, the default one first
- `inputs` (fn) — The devices that record, the default one first
- `open_output` (fn) — Open a device for playing and start it
- `open_input` (fn) — Open a device for recording and start it
- `MidiInput` (struct) — An open MIDI input
- `MidiPort` (struct) — One MIDI input port, as `midi_inputs` lists it
- `midi_inputs` (fn) — The ports a keyboard or another program sends from
- `open_midi_input` (fn) — Open a port
- `Stream` (struct) — An open stream
<!-- END:GENERATED -->
