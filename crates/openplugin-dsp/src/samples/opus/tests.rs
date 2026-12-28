use super::super::ogg::{packets, testing};
use super::super::{SampleError, Samples};
use super::Head;

/// Name, channels, frames, and the file with what libopus decoded; see `tests/data/samples/make_opus.py`.
macro_rules! fixture {
    ($name:literal, $channels:literal, $frames:literal) => {
        (
            $name,
            $channels,
            $frames,
            include_bytes!(concat!("../../../tests/data/samples/opus_", $name, ".opus")),
            include_bytes!(concat!("../../../tests/data/samples/opus_", $name, ".pcm")),
        )
    };
}

type Fixture = (&'static str, usize, usize, &'static [u8], &'static [u8]);

const FIXTURES: [Fixture; 8] = [
    fixture!("silk_mono", 1, 9000),
    fixture!("silk_stereo", 2, 7000),
    fixture!("hybrid_mono", 1, 7000),
    fixture!("hybrid_stereo", 2, 5000),
    fixture!("celt_mono", 1, 3000),
    fixture!("celt_stereo", 2, 5000),
    fixture!("celt_6ch", 6, 2500),
    fixture!("switch", 2, 8328),
];

type Stream = Vec<(Vec<u8>, Option<i64>)>;

fn stream(bytes: &[u8]) -> Stream {
    packets(bytes).unwrap().into_iter().map(|p| (p.data.into_owned(), p.granule)).collect()
}

fn decode(stream: &Stream) -> Result<Samples, SampleError> {
    super::decode(stream.iter().map(|(data, granule)| (&data[..], *granule)))
}

fn frames(stream: &Stream) -> usize {
    decode(stream).unwrap().channels[0].len()
}

fn head(channels: u8, pre_skip: u16, gain: i16, family: &[u8]) -> Vec<u8> {
    let mut head = b"OpusHead\x01".to_vec();
    head.push(channels);
    head.extend(pre_skip.to_le_bytes());
    head.extend(48_000u32.to_le_bytes());
    head.extend(gain.to_le_bytes());
    head.extend(family);
    head
}

/// A mono stream of packets and granule positions.
fn mono(pre_skip: u16, audio: &[(&[u8], Option<i64>)]) -> Stream {
    let mut stream = vec![(head(1, pre_skip, 0, &[0]), Some(0)), (b"OpusTags".to_vec(), Some(0))];
    stream.extend(audio.iter().map(|&(data, granule)| (data.to_vec(), granule)));
    stream
}

#[test]
fn files_match_libopus() {
    for (name, channels, frames, bytes, reference) in FIXTURES {
        let got = super::super::decode(bytes).unwrap();
        assert_eq!((got.sample_rate, got.channels.len()), (48_000.0, channels), "{name}");
        assert!(got.channels.iter().all(|c| c.len() == frames), "{name}");
        assert_eq!(reference.len(), frames.div_ceil(13) * channels * 2, "{name}");
        for (at, want) in reference.chunks_exact(2).enumerate() {
            let (frame, channel) = (at / channels * 13, at % channels);
            let want = f32::from(i16::from_le_bytes([want[0], want[1]]));
            let got = got.channels[channel][frame] * 32768.0;
            assert!((got - want).abs() <= 1.0, "{name}, channel {channel}, frame {frame}: {got} is not {want}");
        }
    }
}

#[test]
fn a_file_cut_anywhere_is_refused() {
    for (name, _, _, bytes, _) in FIXTURES {
        for len in 0..bytes.len() {
            assert!(super::super::decode(&bytes[..len]).is_err(), "{name} cut at {len}");
        }
    }
}

#[test]
fn damaged_packets_never_panic() {
    let mut seed = 1u32;
    let mut random = |below: usize| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as usize % below
    };
    let (mut good, mut bad) = (0, 0);
    let mut count = |result: Result<Samples, SampleError>| match result {
        Ok(samples) => {
            assert!(samples.channels.iter().flatten().all(|x| x.is_finite()));
            good += 1;
        }
        Err(_) => bad += 1,
    };
    for (_, _, _, bytes, _) in FIXTURES {
        let whole = stream(bytes);
        // The container's checksum would catch all of this, so the packets are changed behind it.
        for _ in 0..150 {
            let mut stream = whole.clone();
            for _ in 0..1 + random(4) {
                let packet = random(stream.len());
                let data = &mut stream[packet].0;
                if data.is_empty() {
                    continue;
                }
                let at = random(data.len());
                data[at] = random(256) as u8;
                if random(4) == 0 {
                    data.truncate(at);
                }
            }
            count(decode(&stream));
        }
        // Nothing but noise behind every first byte.
        for toc in 0..=255 {
            let mut stream = whole[..2].to_vec();
            for _ in 0..4 {
                let len = random(200);
                let mut data = vec![toc];
                data.extend((0..len).map(|_| random(256) as u8));
                stream.push((data, None));
            }
            count(decode(&stream));
        }
    }
    assert!(good > 500 && bad > 500, "{good} decoded, {bad} refused");
}

