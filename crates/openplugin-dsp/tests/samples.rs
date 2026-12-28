//! WAV, RF64, AIFF and AIFF-C reading: fixtures from ffmpeg, hand-written
//! headers, every truncated prefix, and random byte changes.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;

use openplugin_dsp::samples::{decode, SampleError, Samples};

const FIXTURES: &[(&str, usize, u16)] = &[
    ("wav_16_mono.wav", 1, 16),
    ("wav_16_stereo.wav", 2, 16),
    ("wav_16_3ch.wav", 3, 16),
    ("wav_24_mono.wav", 1, 24),
    ("wav_24_stereo.wav", 2, 24),
    ("wav_24_3ch.wav", 3, 24),
    ("aiff_16_mono.aiff", 1, 16),
    ("aiff_16_stereo.aiff", 2, 16),
    ("aiff_16_3ch.aiff", 3, 16),
    ("aiff_24_mono.aiff", 1, 24),
    ("aiff_24_stereo.aiff", 2, 24),
    ("aiff_24_3ch.aiff", 3, 24),
];

fn fixture(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/samples").join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

fn expected_value(frame: usize, channel: usize, bits: u16) -> f32 {
    let k = ((frame * 37 + channel * 101) % 251) as i32 - 125;
    if bits == 16 { (k * 257) as f32 / 32_768.0 } else { (k * 65_537) as f32 / 8_388_608.0 }
}

#[test]
fn fixtures_decode_to_known_samples() {
    for &(name, channels, bits) in FIXTURES {
        let bytes = fixture(name);
        let audio = decode(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(audio.sample_rate, 44_100.0, "{name}");
        assert_eq!(audio.channels.len(), channels, "{name}");
        for (channel, buf) in audio.channels.iter().enumerate() {
            assert_eq!(buf.len(), 10, "{name} channel {channel}");
            for (frame, &sample) in buf.iter().enumerate() {
                assert_eq!(sample, expected_value(frame, channel, bits), "{name} frame {frame} channel {channel}");
            }
        }
    }
}

#[test]
fn every_prefix_of_each_fixture_is_an_error() {
    for &(name, _, _) in FIXTURES {
        let bytes = fixture(name);
        for len in 0..bytes.len() {
            match catch_unwind(AssertUnwindSafe(|| decode(&bytes[..len]))) {
                Ok(Err(_)) => {}
                Ok(Ok(_)) => panic!("{name}: prefix of {len} of {} bytes decoded", bytes.len()),
                Err(_) => panic!("{name}: prefix of {len} bytes panicked"),
            }
        }
    }
}

#[test]
fn random_byte_changes_never_panic() {
    let mut state = 0x1234_5678_9abc_def0u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for &(name, _, _) in FIXTURES {
        let original = fixture(name);
        for _ in 0..3_000 {
            let mut bytes = original.clone();
            let pos = (next() as usize) % bytes.len();
            bytes[pos] ^= (next() as u8) | 1;
            if catch_unwind(AssertUnwindSafe(|| decode(&bytes))).is_err() {
                panic!("{name}: mutation at byte {pos} panicked");
            }
        }
    }
}

fn extended_80(rate: u32) -> [u8; 10] {
    extended_80_f64(f64::from(rate))
}

fn extended_80_f64(rate: f64) -> [u8; 10] {
    let mut exp = 16_383i32;
    let mut v = rate;
    while v >= 2.0 {
        v /= 2.0;
        exp += 1;
    }
    while v < 1.0 {
        v *= 2.0;
        exp -= 1;
    }
    let mantissa = (v * (1u128 << 63) as f64) as u64;
    let mut out = [0u8; 10];
    out[0] = (exp >> 8) as u8;
    out[1] = exp as u8;
    out[2..10].copy_from_slice(&mantissa.to_be_bytes());
    out
}

fn chunk_le(id: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(id);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    if payload.len() % 2 == 1 {
        out.push(0);
    }
    out
}

fn chunk_be(id: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(id);
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(payload);
    if payload.len() % 2 == 1 {
        out.push(0);
    }
    out
}

fn riff(chunks: &[Vec<u8>]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(b"WAVE");
    for chunk in chunks {
        body.extend_from_slice(chunk);
    }
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&body);
    out
}

fn wav_fmt(tag: u16, channels: u16, rate: u32, block_align: u16, bits: u16) -> Vec<u8> {
    let mut fmt = Vec::new();
    fmt.extend_from_slice(&tag.to_le_bytes());
    fmt.extend_from_slice(&channels.to_le_bytes());
    fmt.extend_from_slice(&rate.to_le_bytes());
    fmt.extend_from_slice(&(rate * u32::from(block_align)).to_le_bytes());
    fmt.extend_from_slice(&block_align.to_le_bytes());
    fmt.extend_from_slice(&bits.to_le_bytes());
    fmt
}

fn wav(tag: u16, channels: u16, rate: u32, block_align: u16, bits: u16, data: &[u8]) -> Vec<u8> {
    riff(&[chunk_le(b"fmt ", &wav_fmt(tag, channels, rate, block_align, bits)), chunk_le(b"data", data)])
}

fn form(form_type: &[u8; 4], chunks: &[Vec<u8>]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(form_type);
    for chunk in chunks {
        body.extend_from_slice(chunk);
    }
    let mut out = Vec::new();
    out.extend_from_slice(b"FORM");
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(&body);
    out
}

fn aiff_comm(channels: u16, frames: u32, bits: u16, rate: [u8; 10], compression: Option<&[u8; 4]>) -> Vec<u8> {
    let mut comm = Vec::new();
    comm.extend_from_slice(&channels.to_be_bytes());
    comm.extend_from_slice(&frames.to_be_bytes());
    comm.extend_from_slice(&bits.to_be_bytes());
    comm.extend_from_slice(&rate);
    if let Some(code) = compression {
        comm.extend_from_slice(code);
        comm.push(0);
    }
    comm
}

fn ssnd_payload(offset: u32, block_size: u32, data: &[u8]) -> Vec<u8> {
    let mut payload = Vec::new();
    payload.extend_from_slice(&offset.to_be_bytes());
    payload.extend_from_slice(&block_size.to_be_bytes());
    payload.extend_from_slice(data);
    payload
}

fn aiff(channels: u16, frames: u32, bits: u16, data: &[u8]) -> Vec<u8> {
    let comm = aiff_comm(channels, frames, bits, extended_80(44_100), None);
    form(b"AIFF", &[chunk_be(b"COMM", &comm), chunk_be(b"SSND", &ssnd_payload(0, 0, data))])
}

fn aifc(code: &[u8; 4], channels: u16, frames: u32, bits: u16, rate: u32, data: &[u8]) -> Vec<u8> {
    let comm = aiff_comm(channels, frames, bits, extended_80(rate), Some(code));
    form(b"AIFC", &[chunk_be(b"COMM", &comm), chunk_be(b"SSND", &ssnd_payload(0, 0, data))])
}

fn i24_le(v: i32) -> [u8; 3] {
    let b = v.to_le_bytes();
    [b[0], b[1], b[2]]
}

fn i24_be(v: i32) -> [u8; 3] {
    let b = v.to_be_bytes();
    [b[1], b[2], b[3]]
}

#[test]
fn hand_written_extensible_wav_with_odd_unknown_chunk() {
    let mut fmt = Vec::new();
    fmt.extend_from_slice(&0xFFFEu16.to_le_bytes());
    fmt.extend_from_slice(&2u16.to_le_bytes());
    fmt.extend_from_slice(&48_000u32.to_le_bytes());
    fmt.extend_from_slice(&(48_000u32 * 6).to_le_bytes());
    fmt.extend_from_slice(&6u16.to_le_bytes());
    fmt.extend_from_slice(&24u16.to_le_bytes());
    fmt.extend_from_slice(&22u16.to_le_bytes());
    fmt.extend_from_slice(&24u16.to_le_bytes());
    fmt.extend_from_slice(&3u32.to_le_bytes());
    fmt.extend_from_slice(&[0x01, 0, 0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71]);
    assert_eq!(fmt.len(), 40);

    let mut data = Vec::new();
    data.extend_from_slice(&i24_le(-8_388_608));
    data.extend_from_slice(&i24_le(0));
    data.extend_from_slice(&i24_le(8_388_607));
    data.extend_from_slice(&i24_le(-1));
    let bytes = riff(&[chunk_le(b"fmt ", &fmt), chunk_le(b"JUNK", &[1, 2, 3]), chunk_le(b"data", &data)]);
    let audio = decode(&bytes).unwrap();
    assert_eq!(audio.sample_rate, 48_000.0);
    assert_eq!(audio.channels.len(), 2);
    assert_eq!(audio.channels[0], vec![-1.0, 8_388_607.0 / 8_388_608.0]);
    assert_eq!(audio.channels[1], vec![0.0, -1.0 / 8_388_608.0]);
}

#[test]
fn extensible_checks_the_whole_guid_and_cb_size() {
    let mut fmt = Vec::new();
    fmt.extend_from_slice(&0xFFFEu16.to_le_bytes());
    fmt.extend_from_slice(&2u16.to_le_bytes());
    fmt.extend_from_slice(&48_000u32.to_le_bytes());
    fmt.extend_from_slice(&(48_000u32 * 6).to_le_bytes());
    fmt.extend_from_slice(&6u16.to_le_bytes());
    fmt.extend_from_slice(&24u16.to_le_bytes());
    fmt.extend_from_slice(&22u16.to_le_bytes());
    fmt.extend_from_slice(&24u16.to_le_bytes());
    fmt.extend_from_slice(&3u32.to_le_bytes());
    fmt.extend_from_slice(&[0x01, 0, 0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71]);
    let data = [0u8; 12];

    let mut bad_guid = fmt.clone();
    bad_guid[39] ^= 0xFF;
    assert_eq!(decode(&riff(&[chunk_le(b"fmt ", &bad_guid), chunk_le(b"data", &data)])), Err(SampleError::DamagedHeader));

    let mut bad_cb = fmt.clone();
    bad_cb[16..18].copy_from_slice(&0u16.to_le_bytes());
    assert_eq!(decode(&riff(&[chunk_le(b"fmt ", &bad_cb), chunk_le(b"data", &data)])), Err(SampleError::DamagedHeader));

    let mut other_subformat = fmt.clone();
    other_subformat[24..28].copy_from_slice(&2u32.to_le_bytes());
    assert_eq!(decode(&riff(&[chunk_le(b"fmt ", &other_subformat), chunk_le(b"data", &data)])), Err(SampleError::UnsupportedCodec));

    let mut float_fmt = fmt.clone();
    float_fmt[2..4].copy_from_slice(&1u16.to_le_bytes());
    float_fmt[8..12].copy_from_slice(&(48_000u32 * 4).to_le_bytes());
    float_fmt[12..14].copy_from_slice(&4u16.to_le_bytes());
    float_fmt[14..16].copy_from_slice(&32u16.to_le_bytes());
    float_fmt[18..20].copy_from_slice(&32u16.to_le_bytes());
    float_fmt[24..28].copy_from_slice(&3u32.to_le_bytes());
    let mut float_data = Vec::new();
    float_data.extend_from_slice(&0.25f32.to_le_bytes());
    float_data.extend_from_slice(&(-0.5f32).to_le_bytes());
    let audio = decode(&riff(&[chunk_le(b"fmt ", &float_fmt), chunk_le(b"data", &float_data)])).unwrap();
    assert_eq!(audio.channels, vec![vec![0.25, -0.5]]);
}

#[test]
fn hand_written_rf64_with_data_before_fmt() {
    let mut data = Vec::new();
    data.extend_from_slice(&32_767i16.to_le_bytes());
    data.extend_from_slice(&(-32_768i16).to_le_bytes());
    data.extend_from_slice(&(-1i16).to_le_bytes());
    data.extend_from_slice(&0i16.to_le_bytes());

    let mut ds64 = Vec::new();
    ds64.extend_from_slice(&0u64.to_le_bytes());
    ds64.extend_from_slice(&(data.len() as u64).to_le_bytes());
    ds64.extend_from_slice(&2u64.to_le_bytes());
    ds64.extend_from_slice(&0u32.to_le_bytes());

    let mut data_chunk = Vec::new();
    data_chunk.extend_from_slice(b"data");
    data_chunk.extend_from_slice(&u32::MAX.to_le_bytes());
    data_chunk.extend_from_slice(&data);

    let mut body = Vec::new();
    body.extend_from_slice(b"WAVE");
    body.extend_from_slice(&chunk_le(b"ds64", &ds64));
    body.extend_from_slice(&data_chunk);
    body.extend_from_slice(&chunk_le(b"fmt ", &wav_fmt(1, 2, 44_100, 4, 16)));

    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RF64");
    bytes.extend_from_slice(&u32::MAX.to_le_bytes());
    bytes.extend_from_slice(&body);

    let audio = decode(&bytes).unwrap();
    assert_eq!(audio.sample_rate, 44_100.0);
    assert_eq!(audio.channels[0], vec![32_767.0 / 32_768.0, -1.0 / 32_768.0]);
    assert_eq!(audio.channels[1], vec![-1.0, 0.0]);
}

#[test]
fn aiff_rate_keeps_its_fraction_and_extra_sound_data_is_refused() {
    let comm = aiff_comm(1, 1, 16, extended_80_f64(44_100.5), None);
    let bytes = form(b"AIFF", &[chunk_be(b"COMM", &comm), chunk_be(b"SSND", &ssnd_payload(0, 0, &[0; 2]))]);
    let audio = decode(&bytes).unwrap();
    assert_eq!(audio.sample_rate, 44_100.5);
    assert_eq!(audio.channels, vec![vec![0.0]]);

    let comm = aiff_comm(1, 1, 16, extended_80(44_100), None);
    let bytes = form(b"AIFF", &[chunk_be(b"COMM", &comm), chunk_be(b"SSND", &ssnd_payload(0, 0, &[0; 4]))]);
    assert_eq!(decode(&bytes), Err(SampleError::DamagedHeader));

    let mut huge = Vec::new();
    huge.extend_from_slice(b"FORM");
    huge.extend_from_slice(&0u32.to_be_bytes());
    huge.extend_from_slice(b"AIFF");
    huge.extend_from_slice(b"SSND");
    huge.extend_from_slice(&u32::MAX.to_be_bytes());
    huge.extend_from_slice(&[0; 8]);
    assert_eq!(decode(&huge), Err(SampleError::Truncated));
}

#[test]
fn hand_written_aifc_sowt_none_and_floats() {
    let mut data = Vec::new();
    data.extend_from_slice(&1_000i16.to_le_bytes());
    data.extend_from_slice(&(-32_768i16).to_le_bytes());
    data.extend_from_slice(&(-1_000i16).to_le_bytes());
    data.extend_from_slice(&32_767i16.to_le_bytes());
    let audio = decode(&aifc(b"sowt", 2, 2, 16, 44_100, &data)).unwrap();
    assert_eq!(audio.sample_rate, 44_100.0);
    assert_eq!(audio.channels[0], vec![1_000.0 / 32_768.0, -1_000.0 / 32_768.0]);
    assert_eq!(audio.channels[1], vec![-1.0, 32_767.0 / 32_768.0]);

    let mut data = Vec::new();
    data.extend_from_slice(&100i16.to_be_bytes());
    data.extend_from_slice(&(-100i16).to_be_bytes());
    let audio = decode(&aifc(b"NONE", 1, 2, 16, 44_100, &data)).unwrap();
    assert_eq!(audio.channels, vec![vec![100.0 / 32_768.0, -100.0 / 32_768.0]]);

    for code in [b"fl32", b"FL32"] {
        let mut data = Vec::new();
        data.extend_from_slice(&0.25f32.to_be_bytes());
        data.extend_from_slice(&(-0.5f32).to_be_bytes());
        let comm = aiff_comm(1, 2, 32, extended_80(48_000), Some(code));
        let bytes = form(
            b"AIFC",
            &[
                chunk_be(b"FVER", &0xA280_5140u32.to_be_bytes()),
                chunk_be(b"COMM", &comm),
                chunk_be(b"NAME", b"abc"),
                chunk_be(b"SSND", &ssnd_payload(0, 0, &data)),
            ],
        );
        let audio = decode(&bytes).unwrap();
        assert_eq!(audio.sample_rate, 48_000.0);
        assert_eq!(audio.channels, vec![vec![0.25, -0.5]]);
    }

    for code in [b"fl64", b"FL64"] {
        let mut data = Vec::new();
        data.extend_from_slice(&0.125f64.to_be_bytes());
        data.extend_from_slice(&(-0.75f64).to_be_bytes());
        let audio = decode(&aifc(code, 1, 2, 64, 44_100, &data)).unwrap();
        assert_eq!(audio.channels, vec![vec![0.125, -0.75]]);
    }
}

#[test]
fn wav_and_aiff_integer_and_float_formats() {
    let audio = decode(&wav(1, 1, 8_000, 1, 8, &[0, 128, 255])).unwrap();
    assert_eq!(audio.sample_rate, 8_000.0);
    assert_eq!(audio.channels, vec![vec![-1.0, 0.0, 127.0 / 128.0]]);

    let mut data = Vec::new();
    for v in [0x4000_0000i32, -0x4000_0000, i32::MIN] {
        data.extend_from_slice(&v.to_le_bytes());
    }
    assert_eq!(decode(&wav(1, 1, 44_100, 4, 32, &data)).unwrap().channels, vec![vec![0.5, -0.5, -1.0]]);

    let mut data = Vec::new();
    for v in [0.25f32, -0.5] {
        data.extend_from_slice(&v.to_le_bytes());
    }
    assert_eq!(decode(&wav(3, 1, 48_000, 4, 32, &data)).unwrap().channels, vec![vec![0.25, -0.5]]);

    let mut data = Vec::new();
    for v in [0.125f64, -0.75] {
        data.extend_from_slice(&v.to_le_bytes());
    }
    assert_eq!(decode(&wav(3, 1, 48_000, 8, 64, &data)).unwrap().channels, vec![vec![0.125, -0.75]]);

    let audio = decode(&aiff(1, 3, 8, &[0x80, 0x00, 0x7F])).unwrap();
    assert_eq!(audio.sample_rate, 44_100.0);
    assert_eq!(audio.channels, vec![vec![-1.0, 0.0, 127.0 / 128.0]]);

    let mut data = Vec::new();
    for v in [0x4000_0000i32, -0x4000_0000, i32::MIN] {
        data.extend_from_slice(&v.to_be_bytes());
    }
    assert_eq!(decode(&aiff(1, 3, 32, &data)).unwrap().channels, vec![vec![0.5, -0.5, -1.0]]);

    let mut data = Vec::new();
    for v in [-8_388_608i32, 0, 8_388_607] {
        data.extend_from_slice(&i24_be(v));
    }
    assert_eq!(decode(&aiff(1, 3, 24, &data)).unwrap().channels, vec![vec![-1.0, 0.0, 8_388_607.0 / 8_388_608.0]]);
}

#[test]
fn five_channels_deinterleave() {
    let frames = [[1_000i16, -1_000, 2_000, -2_000, 3_000], [-3_000, 3_000, -2_000, 2_000, -1_000]];
    let mut data = Vec::new();
    for frame in frames {
        for value in frame {
            data.extend_from_slice(&value.to_le_bytes());
        }
    }
    let audio: Samples = decode(&wav(1, 5, 48_000, 10, 16, &data)).unwrap();
    assert_eq!(audio.channels.len(), 5);
    for (channel, buf) in audio.channels.iter().enumerate() {
        assert_eq!(buf, &vec![frames[0][channel] as f32 / 32_768.0, frames[1][channel] as f32 / 32_768.0]);
    }
}

#[test]
fn refuses_unknown_truncated_unsupported_and_damaged_files() {
    assert_eq!(decode(&[]), Err(SampleError::UnknownFormat));
    assert_eq!(decode(b"MThd\0\0\0\0"), Err(SampleError::UnknownFormat));
    assert_eq!(decode(b"OggS\0\0\0\0"), Err(SampleError::Truncated));
    assert_eq!(decode(b"RIFF"), Err(SampleError::Truncated));
    assert_eq!(decode(b"FORM\0\0\0\0"), Err(SampleError::Truncated));

    let mut bytes = wav(1, 1, 44_100, 2, 16, &[0u8; 4]);
    let at = bytes.windows(4).position(|w| w == b"data").unwrap() + 4;
    bytes[at..at + 4].copy_from_slice(&100u32.to_le_bytes());
    assert_eq!(decode(&bytes), Err(SampleError::Truncated));

    assert_eq!(decode(&wav(0x11, 2, 44_100, 4, 4, &[0; 8])), Err(SampleError::UnsupportedCodec));
    assert_eq!(decode(&wav(1, 1, 44_100, 2, 12, &[0; 4])), Err(SampleError::UnsupportedCodec));
    assert_eq!(decode(&aiff(1, 1, 12, &[0; 4])), Err(SampleError::UnsupportedCodec));
    let comm = aiff_comm(1, 1, 16, extended_80(44_100), Some(b"ulaw"));
    let bytes = form(b"AIFC", &[chunk_be(b"COMM", &comm), chunk_be(b"SSND", &ssnd_payload(0, 0, &[0; 2]))]);
    assert_eq!(decode(&bytes), Err(SampleError::UnsupportedCodec));

    assert_eq!(decode(&wav(1, 0, 44_100, 0, 16, &[])), Err(SampleError::DamagedHeader));
    assert_eq!(decode(&wav(1, 1, 0, 2, 16, &[])), Err(SampleError::DamagedHeader));
    assert_eq!(decode(&wav(1, 2, 44_100, 3, 16, &[0; 12])), Err(SampleError::DamagedHeader));
    assert_eq!(decode(&wav(1, 1, 44_100, 2, 16, &[0; 3])), Err(SampleError::DamagedHeader));
    assert_eq!(decode(&wav(0xFFFE, 1, 44_100, 2, 16, &[0; 2])), Err(SampleError::DamagedHeader));
    assert_eq!(decode(&riff(&[chunk_le(b"data", &[0; 2])])), Err(SampleError::DamagedHeader));
    assert_eq!(decode(&riff(&[chunk_le(b"fmt ", &wav_fmt(1, 1, 44_100, 2, 16))])), Err(SampleError::DamagedHeader));
    let mut no_ds64 = wav(1, 1, 44_100, 2, 16, &[0; 2]);
    no_ds64[..4].copy_from_slice(b"RF64");
    assert_eq!(decode(&no_ds64), Err(SampleError::DamagedHeader));

    assert_eq!(decode(&aiff(0, 0, 16, &[])), Err(SampleError::DamagedHeader));
    assert_eq!(decode(&aiff(1, 1, 16, &[0; 1])), Err(SampleError::Truncated));
    let zero_rate = form(b"AIFF", &[chunk_be(b"COMM", &aiff_comm(1, 0, 16, [0; 10], None)), chunk_be(b"SSND", &ssnd_payload(0, 0, &[]))]);
    assert_eq!(decode(&zero_rate), Err(SampleError::DamagedHeader));
    let nan_rate = form(b"AIFF", &[chunk_be(b"COMM", &aiff_comm(1, 0, 16, [0x7F, 0xFF, 0, 0, 0, 0, 0, 0, 0, 0], None)), chunk_be(b"SSND", &ssnd_payload(0, 0, &[]))]);
    assert_eq!(decode(&nan_rate), Err(SampleError::DamagedHeader));
    let mut negative_rate = extended_80(44_100);
    negative_rate[0] |= 0x80;
    let negative_rate = form(b"AIFF", &[chunk_be(b"COMM", &aiff_comm(1, 0, 16, negative_rate, None)), chunk_be(b"SSND", &ssnd_payload(0, 0, &[]))]);
    assert_eq!(decode(&negative_rate), Err(SampleError::DamagedHeader));
    assert_eq!(decode(&form(b"AIFF", &[chunk_be(b"SSND", &ssnd_payload(0, 0, &[0; 2]))])), Err(SampleError::DamagedHeader));
    let comm = aiff_comm(1, 1, 16, extended_80(44_100), None);
    assert_eq!(decode(&form(b"AIFF", &[chunk_be(b"COMM", &comm)])), Err(SampleError::DamagedHeader));
    let bytes = form(b"AIFF", &[chunk_be(b"COMM", &comm), chunk_be(b"SSND", &ssnd_payload(100, 0, &[0; 4]))]);
    assert_eq!(decode(&bytes), Err(SampleError::DamagedHeader));
    let bytes = form(b"AIFF", &[chunk_be(b"COMM", &comm), chunk_be(b"SSND", &ssnd_payload(0, 3, &[0; 4]))]);
    assert_eq!(decode(&bytes), Err(SampleError::DamagedHeader));
    assert_eq!(decode(&aifc(b"fl32", 1, 1, 16, 44_100, &[0; 4])), Err(SampleError::DamagedHeader));
}

#[test]
fn wav_block_align_and_partial_frame_are_refused() {
    assert_eq!(decode(&wav(1, 2, 44_100, 3, 16, &[0; 12])), Err(SampleError::DamagedHeader));
    assert_eq!(decode(&wav(1, 1, 44_100, 2, 16, &[0; 3])), Err(SampleError::DamagedHeader));
}

#[test]
fn non_finite_float_samples_read_as_zero() {
    let mut data = Vec::new();
    for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.5, -0.25] {
        data.extend_from_slice(&value.to_le_bytes());
    }
    let audio = decode(&wav(3, 1, 48_000, 4, 32, &data)).unwrap();
    assert_eq!(audio.channels, vec![vec![0.0, 0.0, 0.0, 0.5, -0.25]]);

    let mut data = Vec::new();
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 1e300, -1e300, 0.125] {
        data.extend_from_slice(&value.to_le_bytes());
    }
    let audio = decode(&wav(3, 1, 48_000, 8, 64, &data)).unwrap();
    assert_eq!(audio.channels, vec![vec![0.0, 0.0, 0.0, f32::MAX, f32::MIN, 0.125]]);

    let mut data = Vec::new();
    for value in [f32::NAN, f32::INFINITY, 0.5] {
        data.extend_from_slice(&value.to_be_bytes());
    }
    let audio = decode(&aifc(b"fl32", 1, 3, 32, 44_100, &data)).unwrap();
    assert_eq!(audio.channels, vec![vec![0.0, 0.0, 0.5]]);
}

