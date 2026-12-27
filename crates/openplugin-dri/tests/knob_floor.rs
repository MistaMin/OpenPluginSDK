//! A lit knob reflects the plate of its own draw list, whatever the process-wide knob floor is.
//!
//! In a test binary of its own: the writer below would reach the knobs that other tests draw without a plate.

use std::sync::atomic::{AtomicBool, Ordering};

use openplugin_dri::goodlookindri::color::Color as Floor;
use openplugin_dri::goodlookindri::draw::set_knob_floor;
use openplugin_dri::{Color, SceneCanvas, draw_faceplate, draw_knob};

/// GoodLookin DRI's knob floor is one colour for the whole process, and anyone may set it without the paint lock:
/// `draw_faceplate`, `draw_knob` and `set_knob_floor` are public. A write between a frame's own and the bake of its
/// knob gave that knob the reflections of another plate.
#[test]
fn a_knob_on_a_plate_ignores_a_floor_set_on_another_thread() {
    let mut canvas = SceneCanvas::new(120.0, 120.0);
    let mut shot = || {
        let frame = canvas.frame(1.0, |dl| {
            draw_faceplate(dl, 120.0, 120.0, "Navy");
            draw_knob(dl, 60.0, 50.0, 30.0, 0.5, "GAIN", "0 dB", "Brit", Color::RED);
        });
        frame.pixels.to_vec()
    };
    let alone = shot();
    let stop = AtomicBool::new(false);
    let worst = std::thread::scope(|s| {
        s.spawn(|| {
            while !stop.load(Ordering::Relaxed) {
                set_knob_floor(Floor(0xff13_0406)); // the Redline plate
            }
        });
        let worst = (0..40).map(|_| shot().iter().zip(&alone).filter(|(a, b)| a != b).count()).max();
        stop.store(true, Ordering::Relaxed);
        worst
    });
    assert_eq!(worst, Some(0), "pixels that differ from the frame painted alone");
}
