//! Proof of the several-buses work (road map 1.2) for two sidechains, through
//! the entry points of CLAP, LV2 and the shell ABI the VST3, Audio Unit and AAX
//! shells call: each sidechain reaches its own meter, swapping the signals
//! swaps the meters, and an input the host does not give reads as silence.
//!
//! Two Keys writes the peak of Key A on the left main channel and the peak of
//! Key B on the right, so the audio is the meter in every format.

use example_two_sidechains::TwoKeys;
use openplugin::core::Plugin;
use openplugin::host::shell::{OpAux, OpAuxBus, OpProcess, AUX_ROLE_SIDECHAIN};
use openplugin::targets::clap_abi::*;
use openplugin::targets::lv2::{self, PortMap};
use openplugin::targets::ClapAdapter;

const FRAMES: usize = 64;

/// One block: Key A (stereo, the level on its second channel only) and Key B
/// (mono, or not given at all). Returns the main output's left and right.
type Block<'a> = &'a mut dyn FnMut(f32, Option<f32>) -> (Vec<f32>, Vec<f32>);

fn assert_meters_apart(block: Block<'_>) {
    let level = |out: (Vec<f32>, Vec<f32>)| {
        assert!(out.0.iter().all(|sample| *sample == out.0[0]) && out.1.iter().all(|sample| *sample == out.1[0]));
        (out.0[0], out.1[0])
    };
    assert_eq!(level(block(0.5, Some(0.25))), (0.5, 0.25));
    assert_eq!(level(block(0.25, Some(0.5))), (0.25, 0.5), "swapped inputs swap the meters");
    assert_eq!(level(block(0.125, None)), (0.125, 0.0), "an input that is not given is silent, not the last block");
}

// ---- CLAP ----

fn port(data: &mut [*mut f32]) -> clap_audio_buffer {
    clap_audio_buffer { data32: data.as_mut_ptr(), data64: std::ptr::null_mut(), channel_count: data.len() as u32, latency: 0, constant_mask: 0 }
}

#[test]
fn clap_lists_both_sidechains_and_meters_them_apart() {
    let mut adapter = ClapAdapter::new(TwoKeys::default());
    let plugin = adapter.as_plugin();
    let ports = unsafe { &*((*plugin).get_extension.unwrap()(plugin, EXT_AUDIO_PORTS.as_ptr().cast()) as *const clap_plugin_audio_ports) };
    assert_eq!(unsafe { ports.count.unwrap()(plugin, false) }, 1);
    assert_eq!(unsafe { ports.count.unwrap()(plugin, true) }, 3);
    let mut seen = Vec::new();
    for index in 0..3 {
        let mut info: clap_audio_port_info = unsafe { std::mem::zeroed() };
        assert!(unsafe { ports.get.unwrap()(plugin, index, true, &mut info) });
        seen.push((info.id, unsafe { std::ffi::CStr::from_ptr(info.name.as_ptr()) }.to_str().unwrap().to_owned(), info.channel_count));
    }
    assert_eq!(seen, [(0, "Audio In".to_owned(), 2), (1, "Key A".to_owned(), 2), (2, "Key B".to_owned(), 1)]);
    let mut info: clap_audio_port_info = unsafe { std::mem::zeroed() };
    assert!(!unsafe { ports.get.unwrap()(plugin, 3, true, &mut info) }, "no third sidechain");

    assert!(adapter.activate(48_000.0, 1, FRAMES as u32));
    assert_meters_apart(&mut |a, b| {
        let mut audio = vec![vec![0.0_f32; FRAMES]; 7];
        audio[3].fill(a);
        audio[4].fill(b.unwrap_or(0.0));
        let pointers: Vec<*mut f32> = audio.iter_mut().map(|channel| channel.as_mut_ptr()).collect();
        let (mut main, mut key_a, mut key_b, mut out) = ([pointers[0], pointers[1]], [pointers[2], pointers[3]], [pointers[4]], [pointers[5], pointers[6]]);
        let inputs = [port(&mut main), port(&mut key_a), port(&mut key_b)];
        let mut output = port(&mut out);
        let block = clap_process {
            steady_time: 0,
            frames_count: FRAMES as u32,
            transport: std::ptr::null(),
            audio_inputs: inputs.as_ptr(),
            audio_outputs: &mut output,
            // A host that leaves the last port out.
            audio_inputs_count: if b.is_some() { 3 } else { 2 },
            audio_outputs_count: 1,
            in_events: std::ptr::null(),
            out_events: std::ptr::null(),
        };
        assert_eq!(unsafe { (*plugin).process.unwrap()(plugin, &block) }, PROCESS_CONTINUE);
        // The format's own meter agrees with the audio.
        let db = adapter.meters().sidechain_db;
        assert!((db[0] - 20.0 * a.log10()).abs() < 1.0e-3, "Key A meter {}", db[0]);
        assert!((db[1] - b.map_or(-100.0, |b| 20.0 * b.log10())).abs() < 1.0e-3, "Key B meter {}", db[1]);
        (audio[5].clone(), audio[6].clone())
    });
}

// ---- LV2 ----

