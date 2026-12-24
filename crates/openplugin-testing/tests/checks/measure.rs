use openplugin_testing::{thd_n_db, tone_amplitude};

const RATE: f64 = 48_000.0;
const FREQ: f64 = 997.0;

/// One second, from the phase in radians and the time in seconds.
fn render(f: impl Fn(f64, f64) -> f64) -> Vec<f32> {
    (0..48_000).map(|i| f64::from(i) / RATE).map(|t| f(std::f64::consts::TAU * FREQ * t, t) as f32).collect()
}

fn thd_n(samples: &[f32]) -> f64 {
    thd_n_db(samples, FREQ, RATE).unwrap()
}

#[test]
fn a_clean_sine_has_no_distortion() {
    let clean = thd_n(&render(|p, _| p.sin()));
    assert!(clean < -130.0, "{clean}");
    let rising = thd_n(&render(|p, t| (0.5 + 0.05 * t) * (p + 1.0).sin()));
    assert!(rising < -120.0, "{rising}");
}

#[test]
fn harmonics_read_their_level() {
    let third = thd_n(&render(|p, _| 0.7 * (p.sin() + 0.001 * (3.0 * p).sin())));
    assert!((third + 60.0).abs() < 0.05, "{third}");
    // The square gives DC, which does not count, and a second harmonic of 0.0125.
    let curve = thd_n(&render(|p, _| 0.5 * p.sin() + 0.1 * (0.5 * p.sin()).powi(2)));
    assert!((curve + 32.04).abs() < 0.05, "{curve}");
}

#[test]
fn the_amplitude_is_that_of_the_tone_alone() {
    let mixed = render(|p, t| 0.5 * (p + 0.3).sin() + 0.2 + 0.1 * (std::f64::consts::TAU * 5_000.0 * t).sin());
    let db = 20.0 * (tone_amplitude(&mixed, FREQ, RATE).unwrap() / 0.5).log10();
    assert!(db.abs() < 0.01, "{db}");
}

#[test]
fn what_cannot_be_measured_is_none() {
    let tone = render(|p, _| p.sin());
    let mut broken = tone.clone();
    broken[7] = f32::NAN;
    assert_eq!(thd_n_db(&broken, FREQ, RATE), None);
    assert_eq!(thd_n_db(&vec![0.0; 48_000], FREQ, RATE), None);
    assert_eq!(thd_n_db(&tone[..400], FREQ, RATE), None, "under 10 periods");
    assert_eq!(thd_n_db(&[], FREQ, RATE), None);
    for freq in [0.0, -1.0, 24_000.0, f64::NAN, f64::INFINITY] {
        assert_eq!(tone_amplitude(&tone, freq, RATE), None, "{freq}");
    }
}
