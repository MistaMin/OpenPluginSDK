//! Static plugin descriptor, category classification, and AAX identifier codes.

use crate::ParamInfo;

/// Plugin category for host menus and classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[non_exhaustive]
pub enum Category {
    /// Equalisers and filters.
    Eq,
    /// Compressors, limiters, gates, expanders.
    Dynamics,
    /// Pitch shifters and pitch correction.
    PitchShift,
    /// Reverbs.
    Reverb,
    /// Delays and echoes.
    Delay,
    /// Chorus, flanger, phaser, tremolo and similar.
    Modulation,
    /// Saturation, distortion, exciters.
    Harmonic,
    /// Dither and noise shaping.
    Dither,
    /// Synthesisers and samplers.
    Instrument,
    /// Gain, metering, routing and other tools.
    Utility,
    /// Anything else.
    Other,
}

/// Static descriptor of a plugin. Built with [`PluginInfo::new`] and the
/// `with_*` methods, all `const`, so it can sit in a `static`; more fields
/// may come.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[non_exhaustive]
///
/// ```
/// use openplugin_core::{Category, ParamInfo, PluginInfo, Unit};
/// static PARAMS: [ParamInfo; 1] = [ParamInfo::new("gain", "Gain", -24.0, 24.0, 0.0, Unit::Db)];
/// static INFO: PluginInfo = PluginInfo::new("com.example.gain", "Gain", "Example", "1.0.0", Category::Utility, &PARAMS)
///     .with_url("https://example.com")
///     .with_editor(true);
/// assert_eq!(INFO.param("gain").map(|p| p.max), Some(24.0));
/// assert!(INFO.param("missing").is_none());
/// ```
pub struct PluginInfo {
    /// Reverse-domain identifier (`com.vendor.plugin`): the CLAP id, and the
    /// seed of identities other formats derive. Never change it after release.
    pub id: &'static str,
    /// Product name shown in host menus.
    pub name: &'static str,
    /// Vendor (manufacturer) name.
    pub vendor: &'static str,
    /// Vendor or product web page; empty for none.
    pub url: &'static str,
    /// Support e-mail address; empty for none.
    pub email: &'static str,
    /// Version text, `major.minor.patch`.
    pub version: &'static str,
    /// Category for host menus.
    pub category: Category,
    /// The parameter table, in host order.
    pub params: &'static [ParamInfo],
    /// Whether the plugin makes sound from notes rather than from its input.
    pub is_instrument: bool,
    /// Whether the plugin has an editor of its own.
    pub has_editor: bool,
}

impl PluginInfo {
    /// An effect with no URL, e-mail or editor.
    pub const fn new(
        id: &'static str,
        name: &'static str,
        vendor: &'static str,
        version: &'static str,
        category: Category,
        params: &'static [ParamInfo],
    ) -> Self {
        Self { id, name, vendor, url: "", email: "", version, category, params, is_instrument: false, has_editor: false }
    }

    /// Set the web page.
    pub const fn with_url(mut self, url: &'static str) -> Self {
        self.url = url;
        self
    }

    /// Set the support e-mail address.
    pub const fn with_email(mut self, email: &'static str) -> Self {
        self.email = email;
        self
    }

    /// Whether the plugin makes sound from notes rather than from its input.
    pub const fn with_instrument(mut self, is_instrument: bool) -> Self {
        self.is_instrument = is_instrument;
        self
    }

    /// Whether the plugin has an editor of its own.
    pub const fn with_editor(mut self, has_editor: bool) -> Self {
        self.has_editor = has_editor;
        self
    }

    /// The parameter whose [`ParamInfo::id`] is `id`, or `None`. A linear
    /// search; no allocation.
    pub fn param(&self, id: &str) -> Option<&'static ParamInfo> {
        self.params.iter().find(|p| p.id == id)
    }
}

/// The four AAX codes: manufacturer, product, and the mono and stereo plug-in
/// types. Each is four printable ASCII characters, such as `*b"OpGd"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
///
/// ```
/// use openplugin_core::AaxIds;
/// const IDS: AaxIds = AaxIds { manufacturer: *b"ExCo", product: *b"Gain", mono: *b"GaiM", stereo: *b"GaiS" };
/// const _: () = assert!(IDS.is_valid());
/// ```
pub struct AaxIds {
    /// Manufacturer code, shared by all of a vendor's plugins.
    pub manufacturer: [u8; 4],
    /// Product code.
    pub product: [u8; 4],
    /// Plug-in type code of the mono variant.
    pub mono: [u8; 4],
    /// Plug-in type code of the stereo variant; must differ from `mono`.
    pub stereo: [u8; 4],
}

impl AaxIds {
    /// True when every code is four printable characters and the two
    /// plug-in types differ. `const`, so a plugin can assert it at build time.
    pub const fn is_valid(&self) -> bool {
        let codes = [self.manufacturer, self.product, self.mono, self.stereo];
        let mut same = true;
        let mut i = 0;
        while i < 16 {
            let b = codes[i / 4][i % 4];
            if b < 0x20 || b >= 0x7f {
                return false;
            }
            same &= i >= 4 || self.mono[i] == self.stereo[i];
            i += 1;
        }
        !same
    }
}