#[test]
fn extensible_accepts_fewer_valid_bits_than_the_container() {
    let mut fmt = Vec::new();
    fmt.extend_from_slice(&0xFFFEu16.to_le_bytes());
    fmt.extend_from_slice(&1u16.to_le_bytes());
    fmt.extend_from_slice(&48_000u32.to_le_bytes());
    fmt.extend_from_slice(&(48_000u32 * 4).to_le_bytes());
    fmt.extend_from_slice(&4u16.to_le_bytes());
    fmt.extend_from_slice(&32u16.to_le_bytes());
    fmt.extend_from_slice(&22u16.to_le_bytes());
    fmt.extend_from_slice(&24u16.to_le_bytes());
    fmt.extend_from_slice(&4u32.to_le_bytes());
    fmt.extend_from_slice(&[0x01, 0, 0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71]);
    let mut data = Vec::new();
    data.extend_from_slice(&0x7FFF_FF00u32.to_le_bytes());
    data.extend_from_slice(&0x8000_0000u32.to_le_bytes());
    let bytes = riff(&[chunk_le(b"fmt ", &fmt), chunk_le(b"data", &data)]);
    let audio = decode(&bytes).unwrap();
    assert_eq!(audio.sample_rate, 48_000.0);
    let positive = (0x7FFF_FF00u32 as i32) as f32 / 2_147_483_648.0;
    assert_eq!(positive, 1.0 - 1.0 / 8_388_608.0);
    assert_eq!(audio.channels, vec![vec![positive, -1.0]]);

    let mut too_many = fmt.clone();
    too_many[18..20].copy_from_slice(&33u16.to_le_bytes());
    assert_eq!(decode(&riff(&[chunk_le(b"fmt ", &too_many), chunk_le(b"data", &data)])), Err(SampleError::DamagedHeader));

    let mut float_short = fmt.clone();
    float_short[24..28].copy_from_slice(&3u32.to_le_bytes());
    assert_eq!(decode(&riff(&[chunk_le(b"fmt ", &float_short), chunk_le(b"data", &data)])), Err(SampleError::UnsupportedCodec));
}

