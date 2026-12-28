//! The notice: a line at the bottom of the view about something the view could
//! not do. A child of the view's window, so it moves and goes with the view; a
//! click takes it away, and so does [`NOTICE_TIME`].

use super::tooltip::{draw_tip, tip_layout, PAD_X};
use super::{EditorView, Window};
use std::sync::Once;
use std::time::{Duration, Instant};
use x11rb::protocol::xproto::EventMask;

const NO_DIALOG_HELPER: &str = "Install zenity or kdialog to open and save files";
const NOTICE_TIME: Duration = Duration::from_secs(10);
/// From the notice to the view's edges, in points.
const MARGIN: f32 = 4.0;

/// The notice on screen.
pub(super) struct Notice {
    pub(super) window: Window,
    text: &'static str,
    lines: Vec<String>,
    /// Device pixels.
    size: (u32, u32),
    /// The view's size it was laid out for, in device pixels.
    view: (u32, u32),
    since: Instant,
}

impl EditorView {
    /// No file or folder dialog can be shown: tell the user, and the log once.
    pub(super) fn no_dialog_helper(&mut self) {
        static LOGGED: Once = Once::new();
        LOGGED.call_once(|| log::warn!("openplugin: {NO_DIALOG_HELPER}"));
        self.show_notice(NO_DIALOG_HELPER, Instant::now());
    }

    fn show_notice(&mut self, text: &'static str, since: Instant) {
        self.hide_notice();
        let view = self.win;
        let (lines, (w, h)) = tip_layout(text, view.0 as f32 / self.scale - 2.0 * (PAD_X + MARGIN));
        let size = (self.px(w), self.px(h));
        let x = (view.0 as i32 - size.0 as i32) / 2;
        let y = view.1 as i32 - size.1 as i32 - (MARGIN * self.scale) as i32;
        // The presses are the notice's own, so a click on it does not reach the control under it.
        let mask = EventMask::EXPOSURE | EventMask::BUTTON_PRESS;
        let Some(window) = self.make_window(None, (x.max(0), y.max(0)), size, mask) else { return };
        self.notice = Some(Notice { window, text, lines, size, view, since });
        self.paint_notice();
    }

    /// The notice goes after its time, and follows a view that changed its size.
    pub(super) fn notice_check(&mut self) {
        let Some(notice) = &self.notice else { return };
        if notice.since.elapsed() >= NOTICE_TIME {
            self.hide_notice();
        } else if notice.view != self.win {
            self.show_notice(notice.text, notice.since);
        }
    }

    pub(super) fn hide_notice(&mut self) {
        if let Some(notice) = self.notice.take() {
            self.drop_window(notice.window);
        }
    }

    pub(super) fn paint_notice(&mut self) {
        let Some(notice) = self.notice.take() else { return };
        let scale = self.scale;
        self.blit(notice.window, notice.size, |scene| draw_tip(&notice.lines, scene, notice.size.0 as f32 / scale, notice.size.1 as f32 / scale));
        self.notice = Some(notice);
    }
}
