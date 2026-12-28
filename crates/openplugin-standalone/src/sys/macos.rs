//! The standalone window on macOS. `openplugin_dri::cocoa::run_window` closes
//! through `terminate:`, which ends the process inside the call: nothing
//! after it runs, and no value is dropped. So the closing step also hangs on
//! the process's exit.

use std::ptr::null_mut;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::Once;

use openplugin_core::Editor;

use crate::Poll;

type AtClose = Box<dyn FnOnce()>;

/// The closing step that has not run yet. Set and taken on the main thread
/// only: AppKit calls `exit` there.
static AT_CLOSE: AtomicPtr<AtClose> = AtomicPtr::new(null_mut());

unsafe extern "C" {
    fn atexit(callback: extern "C" fn()) -> i32;
}

pub(crate) fn run_window(title: &str, editor: Box<dyn Editor>, poll: Poll, at_close: AtClose) -> i32 {
    at_exit(at_close);
    let code = openplugin_dri::cocoa::run_window(title, editor, Some(poll));
    close(); // a window that could not be made returns
    code
}

/// Run `at_close` when the process exits, unless [`close`] ran it before.
fn at_exit(at_close: AtClose) {
    static HOOK: Once = Once::new();
    // SAFETY: `on_exit` is a plain function that lives as long as the program.
    HOOK.call_once(|| unsafe {
        atexit(on_exit);
    });
    let old = AT_CLOSE.swap(Box::into_raw(Box::new(at_close)), Ordering::AcqRel);
    if !old.is_null() {
        // SAFETY: a non-null pointer here came from `Box::into_raw` above and is taken once.
        drop(unsafe { Box::from_raw(old) });
    }
}

extern "C" fn on_exit() {
    close();
}

fn close() {
    let step = AT_CLOSE.swap(null_mut(), Ordering::AcqRel);
    if !step.is_null() {
        // SAFETY: as in `at_exit`.
        (unsafe { Box::from_raw(step) })();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHILD: &str = "OPENPLUGIN_STANDALONE_EXIT_CHILD";

    /// The test runs itself again as a child that ends the way AppKit ends
    /// the standalone: `exit` with the closing step still waiting. It is the
    /// only test that touches `AT_CLOSE`: tests share the process.
    #[test]
    fn the_closing_step_runs_once_when_the_process_exits() {
        if std::env::var_os(CHILD).is_some() {
            at_exit(Box::new(|| eprintln!("closing step ran")));
            std::process::exit(0);
        }
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "sys::macos::tests::the_closing_step_runs_once_when_the_process_exits", "--nocapture"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(child.status.success());
        assert_eq!(String::from_utf8_lossy(&child.stderr).matches("closing step ran").count(), 1);
    }
}
