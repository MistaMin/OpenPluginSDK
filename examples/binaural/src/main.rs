use example_binaural::BinauralPlugin;
use openplugin::prelude::*;

fn main() {
    println!("OpenPlugin Binaural initialized successfully.");
    let mut plugin = BinauralPlugin::default();
    plugin.prepare(48_000.0, 512, 2);
    let mut buffer = vec![vec![0.5; 512], vec![0.5; 512]];
    plugin.process(&mut ChannelsMut::new(&mut buffer), 512);
    println!("Processed 512 frames, output sample 0 = {:.4}", buffer[0][0]);
}
