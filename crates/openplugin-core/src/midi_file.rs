//! Standard MIDI Files (SMF formats 0 and 1), read and written off the audio thread.
//!
//! Adapted from craft-libs; see the repository `NOTICE` file for attribution.
//!
//! The model keeps what the file holds: the format, the time division, and the
//! events of each track with their absolute tick. Ticks are not rescaled and
//! notes are not paired. Reading and writing allocate; use them off the audio
//! thread.
//!
//! ```
//! use openplugin_core::midi::Message;
//! use openplugin_core::midi_file::{read, write, Division, Event, EventKind, MidiFile, Track};
//! let file = MidiFile {
//!     format: 0,
//!     division: Division::TicksPerQuarter(96),
//!     tracks: vec![Track {
//!         events: vec![Event {
//!             tick: 0,
//!             kind: EventKind::Channel(Message::NoteOn {
//!                 channel: openplugin_core::midi::Channel::try_new(0).unwrap(),
//!                 note: 60,
//!                 velocity: 100,
//!             }),
//!         }],
//!     }],
//! };
//! let bytes = write(&file).unwrap();
//! assert_eq!(read(&bytes).unwrap(), file);
//! ```

use std::fmt;

use crate::midi::{Channel, Message};

/// SMF time division: ticks per quarter note, or SMPTE frames per second.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Division {
    /// Ticks per quarter note, 1..=32767.
    TicksPerQuarter(u16),
    /// SMPTE time: 24, 25, 29 (29.97 drop-frame) or 30 frames per second.
    Smpte {
        /// Frames per second: 24, 25, 29 (drop-frame) or 30.
        frames_per_second: u8,
        /// Ticks per frame, 1..=255.
        ticks_per_frame: u8,
    },
}

impl Division {
    fn from_raw(raw: u16) -> Option<Self> {
        if raw & 0x8000 == 0 {
            if raw == 0 { None } else { Some(Self::TicksPerQuarter(raw)) }
        } else {
            let [high, low] = raw.to_be_bytes();
            let fps = (high as i8).checked_neg()?;
            if !matches!(fps, 24 | 25 | 29 | 30) || low == 0 {
                return None;
            }
            Some(Self::Smpte { frames_per_second: fps as u8, ticks_per_frame: low })
        }
    }

    fn to_raw(self) -> Result<u16, MidiFileError> {
        match self {
            Self::TicksPerQuarter(ticks) => {
                if ticks == 0 || ticks > 0x7FFF {
                    return Err(MidiFileError::BadDivision);
                }
                Ok(ticks)
            }
            Self::Smpte { frames_per_second, ticks_per_frame } => {
                if !matches!(frames_per_second, 24 | 25 | 29 | 30) || ticks_per_frame == 0 {
                    return Err(MidiFileError::BadDivision);
                }
                let high = (frames_per_second as i8).wrapping_neg() as u8;
                Ok(u16::from_be_bytes([high, ticks_per_frame]))
            }
        }
    }
}

/// An event in a track, at an absolute tick from the start of the track.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    /// Absolute tick from the start of the track.
    pub tick: u64,
    /// What happened.
    pub kind: EventKind,
}

/// What one event holds.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EventKind {
    /// A channel voice message (`0x80..=0xEF`); only channel variants are written.
    Channel(Message<'static>),
    /// An `F0` system exclusive event: the bytes after the length.
    SysEx(Vec<u8>),
    /// An `F7` escape or continuation event: the bytes after the length.
    Escape(Vec<u8>),
    /// Set Tempo meta event (`FF 51 03`), in microseconds per quarter note.
    Tempo(u32),
    /// Time signature meta event (`FF 58 04`).
    TimeSignature {
        /// Numerator (`nn`).
        numerator: u8,
        /// Denominator as a power of two (`dd`): 2 is a quarter note, 3 an eighth.
        denominator_power: u8,
        /// MIDI clocks per metronome click (`cc`).
        clocks_per_click: u8,
        /// 32nd notes per MIDI quarter note (`bb`).
        thirty_seconds_per_quarter: u8,
    },
    /// Any other meta event: its type byte and its data bytes.
    ///
    /// Tempo (`0x51`) and time signature (`0x58`) with their specification
    /// lengths of 3 and 4 bytes become [`EventKind::Tempo`] and
    /// [`EventKind::TimeSignature`]. A wrong-length tempo or time signature,
    /// and every other meta event including key signature, is kept here with
    /// its type and bytes; no meta event is dropped.
    Meta {
        /// Meta event type, the byte after `FF`.
        kind: u8,
        /// Data bytes after the length.
        data: Vec<u8>,
    },
}

/// One track of a Standard MIDI File.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Track {
    /// Events in file order, each at an absolute tick.
    pub events: Vec<Event>,
}

/// A Standard MIDI File: format 0 or 1, its time division, and its tracks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MidiFile {
    /// Format 0 (one track) or 1 (tracks play together).
    pub format: u16,
    /// Time division.
    pub division: Division,
    /// Tracks in file order.
    pub tracks: Vec<Track>,
}

