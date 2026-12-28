# openplugin-binaural

Binaural headphone rendering of OpenPluginSDK speaker layouts (mono through
9.1.6) and ambisonic layouts (orders 1 through 7, ACN channel order and SN3D
scaling) with measured SADIE II responses for the Neumann KU100 and KEMAR
dummy heads. Each speaker is filtered with its measured left- and right-ear
response and summed; ambisonic channels run `(order + 1)^2` filter pairs per
ear from magnitude-least-squares filters decoded offline on 114 virtual
speakers. The head can change while audio runs with a 20 ms crossfade.

The crate is not a dependency of any other SDK crate, so a plugin that does not
use it carries none of the data. The audio path allocates nothing and
adds no buffering latency, but the filters hold the sound back by about 2 ms
(the energy centre of FC is near sample 107 at 48 kHz), which the plugin does
not report to the host. See `data/README.md` for the decoder, cut-on, level
normalisation and loss measurements.

## Data

The HRIRs are from [SADIE II](https://doi.org/10.5281/zenodo.12092466) v2-2,
subjects D1 (KU100) and D2 (KEMAR), Apache-2.0. See `data/README.md` for what
was changed and `data/LICENSE` for the licence. The responses are not
equalised: FC is within 0.4 dB of its 1 kHz level from 20 to 100 Hz, and
across all directions and ears that range spans -1.7 dB to +4.9 dB.

This product includes data developed at The Audio Lab, University of York, UK
(Cal Armstrong, Lewis Thresh, Gavin Kearney) as part of the SADIE Project.
A plugin that uses this crate must pass this notice on.

## Licence

The crate's own code is MIT OR Apache-2.0; its bundled data is Apache-2.0, so
the crate as a whole is `(MIT OR Apache-2.0) AND Apache-2.0`. See `NOTICE`.