#[test]
fn extensible_accepts_cb_size_larger_than_22_within_the_chunk() {
    let mut fmt = Vec::new();
    fmt.extend_from_slice(&0xFFFEu16.to_le_bytes());
    fmt.extend_from_slice(&1u16.to_le_bytes());
    fmt.extend_from_slice(&44_100u32.to_le_bytes());
    fmt.extend_from_slice(&(44_100u32 * 2).to_le_bytes());
    fmt.extend_from_slice(&2u16.to_le_bytes());
    fmt.extend_from_slice(&16u16.to_le_bytes());
    fmt.extend_from_slice(&26u16.to_le_bytes());
    fmt.extend_from_slice(&16u16.to_le_bytes());
    fmt.extend_from_slice(&1u32.to_le_bytes());
    fmt.extend_from_slice(&[0x01, 0, 0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71]);
    fmt.extend_from_slice(&[0u8; 4]);
    assert_eq!(fmt.len(), 44);
    let mut data = Vec::new();
    data.extend_from_slice(&0x4000u16.to_le_bytes());
    data.extend_from_slice(&0xC000u16.to_le_bytes());
    let bytes = riff(&[chunk_le(b"fmt ", &fmt), chunk_le(b"data", &data)]);
    let audio = decode(&bytes).unwrap();
    assert_eq!(audio.channels, vec![vec![0.5, -0.5]]);

    let mut too_small = fmt.clone();
    too_small[16..18].copy_from_slice(&21u16.to_le_bytes());
    assert_eq!(decode(&riff(&[chunk_le(b"fmt ", &too_small), chunk_le(b"data", &data)])), Err(SampleError::DamagedHeader));
    let mut past_end = fmt.clone();
    past_end.truncate(40);
    assert_eq!(decode(&riff(&[chunk_le(b"fmt ", &past_end), chunk_le(b"data", &data)])), Err(SampleError::DamagedHeader));
}

