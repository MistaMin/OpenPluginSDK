use example_gain::GainPlugin;
use openplugin::prelude::*;

fn main() {
    println!("OpenPlugin Gain initialized successfully.");
    let mut plugin = GainPlugin::default();
    plugin.prepare(44100.0, 512, 2);
    plugin.set_param("gain", 6.0);
    let mut buffer = vec![vec![0.5; 512], vec![0.5; 512]];
    plugin.process(&mut ChannelsMut::new(&mut buffer), 512);
    println!("Processed 512 frames, output sample 0 = {:.4}", buffer[0][0]);
}
