//! What must hold on every machine, also one without a sound card.

use openplugin_device::{DeviceError, Stream, StreamRequest, inputs, open_input, open_output, outputs};

#[test]
fn listing_devices_answers_and_the_default_comes_first() {
    for list in [outputs(), inputs()] {
        let devices = match list {
            Ok(devices) => devices,
            Err(DeviceError::NoSystem) => continue,
            Err(error) => panic!("{error}"),
        };
        assert!(devices.iter().skip(1).all(|device| !device.is_default), "{devices:?}");
        for device in &devices {
            assert!(!device.id.is_empty() && !device.name.is_empty(), "{device:?}");
            assert!(device.channels > 0 && device.sample_rate > 0.0, "{device:?}");
            assert_eq!(devices.iter().filter(|other| other.id == device.id).count(), 1, "{device:?}");
        }
    }
}

#[test]
fn a_device_that_is_not_there_is_an_error() {
    let request = StreamRequest { device: Some("no such device".into()), ..Default::default() };
    let expected = [DeviceError::UnknownDevice, DeviceError::NoSystem];
    assert!(expected.contains(&open_output(&request, |_| |_: &mut [f32]| ()).unwrap_err()));
    assert!(expected.contains(&open_input(&request, |_| |_: &[f32]| ()).unwrap_err()));
}

#[test]
fn a_request_without_a_usable_number_is_refused() {
    for sample_rate in [0.0, -48_000.0, f64::NAN, f64::INFINITY] {
        let request = StreamRequest { sample_rate: Some(sample_rate), ..Default::default() };
        assert_eq!(open_output(&request, |_| |_: &mut [f32]| ()).unwrap_err(), DeviceError::FormatRefused);
    }
    let request = StreamRequest { block_frames: Some(0), ..Default::default() };
    assert_eq!(open_output(&request, |_| |_: &mut [f32]| ()).unwrap_err(), DeviceError::FormatRefused);
}

#[test]
fn a_stream_can_move_to_another_thread() {
    fn is_send<T: Send>() {}
    is_send::<Stream>();
}