#[test]
fn pre_skip_and_granule_positions_cut_the_stream() {
    // Empty 20 ms frames of CELT: silence at the start of a stream, but 960 frames each.
    let empty: &[u8] = &[31 << 3];
    assert_eq!(frames(&mono(0, &[(empty, None), (empty, None)])), 1920);
    assert_eq!(frames(&mono(312, &[(empty, Some(960)), (empty, Some(1920))])), 1608);
    assert_eq!(frames(&mono(312, &[(empty, Some(960)), (empty, Some(1000))])), 688);
    // One page: its granule position counts from 0.
    assert_eq!(frames(&mono(312, &[(empty, None), (empty, Some(1000))])), 688);
    // A stream that was joined late counts from a higher number, and only its last page cuts.
    assert_eq!(frames(&mono(312, &[(empty, Some(100_960)), (empty, Some(101_000))])), 688);
    assert_eq!(frames(&mono(0, &[(empty, Some(960)), (empty, Some(1900)), (empty, Some(2860))])), 2880);
    // More than there is cuts nothing, and neither do absurd numbers.
    assert_eq!(frames(&mono(0, &[(empty, Some(960)), (empty, Some(i64::MAX))])), 1920);
    for (pre_skip, audio) in [
        (312, [(empty, Some(960)), (empty, Some(i64::MIN))]),
        (312, [(empty, None), (empty, Some(311))]),
        (1921, [(empty, None), (empty, None)]),
        (0, [(empty, Some(959)), (empty, Some(1919))]),
    ] {
        assert_eq!(decode(&mono(pre_skip, &audio)), Err(SampleError::DamagedHeader));
    }
}

#[test]
fn empty_frames_keep_the_time() {
    // 60 ms of SILK in the middle of a file, as an encoder sends it when nobody talks.
    let whole = stream(FIXTURES[0].3);
    let before = frames(&whole);
    let mut gap = whole.clone();
    let toc = gap[3].0[0];
    gap[3].0 = vec![toc];
    assert_eq!(frames(&gap), before);
    // Two empty frames of 10 ms in one packet, in each mode, after a frame that was not empty.
    for config in [0, 8, 14, 18, 30] {
        let mut stream = whole[..3].to_vec();
        stream[2].1 = None;
        let start = frames(&stream);
        stream.push((vec![config << 3 | 1], None));
        assert_eq!(frames(&stream), start + 960, "{config}");
    }
}

#[test]
fn a_packet_without_a_byte_is_refused() {
    assert_eq!(decode(&mono(0, &[(&[], None)])), Err(SampleError::DamagedHeader));
}

#[test]
fn gain_scales_the_output() {
    let mut stream = stream(FIXTURES[5].3);
    let plain = decode(&stream).unwrap();
    // -6 dB in steps of 1/256 dB.
    stream[0].0[16..18].copy_from_slice(&(-6i16 * 256).to_le_bytes());
    let quiet = decode(&stream).unwrap();
    for (quiet, plain) in quiet.channels.iter().flatten().zip(plain.channels.iter().flatten()) {
        assert!((quiet - plain * 0.501_187_2).abs() < 1e-6);
    }
    assert!(plain.channels[0].iter().any(|x| x.abs() > 0.1));
}

