//! Module: openplugin-core
//! Purpose: Core plugin and editor contracts, descriptors, state, presets, MIDI/MPE, and lock-free RT primitives.
//! Dependencies: serde.
//! Entry: `Plugin`, `PluginInfo`, `ParamInfo`, `Editor`, `EditorHost`, `Transport`, `MeterFrame`, `ParamPlane`.
//! Audio thread: `process` and RT primitives are allocation-free, lock-free, panic-free, and denormal-safe.
//!
//! OpenPluginSDK Core Interfaces.
//!
//! Provides the core realtime-safe `Plugin` trait, metadata descriptors (`PluginInfo`, `ParamInfo`),
//! units, tapers, transport, and MIDI handling.
//!
//! # Guarantees
//! - Zero allocation in the audio processing thread (`process()`).
//! - No panics: hostile parameter values and malformed transport packets are sanitized.
//! - Parameter normalization and formatting with linear and logarithmic tapers.
//!
//! # Where to start
//!
//! A plugin is a static [`PluginInfo`] with its [`ParamInfo`] table, and a
//! type that implements [`Plugin`] (the trait's documentation has a complete
//! example). An editor implements [`Editor`]. Everything else is optional:
//! layouts ([`layout`]), MIDI ([`midi`], [`mpe`], [`expression`]), state
//! ([`state`], [`preset`], [`foreign_state`]), identity pins ([`identity`]),
//! an ARA host's audio sources and playback regions ([`ara`]),
//! and the realtime building blocks the format entries use themselves
//! ([`plane`], [`seqlock`], [`spsc`], [`worker`], [`smooth`], [`ramp`]).
//!
//! # Threads
//!
//! Each item says which thread may call it. In short: [`Plugin::process`]
//! and the per-block calls run on the audio thread and must not allocate,
//! lock or panic; descriptors, state, presets and the editor live on the
//! host's main thread. Values are plain units (the parameter's own range)
//! unless a name says normalized (0..1).
//!
//! # Features
//!
//! - `automation`: host-side automation lanes (the `automation` module). Off by
//!   default and outside the 1.0 API promise.
//! - `foreign-state`: container parsers under `foreign_state` (`bytes`, `kv`,
//!   `chunk`, `xml`, `plist`, `import`). On by default; core types remain
//!   available without it.

#![deny(unsafe_code)]
#![deny(missing_docs)]

pub mod ara;
/// Host-side automation lanes. Behind the `automation` feature: no bridge or
/// plugin needs it, so it is outside the frozen API.
#[cfg(feature = "automation")]
pub mod automation;
pub mod build;
pub mod channels;
mod control_grid;
pub mod denormal;
pub mod editor;
pub mod expression;
pub mod foreign_state;
/// Allocation-free f64 conversion helpers used by the [`Plugin`] defaults
/// and by wrapper implementations. Hidden: the `process_f64` and
/// `process_buses_f64` methods are the public contract.
#[doc(hidden)]
pub mod f64_path;
#[doc(hidden)]
pub mod gate;
mod groups;
pub mod identity;
mod info;
pub mod layout;
mod meters;
pub mod midi;
pub mod midi_file;
pub mod mpe;
pub mod notify;
mod param;
pub mod plane;
mod plugin;
pub mod preset;
pub mod ramp;
pub mod seqlock;
pub mod session_data;
mod shared_cache;
pub mod smooth;
pub mod spsc;
pub mod state;
mod transport;
pub mod worker;

pub use channels::{Channels, ChannelsMut};
pub use control_grid::ControlGrid;
pub use denormal::DenormalGuard;
#[cfg(feature = "automation")]
pub use automation::{AutomationInterpolation, AutomationLane, AutomationMode};
pub use layout::{
    AuxIo, BusInfo, BusList, BusMeters, BusRole, IoConfig, NotePorts, ParamFlags, PortKind, SpeakerLayout, Tail, STEREO_LAYOUTS, BUS_METER_CHANNELS, MAX_AUDIO_CHANNELS,
};
pub use editor::{Editor, EditorFactory, EditorHost, EditorState, Frame, Gesture, ParamMenu, ParamMenuAction};
#[doc(hidden)]
pub use editor::{GestureQueue, ValueMirror};
pub use gate::{has_state_chunk, AudioHold, PluginGate, StateHold};
pub use expression::{Expression, ExpressionSet, NoteRef, VoiceInfo};
pub use groups::{check_group, group_name, group_parent, group_paths, groups_valid, GroupError, GROUP_MAX_BYTES, GROUP_SEPARATOR};
pub use identity::{AuIds, ParamIdMap, ParamPins, PinError, PinFormat, Vst3Ids};
pub use info::{AaxIds, Category, PluginInfo};
pub use meters::{Levels, MeterFrame};
#[doc(hidden)]
pub use meters::MeterRelay;
pub use mpe::{MpeReceiver, MpeZones};
pub use notify::HostNotifier;
pub use param::{HostSpace, ParamInfo, ParamText, Skew, Taper, Unit};
pub use plane::{ParamCursor, ParamPlane};
pub use plugin::{release_momentary, sample_rate_supported, Plugin, MAX_SAMPLE_RATE, MIN_SAMPLE_RATE};
pub use preset::{Preset, PresetBank, PresetError};
pub use ramp::SampleRamp;
pub use seqlock::Seqlock;
pub use session_data::{OnLoad, SessionData};
pub use shared_cache::SharedCache;
pub use smooth::OnePole;
pub use state::{
    decode_params, decode_session, encode_params, encode_session, join_session, restore_params, split_session, AbCompare, Session, SESSION_MAGIC, SESSION_VERSION,
    SNAPSHOT_MAGIC, SNAPSHOT_VERSION, SNAPSHOT_VERSION_KEYED,
};
pub use transport::{FrameRate, TrackInfo, Transport};
