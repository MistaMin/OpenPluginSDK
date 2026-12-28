//! `BusList` and `AuxIo`: each bus is its own run of the flat channel list.

use openplugin_core::{AuxIo, BusInfo, BusList, BusRole, SpeakerLayout};

static BUSES: BusList = BusList::new(
    &[BusInfo::sidechain("A", SpeakerLayout::Stereo), BusInfo::aux("B", SpeakerLayout::Mono)],
    &[BusInfo::aux("X", SpeakerLayout::Mono), BusInfo::aux("Y", SpeakerLayout::Surround51)],
);

#[test]
fn buses_are_runs_of_the_flat_channel_list() {
    assert_eq!((BUSES.input_channels(), BUSES.output_channels()), (3, 7));
    assert_eq!((BUSES.inputs()[0].role, BUSES.inputs()[1].role), (BusRole::Sidechain, BusRole::Aux));
    let (ins, mut outs) = BUSES.scratch(8);
    assert_eq!((ins.len(), outs.len(), ins[0].len()), (3, 7, 8));
    let ins: Vec<Vec<f32>> = (0..3).map(|channel| vec![channel as f32; 8]).collect();
    let in_refs: Vec<&[f32]> = ins.iter().map(Vec::as_slice).collect();
    let mut out_refs: Vec<&mut [f32]> = outs.iter_mut().map(Vec::as_mut_slice).collect();
    let mut aux = AuxIo::new(&BUSES, &in_refs, &mut out_refs);
    assert_eq!(aux.input(0).iter().map(|c| c[0]).collect::<Vec<_>>(), [0.0, 1.0]);
    assert_eq!(aux.input(1).iter().map(|c| c[0]).collect::<Vec<_>>(), [2.0]);
    assert!(aux.input(2).is_empty() && aux.output(2).is_empty() && aux.input(usize::MAX).is_empty());
    assert_eq!((aux.output(0).len(), aux.output(1).len()), (1, 6));
    aux.output(1)[5][0] = 4.0;
    assert_eq!(outs[6][0], 4.0, "the last channel of Y is the last flat channel");
}

#[test]
fn a_host_that_passes_too_few_channels_gets_empty_buses_not_a_panic() {
    let one = [0.0_f32; 4];
    let in_refs: [&[f32]; 1] = [&one];
    let mut aux = AuxIo::new(&BUSES, &in_refs, &mut []);
    assert!(aux.input(0).is_empty() && aux.input(1).is_empty() && aux.output(0).is_empty() && aux.output(1).is_empty());
}