/// Why [`read`] or [`write`] refused a MIDI file.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum MidiFileError {
    /// The data does not start with an `MThd` header.
    NotMidi,
    /// The header chunk is shorter than six bytes.
    BadHeader,
    /// The data ends before a field, chunk, or event it declares.
    Truncated,
    /// A chunk length reaches past the end of the data.
    BadChunkLength,
    /// Only formats 0 and 1 are supported; this format is not.
    UnsupportedFormat(u16),
    /// The time division is zero ticks per quarter note or an undefined SMPTE rate.
    BadDivision,
    /// A variable-length quantity is longer than four bytes.
    VlqTooLong,
    /// A data byte appears where a status byte is needed and there is no running status.
    NoStatus,
    /// A status byte appears where a data byte is needed.
    BadData,
    /// A system status byte other than SysEx or meta appears in a track.
    BadStatus(u8),
    /// A track has no End of Track meta event.
    MissingEndOfTrack,
    /// The header's track count does not match the `MTrk` chunks in the file.
    TrackCount {
        /// Count declared in the header.
        declared: u16,
        /// Track chunks found in the file.
        found: usize,
    },
    /// Writing: a tick step exceeds `0x0FFFFFFF`.
    DeltaTooLarge,
    /// Format 0 must have exactly one track.
    FormatZeroTracks,
    /// Writing: a file holds at most 65535 tracks.
    TooManyTracks,
    /// Writing: an event payload, track, or tempo is too large for its field.
    TooLarge,
    /// Writing: an event cannot be represented as given.
    InvalidEvent,
}

impl fmt::Display for MidiFileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotMidi => write!(f, "not a Standard MIDI File (missing MThd header)"),
            Self::BadHeader => write!(f, "the MIDI header chunk is shorter than 6 bytes"),
            Self::Truncated => write!(f, "the MIDI file ends before the data it declares"),
            Self::BadChunkLength => write!(f, "a chunk length reaches past the end of the file"),
            Self::UnsupportedFormat(format) => {
                write!(f, "SMF format {format} is not supported; only formats 0 and 1 are")
            }
            Self::BadDivision => write!(f, "the time division is not valid"),
            Self::VlqTooLong => write!(f, "a variable-length quantity is longer than 4 bytes"),
            Self::NoStatus => write!(f, "a data byte appears where a status byte is needed"),
            Self::BadData => write!(f, "a status byte appears where a data byte is needed"),
            Self::BadStatus(status) => write!(f, "status byte {status:#04X} cannot appear in a track"),
            Self::MissingEndOfTrack => write!(f, "a track has no End of Track meta event"),
            Self::TrackCount { declared, found } => {
                write!(f, "the header declares {declared} tracks but the file has {found}")
            }
            Self::DeltaTooLarge => write!(f, "a tick step exceeds 0x0FFFFFFF"),
            Self::FormatZeroTracks => write!(f, "SMF format 0 must have exactly one track"),
            Self::TooManyTracks => write!(f, "a MIDI file holds at most 65535 tracks"),
            Self::TooLarge => write!(f, "an event payload or track exceeds the file format's length limit"),
            Self::InvalidEvent => write!(f, "an event cannot be written as given"),
        }
    }
}

impl std::error::Error for MidiFileError {}

struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn is_empty(&self) -> bool {
        self.pos >= self.data.len()
    }

    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    fn u8(&mut self) -> Result<u8, MidiFileError> {
        let byte = *self.data.get(self.pos).ok_or(MidiFileError::Truncated)?;
        self.pos += 1;
        Ok(byte)
    }

    fn bytes(&mut self, len: usize) -> Result<&'a [u8], MidiFileError> {
        let end = self.pos.checked_add(len).ok_or(MidiFileError::Truncated)?;
        let slice = self.data.get(self.pos..end).ok_or(MidiFileError::Truncated)?;
        self.pos = end;
        Ok(slice)
    }

    fn u16(&mut self) -> Result<u16, MidiFileError> {
        let mut bytes = [0u8; 2];
        bytes.copy_from_slice(self.bytes(2)?);
        Ok(u16::from_be_bytes(bytes))
    }

    fn u32(&mut self) -> Result<u32, MidiFileError> {
        let mut bytes = [0u8; 4];
        bytes.copy_from_slice(self.bytes(4)?);
        Ok(u32::from_be_bytes(bytes))
    }

    fn vlq(&mut self) -> Result<u32, MidiFileError> {
        let mut value = 0u32;
        for _ in 0..4 {
            let byte = self.u8()?;
            value = (value << 7) | u32::from(byte & 0x7F);
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(MidiFileError::VlqTooLong)
    }
}

