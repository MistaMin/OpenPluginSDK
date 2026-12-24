use std::hint::black_box;
use std::time::Duration;

use openplugin_testing::{process_counters, thread_cpu_time, Digest};

fn digest(bytes: &[u8]) -> u64 {
    let mut digest = Digest::new();
    digest.bytes(bytes);
    digest.finish()
}

#[test]
fn the_digest_is_fnv_1a() {
    assert_eq!(digest(b""), 0xcbf2_9ce4_8422_2325);
    assert_eq!(digest(b"a"), 0xaf63_dc4c_8601_ec8c);
    assert_eq!(digest(b"foobar"), 0x8594_4171_f739_67e8);
}

#[test]
fn one_bit_changes_the_digest() {
    let of = |samples: &[f32]| {
        let mut digest = Digest::new();
        digest.samples(samples);
        digest.finish()
    };
    let mut samples = [0.25f32; 512];
    let before = of(&samples);
    samples[300] = f32::from_bits(samples[300].to_bits() ^ 1);
    assert_ne!(before, of(&samples));
}

#[test]
fn the_counters_grow_where_there_are_any() {
    // `None` is right on other systems, and on a virtual machine without counters.
    let Some(before) = process_counters() else { return };
    black_box((0..100_000u64).map(black_box).sum::<u64>());
    let after = process_counters().unwrap();
    assert!(after.instructions >= before.instructions + 100_000, "{before:?} {after:?}");
    assert!(after.cycles > before.cycles, "{before:?} {after:?}");
}

#[test]
fn a_sleeping_thread_uses_no_cpu_time() {
    let Some(before) = thread_cpu_time() else {
        if cfg!(all(any(target_os = "macos", target_os = "linux"), target_pointer_width = "64")) {
            panic!("no CPU time on a system that has it");
        }
        return;
    };
    std::thread::sleep(Duration::from_millis(100));
    let slept = thread_cpu_time().unwrap() - before;
    assert!(slept < Duration::from_millis(50), "{slept:?}");
    let start = thread_cpu_time().unwrap();
    black_box((0..1_000_000u64).map(black_box).sum::<u64>());
    assert!(thread_cpu_time().unwrap() > start);
}
