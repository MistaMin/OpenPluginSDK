//! The official test vectors of RFC 8251, which are not in the repository: unpack
//! <https://opus-codec.org/static/testvectors/opus_testvectors-rfc8251.tar.gz> and run
//! `OPUS_VECTORS=<folder> cargo test --release -p openplugin-dsp --lib opus::vectors -- --ignored --nocapture`

use super::decoder::Decoder;
use super::packet::Packet;
use rustfft::{num_complex::Complex, FftPlanner};

const BANDS: [usize; 22] = [0, 2, 4, 6, 8, 10, 12, 14, 16, 20, 24, 28, 32, 40, 48, 56, 68, 80, 96, 120, 156, 200];
const WINDOW: usize = 480;
const STEP: usize = 120;

/// The comparison of RFC 6716, section 6.1 (`opus_compare`), for 16-bit interleaved samples: 0 or more passes, 100 is equal.
fn quality(want: &[f32], got: &[f32], channels: usize) -> f64 {
    assert_eq!(want.len(), got.len(), "sample count");
    let fft = FftPlanner::new().plan_fft_forward(WINDOW);
    let window: Vec<f32> = (0..WINDOW).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU / (WINDOW - 1) as f32 * i as f32).cos()).collect();
    let power = |x: &[f32], c: usize| -> [f32; 200] {
        let mut buf: Vec<_> = x.iter().skip(c).step_by(channels).zip(&window).map(|(x, w)| Complex::new(x * w, 0.0)).collect();
        fft.process(&mut buf);
        std::array::from_fn(|i| buf[i].norm_sqr() + 100_000.0)
    };
    let mut masks = [[0f32; 21]; 2];
    let mut before = [[[0f32; 200]; 2]; 2];
    let (mut err, mut frames) = (0f64, 0);
    for (want, got) in want.windows(WINDOW * channels).zip(got.windows(WINDOW * channels)).step_by(STEP * channels) {
        let mut spectra: [[[f32; 200]; 2]; 2] = [[[0.0; 200]; 2]; 2];
        let mut mask = [[0f32; 21]; 2];
        for c in 0..channels {
            spectra[c] = [power(want, c), power(got, c)];
            for (mask, edges) in mask[c].iter_mut().zip(BANDS.windows(2)) {
                let band = &spectra[c][0][edges[0]..edges[1]];
                *mask = band.iter().sum::<f32>() / band.len() as f32;
            }
            // What hides an error: lower bands, higher bands, the time before and the other channel.
            for b in 1..21 {
                mask[c][b] += 0.1 * mask[c][b - 1];
            }
            for b in (0..20).rev() {
                mask[c][b] += 0.03 * mask[c][b + 1];
            }
            mask[c].iter_mut().zip(masks[c]).for_each(|(mask, before)| *mask += 0.5 * before);
        }
        if channels == 2 {
            let [left, right] = &mut mask;
            for (l, r) in left.iter_mut().zip(right) {
                (*l, *r) = (*l + 0.01 * *r, *r + 0.01 * *l);
            }
        }
        masks = mask;
        let mut frame = 0f64;
        for b in 0..21 {
            let mut band = 0f64;
            for i in BANDS[b]..BANDS[b + 1] {
                for c in 0..channels {
                    let [x, y] = [0, 1].map(|s| {
                        let now = spectra[c][s][i] + 0.1 * mask[c][b];
                        now + std::mem::replace(&mut before[c][s][i], now)
                    });
                    let ratio = f64::from(y / x);
                    // SILK and CELT meet here.
                    let weight = match i {
                        80 => 0.01,
                        79 | 81 => 0.1,
                        _ => 1.0,
                    };
                    band += weight * (ratio - ratio.ln() - 1.0);
                }
            }
            band /= ((BANDS[b + 1] - BANDS[b]) * channels) as f64;
            frame += band * band;
        }
        err += (frame / 21.0).powi(4);
        frames += 1;
    }
    let err = (err / f64::from(frames)).powf(1.0 / 16.0);
    100.0 * (1.0 - 0.5 * err.ln_1p() / 1.13f64.ln())
}

fn pcm(bytes: &[u8]) -> Vec<f32> {
    bytes.chunks_exact(2).map(|b| f32::from(i16::from_le_bytes([b[0], b[1]]))).collect()
}

fn check(number: &str) {
    let folder = std::path::PathBuf::from(std::env::var_os("OPUS_VECTORS").expect("OPUS_VECTORS names the folder of the vectors"));
    let read = |name: String| std::fs::read(folder.join(&name)).unwrap_or_else(|e| panic!("{name}: {e}"));
    let bits = read(format!("testvector{number}.bit"));
    let stereo = pcm(&read(format!("testvector{number}.dec")));
    // Decoders may leave the phase inversion of intensity stereo out; the second file is made that way.
    let other = pcm(&read(format!("testvector{number}m.dec")));
    for channels in [2, 1] {
        let mut decoder = Decoder::new(channels);
        let mut out = Vec::new();
        let mut rest = &bits[..];
        let mut index = 0;
        while !rest.is_empty() {
            let (head, after) = rest.split_at(8);
            let word = |at: usize| u32::from_be_bytes(head[at..at + 4].try_into().unwrap());
            let (mut data, after) = after.split_at(word(0) as usize);
            rest = after;
            let toc = data[0];
            let packet = Packet::read(&mut data, false).expect("a good packet");
            decoder.decode(&packet, &mut out).unwrap_or_else(|| panic!("vector {number}, packet {index}, {toc:#x} refused"));
            // The encoder's last state: equal only if every symbol was read right.
            assert_eq!(decoder.range, word(4), "vector {number}, {channels} channels, packet {index}, first byte {toc:#x}");
            index += 1;
        }
        out.iter_mut().for_each(|x| *x = (*x * 32768.0).round().clamp(-32768.0, 32767.0));
        let score = |want: &[f32]| {
            if channels == 2 {
                quality(want, &out, 2)
            } else {
                quality(&want.chunks_exact(2).map(|x| 0.5 * (x[0] + x[1])).collect::<Vec<_>>(), &out, 1)
            }
        };
        let (a, b) = (score(&stereo), score(&other));
        println!("vector {number}, {channels} channels, {index} packets: quality {a:.1} %, against the file without inversion {b:.1} %");
        // 0 passes, but would let a wrong change of mode through. The mono reference is only the mean of the stereo one.
        let least = if channels == 2 { 99.7 } else { 96.0 };
        assert!(a.max(b) >= least, "vector {number} fails");
    }
}

macro_rules! vectors {
    ($($name:ident $number:literal)*) => {$(
        #[test]
        #[ignore = "needs the official vectors in OPUS_VECTORS"]
        fn $name() {
            check($number);
        }
    )*};
}

vectors! {
    vector_01 "01" vector_02 "02" vector_03 "03" vector_04 "04" vector_05 "05" vector_06 "06"
    vector_07 "07" vector_08 "08" vector_09 "09" vector_10 "10" vector_11 "11" vector_12 "12"
}

#[test]
fn the_comparison_tells_good_from_bad() {
    let mut seed = 1u32;
    let mut noise = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 16) as f32 - 32768.0
    };
    let x: Vec<f32> = (0..9600).map(|_| 0.2 * noise()).collect();
    let near: Vec<f32> = x.iter().map(|x| x + 0.001 * noise()).collect();
    let far: Vec<f32> = x.iter().map(|x| x + 0.4 * noise()).collect();
    assert_eq!(quality(&x, &x, 2), 100.0);
    assert!((90.0..100.0).contains(&quality(&x, &near, 2)));
    assert!(quality(&x, &far, 2) < 0.0);
}