/// Reads a Standard MIDI File. Formats 0 and 1 are supported; format 2 is refused.
///
/// Running status, unknown chunks, a header longer than six bytes, and the End
/// of Track event are handled. After the declared number of tracks, a rest of
/// fewer than 8 bytes is ignored as trailing stray bytes; 8 or more are read as
/// another chunk. A truncated file, a track without End of Track, a
/// variable-length quantity over four bytes, and a data byte where a status
/// byte is needed are refused. Memory is bounded by the input length.
pub fn read(bytes: &[u8]) -> Result<MidiFile, MidiFileError> {
    let mut cur = Cursor { data: bytes, pos: 0 };
    if cur.bytes(4).ok() != Some(b"MThd".as_slice()) {
        return Err(MidiFileError::NotMidi);
    }
    let header_len = cur.u32()?;
    if header_len < 6 {
        return Err(MidiFileError::BadHeader);
    }
    let header_len = usize::try_from(header_len).map_err(|_| MidiFileError::BadChunkLength)?;
    let header = cur.bytes(header_len).map_err(|_| MidiFileError::BadChunkLength)?;
    let mut header_cur = Cursor { data: header, pos: 0 };
    let format = header_cur.u16()?;
    let declared = header_cur.u16()?;
    let raw_division = header_cur.u16()?;
    if format > 1 {
        return Err(MidiFileError::UnsupportedFormat(format));
    }
    let division = Division::from_raw(raw_division).ok_or(MidiFileError::BadDivision)?;
    let declared_tracks = usize::from(declared);
    let mut tracks = Vec::new();
    while !cur.is_empty() {
        if tracks.len() >= declared_tracks && cur.remaining() < 8 {
            break;
        }
        let id = cur.bytes(4)?;
        let len = cur.u32()?;
        let len = usize::try_from(len).map_err(|_| MidiFileError::BadChunkLength)?;
        let body = cur.bytes(len).map_err(|_| MidiFileError::BadChunkLength)?;
        if id == b"MTrk" {
            if tracks.len() >= declared_tracks {
                return Err(MidiFileError::TrackCount { declared, found: tracks.len() + 1 });
            }
            tracks.push(read_track(body)?);
        }
    }
    if tracks.len() != usize::from(declared) {
        return Err(MidiFileError::TrackCount { declared, found: tracks.len() });
    }
    if format == 0 && tracks.len() != 1 {
        return Err(MidiFileError::FormatZeroTracks);
    }
    Ok(MidiFile { format, division, tracks })
}

fn read_track(body: &[u8]) -> Result<Track, MidiFileError> {
    let mut cur = Cursor { data: body, pos: 0 };
    let mut tick = 0u64;
    let mut running: Option<u8> = None;
    let mut events = Vec::new();
    loop {
        if cur.is_empty() {
            return Err(MidiFileError::MissingEndOfTrack);
        }
        let delta = cur.vlq()?;
        tick = tick.checked_add(u64::from(delta)).ok_or(MidiFileError::TooLarge)?;
        let first = cur.u8()?;
        let (status, first_data) = if first >= 0x80 {
            (first, None)
        } else {
            let Some(status) = running else {
                return Err(MidiFileError::NoStatus);
            };
            (status, Some(first))
        };
        match status {
            0xFF => {
                running = None;
                let kind = cur.u8()?;
                let len = cur.vlq()?;
                let len = usize::try_from(len).map_err(|_| MidiFileError::BadChunkLength)?;
                let data = cur.bytes(len)?;
                if kind == 0x2F {
                    return Ok(Track { events });
                }
                let kind = match (kind, data) {
                    (0x51, [a, b, c]) => EventKind::Tempo((u32::from(*a) << 16) | (u32::from(*b) << 8) | u32::from(*c)),
                    (0x58, [numerator, denominator_power, clocks_per_click, thirty_seconds_per_quarter]) => EventKind::TimeSignature {
                        numerator: *numerator,
                        denominator_power: *denominator_power,
                        clocks_per_click: *clocks_per_click,
                        thirty_seconds_per_quarter: *thirty_seconds_per_quarter,
                    },
                    _ => EventKind::Meta { kind, data: data.to_vec() },
                };
                events.push(Event { tick, kind });
            }
            0xF0 | 0xF7 => {
                running = None;
                let len = cur.vlq()?;
                let len = usize::try_from(len).map_err(|_| MidiFileError::BadChunkLength)?;
                let data = cur.bytes(len)?;
                let kind = if status == 0xF0 { EventKind::SysEx(data.to_vec()) } else { EventKind::Escape(data.to_vec()) };
                events.push(Event { tick, kind });
            }
            0x80..=0xEF => {
                running = Some(status);
                let d1 = match first_data {
                    Some(data) => data,
                    None => cur.u8()?,
                };
                if d1 >= 0x80 {
                    return Err(MidiFileError::BadData);
                }
                let needs_two = !matches!(status & 0xF0, 0xC0 | 0xD0);
                let d2 = if needs_two {
                    let data = cur.u8()?;
                    if data >= 0x80 {
                        return Err(MidiFileError::BadData);
                    }
                    data
                } else {
                    0
                };
                let message = channel_message(status, d1, d2)?;
                events.push(Event { tick, kind: EventKind::Channel(message) });
            }
            other => return Err(MidiFileError::BadStatus(other)),
        }
    }
}

