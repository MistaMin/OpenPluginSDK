//! Host transport state and track metadata.

/// Host transport state for synchronization. Read it; a host adapter starts
/// from `Transport::default()`, since more fields may come.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[non_exhaustive]
pub struct Transport {
    /// The host transport is running.
    pub playing: bool,
    /// The host is recording.
    pub recording: bool,
    /// Tempo in quarter notes per minute; 0 when the host gave none.
    pub tempo: f64,
    /// Time-signature numerator (beats per bar); 0 when unknown.
    pub numerator: u32,
    /// Time-signature denominator (note value of a beat); 0 when unknown.
    pub denominator: u32,
    /// Timeline position of the block's first sample, in samples: where the
    /// block is in the song, which jumps when the host loops or locates.
    /// VST3 gives `projectTimeSamples`, the Audio Unit its host's transport
    /// position, AAX its native sample location while it plays, LV2
    /// `time:frame`. CLAP gives a
    /// position in seconds (`song_pos_seconds`), turned into samples at the
    /// rate of the last `activate`; a CLAP host without a seconds timeline
    /// gives none, and then this is its steady sample counter, which counts
    /// samples processed since activation, not the song (the shell's ARA
    /// renderer then plays its regions at that same position). A CLAP block
    /// with no transport at all (a free-running host) is not playing, at the
    /// steady counter.
    pub sample_pos: i64,
    /// Timeline position of the block's first sample, in seconds.
    pub seconds: f64,
    /// Timeline position of the block's first sample, in quarter notes.
    pub quarter_notes: f64,
    /// Start of the current bar, in quarter notes.
    pub bar_start: f64,
    /// The current bar, as the host counts it (from 0 in CLAP and LV2).
    pub bar_number: i64,
}

/// What the host says about the track the plugin sits on. Delivered through
/// [`crate::Plugin::track_info_changed`] and [`crate::Editor::track_info`] on the main
/// thread, never on the audio thread. A field the host does not know is
/// `None` / 0.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct TrackInfo {
    /// The track's name, if the host gave one and it is not empty.
    pub name: Option<String>,
    /// The track's colour as `0xRRGGBBAA`, if the host gave one.
    pub colour: Option<u32>,
    /// A combination of the `TrackInfo::IS_*` bits.
    pub kind: u32,
}

impl TrackInfo {
    /// The plugin is on a return (send) track: start with wet 100%.
    pub const IS_RETURN: u32 = 1;
    /// The plugin is on a bus (group) track.
    pub const IS_BUS: u32 = 2;
    /// The plugin is on the master track.
    pub const IS_MASTER: u32 = 4;

    /// The track is a return track.
    pub fn is_return(&self) -> bool {
        self.kind & Self::IS_RETURN != 0
    }

    /// The track is a bus.
    pub fn is_bus(&self) -> bool {
        self.kind & Self::IS_BUS != 0
    }

    /// The track is the master.
    pub fn is_master(&self) -> bool {
        self.kind & Self::IS_MASTER != 0
    }

    /// The colour as `0x00RRGGBB`, the editor's pixel format (alpha dropped).
    pub fn rgb(&self) -> Option<u32> {
        self.colour.map(|c| c >> 8)
    }
}
