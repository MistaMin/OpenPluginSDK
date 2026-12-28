//! Rebuilds `data/ku100.bin` and `data/kemar.bin` from the SADIE II WAV files.
//!
//! Usage: `cargo run -p openplugin-binaural --example build_data -- <SADIE2_ROOT>`
//! where `<SADIE2_ROOT>` holds `D1/` and `D2/` from SADIE II. Output is written
//! beside `Cargo.toml`. Without an argument it prints this usage and exits.
//!
//! File layout (little endian): `OPB1` (4 bytes), `taps` (u16), `directions`
//! (u16), then for each direction in `DIRECTIONS` order, left-ear taps then
//! right-ear taps as `taps` `f32` values each.

include!("../src/directions.rs");

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use openplugin_dsp::samples::decode;
use openplugin_dsp::KWeighting;

const SOURCE_RATE: f64 = 48_000.0;
const TAIL_SAMPLES: usize = 48_000;

fn wav_path(root: &Path, subject: &str, azimuth: i32, elevation: i32) -> PathBuf {
    root.join(subject).join(format!("{subject}_HRIR_WAV")).join("48K_24bit").join(format!("azi_{azimuth},0_ele_{elevation},0.wav"))
}

fn k_energy(signal: &[f32]) -> f64 {
    let mut k = KWeighting::new(SOURCE_RATE as f32);
    let mut energy = 0.0;
    for &s in signal {
        let y = k.process(s);
        energy += y * y;
    }
    for _ in 0..TAIL_SAMPLES {
        let y = k.process(0.0);
        energy += y * y;
    }
    energy
}

fn magnitude_db(response: &[f32], hz: f64) -> f64 {
    let w = 2.0 * std::f64::consts::PI * hz / SOURCE_RATE;
    let (mut re, mut im) = (0.0, 0.0);
    for (n, &s) in response.iter().enumerate() {
        let phase = w * n as f64;
        re += f64::from(s) * phase.cos();
        im -= f64::from(s) * phase.sin();
    }
    20.0 * (re * re + im * im).sqrt().max(1e-30).log10()
}

fn main() {
    let Some(root) = env::args().nth(1) else {
        eprintln!("usage: cargo run -p openplugin-binaural --example build_data -- <SADIE2_ROOT>");
        eprintln!("  <SADIE2_ROOT> holds D1/ and D2/ from SADIE II");
        std::process::exit(2);
    };
    let root = PathBuf::from(root);
    let subjects = ["D1", "D2"];
    let mut responses: Vec<Vec<[Vec<f32>; 2]>> = Vec::new();
    let mut stored_taps = 0usize;
    for subject in subjects {
        let mut per_direction = Vec::new();
        for &(azimuth, elevation) in DIRECTIONS.iter() {
            let path = wav_path(&root, subject, azimuth, elevation);
            let bytes = fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
            let audio = decode(&bytes).unwrap_or_else(|e| panic!("decode {}: {e}", path.display()));
            assert_eq!(audio.sample_rate, SOURCE_RATE, "{}", path.display());
            assert_eq!(audio.channels.len(), 2, "{}", path.display());
            assert_eq!(audio.channels[0].len(), audio.channels[1].len(), "{}", path.display());
            if stored_taps == 0 {
                stored_taps = audio.channels[0].len();
            }
            assert_eq!(audio.channels[0].len(), stored_taps, "{}", path.display());
            per_direction.push([audio.channels[0].clone(), audio.channels[1].clone()]);
        }
        responses.push(per_direction);
    }

    // The largest common cut whose every removed sample is at least 60 dB
    // below the peak of its response.
    let mut cut = stored_taps;
    for per_direction in &responses {
        for ears in per_direction {
            for ear in ears {
                let peak = ear.iter().fold(0.0f32, |m, &v| m.max(v.abs()));
                let threshold = peak * 0.001;
                let first = ear.iter().position(|&v| v.abs() > threshold).unwrap_or(ear.len());
                cut = cut.min(first);
            }
        }
    }
    let taps = stored_taps - cut;
    for per_direction in &responses {
        for ears in per_direction {
            for ear in ears {
                let peak = ear.iter().fold(0.0f32, |m, &v| m.max(v.abs()));
                for &v in &ear[..cut] {
                    assert!(v.abs() <= peak * 0.001 + f32::EPSILON, "cut sample is not 60 dB below peak");
                }
            }
        }
    }

    // One gain per head: FC white noise to the same noise on both ears at -3 dB.
    let reference = k_energy(&[1.0]);
    let mut gains = [0.0f64; 2];
    for (h, per_direction) in responses.iter().enumerate() {
        let fc = &per_direction[0];
        let total = k_energy(&fc[0][cut..]) + k_energy(&fc[1][cut..]);
        gains[h] = (reference / total).sqrt();
    }

    let data_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("data");
    let names = ["ku100.bin", "kemar.bin"];
    for (h, per_direction) in responses.iter().enumerate() {
        let mut bytes = Vec::with_capacity(8 + DIRECTIONS.len() * 2 * taps * 4);
        bytes.extend_from_slice(b"OPB1");
        bytes.extend_from_slice(&(taps as u16).to_le_bytes());
        bytes.extend_from_slice(&(DIRECTIONS.len() as u16).to_le_bytes());
        for ears in per_direction {
            for ear in ears {
                for &v in &ear[cut..] {
                    let scaled = (f64::from(v) * gains[h]) as f32;
                    bytes.extend_from_slice(&scaled.to_le_bytes());
                }
            }
        }
        let path = data_dir.join(names[h]);
        fs::write(&path, &bytes).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
        println!("{}: {} bytes, gain {:.9} ({:.4} dB)", names[h], bytes.len(), gains[h], 20.0 * gains[h].log10());
    }
    println!("source: {} taps, cut {} sample(s) at 48 kHz, stored {} taps, {} directions", stored_taps, cut, taps, DIRECTIONS.len());
    for (h, subject) in subjects.iter().enumerate() {
        let fc = &responses[h][0];
        let scaled: Vec<Vec<f32>> = (0..2).map(|ear| fc[ear][cut..].iter().map(|&v| (f64::from(v) * gains[h]) as f32).collect()).collect();
        let at_1k = 0.5 * (magnitude_db(&scaled[0], 1000.0) + magnitude_db(&scaled[1], 1000.0));
        let low: Vec<String> = [20.0, 50.0, 100.0]
            .iter()
            .map(|&hz| {
                let db = 0.5 * (magnitude_db(&scaled[0], hz) + magnitude_db(&scaled[1], hz)) - at_1k;
                format!("{hz:.0} Hz {db:+.1} dB")
            })
            .collect();
        println!("{subject} FC relative to 1 kHz: {}", low.join(", "));
    }
}