#[test]
fn channels_come_in_the_order_of_the_sdk() {
    // RFC 7845, section 5.1.1.2, with B for rear, and docs/SURROUND.md.
    let orders = [
        ("M", "M"),
        ("L R", "L R"),
        ("L C R", "L R C"),
        ("L R BL BR", "L R BL BR"),
        ("L C R BL BR", "L R C BL BR"),
        ("L C R BL BR LFE", "L R C LFE BL BR"),
        ("L C R SL SR BC LFE", "L R C LFE SL SR BC"),
        ("L C R SL SR BL BR LFE", "L R C LFE SL SR BL BR"),
    ];
    for (count, (opus, sdk)) in (1u8..).zip(orders) {
        let opus: Vec<_> = opus.split(' ').collect();
        let family: Vec<u8> = [1, count, 0].into_iter().chain(0..count).collect();
        let mapping = Head::read(&head(count, 0, 0, &family)).unwrap().mapping;
        assert_eq!(mapping.iter().map(|&i| opus[usize::from(i)]).collect::<Vec<_>>().join(" "), sdk);
    }
}

#[test]
fn mapping_repeats_and_silences_channels() {
    let mut stream = stream(FIXTURES[5].3);
    let plain = decode(&stream).unwrap();
    // One stereo stream: center and right from its right channel, no left.
    stream[0].0 = head(3, 312, 0, &[1, 1, 1, 255, 1, 1]);
    let got = decode(&stream).unwrap();
    assert!(got.channels[0].len() == plain.channels[0].len() && got.channels[0].iter().all(|&x| x == 0.0));
    assert_eq!(got.channels[1], plain.channels[1]);
    assert_eq!(got.channels[2], plain.channels[1]);
}

#[test]
fn headers_are_checked() {
    let refused = |head: Vec<u8>| Head::read(&head).err();
    let damaged = Some(SampleError::DamagedHeader);
    assert_eq!(refused(head(2, 0, 0, &[0])), None);
    assert_eq!(refused(head(2, 0, 0, &[])), damaged);
    assert_eq!(refused(head(0, 0, 0, &[0])), damaged);
    assert_eq!(refused(head(3, 0, 0, &[0])), damaged);
    assert_eq!(refused(head(9, 0, 0, &[1, 9, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8])), damaged);
    assert_eq!(refused(head(2, 0, 0, &[1, 1, 1, 0])), damaged, "a short table");
    assert_eq!(refused(head(2, 0, 0, &[1, 1, 1, 0, 2])), damaged, "a channel that is not there");
    assert_eq!(refused(head(2, 0, 0, &[1, 0, 0, 255, 255])), damaged, "no stream");
    assert_eq!(refused(head(2, 0, 0, &[1, 1, 2, 0, 1])), damaged, "more pairs than streams");
    assert_eq!(refused(head(2, 0, 0, &[1, 200, 56, 0, 1])), damaged, "more than 255 channels");
    for family in [2, 3, 255] {
        assert_eq!(refused(head(2, 0, 0, &[family, 1, 1, 0, 1])), Some(SampleError::UnsupportedCodec));
    }
    let mut version = head(2, 0, 0, &[0]);
    version[8] = 15;
    assert_eq!(refused(version.clone()), None);
    version[8] = 16;
    assert_eq!(refused(version), Some(SampleError::UnsupportedCodec));
    let mut tags = mono(0, &[]);
    tags[1].0[7] = b'x';
    assert_eq!(decode(&tags), Err(SampleError::DamagedHeader));
}

#[test]
fn streams_of_a_packet_must_last_equally_long() {
    let file = |second: u8| {
        let mut stream = mono(0, &[(&[31 << 3, 0, second], None)]);
        stream[0].0 = head(2, 0, 0, &[1, 2, 0, 0, 1]);
        stream
    };
    assert_eq!(frames(&file(15 << 3)), 960);
    assert_eq!(decode(&file(30 << 3)), Err(SampleError::DamagedHeader));
}

/// `cargo test --release -p openplugin-dsp --lib opus::tests::three_minutes -- --ignored --nocapture`
#[test]
#[ignore = "measures time"]
fn three_minutes() {
    for (name, channels, frames, bytes, _) in FIXTURES {
        let stream = stream(bytes);
        let mut all: Vec<(&[u8], i64)> = stream[..2].iter().map(|p| (&p.0[..], 0)).collect();
        let song = stream[2..].iter().map(|p| (&p.0[..], -1)).cycle();
        all.extend(song.take(180 * 48_000 / frames * (stream.len() - 2)));
        let file = testing::file(&all);
        let start = std::time::Instant::now();
        let got = super::super::decode(&file).unwrap();
        let (length, time) = (got.channels[0].len() as f64 / 48_000.0, start.elapsed().as_secs_f64());
        println!("{name}: {length:.0} s, {channels} channels, {} bytes in {time:.2} s", file.len());
    }
}