#[test]
fn stray_bytes_after_complete_header_and_data_are_ignored() {
    let data_le = [0x00, 0x40, 0x00, 0xC0];
    let data_be = [0x40, 0x00, 0xC0, 0x00];
    for extra in 1..=7 {
        let mut wav_bytes = wav(1, 1, 44_100, 2, 16, &data_le);
        wav_bytes.extend_from_slice(&[0xAA; 7][..extra]);
        let audio = decode(&wav_bytes).unwrap();
        assert_eq!(audio.channels, vec![vec![0.5, -0.5]], "wav + {extra} stray bytes");

        let mut aiff_bytes = aiff(1, 2, 16, &data_be);
        aiff_bytes.extend_from_slice(&[0xAA; 7][..extra]);
        let audio = decode(&aiff_bytes).unwrap();
        assert_eq!(audio.channels, vec![vec![0.5, -0.5]], "aiff + {extra} stray bytes");
    }

    let mut wav_missing_data = riff(&[chunk_le(b"fmt ", &wav_fmt(1, 1, 44_100, 2, 16))]);
    wav_missing_data.extend_from_slice(&[1, 2, 3]);
    assert_eq!(decode(&wav_missing_data), Err(SampleError::Truncated));
    let mut wav_missing_fmt = riff(&[chunk_le(b"data", &data_le)]);
    wav_missing_fmt.extend_from_slice(&[1, 2, 3]);
    assert_eq!(decode(&wav_missing_fmt), Err(SampleError::Truncated));

    let comm = aiff_comm(1, 2, 16, extended_80(44_100), None);
    let mut aiff_missing_data = form(b"AIFF", &[chunk_be(b"COMM", &comm)]);
    aiff_missing_data.extend_from_slice(&[1, 2, 3]);
    assert_eq!(decode(&aiff_missing_data), Err(SampleError::Truncated));
    let mut aiff_missing_comm = form(b"AIFF", &[chunk_be(b"SSND", &ssnd_payload(0, 0, &data_be))]);
    aiff_missing_comm.extend_from_slice(&[1, 2, 3]);
    assert_eq!(decode(&aiff_missing_comm), Err(SampleError::Truncated));
}