#[test]
fn lv2_has_a_port_per_sidechain_channel_and_meters_them_apart() {
    let probe = TwoKeys::default();
    let map = PortMap::of(&probe);
    assert_eq!((map.sidechain, lv2::aux_outputs(&probe)), (3, 0));
    let ttl = lv2::plugin_ttl(&probe, false);
    for (offset, symbol, name) in [(0, "aux_in_1_1", "Key A 1"), (1, "aux_in_1_2", "Key A 2"), (2, "aux_in_2_1", "Key B 1")] {
        let want = format!("lv2:index {} ; lv2:symbol \"{symbol}\" ; lv2:name \"{name}\" ;\n      lv2:portProperty lv2:isSideChain", map.sidechain_first() + offset);
        assert!(ttl.contains(&want), "{want} is missing from:\n{ttl}");
    }
    assert!(!ttl.contains("aux_in_3") && !ttl.contains("aux_out"), "only listed buses get ports");

    lv2::set_creator(|| Box::new(TwoKeys::default()) as Box<dyn Plugin>);
    let desc = unsafe { &*lv2::descriptor(0) };
    let instance = (desc.instantiate)(desc, 48_000.0, std::ptr::null(), std::ptr::null());
    assert!(!instance.is_null());
    (desc.activate)(instance);
    assert_meters_apart(&mut |a, b| {
        let mut audio = vec![vec![0.0_f32; FRAMES]; 7];
        audio[3].fill(a);
        audio[4].fill(b.unwrap_or(0.0));
        // Main in 0 and 1, main out 2 and 3, then Key A's two ports and Key B's one.
        let side = map.sidechain_first();
        for (channel, index) in [0, 1, side, side + 1, side + 2, 2, 3].into_iter().enumerate() {
            // A port the host does not connect is a null pointer.
            let data = if channel == 4 && b.is_none() { std::ptr::null_mut() } else { audio[channel].as_mut_ptr() };
            (desc.connect_port)(instance, index, data.cast());
        }
        (desc.run)(instance, FRAMES as u32);
        (audio[5].clone(), audio[6].clone())
    });
    (desc.cleanup)(instance);
}

// ---- the shell ABI (VST3, Audio Unit, AAX) ----

#[test]
fn shell_lists_both_sidechains_and_meters_them_apart() {
    use example_two_sidechains::*;
    assert_eq!(op_shell_has_bus_list(), 1);
    assert_eq!((op_shell_aux_bus_count(1), op_shell_aux_bus_count(0)), (2, 0));
    let mut bus: OpAuxBus = unsafe { std::mem::zeroed() };
    for (index, name, channels) in [(0, "Key A", 2), (1, "Key B", 1)] {
        assert_eq!(unsafe { op_shell_aux_bus(1, index, &mut bus) }, 1);
        assert_eq!(std::ffi::CStr::from_bytes_until_nul(&bus.name).unwrap().to_str().unwrap(), name);
        assert_eq!((bus.bus.channels, bus.role), (channels, AUX_ROLE_SIDECHAIN));
    }
    assert_eq!(unsafe { op_shell_aux_bus(1, 2, &mut bus) }, 0, "no third sidechain");
    // With a list no layout carries a sidechain of its own.
    let mut layout: openplugin::host::shell::OpLayout = unsafe { std::mem::zeroed() };
    assert_eq!(unsafe { op_shell_layout(0, &mut layout) }, 1);
    assert_eq!(layout.sidechain.channels, 0);

    let instance = unsafe { op_shell_create(48_000.0, FRAMES as u32, 2) };
    assert_meters_apart(&mut |a, b| {
        let mut audio = vec![vec![0.0_f32; FRAMES]; 7];
        audio[3].fill(a);
        audio[4].fill(b.unwrap_or(0.0));
        let pointers: Vec<*mut f32> = audio.iter_mut().map(|channel| channel.as_mut_ptr()).collect();
        let main = [pointers[0].cast_const(), pointers[1].cast_const()];
        // A switched-off bus is a null channel.
        let keys = [pointers[2].cast_const(), pointers[3].cast_const(), if b.is_some() { pointers[4].cast_const() } else { std::ptr::null() }];
        let mut args: OpProcess = unsafe { std::mem::zeroed() };
        args.struct_size = std::mem::size_of::<OpProcess>() as u32;
        args.frames = FRAMES as u32;
        args.input_channels = 2;
        args.inputs = main.as_ptr();
        args.output_channels = 2;
        args.outputs = pointers[5..].as_ptr();
        let aux = OpAux {
            struct_size: std::mem::size_of::<OpAux>() as u32,
            input_channels: 3,
            inputs: keys.as_ptr(),
            output_channels: 0,
            outputs: std::ptr::null(),
        };
        assert_eq!(unsafe { op_shell_process_aux(instance, &args, &aux) }, 1);
        (audio[5].clone(), audio[6].clone())
    });

    // A sidechain the plugin did not list is refused.
    let mut audio = vec![vec![0.0_f32; FRAMES]; 2];
    let pointers: Vec<*mut f32> = audio.iter_mut().map(|channel| channel.as_mut_ptr()).collect();
    let keys = [std::ptr::null(); 4];
    let mut args: OpProcess = unsafe { std::mem::zeroed() };
    args.struct_size = std::mem::size_of::<OpProcess>() as u32;
    args.frames = FRAMES as u32;
    args.output_channels = 2;
    args.outputs = pointers.as_ptr();
    let aux = OpAux {
        struct_size: std::mem::size_of::<OpAux>() as u32,
        input_channels: 4,
        inputs: keys.as_ptr(),
        output_channels: 0,
        outputs: std::ptr::null(),
    };
    assert_eq!(unsafe { op_shell_process_aux(instance, &args, &aux) }, 0);
    unsafe { op_shell_destroy(instance) };
}
