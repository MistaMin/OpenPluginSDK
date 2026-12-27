//! Every control of every theme in every state, in pixels.

use openplugin_dri::goodlookindri::color::Color;
use openplugin_dri::goodlookindri::scene::{Point, Rect, Scene};
use openplugin_dri::theme::{KNOB_M, ROW, State, Theme, contrast};
use openplugin_dri::{SceneCanvas, draw_faceplate};

const SIZE: (f32, f32) = (150.0, 160.0);

type Draw = fn(&Theme, &mut Scene, Rect, State);

fn states() -> [(&'static str, State); 6] {
    let mut disabled = State::default();
    disabled.disabled = true;
    let mut automated = State::default();
    automated.automated = true;
    [
        ("idle", State::default()),
        ("hover", State::of(true, false, false)),
        ("pressed", State::of(true, true, false)),
        ("focused", State::of(false, false, true)),
        ("disabled", disabled),
        ("automated", automated),
    ]
}

fn controls() -> [(&'static str, Rect, Draw); 8] {
    let row = Rect::new(35.0, 35.0, 80.0, ROW);
    [
        (
            "knob",
            Rect::new(35.0, 35.0, KNOB_M.0, KNOB_M.1),
            |t, s, r, x| t.knob(s, r, "Gain", "+3.0 dB", 0.7, 0.5, x),
        ),
        ("button", row, |t, s, r, x| t.button(s, r, "Solo", false, x)),
        ("lit button", row, |t, s, r, x| {
            t.button(s, r, "Solo", true, x)
        }),
        ("switch", row, |t, s, r, x| t.switch(s, r, "Off", false, x)),
        ("lit switch", row, |t, s, r, x| {
            t.switch(s, r, "On", true, x)
        }),
        ("segments", row, |t, s, r, x| {
            t.segments(s, r, &["A", "B"], 0, x)
        }),
        ("slider", row, |t, s, r, x| t.slider(s, r, 0.4, 0.0, x)),
        ("field", row, |t, s, r, x| t.field(s, r, "1 kHz", true, x)),
    ]
}

/// One frame at 2 pixels a point: the theme's card colour, and what `draw` puts on it.
fn shot(canvas: &mut SceneCanvas, theme: &Theme, draw: impl FnOnce(&mut Scene)) -> Vec<u32> {
    let floor = Rect::new(0.0, 0.0, SIZE.0, SIZE.1);
    let frame = canvas.frame(2.0, |dl| {
        let mut scene = Scene::new();
        scene.fill_rect(floor, theme.panel, theme.panel, true);
        draw(&mut scene);
        dl.append(scene);
    });
    frame.pixels.to_vec()
}

#[test]
fn every_state_shows_and_stays_within_reach() {
    let mut canvas = SceneCanvas::new(SIZE.0, SIZE.1);
    let mut faults = Vec::new();
    for theme in Theme::all() {
        let bare = shot(&mut canvas, &theme, |_| {});
        for (name, r, draw) in controls() {
            let reach = r.expanded(theme.reach(r.h));
            let shots = states()
                .map(|(state, st)| (state, shot(&mut canvas, &theme, |s| draw(&theme, s, r, st))));
            for (i, (state, a)) in shots.iter().enumerate() {
                for (other, b) in &shots[i + 1..] {
                    if a == b {
                        faults.push(format!("{} {name}: {state} looks like {other}", theme.name));
                    }
                }
                let width = (SIZE.0 * 2.0) as usize;
                let outside = |i: usize| {
                    let at = |v: usize| v as f32 * 0.5 + 0.25;
                    !reach.contains(Point::new(at(i % width), at(i / width)))
                };
                let past = a
                    .iter()
                    .zip(&bare)
                    .enumerate()
                    .filter(|&(i, (x, y))| x != y && outside(i))
                    .count();
                if past > 0 {
                    faults.push(format!(
                        "{} {name}, {state}: {past} pixels past Theme::reach",
                        theme.name
                    ));
                }
            }
        }
    }
    assert!(faults.is_empty(), "{}", faults.join("\n"));
}

/// A bar has no state: what counts is that it stays in its box.
#[test]
fn bars_stay_within_reach() {
    let mut canvas = SceneCanvas::new(SIZE.0, SIZE.1);
    let r = Rect::new(60.0, 35.0, 10.0, 90.0);
    for theme in Theme::all() {
        let bare = shot(&mut canvas, &theme, |_| {});
        let reach = r.expanded(theme.reach(r.h));
        for (what, seen) in [
            (
                "meter",
                shot(&mut canvas, &theme, |s| theme.meter(s, r, -1.0, 0.0)),
            ),
            (
                "reduction",
                shot(&mut canvas, &theme, |s| theme.reduction(s, r, 9.0, 24.0)),
            ),
        ] {
            let width = (SIZE.0 * 2.0) as usize;
            let changed = seen
                .iter()
                .zip(&bare)
                .enumerate()
                .filter(|(_, (a, b))| a != b)
                .map(|(i, _)| i);
            let mut count = 0;
            for i in changed {
                let at = Point::new(
                    (i % width) as f32 * 0.5 + 0.25,
                    (i / width) as f32 * 0.5 + 0.25,
                );
                assert!(reach.contains(at), "{} {what} paints at {at:?}", theme.name);
                count += 1;
            }
            assert!(count > 0, "{} {what} paints nothing", theme.name);
        }
    }
}

/// A plate is drawn darker to the lower right than its two colours say. Small text has to read
/// there too, so this measures the drawn plate, as far out as a panel writes. (In the outermost
/// corner of `silver` not even black reaches 4.5.)
#[test]
fn small_text_reads_on_the_darkest_part_of_a_pale_plate() {
    const MARGIN: (usize, usize) = (96, 64); // the value under the last knob of a panel
    const BOX: usize = 24; // a number of two digits, so that the brushed grain averages out
    let mut canvas = SceneCanvas::new(600.0, 400.0);
    for theme in [Theme::silver(), Theme::cream()] {
        let f = canvas.frame(2.0, |dl| draw_faceplate(dl, 600.0, 400.0, theme.plate));
        let mean = |x: usize, y: usize, shift: u32| {
            let sum: u32 = (y..y + BOX)
                .flat_map(|y| (x..x + BOX).map(move |x| (x, y)))
                .map(|(x, y)| (f.pixels[y * f.width + x] >> shift) & 0xff)
                .sum();
            sum / (BOX * BOX) as u32
        };
        let mut worst = [(21.0f32, 0u32); 2];
        for y in (MARGIN.1..f.height - MARGIN.1 - BOX).step_by(BOX) {
            for x in (MARGIN.0..f.width - MARGIN.0 - BOX).step_by(BOX) {
                let rgb = (mean(x, y, 16) << 16) | (mean(x, y, 8) << 8) | mean(x, y, 0);
                for (w, ink) in worst.iter_mut().zip([theme.text, theme.dim]) {
                    let ratio = contrast(ink, Color(0xff00_0000 | rgb));
                    if ratio < w.0 {
                        *w = (ratio, rgb);
                    }
                }
            }
        }
        println!(
            "{}: text {:.2} on {:06x}, dim {:.2}",
            theme.name, worst[0].0, worst[0].1, worst[1].0
        );
        assert!(
            worst.iter().all(|w| w.0 >= 4.5),
            "{}: {worst:x?}",
            theme.name
        );
    }
}
