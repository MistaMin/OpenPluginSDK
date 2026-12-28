//! The standalone window on Windows: `openplugin_dri::win32::run_window` returns when the window closes.

use openplugin_core::Editor;

use crate::Poll;

pub(crate) fn run_window(title: &str, editor: Box<dyn Editor>, poll: Poll, at_close: Box<dyn FnOnce()>) -> i32 {
    let code = openplugin_dri::win32::run_window(title, editor, Some(poll));
    at_close();
    code
}