#[test]
fn cut_off_trailing_chunk_after_complete_data_is_ignored() {
    let data_le = [0x00, 0x40, 0x00, 0xC0];
    let data_be = [0x40, 0x00, 0xC0, 0x00];

    let mut wav_bytes = wav(1, 1, 44_100, 2, 16, &data_le);
    wav_bytes.extend_from_slice(b"LIST");
    wav_bytes.extend_from_slice(&100u32.to_le_bytes());
    wav_bytes.extend_from_slice(&[1, 2, 3]);
    let audio = decode(&wav_bytes).unwrap();
    assert_eq!(audio.channels, vec![vec![0.5, -0.5]]);

    let mut aiff_bytes = aiff(1, 2, 16, &data_be);
    aiff_bytes.extend_from_slice(b"ID3 ");
    aiff_bytes.extend_from_slice(&100u32.to_be_bytes());
    aiff_bytes.extend_from_slice(&[1, 2]);
    let audio = decode(&aiff_bytes).unwrap();
    assert_eq!(audio.channels, vec![vec![0.5, -0.5]]);

    let mut cut_wav_data = wav(1, 1, 44_100, 2, 16, &data_le);
    cut_wav_data.pop();
    assert_eq!(decode(&cut_wav_data), Err(SampleError::Truncated));
    let mut cut_aiff_data = aiff(1, 2, 16, &data_be);
    cut_aiff_data.pop();
    assert_eq!(decode(&cut_aiff_data), Err(SampleError::Truncated));

    let mut cut_before_data = riff(&[chunk_le(b"fmt ", &wav_fmt(1, 1, 44_100, 2, 16))]);
    cut_before_data.extend_from_slice(b"LIST");
    cut_before_data.extend_from_slice(&100u32.to_le_bytes());
    cut_before_data.extend_from_slice(&[1, 2, 3]);
    assert_eq!(decode(&cut_before_data), Err(SampleError::Truncated));
    let comm = aiff_comm(1, 2, 16, extended_80(44_100), None);
    let mut cut_before_ssnd = form(b"AIFF", &[chunk_be(b"COMM", &comm)]);
    cut_before_ssnd.extend_from_slice(b"ID3 ");
    cut_before_ssnd.extend_from_slice(&100u32.to_be_bytes());
    cut_before_ssnd.extend_from_slice(&[1, 2]);
    assert_eq!(decode(&cut_before_ssnd), Err(SampleError::Truncated));
}
