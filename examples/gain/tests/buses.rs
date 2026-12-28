//! A plugin without a bus list reports the buses it always did (road map 1.2):
//! `examples/gain` is one stereo bus each way in CLAP, LV2 and the shell ABI.
//! The VST3, Audio Unit and AAX shells have their own proofs in `native/`.

use example_gain::*;
use openplugin::core::Plugin;
use openplugin::targets::clap_abi::*;
use openplugin::targets::lv2::{self, PortMap};
use openplugin::targets::ClapAdapter;

#[test]
fn gain_is_one_stereo_bus_each_way() {
    assert!(GainPlugin::default().bus_list().is_none());

    // CLAP: one stereo main port on each side.
    let adapter = ClapAdapter::new(GainPlugin::default());
    let plugin = adapter.as_plugin();
    let ports = unsafe { &*((*plugin).get_extension.unwrap()(plugin, EXT_AUDIO_PORTS.as_ptr().cast()) as *const clap_plugin_audio_ports) };
    for is_input in [true, false] {
        assert_eq!(unsafe { ports.count.unwrap()(plugin, is_input) }, 1);
        let mut info: clap_audio_port_info = unsafe { std::mem::zeroed() };
        assert!(unsafe { ports.get.unwrap()(plugin, 0, is_input, &mut info) });
        assert_eq!((info.id, info.channel_count, info.flags & AUDIO_PORT_IS_MAIN), (0, 2, AUDIO_PORT_IS_MAIN));
        assert!(!unsafe { ports.get.unwrap()(plugin, 1, is_input, &mut info) });
    }

    // LV2: four audio ports, no sidechain port, nothing after the latency port.
    let probe = GainPlugin::default();
    let map = PortMap::of(&probe);
    assert_eq!((map.sidechain, lv2::aux_outputs(&probe), map.latency()), (0, 0, map.sidechain_first()));
    let ttl = lv2::plugin_ttl(&probe, false);
    assert_eq!(ttl.matches("lv2:AudioPort").count(), 4);
    assert!(!ttl.contains("aux_") && !ttl.contains("sidechain_"));

    // The shell ABI: no list, no further bus, and a stereo layout without a sidechain.
    assert_eq!((op_shell_has_bus_list(), op_shell_aux_bus_count(1), op_shell_aux_bus_count(0)), (0, 0, 0));
    let mut bus: openplugin::host::shell::OpAuxBus = unsafe { std::mem::zeroed() };
    assert_eq!(unsafe { op_shell_aux_bus(1, 0, &mut bus) }, 0);
    let mut layout: openplugin::host::shell::OpLayout = unsafe { std::mem::zeroed() };
    assert_eq!(unsafe { op_shell_layout_count() }, 1);
    assert_eq!(unsafe { op_shell_layout(0, &mut layout) }, 1);
    assert_eq!((layout.input.channels, layout.output.channels, layout.sidechain.channels), (2, 2, 0));
    // The aux call is for plugins with a list only.
    let instance = unsafe { op_shell_create(48_000.0, 64, 2) };
    let mut audio = [[0.25_f32; 64]; 2];
    let pointers = [audio[0].as_mut_ptr(), audio[1].as_mut_ptr()];
    let inputs = [pointers[0].cast_const(), pointers[1].cast_const()];
    let mut args: openplugin::host::shell::OpProcess = unsafe { std::mem::zeroed() };
    args.struct_size = std::mem::size_of_val(&args) as u32;
    args.frames = 64;
    args.input_channels = 2;
    args.inputs = inputs.as_ptr();
    args.output_channels = 2;
    args.outputs = pointers.as_ptr();
    let aux = openplugin::host::shell::OpAux { struct_size: 32, input_channels: 0, inputs: std::ptr::null(), output_channels: 0, outputs: std::ptr::null() };
    assert_eq!(unsafe { op_shell_process_aux(instance, &args, &aux) }, 0);
    assert_eq!(unsafe { op_shell_process_events(instance, &args) }, 1);
    unsafe { op_shell_destroy(instance) };
}
