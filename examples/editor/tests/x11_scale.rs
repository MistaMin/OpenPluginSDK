//! The size the editor opens at on a high-resolution Linux screen, through
//! CLAP and the shell ABI, for every place a scale can come from: the override,
//! the host, `Xft.dpi`, XSETTINGS and `GDK_SCALE` (`openplugin-dri`,
//! `x11/scale.rs`). The window's real size is read back from the server.
//!
//! The test changes the display's settings, so it never uses the display
//! `DISPLAY` names: it starts an Xvfb of its own. Without one installed it
//! prints `skipped` and passes. No harness: it sets environment variables, so
//! everything runs on the main thread.

#[cfg(not(target_os = "linux"))]
fn main() {
    println!("editor x11 scale: skipped: Linux only (0 tests run)");
}

#[cfg(target_os = "linux")]
fn main() {
    linux::run();
}

#[cfg(target_os = "linux")]
mod linux {
    use example_editor::{HEIGHT, WIDTH};
    use openplugin::targets::clap_abi::*;
    use openplugin::targets::shell::OpEditorHost;
    use std::cell::Cell;
    use std::ffi::{c_char, c_void, CStr};
    use std::io::{BufRead, BufReader};
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, CreateWindowAux, PropMode, WindowClass};
    use x11rb::rust_connection::RustConnection;
    use x11rb::wrapper::ConnectionExt as _;

    type Id = *mut c_void;

    unsafe extern "C" {
        fn op_editor_create(host: *const OpEditorHost) -> Id;
        fn op_editor_attach(editor: Id, parent: Id) -> u32;
        fn op_editor_destroy(editor: Id);
        fn op_editor_set_scale(editor: Id, scale: f64) -> u32;
        fn op_editor_display_scale() -> f64;
    }

    struct Server(Child);

    impl Drop for Server {
        fn drop(&mut self) {
            // SIGTERM: killed outright, it would leave its socket and lock file in /tmp.
            let _ = Command::new("kill").arg(self.0.id().to_string()).status();
            let _ = self.0.wait();
        }
    }

    /// An Xvfb on a display number no desktop uses, named in `DISPLAY`.
    fn server() -> Option<Server> {
        for number in 84..184 {
            let display = format!(":{number}");
            let args = [display.as_str(), "-displayfd", "1", "-screen", "0", "1280x1024x24", "-nolisten", "tcp", "-noreset"];
            let mut child = Command::new("Xvfb").args(args).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
            let mut line = String::new();
            // One line when it is ready; the end of the file when the number is taken.
            let ready = BufReader::new(child.stdout.take()?).read_line(&mut line).is_ok_and(|n| n > 0);
            let server = Server(child);
            if ready {
                unsafe { std::env::set_var("DISPLAY", &display) };
                return Some(server);
            }
        }
        panic!("no free display number for Xvfb");
    }

    /// What the sources say in one case; `None` is a source that is not there.
    #[derive(Clone, Copy, Default)]
    struct Setup {
        forced: Option<&'static str>,
        host: Option<f64>,
        xft: Option<&'static str>,
        /// `Xft/DPI` (dpi x 1024) and `Gdk/WindowScalingFactor`.
        xsettings: Option<(i32, i32)>,
        gdk: Option<&'static str>,
    }

    struct Desk {
        conn: RustConnection,
        root: u32,
        /// The settings daemon's window.
        daemon: u32,
    }

    impl Desk {
        fn window(&self) -> u32 {
            let id = self.conn.generate_id().unwrap();
            self.conn
                .create_window(0, id, self.root, 0, 0, 1200, 1000, 0, WindowClass::INPUT_OUTPUT, 0, &CreateWindowAux::new())
                .unwrap()
                .check()
                .unwrap();
            id
        }

        fn atom(&self, name: &str) -> u32 {
            self.conn.intern_atom(false, name.as_bytes()).unwrap().reply().unwrap().atom
        }

        fn apply(&self, setup: &Setup) {
            for (name, value) in [("OPENPLUGIN_EDITOR_SCALE", setup.forced), ("GDK_SCALE", setup.gdk)] {
                match value {
                    Some(value) => unsafe { std::env::set_var(name, value) },
                    None => unsafe { std::env::remove_var(name) },
                }
            }
            let resources = setup.xft.map(|dpi| format!("Xcursor.size:\t24\nXft.dpi:\t{dpi}\n")).unwrap_or_default();
            self.conn
                .change_property8(PropMode::REPLACE, self.root, AtomEnum::RESOURCE_MANAGER, AtomEnum::STRING, resources.as_bytes())
                .unwrap()
                .check()
                .unwrap();
            let (selection, property) = (self.atom("_XSETTINGS_S0"), self.atom("_XSETTINGS_SETTINGS"));
            let owner = if setup.xsettings.is_some() { self.daemon } else { 0 };
            self.conn.set_selection_owner(owner, selection, 0u32).unwrap().check().unwrap();
            if let Some((dpi, factor)) = setup.xsettings {
                let mut data = vec![0u8; 8];
                data.extend(2u32.to_le_bytes());
                for (name, value) in [("Gdk/WindowScalingFactor", factor), ("Xft/DPI", dpi)] {
                    data.extend([0, 0]);
                    data.extend((name.len() as u16).to_le_bytes());
                    data.extend(name.bytes());
                    data.resize(data.len().next_multiple_of(4), 0);
                    data.extend(1u32.to_le_bytes());
                    data.extend(value.to_le_bytes());
                }
                self.conn.change_property8(PropMode::REPLACE, self.daemon, property, property, &data).unwrap().check().unwrap();
            }
        }

        /// The size on the server of the one window inside `parent`.
        fn child(&self, parent: u32) -> (u32, u32) {
            let children = self.conn.query_tree(parent).unwrap().reply().unwrap().children;
            assert_eq!(children.len(), 1, "the view's window is the parent's only child");
            let g = self.conn.get_geometry(children[0]).unwrap().reply().unwrap();
            (u32::from(g.width), u32::from(g.height))
        }
    }

    impl Desk {
        /// Whether the window inside `parent` gets to be `size`: the view resizes it on a
        /// connection of its own, which the server may read after this one.
        fn becomes(&self, parent: u32, size: (u32, u32)) -> bool {
            let start = Instant::now();
            while self.child(parent) != size {
                if start.elapsed() > Duration::from_secs(5) {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            true
        }
    }

    thread_local! {
        /// The size the plugin last asked its host for.
        static ASKED: Cell<Option<(u32, u32)>> = const { Cell::new(None) };
    }

    unsafe extern "C" fn register_timer(_: *const clap_host, _: u32, id: *mut u32) -> bool {
        unsafe { *id = 1 };
        true
    }
    unsafe extern "C" fn unregister_timer(_: *const clap_host, _: u32) -> bool {
        true
    }
    unsafe extern "C" fn request_resize(_: *const clap_host, w: u32, h: u32) -> bool {
        ASKED.set(Some((w, h)));
        true
    }
    static TIMERS: clap_host_timer_support = clap_host_timer_support { register_timer: Some(register_timer), unregister_timer: Some(unregister_timer) };
    static GUI: clap_host_gui = clap_host_gui { resize_hints_changed: None, request_resize: Some(request_resize), request_show: None, request_hide: None, closed: None };

    unsafe extern "C" fn extension(_: *const clap_host, id: *const c_char) -> *const c_void {
        match unsafe { CStr::from_ptr(id) }.to_bytes_with_nul() {
            EXT_TIMER_SUPPORT => &TIMERS as *const clap_host_timer_support as *const c_void,
            EXT_GUI => &GUI as *const clap_host_gui as *const c_void,
            _ => std::ptr::null(),
        }
    }

    struct Plug {
        plugin: *const clap_plugin,
        gui: &'static clap_plugin_gui,
        timer: &'static clap_plugin_timer_support,
    }

    impl Plug {
        fn load() -> Plug {
            let host = Box::leak(Box::new(clap_host {
                clap_version: CLAP_VERSION,
                host_data: std::ptr::null_mut(),
                name: c"test".as_ptr(),
                vendor: c"test".as_ptr(),
                url: c"".as_ptr(),
                version: c"1".as_ptr(),
                get_extension: Some(extension),
                request_restart: None,
                request_process: None,
                request_callback: None,
            }));
            unsafe {
                let entry = &example_editor::clap_entry;
                assert!(entry.init.unwrap()(c"".as_ptr()));
                let factory = entry.get_factory.unwrap()(FACTORY_ID.as_ptr() as *const c_char) as *const clap_plugin_factory;
                let desc = (*factory).get_plugin_descriptor.unwrap()(factory, 0);
                let plugin = (*factory).create_plugin.unwrap()(factory, host, (*desc).id);
                assert!((*plugin).init.unwrap()(plugin));
                let extension = |id: &[u8]| (*plugin).get_extension.unwrap()(plugin, id.as_ptr() as *const c_char);
                let gui = &*(extension(EXT_GUI) as *const clap_plugin_gui);
                let timer = &*(extension(EXT_TIMER_SUPPORT) as *const clap_plugin_timer_support);
                Plug { plugin, gui, timer }
            }
        }

        fn set_scale(&self, scale: f64) -> bool {
            unsafe { self.gui.set_scale.unwrap()(self.plugin, scale) }
        }

        fn size(&self) -> (u32, u32) {
            let (mut w, mut h) = (0, 0);
            assert!(unsafe { self.gui.get_size.unwrap()(self.plugin, &mut w, &mut h) });
            (w, h)
        }

        /// Opened as a host does it: the size read and the window behind it.
        fn open(&self, desk: &Desk, host: Option<f64>) -> (u32, (u32, u32)) {
            assert!(unsafe { self.gui.create.unwrap()(self.plugin, WINDOW_API_X11.as_ptr() as *const c_char, false) });
            if let Some(scale) = host {
                self.set_scale(scale);
            }
            let size = self.size();
            let parent = desk.window();
            let window = clap_window { api: WINDOW_API_X11.as_ptr() as *const c_char, ptr: parent as usize as *mut c_void };
            assert!(unsafe { self.gui.set_parent.unwrap()(self.plugin, &window) });
            assert!(unsafe { self.gui.show.unwrap()(self.plugin) });
            assert_eq!(desk.child(parent), size, "the window is the size the host was told");
            (parent, size)
        }

        fn close(&self) {
            unsafe { self.gui.destroy.unwrap()(self.plugin) };
        }
    }

    fn px((w, h): (u32, u32), scale: f64) -> (u32, u32) {
        ((f64::from(w) * scale).round() as u32, (f64::from(h) * scale).round() as u32)
    }

    const DPI: i32 = 96 * 1024;

    fn cases() -> Vec<(&'static str, Setup, f64)> {
        let none = Setup::default();
        // Every source below the one a case is about says something else.
        let xft = Setup { xsettings: Some((3 * DPI, 3)), gdk: Some("3"), ..none };
        let xsettings = Setup { gdk: Some("3"), ..none };
        let host = Setup { xft: Some("288"), ..xft };
        let one = Setup { host: Some(1.0), ..none };
        // In this order: the first cases are a host that has never said anything but 1.
        let mut cases = vec![
            ("nothing is set", none, 1.0),
            ("the host only says 1, no desktop scale", one, 1.0),
            ("the host only says 1, Xft.dpi 192", Setup { xft: Some("192"), ..one }, 2.0),
            ("the host only says 1, XSETTINGS 2", Setup { xsettings: Some((2 * DPI, 2)), ..one }, 2.0),
            ("the host only says 1, GDK_SCALE 2", Setup { gdk: Some("2"), ..one }, 2.0),
            ("GDK_SCALE 1", Setup { gdk: Some("1"), ..none }, 1.0),
            ("GDK_SCALE 2", Setup { gdk: Some("2"), ..none }, 2.0),
            ("Xft/DPI 96", Setup { xsettings: Some((DPI, 1)), ..xsettings }, 1.0),
            ("Xft/DPI 192", Setup { xsettings: Some((2 * DPI, 0)), ..xsettings }, 2.0),
            ("WindowScalingFactor 2", Setup { xsettings: Some((-1, 2)), ..xsettings }, 2.0),
            ("Xft/DPI 192 and WindowScalingFactor 2 are 2, not 4", Setup { xsettings: Some((2 * DPI, 2)), ..xsettings }, 2.0),
            ("Xft.dpi 96", Setup { xft: Some("96"), ..xft }, 1.0),
            ("Xft.dpi 192", Setup { xft: Some("192"), ..xft }, 2.0),
            ("the host says 1.5", Setup { host: Some(1.5), ..host }, 1.5),
            ("the host says 2", Setup { host: Some(2.0), ..host }, 2.0),
            ("the host says 1 after another scale", Setup { host: Some(1.0), ..host }, 1.0),
            ("OPENPLUGIN_EDITOR_SCALE 1", Setup { forced: Some("1"), host: Some(3.0), ..host }, 1.0),
            ("OPENPLUGIN_EDITOR_SCALE 2", Setup { forced: Some("2"), host: Some(3.0), ..host }, 2.0),
            ("every source says 2: 2", Setup { forced: None, host: Some(2.0), xft: Some("192"), xsettings: Some((2 * DPI, 2)), gdk: Some("2") }, 2.0),
        ];
        // Bad values: the next source is asked.
        for bad in ["0", "-2", "nan", "inf", "1000", "big", ""] {
            cases.push(("a bad GDK_SCALE", Setup { gdk: Some(bad), ..none }, 1.0));
            cases.push(("a bad Xft.dpi", Setup { xft: Some(if bad == "1000" { "96000" } else { bad }), gdk: Some("2"), ..none }, 2.0));
            cases.push(("a bad override", Setup { forced: Some(bad), host: Some(2.0), ..none }, 2.0));
        }
        for bad in [0, -1, i32::MIN, i32::MAX] {
            cases.push(("bad XSETTINGS", Setup { xsettings: Some((bad, bad)), gdk: Some("2"), ..none }, 2.0));
        }
        for bad in [0.0, -2.0, f64::NAN, f64::INFINITY, 1e9] {
            cases.push(("a bad host scale", Setup { host: Some(bad), xft: Some("192"), ..none }, 2.0));
        }
        cases
    }

    pub fn run() {
        let Some(_server) = server() else {
            println!("editor x11 scale: skipped: Xvfb is not installed");
            return;
        };
        let (conn, screen) = RustConnection::connect(None).unwrap();
        let root = conn.setup().roots[screen].root;
        let mut desk = Desk { conn, root, daemon: 0 };
        desk.daemon = desk.window();
        let points = (WIDTH, HEIGHT);
        let plug = Plug::load();
        let cases = cases();
        let mut wrong = 0;

        // An open editor whose host has only ever said 1, however often: nothing changes.
        desk.apply(&Setup { xft: Some("192"), ..Setup::default() });
        let (parent, _) = plug.open(&desk, None);
        ASKED.set(None);
        let taken = plug.set_scale(1.0) || plug.set_scale(1.0);
        unsafe { plug.timer.on_timer.unwrap()(plug.plugin, 1) };
        let ok = !taken && ASKED.take().is_none() && desk.child(parent) == px(points, 2.0);
        wrong += usize::from(!ok);
        println!("{} set_scale(1) twice on an open editor at 2: window {:?}", if ok { "ok   " } else { "WRONG" }, desk.child(parent));
        plug.close();

        for (name, setup, scale) in &cases {
            desk.apply(setup);
            let want = px(points, *scale);

            // CLAP: opened, resized, closed and opened again.
            let (parent, clap) = plug.open(&desk, setup.host);
            let larger = px((points.0 * 3 / 2, points.1 * 3 / 2), *scale);
            let resized = unsafe { plug.gui.set_size.unwrap()(plug.plugin, larger.0, larger.1) } && desk.becomes(parent, larger) && plug.size() == larger;
            plug.close();
            let (_, again) = plug.open(&desk, setup.host);
            plug.close();

            // The shell ABI, as the VST3 shell calls it.
            let shell = unsafe {
                let host = OpEditorHost { context: std::ptr::null_mut(), begin_edit: None, perform_edit: None, end_edit: None };
                let taken = setup.host.is_some_and(|scale| op_editor_set_scale(std::ptr::null_mut(), scale) == 1);
                let expected = if taken { setup.host.unwrap() } else { op_editor_display_scale() };
                let editor = op_editor_create(&host);
                if let Some(scale) = setup.host {
                    assert_eq!(op_editor_set_scale(editor, scale) == 1, taken, "{name}: the answer without an editor is the editor's");
                }
                let parent = desk.window();
                assert_eq!(op_editor_attach(editor, parent as usize as Id), 1);
                let size = desk.child(parent);
                op_editor_destroy(editor);
                assert_eq!(size, px(points, expected), "{name}: the scale told before an editor exists is the editor's");
                size
            };

            let ok = clap == want && again == want && shell == want && resized;
            wrong += usize::from(!ok);
            println!(
                "{} {name}: want {want:?}, CLAP {clap:?}, reopened {again:?}, shell {shell:?}, resize {}",
                if ok { "ok   " } else { "WRONG" },
                if resized { "ok" } else { "wrong" }
            );
        }

        // The host changes the scale of an open editor: the window follows at
        // once and the host is asked for the new size, once.
        desk.apply(&Setup::default());
        let (parent, _) = plug.open(&desk, None);
        ASKED.set(None);
        // 2, then back to 1, then 1 again, which is no change.
        for (scale, want) in [(2.0, Some(px(points, 2.0))), (1.0, Some(points)), (1.0, None)] {
            let followed = plug.set_scale(scale) && desk.becomes(parent, px(points, scale));
            unsafe { plug.timer.on_timer.unwrap()(plug.plugin, 1) };
            let asked = ASKED.take();
            unsafe { plug.timer.on_timer.unwrap()(plug.plugin, 1) };
            let ok = followed && asked == want && ASKED.take().is_none();
            wrong += usize::from(!ok);
            println!("{} set_scale({scale}) on an open editor: window {:?}, asked {asked:?}", if ok { "ok   " } else { "WRONG" }, desk.child(parent));
        }
        plug.close();

        assert_eq!(wrong, 0, "{wrong} of {} cases wrong", cases.len() + 4);
        println!("editor x11 scale: {} cases passed", cases.len() + 4);
    }
}
