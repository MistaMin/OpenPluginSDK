//! A plugin with a bus list through `HostSession`: every further bus is at its
//! place, and a plugin that only knows `process_buses` still gets the first
//! further input as its sidechain.

use openplugin_core::{AuxIo, BusInfo, BusList, Category, IoConfig, ParamInfo, Plugin, PluginInfo, SpeakerLayout, Unit};
use openplugin_host::HostSession;

static PARAMS: [ParamInfo; 1] = [ParamInfo::new("level", "Level", 0.0, 1.0, 1.0, Unit::None)];
static INFO: PluginInfo = PluginInfo::new("com.opengrid.test.aux", "Aux Probe", "OpenGrid", "0.0.1", Category::Utility, &PARAMS);
static BUSES: BusList = BusList::new(
    &[BusInfo::sidechain("A", SpeakerLayout::Stereo), BusInfo::aux("B", SpeakerLayout::Mono)],
    &[BusInfo::aux("X", SpeakerLayout::Mono), BusInfo::aux("Y", SpeakerLayout::Stereo)],
);

/// Copies input A's two channels to output Y and input B to output X.
struct Probe;

/// Written before bus lists: it has a list but only knows `process_buses`, and one of
/// its layouts still names a sidechain.
#[derive(Default)]
struct Legacy;

static LEGACY_LAYOUTS: [IoConfig; 1] = [IoConfig { input: SpeakerLayout::Stereo, output: SpeakerLayout::Stereo, sidechain: Some(SpeakerLayout::Mono) }];

impl Plugin for Legacy {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, id: &str, _: f32) -> bool {
        id == "level"
    }
    fn param(&self, id: &str) -> Option<f32> {
        (id == "level").then_some(1.0)
    }
    fn supported_layouts(&self) -> &'static [IoConfig] {
        &LEGACY_LAYOUTS
    }
    fn bus_list(&self) -> Option<&'static BusList> {
        Some(&BUSES)
    }
    fn process(&mut self, _: &mut [&mut [f32]], _: usize) {}
    /// The sidechain's first channel onto the main bus.
    fn process_buses(&mut self, io: &mut [&mut [f32]], sidechain: Option<&[&[f32]]>, frames: usize) {
        for channel in io.iter_mut() {
            match sidechain {
                Some(side) => channel[..frames].copy_from_slice(&side[0][..frames]),
                None => channel[..frames].fill(-1.0),
            }
        }
    }
}

impl Plugin for Probe {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, id: &str, _: f32) -> bool {
        id == "level"
    }
    fn param(&self, id: &str) -> Option<f32> {
        (id == "level").then_some(1.0)
    }
    fn bus_list(&self) -> Option<&'static BusList> {
        Some(&BUSES)
    }
    fn process(&mut self, _: &mut [&mut [f32]], _: usize) {}
    fn process_aux(&mut self, _io: &mut [&mut [f32]], aux: &mut AuxIo<'_, '_>, frames: usize) {
        assert_eq!((aux.input(0).len(), aux.input(1).len(), aux.input(2).len()), (2, 1, 0));
        assert_eq!((aux.output(0).len(), aux.output(1).len(), aux.output(2).len()), (1, 2, 0));
        let (a0, a1, b) = (aux.input(0)[0][0], aux.input(0)[1][0], aux.input(1)[0][0]);
        // Output X only when B is not silent: a block that leaves it alone must find it cleared.
        if b != 0.0 {
            aux.output(0)[0][..frames].fill(b);
        }
        aux.output(1)[0][..frames].fill(a0);
        aux.output(1)[1][..frames].fill(a1);
    }
}

fn block(session: &HostSession, inputs: [f32; 3], outputs: usize) -> (Vec<Vec<f32>>, bool) {
    let mut main = vec![vec![0.0_f32; 16]; 2];
    let aux_in: Vec<Vec<f32>> = inputs.iter().map(|level| vec![*level; 16]).collect();
    // Old data: what the plugin does not write must come back silent.
    let mut aux_out = vec![vec![9.0_f32; 16]; outputs];
    let mut main_refs: Vec<&mut [f32]> = main.iter_mut().map(Vec::as_mut_slice).collect();
    let in_refs: Vec<&[f32]> = aux_in.iter().map(Vec::as_slice).collect();
    let mut out_refs: Vec<&mut [f32]> = aux_out.iter_mut().map(Vec::as_mut_slice).collect();
    let ok = session.process_with_aux(&mut main_refs, &in_refs, &mut out_refs);
    aux_out.push(main.swap_remove(0));
    (aux_out, ok)
}

#[test]
fn every_further_bus_is_at_its_place() {
    let session = HostSession::new(Box::new(Probe), 48_000.0, 16, 2).unwrap();
    let (out, ok) = block(&session, [0.1, 0.2, 0.3], 3);
    assert!(ok);
    assert_eq!((out[0][0], out[1][0], out[2][0]), (0.3, 0.1, 0.2), "X is B; Y is A's two channels");
    let (out, ok) = block(&session, [0.1, 0.2, 0.0], 3);
    assert!(ok);
    assert_eq!(out[0][0], 0.0, "an output the plugin leaves alone is silent, not the last block");
    // A bus more than the plugin listed is refused and nothing is written.
    let (out, ok) = block(&session, [0.1, 0.2, 0.3], 4);
    assert!(!ok);
    assert_eq!(out[3][0], 9.0);
}

#[test]
fn a_plugin_that_only_reads_a_sidechain_gets_the_first_further_input() {
    let session = HostSession::new(Box::new(Legacy), 48_000.0, 16, 2).unwrap();
    let (out, ok) = block(&session, [0.5, 0.6, 0.7], 3);
    assert!(ok);
    assert_eq!(out[3][0], 0.5, "main carries the first channel of input A");
    assert_eq!((out[0][0], out[1][0], out[2][0]), (0.0, 0.0, 0.0), "the further outputs are silent, not old data");
}

#[test]
fn with_a_list_no_layout_carries_a_sidechain_of_its_own() {
    let mut layout: openplugin_host::shell::OpLayout = unsafe { std::mem::zeroed() };
    assert_eq!(unsafe { openplugin_host::shell::write_layout::<Legacy>(0, &mut layout) }, 1);
    assert_eq!((layout.input.channels, layout.sidechain.channels), (2, 0));
    assert_eq!(openplugin_host::shell::aux_bus_count::<Legacy>(1), 2);
}