fn channel_message(status: u8, d1: u8, d2: u8) -> Result<Message<'static>, MidiFileError> {
    let Some(channel) = Channel::try_new(status & 0x0F) else {
        return Err(MidiFileError::BadStatus(status));
    };
    let message = match status & 0xF0 {
        0x80 => Message::NoteOff { channel, note: d1, velocity: d2 },
        0x90 => Message::NoteOn { channel, note: d1, velocity: d2 },
        0xA0 => Message::PolyPressure { channel, note: d1, pressure: d2 },
        0xB0 => Message::ControlChange { channel, controller: d1, value: d2 },
        0xC0 => Message::ProgramChange { channel, program: d1 },
        0xD0 => Message::ChannelPressure { channel, pressure: d1 },
        0xE0 => Message::PitchBend { channel, value: u16::from(d1) | (u16::from(d2) << 7) },
        _ => return Err(MidiFileError::BadStatus(status)),
    };
    Ok(message)
}

/// Writes a Standard MIDI File. Events are sorted by tick within each track;
/// an End of Track event is added at the end of every track.
///
/// Errors: a format other than 0 or 1, format 0 without exactly one track, more
/// than 65535 tracks, an invalid time division, a tick step over `0x0FFFFFFF`,
/// a payload or track over its length field, a tempo over 24 bits, a channel
/// event that is not a channel message with 7-bit data, and a meta event
/// reserved for End of Track or for the parsed Tempo/TimeSignature forms.
pub fn write(file: &MidiFile) -> Result<Vec<u8>, MidiFileError> {
    if file.format > 1 {
        return Err(MidiFileError::UnsupportedFormat(file.format));
    }
    if file.format == 0 && file.tracks.len() != 1 {
        return Err(MidiFileError::FormatZeroTracks);
    }
    let track_count = u16::try_from(file.tracks.len()).map_err(|_| MidiFileError::TooManyTracks)?;
    let division = file.division.to_raw()?;
    let mut out = Vec::new();
    out.extend_from_slice(b"MThd");
    out.extend_from_slice(&6u32.to_be_bytes());
    out.extend_from_slice(&file.format.to_be_bytes());
    out.extend_from_slice(&track_count.to_be_bytes());
    out.extend_from_slice(&division.to_be_bytes());
    for track in &file.tracks {
        let mut body = Vec::new();
        let mut last_tick = 0u64;
        let mut order: Vec<usize> = (0..track.events.len()).collect();
        order.sort_by_key(|&index| track.events[index].tick);
        for index in order {
            let event = &track.events[index];
            let delta = event.tick - last_tick;
            if delta > 0x0FFF_FFFF {
                return Err(MidiFileError::DeltaTooLarge);
            }
            push_vlq(&mut body, delta as u32);
            last_tick = event.tick;
            write_event_kind(&mut body, &event.kind)?;
        }
        body.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);
        let len = u32::try_from(body.len()).map_err(|_| MidiFileError::TooLarge)?;
        out.extend_from_slice(b"MTrk");
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(&body);
    }
    Ok(out)
}

fn push_vlq(out: &mut Vec<u8>, value: u32) {
    let mut buf = [0u8; 4];
    let mut len = 0usize;
    let mut rest = value;
    loop {
        if let Some(slot) = buf.get_mut(len) {
            *slot = (rest & 0x7F) as u8;
        }
        len += 1;
        rest >>= 7;
        if rest == 0 || len == 4 {
            break;
        }
    }
    for i in (0..len).rev() {
        let byte = buf.get(i).copied().unwrap_or(0);
        out.push(if i > 0 { byte | 0x80 } else { byte });
    }
}

fn push_len(out: &mut Vec<u8>, len: usize) -> Result<(), MidiFileError> {
    let len = u32::try_from(len).map_err(|_| MidiFileError::TooLarge)?;
    if len > 0x0FFF_FFFF {
        return Err(MidiFileError::TooLarge);
    }
    push_vlq(out, len);
    Ok(())
}

fn write_event_kind(out: &mut Vec<u8>, kind: &EventKind) -> Result<(), MidiFileError> {
    match kind {
        EventKind::Channel(message) => {
            validate_channel(message)?;
            let mut buf = [0u8; 3];
            let len = message.write_bytes(&mut buf).ok_or(MidiFileError::InvalidEvent)?;
            out.extend_from_slice(&buf[..len]);
        }
        EventKind::SysEx(data) => {
            out.push(0xF0);
            push_len(out, data.len())?;
            out.extend_from_slice(data);
        }
        EventKind::Escape(data) => {
            out.push(0xF7);
            push_len(out, data.len())?;
            out.extend_from_slice(data);
        }
        EventKind::Tempo(microseconds) => {
            if *microseconds > 0x00FF_FFFF {
                return Err(MidiFileError::TooLarge);
            }
            let bytes = microseconds.to_be_bytes();
            out.extend_from_slice(&[0xFF, 0x51, 0x03, bytes[1], bytes[2], bytes[3]]);
        }
        EventKind::TimeSignature { numerator, denominator_power, clocks_per_click, thirty_seconds_per_quarter } => {
            out.extend_from_slice(&[0xFF, 0x58, 0x04, *numerator, *denominator_power, *clocks_per_click, *thirty_seconds_per_quarter]);
        }
        EventKind::Meta { kind, data } => {
            if *kind == 0x2F || (*kind == 0x51 && data.len() == 3) || (*kind == 0x58 && data.len() == 4) {
                return Err(MidiFileError::InvalidEvent);
            }
            out.extend_from_slice(&[0xFF, *kind]);
            push_len(out, data.len())?;
            out.extend_from_slice(data);
        }
    }
    Ok(())
}

