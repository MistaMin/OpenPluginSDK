//! MIDI on every machine: the list answers, and an unknown id fails.
//!
//! macOS and Linux can also make a virtual source in this process and send it
//! a note, a clock and a system exclusive, with no device and no sound. That
//! test is ignored. Windows winmm has no virtual MIDI ports, so it has no
//! such test.

#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::sync::Arc;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::time::{Duration, Instant};

use openplugin_device::{DeviceError, midi_inputs, open_midi_input};

#[test]
fn listing_answers_and_an_unknown_id_is_rejected() {
    match midi_inputs() {
        Ok(ports) => {
            let mut ids: Vec<_> = ports.iter().map(|port| port.id.clone()).collect();
            let count = ids.len();
            ids.sort();
            ids.dedup();
            assert_eq!(ids.len(), count, "{ports:?}");
            for port in &ports {
                assert!(!port.id.is_empty(), "{port:?}");
            }
        }
        Err(DeviceError::NoSystem) => {}
        Err(error) => panic!("{error}"),
    }
    let error = open_midi_input("no such midi port", |_| {}).unwrap_err();
    assert!(matches!(error, DeviceError::UnknownDevice | DeviceError::NoSystem), "{error}");
}

#[test]
fn a_midi_input_can_move_to_another_thread() {
    fn is_send<T: Send>() {}
    is_send::<openplugin_device::MidiInput>();
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
struct Seen {
    count: AtomicUsize,
    note: AtomicBool,
    clock: AtomicBool,
    other: AtomicBool,
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl Seen {
    fn new() -> Arc<Self> {
        Arc::new(Self { count: AtomicUsize::new(0), note: AtomicBool::new(false), clock: AtomicBool::new(false), other: AtomicBool::new(false) })
    }

    fn observe(&self, message: &[u8]) {
        self.count.fetch_add(1, Ordering::Release);
        if message == [0x90, 0x3C, 0x40] {
            self.note.store(true, Ordering::Release);
        } else if message == [0xF8] {
            self.clock.store(true, Ordering::Release);
        } else {
            self.other.store(true, Ordering::Release);
        }
    }

    fn ready(&self) -> bool {
        self.note.load(Ordering::Acquire) && self.clock.load(Ordering::Acquire)
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn wait_until(timeout: Duration, mut done: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    done()
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "creates a virtual CoreMIDI source and sends no sound"]
fn a_virtual_source_delivers_a_note_and_a_clock_then_stops() {
    use std::ffi::{CString, c_void};

    const UTF8: u32 = 0x0800_0100;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFStringCreateWithCString(alloc: *const c_void, text: *const u8, encoding: u32) -> *const c_void;
        fn CFRelease(value: *const c_void);
    }
    #[link(name = "CoreMIDI", kind = "framework")]
    unsafe extern "C" {
        fn MIDIClientCreate(name: *const c_void, notify: *mut c_void, refcon: *mut c_void, out_client: *mut u32) -> i32;
        fn MIDIClientDispose(client: u32) -> i32;
        fn MIDISourceCreate(client: u32, name: *const c_void, out_source: *mut u32) -> i32;
        fn MIDIEndpointDispose(endpoint: u32) -> i32;
        fn MIDIPacketListInit(list: *mut u8) -> *mut u8;
        fn MIDIPacketListAdd(list: *mut u8, list_size: usize, cur: *mut u8, time: u64, n_data: usize, data: *const u8) -> *mut u8;
        fn MIDIReceived(source: u32, list: *const u8) -> i32;
        fn mach_absolute_time() -> u64;
    }

    let listed = midi_inputs().expect("CoreMIDI");
    let _ = listed;
    let label = format!("op-midi-{}", std::process::id());
    let c_label = CString::new(label.clone()).unwrap();
    // SAFETY: the C string and the outputs live for these calls. A null
    // notify proc is allowed (MIDIServices.h). The string is released here.
    let (client, source) = unsafe {
        let name = CFStringCreateWithCString(std::ptr::null(), c_label.as_ptr().cast(), UTF8);
        assert!(!name.is_null());
        let mut client = 0u32;
        let status = MIDIClientCreate(name, std::ptr::null_mut(), std::ptr::null_mut(), &mut client);
        assert_eq!(status, 0, "MIDIClientCreate {status}");
        let mut source = 0u32;
        let status = MIDISourceCreate(client, name, &mut source);
        CFRelease(name);
        assert_eq!(status, 0, "MIDISourceCreate {status}");
        (client, source)
    };

    let port = wait_until(Duration::from_secs(2), || midi_inputs().ok().and_then(|ports| ports.into_iter().find(|port| port.name == label)).is_some());
    assert!(port, "the virtual source was not listed");
    let port = midi_inputs().unwrap().into_iter().find(|port| port.name == label).unwrap();

    let seen = Seen::new();
    let watch = Arc::clone(&seen);
    let input = open_midi_input(&port.id, move |message| watch.observe(message)).unwrap();
    send_mac(source, &[&[0x90, 0x3C, 0x40], &[0xF8], &[0xF0, 0x7E, 0x00, 0xF7]]);
    assert!(wait_until(Duration::from_secs(2), || seen.ready()), "note or clock missing, count {}", seen.count.load(Ordering::Acquire));
    std::thread::sleep(Duration::from_millis(100));
    assert!(!seen.other.load(Ordering::Acquire), "system exclusive or an extra message was delivered");
    assert_eq!(seen.count.load(Ordering::Acquire), 2);
    let delivered = seen.count.load(Ordering::Acquire);
    drop(input);
    send_mac(source, &[&[0x90, 0x3C, 0x40]]);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(seen.count.load(Ordering::Acquire), delivered, "the callback ran after drop");

    let seen = Seen::new();
    let watch = Arc::clone(&seen);
    let input = open_midi_input(&port.id, move |message| watch.observe(message)).unwrap();
    // SAFETY: `source` is the virtual source created above.
    unsafe { MIDIEndpointDispose(source) };
    let removed = wait_until(Duration::from_secs(2), || !input.is_connected());
    println!("virtual source: note and clock delivered, silent after drop, removed={removed}");
    assert!(removed, "disposing the source did not clear is_connected");
    drop(input);
    // SAFETY: `client` is the test client. The library keeps its own client,
    // so this is not the last client in the process (MIDIServices.h).
    unsafe { MIDIClientDispose(client) };

    fn send_mac(source: u32, packets: &[&[u8]]) {
        let mut storage = [0u8; 512];
        // SAFETY: `storage` is a 512-byte packet list. Each added packet fits,
        // and it stays alive until MIDIReceived returns.
        unsafe {
            let mut cursor = MIDIPacketListInit(storage.as_mut_ptr());
            assert!(!cursor.is_null());
            let now = mach_absolute_time();
            for (index, packet) in packets.iter().enumerate() {
                cursor = MIDIPacketListAdd(storage.as_mut_ptr(), storage.len(), cursor, now.wrapping_add(index as u64 + 1), packet.len(), packet.as_ptr());
                assert!(!cursor.is_null());
            }
            let status = MIDIReceived(source, storage.as_ptr());
            assert_eq!(status, 0, "MIDIReceived {status}");
        }
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::{CString, c_void};

    const UTF8: u32 = 0x0800_0100;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        pub(super) fn CFStringCreateWithCString(alloc: *const c_void, text: *const u8, encoding: u32) -> *const c_void;
        pub(super) fn CFRelease(value: *const c_void);
    }
    #[link(name = "CoreMIDI", kind = "framework")]
    unsafe extern "C" {
        pub(super) static kMIDIPropertyOffline: *const c_void;
        pub(super) fn MIDIClientCreate(name: *const c_void, notify: *mut c_void, refcon: *mut c_void, out_client: *mut u32) -> i32;
        pub(super) fn MIDIClientDispose(client: u32) -> i32;
        pub(super) fn MIDISourceCreate(client: u32, name: *const c_void, out_source: *mut u32) -> i32;
        pub(super) fn MIDIEndpointDispose(endpoint: u32) -> i32;
        pub(super) fn MIDIObjectSetIntegerProperty(object: u32, property: *const c_void, value: i32) -> i32;
        pub(super) fn MIDIPacketListInit(list: *mut u8) -> *mut u8;
        pub(super) fn MIDIPacketListAdd(list: *mut u8, list_size: usize, cur: *mut u8, time: u64, n_data: usize, data: *const u8) -> *mut u8;
        pub(super) fn MIDIReceived(source: u32, list: *const u8) -> i32;
        pub(super) fn mach_absolute_time() -> u64;
    }

    pub(super) fn virtual_source(label: &str) -> (u32, u32) {
        let c_label = CString::new(label).unwrap();
        // SAFETY: the C string and the outputs live for these calls. A null
        // notify proc is allowed (MIDIServices.h). The string is released here.
        unsafe {
            let name = CFStringCreateWithCString(std::ptr::null(), c_label.as_ptr().cast(), UTF8);
            assert!(!name.is_null());
            let mut client = 0u32;
            let status = MIDIClientCreate(name, std::ptr::null_mut(), std::ptr::null_mut(), &mut client);
            assert_eq!(status, 0, "MIDIClientCreate {status}");
            let mut source = 0u32;
            let status = MIDISourceCreate(client, name, &mut source);
            CFRelease(name);
            assert_eq!(status, 0, "MIDISourceCreate {status}");
            (client, source)
        }
    }

    pub(super) fn send(source: u32, packets: &[&[u8]]) {
        let mut storage = [0u8; 512];
        // SAFETY: `storage` is a 512-byte packet list. Each added packet fits,
        // and it stays alive until MIDIReceived returns.
        unsafe {
            let mut cursor = MIDIPacketListInit(storage.as_mut_ptr());
            assert!(!cursor.is_null());
            let now = mach_absolute_time();
            for (index, packet) in packets.iter().enumerate() {
                cursor = MIDIPacketListAdd(storage.as_mut_ptr(), storage.len(), cursor, now.wrapping_add(index as u64 + 1), packet.len(), packet.as_ptr());
                assert!(!cursor.is_null());
            }
            let status = MIDIReceived(source, storage.as_ptr());
            assert_eq!(status, 0, "MIDIReceived {status}");
        }
    }

    pub(super) fn find(label: &str) -> Option<String> {
        super::midi_inputs().ok()?.into_iter().find(|port| port.name == label).map(|port| port.id)
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "creates a virtual CoreMIDI source and sends no sound"]
fn dropping_the_input_inside_its_callback_returns() {
    let _ = midi_inputs().expect("CoreMIDI");
    let label = format!("op-midi-drop-{}", std::process::id());
    let (client, source) = mac::virtual_source(&label);
    let port = wait_until(Duration::from_secs(2), || mac::find(&label).is_some());
    assert!(port, "the virtual source was not listed");
    let id = mac::find(&label).unwrap();

    let hold = Arc::new(std::sync::Mutex::new(None));
    let slot = Arc::clone(&hold);
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&calls);
    let input = open_midi_input(&id, move |message| {
        let n = seen.fetch_add(1, Ordering::AcqRel);
        assert_eq!(n, 0, "a later message was delivered, {message:?}");
        drop(slot.lock().expect("lock").take());
    })
    .unwrap();
    *hold.lock().expect("lock") = Some(input);

    let (done, finished) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        if finished.recv_timeout(Duration::from_secs(3)).is_err() {
            eprintln!("drop inside the MIDI callback did not return");
            std::process::exit(1);
        }
    });
    // Two notes in one packet. The callback drops the input on the first.
    mac::send(source, &[&[0x90, 0x3C, 0x40, 0x3E, 0x40]]);
    assert!(wait_until(Duration::from_secs(2), || calls.load(Ordering::Acquire) == 1), "the callback did not run");
    mac::send(source, &[&[0x90, 0x3C, 0x40]]);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(calls.load(Ordering::Acquire), 1, "the callback ran after the drop");
    let _ = done.send(());
    println!("virtual source: drop inside the callback returned, one message");
    unsafe {
        mac::MIDIEndpointDispose(source);
        mac::MIDIClientDispose(client);
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "creates a virtual CoreMIDI source and sends no sound"]
fn an_offline_source_is_not_connected_and_cannot_be_opened() {
    let _ = midi_inputs().expect("CoreMIDI");
    let label = format!("op-midi-off-{}", std::process::id());
    let (client, source) = mac::virtual_source(&label);
    assert!(wait_until(Duration::from_secs(2), || mac::find(&label).is_some()), "the virtual source was not listed");
    let id = mac::find(&label).unwrap();
    let input = open_midi_input(&id, |_| {}).unwrap();
    assert!(input.is_connected());
    // SAFETY: `source` is the virtual source this test created.
    // kMIDIPropertyOffline 1 means temporarily absent (MIDIServices.h).
    let status = unsafe { mac::MIDIObjectSetIntegerProperty(source, mac::kMIDIPropertyOffline, 1) };
    assert_eq!(status, 0, "MIDIObjectSetIntegerProperty {status}");
    let gone = wait_until(Duration::from_secs(2), || !input.is_connected() && mac::find(&label).is_none());
    let again = open_midi_input(&id, |_| {}).unwrap_err();
    println!("virtual source: offline connected={} open={again:?}", input.is_connected());
    assert!(gone, "an offline source stayed listed or connected");
    assert!(matches!(again, DeviceError::UnknownDevice), "{again}");
    drop(input);
    unsafe {
        mac::MIDIEndpointDispose(source);
        mac::MIDIClientDispose(client);
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "creates a virtual CoreMIDI source and sends no sound"]
fn a_removed_source_is_gone_when_another_client_was_first() {
    if std::env::var_os("OP_MIDI_OTHER_CLIENT_FIRST").is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--nocapture", "a_removed_source_is_gone_when_another_client_was_first", "--exact"])
            .env("OP_MIDI_OTHER_CLIENT_FIRST", "1")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{}\n{text}", String::from_utf8_lossy(&output.stderr));
        let line = text.lines().find(|line| line.contains("other client first: removed=true")).expect(&text);
        println!("{line}");
        return;
    }
    // This process has no MIDI client yet. This one is first, and it has no
    // run loop. The library client is created by the open below.
    let label = format!("op-midi-first-{}", std::process::id());
    let (client, source) = mac::virtual_source(&label);
    assert!(wait_until(Duration::from_secs(2), || mac::find(&label).is_some()), "the virtual source was not listed");
    let id = mac::find(&label).unwrap();
    let input = open_midi_input(&id, |_| {}).unwrap();
    unsafe { mac::MIDIEndpointDispose(source) };
    let removed = wait_until(Duration::from_secs(2), || !input.is_connected());
    let again = open_midi_input(&id, |_| {}).unwrap_err();
    println!("other client first: removed={removed} open={again:?}");
    assert!(removed, "disposing the source did not clear is_connected");
    assert!(matches!(again, DeviceError::UnknownDevice), "{again}");
    drop(input);
    unsafe { mac::MIDIClientDispose(client) };
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "creates a virtual ALSA port and sends no sound"]
fn a_virtual_port_delivers_a_note_and_a_clock_then_stops() {
    use std::ffi::{CString, c_void};

    #[repr(C)]
    struct SeqAddr {
        client: u8,
        port: u8,
    }
    #[repr(C)]
    struct SeqEvent {
        type_: u8,
        flags: u8,
        tag: u8,
        queue: u8,
        time_tick: u32,
        time_pad: u32,
        source: SeqAddr,
        dest: SeqAddr,
        data: [u8; 12],
    }
    const _: () = assert!(size_of::<SeqEvent>() == 28);

    unsafe extern "C" {
        fn dlopen(path: *const u8, mode: i32) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const u8) -> *mut c_void;
    }
    // SAFETY: libasound.so.2 is opened with RTLD_NOW (2). The handle is kept
    // for the process. Each symbol is the function of that name.
    let lib = unsafe { dlopen(c"libasound.so.2".as_ptr().cast(), 2) };
    assert!(!lib.is_null(), "libasound.so.2");
    let sym = |name: &std::ffi::CStr| -> *mut c_void {
        let found = unsafe { dlsym(lib, name.as_ptr().cast()) };
        assert!(!found.is_null(), "{}", name.to_string_lossy());
        found
    };
    let open: unsafe extern "C" fn(*mut *mut c_void, *const u8, i32, i32) -> i32 = unsafe { std::mem::transmute(sym(c"snd_seq_open")) };
    let close: unsafe extern "C" fn(*mut c_void) -> i32 = unsafe { std::mem::transmute(sym(c"snd_seq_close")) };
    let set_name: unsafe extern "C" fn(*mut c_void, *const u8) -> i32 = unsafe { std::mem::transmute(sym(c"snd_seq_set_client_name")) };
    let create_port: unsafe extern "C" fn(*mut c_void, *const u8, u32, u32) -> i32 = unsafe { std::mem::transmute(sym(c"snd_seq_create_simple_port")) };
    let delete_port: unsafe extern "C" fn(*mut c_void, i32) -> i32 = unsafe { std::mem::transmute(sym(c"snd_seq_delete_simple_port")) };
    let client_id: unsafe extern "C" fn(*mut c_void) -> i32 = unsafe { std::mem::transmute(sym(c"snd_seq_client_id")) };
    let output: unsafe extern "C" fn(*mut c_void, *mut SeqEvent) -> i32 = unsafe { std::mem::transmute(sym(c"snd_seq_event_output")) };
    let drain: unsafe extern "C" fn(*mut c_void) -> i32 = unsafe { std::mem::transmute(sym(c"snd_seq_drain_output")) };

    let mut seq = std::ptr::null_mut();
    // SAFETY: `seq` is a live output. "default" is the sequencer name.
    let status = unsafe { open(&mut seq, c"default".as_ptr().cast(), 3, 0) };
    assert!(status >= 0 && !seq.is_null(), "snd_seq_open {status}");
    let label = format!("op-midi-{}", std::process::id());
    let c_label = CString::new(label.clone()).unwrap();
    unsafe {
        set_name(seq, c_label.as_ptr().cast());
        let port = create_port(seq, c_label.as_ptr().cast(), (1 << 0) | (1 << 5), 1 << 1);
        assert!(port >= 0, "create_simple_port {port}");
        let client = client_id(seq);
        assert!((0..=255).contains(&client), "client {client}");

        let found = wait_until(Duration::from_secs(2), || midi_inputs().ok().and_then(|ports| ports.into_iter().find(|item| item.name == label)).is_some());
        assert!(found, "the virtual port was not listed");
        let found = midi_inputs().unwrap().into_iter().find(|item| item.name == label).unwrap();
        let seen = Seen::new();
        let watch = Arc::clone(&seen);
        let input = open_midi_input(&found.id, move |message| watch.observe(message)).unwrap();
        send_linux(seq, output, drain, client as u8, port as u8);
        assert!(wait_until(Duration::from_secs(2), || seen.ready()), "note or clock missing, count {}", seen.count.load(Ordering::Acquire));
        std::thread::sleep(Duration::from_millis(100));
        assert!(!seen.other.load(Ordering::Acquire), "system exclusive or an extra message was delivered");
        assert_eq!(seen.count.load(Ordering::Acquire), 2);
        let delivered = seen.count.load(Ordering::Acquire);
        drop(input);
        send_linux(seq, output, drain, client as u8, port as u8);
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(seen.count.load(Ordering::Acquire), delivered, "the callback ran after drop");

        let watch = Seen::new();
        let flag = Arc::clone(&watch);
        let input = open_midi_input(&found.id, move |message| flag.observe(message)).unwrap();
        let status = delete_port(seq, port);
        assert!(status >= 0, "delete_simple_port {status}");
        let removed = wait_until(Duration::from_secs(2), || !input.is_connected());
        println!("virtual port: note and clock delivered, silent after drop, removed={removed}");
        assert!(removed, "deleting the port did not clear is_connected");
        drop(input);
        close(seq);
    }

    fn send_linux(
        seq: *mut c_void,
        output: unsafe extern "C" fn(*mut c_void, *mut SeqEvent) -> i32,
        drain: unsafe extern "C" fn(*mut c_void) -> i32,
        client: u8,
        port: u8,
    ) {
        let mut event = zero_event(client, port);
        event.type_ = 6;
        event.data[1] = 0x3C;
        event.data[2] = 0x40;
        emit(seq, output, drain, &mut event);
        let mut event = zero_event(client, port);
        event.type_ = 36;
        emit(seq, output, drain, &mut event);
        let sysex = [0xF0u8, 0x7E, 0x00, 0xF7];
        let mut event = zero_event(client, port);
        event.type_ = 130;
        event.flags = 4;
        event.data[..4].copy_from_slice(&4u32.to_ne_bytes());
        // SAFETY: the pointer sits at offset 4 of the packed ext data, which
        // is 4-byte aligned in the 28-byte event (asequencer.h). `sysex` lives
        // until drain returns.
        unsafe { std::ptr::write_unaligned(event.data.as_mut_ptr().add(4).cast::<*const u8>(), sysex.as_ptr()) };
        emit(seq, output, drain, &mut event);
    }

    fn zero_event(client: u8, port: u8) -> SeqEvent {
        SeqEvent {
            type_: 0,
            flags: 0,
            tag: 0,
            queue: 253,
            time_tick: 0,
            time_pad: 0,
            source: SeqAddr { client, port },
            dest: SeqAddr { client: 254, port: 253 },
            data: [0; 12],
        }
    }

    fn emit(seq: *mut c_void, output: unsafe extern "C" fn(*mut c_void, *mut SeqEvent) -> i32, drain: unsafe extern "C" fn(*mut c_void) -> i32, event: &mut SeqEvent) {
        // SAFETY: `seq` is the open sequencer and `event` is a snd_seq_event.
        let status = unsafe { output(seq, event) };
        assert!(status >= 0, "snd_seq_event_output {status}");
        let status = unsafe { drain(seq) };
        assert!(status >= 0, "snd_seq_drain_output {status}");
    }
}
