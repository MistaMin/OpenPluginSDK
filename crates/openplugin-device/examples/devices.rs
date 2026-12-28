//! Lists the audio devices. `-- tone` also plays a quiet tone on the default
//! output for two seconds, `-- meter` shows the default input's peak for five.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::Duration;

use openplugin_device::{DeviceError, StreamRequest, inputs, open_input, open_output, outputs};

fn main() -> Result<(), DeviceError> {
    for (title, devices) in [("Outputs", outputs()?), ("Inputs", inputs()?)] {
        println!("{title}:");
        for device in devices {
            let mark = if device.is_default { '*' } else { ' ' };
            println!("{mark} {} ({} channels, {} Hz) [{}]", device.name, device.channels, device.sample_rate, device.id);
        }
    }
    match std::env::args().nth(1).as_deref() {
        Some("tone") => tone(),
        Some("meter") => meter(),
        _ => Ok(()),
    }
}

fn tone() -> Result<(), DeviceError> {
    let stream = open_output(&StreamRequest::default(), |format| {
        let step = 440.0 / format.sample_rate;
        let channels = usize::from(format.channels);
        let mut phase = 0.0f64;
        move |out: &mut [f32]| {
            for frame in out.chunks_exact_mut(channels) {
                frame.fill((phase * std::f64::consts::TAU).sin() as f32 * 0.05);
                phase = (phase + step).fract();
            }
        }
    })?;
    std::thread::sleep(Duration::from_secs(2));
    println!("{stream:?}");
    Ok(())
}

fn meter() -> Result<(), DeviceError> {
    let peak = Arc::new(AtomicU32::new(0));
    let shared = Arc::clone(&peak);
    let stream = open_input(&StreamRequest::default(), move |_| {
        move |input: &[f32]| {
            let loudest = input.iter().fold(0.0f32, |loudest, sample| loudest.max(sample.abs()));
            shared.fetch_max(loudest.to_bits(), Relaxed);
        }
    })?;
    for _ in 0..20 {
        std::thread::sleep(Duration::from_millis(250));
        println!("peak {:.4}", f32::from_bits(peak.swap(0, Relaxed)));
    }
    println!("{stream:?}");
    Ok(())
}