fn validate_channel(message: &Message<'static>) -> Result<(), MidiFileError> {
    let fits = |value: u8| value < 0x80;
    match *message {
        Message::NoteOff { note, velocity, .. } | Message::NoteOn { note, velocity, .. } => {
            if !fits(note) || !fits(velocity) {
                return Err(MidiFileError::InvalidEvent);
            }
        }
        Message::PolyPressure { note, pressure, .. } => {
            if !fits(note) || !fits(pressure) {
                return Err(MidiFileError::InvalidEvent);
            }
        }
        Message::ControlChange { controller, value, .. } => {
            if !fits(controller) || !fits(value) {
                return Err(MidiFileError::InvalidEvent);
            }
        }
        Message::ProgramChange { program, .. } => {
            if !fits(program) {
                return Err(MidiFileError::InvalidEvent);
            }
        }
        Message::ChannelPressure { pressure, .. } => {
            if !fits(pressure) {
                return Err(MidiFileError::InvalidEvent);
            }
        }
        Message::PitchBend { value, .. } => {
            if value > 16383 {
                return Err(MidiFileError::InvalidEvent);
            }
        }
        _ => return Err(MidiFileError::InvalidEvent),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn channel(index: u8) -> Channel {
        Channel::try_new(index).unwrap()
    }

    /// Hand-written format 0 file from the SMF 1.0 specification.
    /// 96 ticks per quarter; time signature, tempo, SysEx, running status, CC, program.
    const FORMAT_0: &[u8] = &[
        b'M', b'T', b'h', b'd', 0, 0, 0, 6, 0, 0, 0, 1, 0, 0x60, b'M', b'T', b'r', b'k', 0, 0, 0, 0x30, 0x00, 0xFF, 0x58, 0x04, 0x04, 0x02, 0x18, 0x08, 0x00, 0xFF, 0x51,
        0x03, 0x07, 0xA1, 0x20, 0x00, 0xF0, 0x05, 0x7E, 0x7F, 0x09, 0x01, 0xF7, 0x00, 0x90, 0x3C, 0x64, 0x60, 0x40, 0x5A, 0x60, 0x80, 0x3C, 0x00, 0x00, 0x40, 0x00, 0x00,
        0xB0, 0x07, 0x64, 0x60, 0xC0, 0x05, 0x60, 0xFF, 0x2F, 0x00,
    ];

    /// Hand-written format 1 file from the SMF 1.0 specification.
    /// 480 ticks per quarter; two tracks; time signature, tempo, F7 escape, running status.
    const FORMAT_1: &[u8] = &[
        b'M', b'T', b'h', b'd', 0, 0, 0, 6, 0, 1, 0, 2, 0x01, 0xE0, b'M', b'T', b'r', b'k', 0, 0, 0, 0x20, 0x00, 0xFF, 0x58, 0x04, 0x03, 0x02, 0x18, 0x08, 0x00, 0xFF,
        0x51, 0x03, 0x06, 0x1A, 0x80, 0x00, 0xF7, 0x09, 0xF0, 0x43, 0x10, 0x4C, 0x00, 0x00, 0x7E, 0x00, 0xF7, 0x83, 0x60, 0xFF, 0x2F, 0x00, b'M', b'T', b'r', b'k', 0, 0,
        0, 0x14, 0x00, 0x90, 0x3C, 0x50, 0x81, 0x70, 0x43, 0x64, 0x81, 0x70, 0x80, 0x3C, 0x00, 0x00, 0x43, 0x00, 0x00, 0xFF, 0x2F, 0x00,
    ];

    fn expected_format_0() -> MidiFile {
        MidiFile {
            format: 0,
            division: Division::TicksPerQuarter(96),
            tracks: vec![Track {
                events: vec![
                    Event {
                        tick: 0,
                        kind: EventKind::TimeSignature { numerator: 4, denominator_power: 2, clocks_per_click: 24, thirty_seconds_per_quarter: 8 },
                    },
                    Event { tick: 0, kind: EventKind::Tempo(500_000) },
                    Event { tick: 0, kind: EventKind::SysEx(vec![0x7E, 0x7F, 0x09, 0x01, 0xF7]) },
                    Event { tick: 0, kind: EventKind::Channel(Message::NoteOn { channel: channel(0), note: 60, velocity: 100 }) },
                    Event { tick: 96, kind: EventKind::Channel(Message::NoteOn { channel: channel(0), note: 64, velocity: 90 }) },
                    Event { tick: 192, kind: EventKind::Channel(Message::NoteOff { channel: channel(0), note: 60, velocity: 0 }) },
                    Event { tick: 192, kind: EventKind::Channel(Message::NoteOff { channel: channel(0), note: 64, velocity: 0 }) },
                    Event { tick: 192, kind: EventKind::Channel(Message::ControlChange { channel: channel(0), controller: 7, value: 100 }) },
                    Event { tick: 288, kind: EventKind::Channel(Message::ProgramChange { channel: channel(0), program: 5 }) },
                ],
            }],
        }
    }

    fn expected_format_1() -> MidiFile {
        MidiFile {
            format: 1,
            division: Division::TicksPerQuarter(480),
            tracks: vec![
                Track {
                    events: vec![
                        Event {
                            tick: 0,
                            kind: EventKind::TimeSignature { numerator: 3, denominator_power: 2, clocks_per_click: 24, thirty_seconds_per_quarter: 8 },
                        },
                        Event { tick: 0, kind: EventKind::Tempo(400_000) },
                        Event { tick: 0, kind: EventKind::Escape(vec![0xF0, 0x43, 0x10, 0x4C, 0x00, 0x00, 0x7E, 0x00, 0xF7]) },
                    ],
                },
                Track {
                    events: vec![
                        Event { tick: 0, kind: EventKind::Channel(Message::NoteOn { channel: channel(0), note: 60, velocity: 80 }) },
                        Event { tick: 240, kind: EventKind::Channel(Message::NoteOn { channel: channel(0), note: 67, velocity: 100 }) },
                        Event { tick: 480, kind: EventKind::Channel(Message::NoteOff { channel: channel(0), note: 60, velocity: 0 }) },
                        Event { tick: 480, kind: EventKind::Channel(Message::NoteOff { channel: channel(0), note: 67, velocity: 0 }) },
                    ],
                },
            ],
        }
    }

    #[test]
    fn spec_files_decode_to_expected_events_and_round_trip() {
        for (bytes, expected) in [(FORMAT_0, expected_format_0()), (FORMAT_1, expected_format_1())] {
            let file = read(bytes).unwrap();
            assert_eq!(file, expected);
            let written = write(&file).unwrap();
            assert_eq!(read(&written).unwrap(), expected);
        }
    }

    #[test]
    fn every_prefix_is_an_error_and_never_panics() {
        for bytes in [FORMAT_0, FORMAT_1] {
            for cut in 0..bytes.len() {
                assert!(read(&bytes[..cut]).is_err(), "prefix of {cut} bytes");
            }
        }
    }

    #[test]
    fn random_byte_changes_never_panic_and_readable_files_round_trip() {
        let mut state = 0x1234_5678u32;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state
        };
        for original in [FORMAT_0, FORMAT_1] {
            for _ in 0..2000 {
                let mut bytes = original.to_vec();
                let index = (next() as usize) % bytes.len();
                bytes[index] ^= (next() as u8) | 1;
                if let Ok(file) = read(&bytes) {
                    let written = write(&file).unwrap();
                    assert_eq!(read(&written).unwrap(), file);
                }
            }
        }
    }

    #[test]
    fn header_track_count_must_match_tracks() {
        assert_eq!(read(&FORMAT_0[..14]), Err(MidiFileError::TrackCount { declared: 1, found: 0 }));
        let mut wrong = FORMAT_0.to_vec();
        wrong[10..12].copy_from_slice(&2u16.to_be_bytes());
        assert_eq!(read(&wrong), Err(MidiFileError::TrackCount { declared: 2, found: 1 }));
        assert_eq!(read(&FORMAT_1[..54]), Err(MidiFileError::TrackCount { declared: 2, found: 1 }));
        let mut extra = FORMAT_0.to_vec();
        extra.extend_from_slice(&FORMAT_0[14..]);
        assert_eq!(read(&extra), Err(MidiFileError::TrackCount { declared: 1, found: 2 }));
    }

    #[test]
    fn writer_keeps_given_format_and_division() {
        let bytes = write(&expected_format_0()).unwrap();
        assert_eq!(&bytes[8..14], &[0, 0, 0, 1, 0, 0x60]);
        let bytes = write(&expected_format_1()).unwrap();
        assert_eq!(&bytes[8..14], &[0, 1, 0, 2, 0x01, 0xE0]);
        let smpte = MidiFile { format: 1, division: Division::Smpte { frames_per_second: 25, ticks_per_frame: 40 }, tracks: vec![Track { events: vec![] }] };
        let bytes = write(&smpte).unwrap();
        assert_eq!(&bytes[8..14], &[0, 1, 0, 1, (-25i8) as u8, 40]);
    }

    #[test]
    fn odd_meta_events_are_kept_raw() {
        let body: Vec<u8> = vec![
            0x00, 0xFF, 0x59, 0x02, 0x02, 0x00, 0x00, 0xFF, 0x59, 0x02, 0x09, 0x01, 0x00, 0xFF, 0x51, 0x02, 0x07, 0xA1, 0x00, 0xFF, 0x58, 0x05, 0x04, 0x02, 0x18, 0x08,
            0x01, 0x00, 0xFF, 0x51, 0x03, 0x07, 0xA1, 0x20, 0x00, 0xFF, 0x58, 0x04, 0x04, 0x02, 0x18, 0x08, 0x00, 0xFF, 0x2F, 0x00,
        ];
        let mut bytes = b"MThd\0\0\0\x06\0\0\0\x01\0\x60".to_vec();
        bytes.extend_from_slice(b"MTrk");
        bytes.extend_from_slice(&(body.len() as u32).to_be_bytes());
        bytes.extend_from_slice(&body);
        let expected = MidiFile {
            format: 0,
            division: Division::TicksPerQuarter(96),
            tracks: vec![Track {
                events: vec![
                    Event { tick: 0, kind: EventKind::Meta { kind: 0x59, data: vec![0x02, 0x00] } },
                    Event { tick: 0, kind: EventKind::Meta { kind: 0x59, data: vec![0x09, 0x01] } },
                    Event { tick: 0, kind: EventKind::Meta { kind: 0x51, data: vec![0x07, 0xA1] } },
                    Event { tick: 0, kind: EventKind::Meta { kind: 0x58, data: vec![0x04, 0x02, 0x18, 0x08, 0x01] } },
                    Event { tick: 0, kind: EventKind::Tempo(500_000) },
                    Event {
                        tick: 0,
                        kind: EventKind::TimeSignature { numerator: 4, denominator_power: 2, clocks_per_click: 24, thirty_seconds_per_quarter: 8 },
                    },
                ],
            }],
        };
        assert_eq!(read(&bytes).unwrap(), expected);
        let written = write(&expected).unwrap();
        assert_eq!(read(&written).unwrap(), expected);
    }

    #[test]
    fn trailing_bytes_fewer_than_a_chunk_are_ignored_after_declared_tracks() {
        let stray = [0xDE, 0xAD, 0xBE, 0xEF, 0x01, 0x02, 0x03];
        for (bytes, expected) in [(FORMAT_0, expected_format_0()), (FORMAT_1, expected_format_1())] {
            for count in [1, 3, 7] {
                let mut with_stray = bytes.to_vec();
                with_stray.extend_from_slice(&stray[..count]);
                assert_eq!(read(&with_stray).unwrap(), expected, "{count} stray bytes");
            }
        }
        // Eight or more bytes after the declared tracks are still a chunk.
        let mut extra_track = FORMAT_0.to_vec();
        extra_track.extend_from_slice(&FORMAT_0[14..]);
        assert_eq!(read(&extra_track), Err(MidiFileError::TrackCount { declared: 1, found: 2 }));
        let mut past_end = FORMAT_0.to_vec();
        past_end.extend_from_slice(b"MTrk");
        past_end.extend_from_slice(&100u32.to_be_bytes());
        assert_eq!(read(&past_end), Err(MidiFileError::BadChunkLength));
        // Before all declared tracks are read, stray bytes are not ignored.
        assert_eq!(read(&FORMAT_1[..54]), Err(MidiFileError::TrackCount { declared: 2, found: 1 }));
        let mut missing_with_stray = FORMAT_1[..54].to_vec();
        missing_with_stray.extend_from_slice(&stray[..3]);
        assert_eq!(read(&missing_with_stray), Err(MidiFileError::Truncated));
    }

    #[test]
    fn header_longer_than_six_and_unknown_chunk_between_tracks() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"MThd");
        bytes.extend_from_slice(&8u32.to_be_bytes());
        bytes.extend_from_slice(&[0, 1, 0, 2, 0x01, 0xE0, 0x12, 0x34]);
        bytes.extend_from_slice(&FORMAT_1[14..54]);
        bytes.extend_from_slice(b"XFIH");
        bytes.extend_from_slice(&3u32.to_be_bytes());
        bytes.extend_from_slice(&[1, 2, 3]);
        bytes.extend_from_slice(&FORMAT_1[54..]);
        assert_eq!(read(&bytes).unwrap(), expected_format_1());
    }

    #[test]
    fn reader_refuses_damage_with_named_errors() {
        assert_eq!(read(b""), Err(MidiFileError::NotMidi));
        assert_eq!(read(b"RIFFxxxxWAVE"), Err(MidiFileError::NotMidi));
        assert_eq!(read(b"MThd"), Err(MidiFileError::Truncated));
        assert_eq!(read(b"MThd\0\0\0\x06\0\x01"), Err(MidiFileError::BadChunkLength));
        assert_eq!(read(b"MThd\0\0\0\x05\0\0\0\x01\0\x60"), Err(MidiFileError::BadHeader));
        let mut format_2 = FORMAT_0.to_vec();
        format_2[8..10].copy_from_slice(&2u16.to_be_bytes());
        let err = read(&format_2).unwrap_err();
        assert_eq!(err, MidiFileError::UnsupportedFormat(2));
        assert!(err.to_string().contains("format 2"));

        let mut no_eot = FORMAT_0[..FORMAT_0.len() - 4].to_vec();
        let body_len = (no_eot.len() - 22) as u32;
        no_eot[18..22].copy_from_slice(&body_len.to_be_bytes());
        assert_eq!(read(&no_eot), Err(MidiFileError::MissingEndOfTrack));

        let mut vlq = FORMAT_0.to_vec();
        vlq[18..22].copy_from_slice(&7u32.to_be_bytes());
        vlq[22..27].copy_from_slice(&[0x81, 0x80, 0x80, 0x80, 0x00]);
        vlq.truncate(22 + 7);
        assert_eq!(read(&vlq), Err(MidiFileError::VlqTooLong));

        let mut no_status = FORMAT_0.to_vec();
        no_status[18..22].copy_from_slice(&5u32.to_be_bytes());
        no_status[22..27].copy_from_slice(&[0x00, 0x3C, 0x64, 0x00, 0xFF]);
        no_status.truncate(22 + 5);
        assert_eq!(read(&no_status), Err(MidiFileError::NoStatus));

        let mut bad_data = FORMAT_0.to_vec();
        bad_data[18..22].copy_from_slice(&8u32.to_be_bytes());
        bad_data[22..30].copy_from_slice(&[0x00, 0x90, 0x3C, 0x90, 0x00, 0x90, 0x3C, 0x00]);
        bad_data.truncate(22 + 8);
        assert_eq!(read(&bad_data), Err(MidiFileError::BadData));

        let mut bad_status = FORMAT_0.to_vec();
        bad_status[18..22].copy_from_slice(&8u32.to_be_bytes());
        bad_status[22..30].copy_from_slice(&[0x00, 0xF8, 0x00, 0xFF, 0x2F, 0x00, 0, 0]);
        bad_status.truncate(22 + 8);
        assert_eq!(read(&bad_status), Err(MidiFileError::BadStatus(0xF8)));

        let mut short_chunk = FORMAT_0.to_vec();
        short_chunk[18..22].copy_from_slice(&1000u32.to_be_bytes());
        assert_eq!(read(&short_chunk), Err(MidiFileError::BadChunkLength));
    }

    #[test]
    fn writer_refuses_what_the_format_cannot_hold() {
        let event = Event { tick: 0x1000_0000, kind: EventKind::Tempo(500_000) };
        let too_far = MidiFile { format: 0, division: Division::TicksPerQuarter(96), tracks: vec![Track { events: vec![event] }] };
        assert_eq!(write(&too_far), Err(MidiFileError::DeltaTooLarge));

        let two_tracks = MidiFile { format: 0, division: Division::TicksPerQuarter(96), tracks: vec![Track { events: vec![] }, Track { events: vec![] }] };
        assert_eq!(write(&two_tracks), Err(MidiFileError::FormatZeroTracks));

        let format_2 = MidiFile { format: 2, ..expected_format_0() };
        assert_eq!(write(&format_2), Err(MidiFileError::UnsupportedFormat(2)));

        let bad_division = MidiFile { division: Division::Smpte { frames_per_second: 23, ticks_per_frame: 40 }, ..expected_format_0() };
        assert_eq!(write(&bad_division), Err(MidiFileError::BadDivision));

        let bad_message = MidiFile {
            format: 0,
            division: Division::TicksPerQuarter(96),
            tracks: vec![Track { events: vec![Event { tick: 0, kind: EventKind::Channel(Message::TuneRequest) }] }],
        };
        assert_eq!(write(&bad_message), Err(MidiFileError::InvalidEvent));

        let bad_tempo = MidiFile {
            format: 0,
            division: Division::TicksPerQuarter(96),
            tracks: vec![Track { events: vec![Event { tick: 0, kind: EventKind::Tempo(0x0100_0000) }] }],
        };
        assert_eq!(write(&bad_tempo), Err(MidiFileError::TooLarge));
    }

    #[test]
    fn smpte_division_round_trips() {
        for (frames, ticks) in [(24, 40), (25, 40), (29, 80), (30, 100)] {
            let file = MidiFile { format: 1, division: Division::Smpte { frames_per_second: frames, ticks_per_frame: ticks }, tracks: vec![Track { events: vec![] }] };
            let bytes = write(&file).unwrap();
            assert_eq!(read(&bytes).unwrap(), file);
        }
    }

    #[test]
    fn vlq_matches_the_specification_examples() {
        for (value, bytes) in [
            (0u32, vec![0x00]),
            (0x7F, vec![0x7F]),
            (0x80, vec![0x81, 0x00]),
            (0x3FFF, vec![0xFF, 0x7F]),
            (0x200000, vec![0x81, 0x80, 0x80, 0x00]),
            (0x0FFF_FFFF, vec![0xFF, 0xFF, 0xFF, 0x7F]),
        ] {
            let mut out = Vec::new();
            push_vlq(&mut out, value);
            assert_eq!(out, bytes);
            let mut cur = Cursor { data: &bytes, pos: 0 };
            assert_eq!(cur.vlq().unwrap(), value);
        }
    }
}
