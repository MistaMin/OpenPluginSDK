//! CLAP 1.2 layouts used by the bridge.
//!
//! Field order follows the CLAP headers. OpenGridder inlined this same subset in
//! `native/clap/OpenGridderCLAP.mm` so the plugin would not depend on the CLAP SDK.
#![allow(non_camel_case_types)]

use std::ffi::{c_char, c_void};

pub const CLAP_VERSION: clap_version = clap_version { major: 1, minor: 2, revision: 0 };
pub const NAME_SIZE: usize = 256;
pub const PATH_SIZE: usize = 1024;

pub const PROCESS_ERROR: i32 = 0;
pub const PROCESS_CONTINUE: i32 = 1;

pub const AUDIO_PORT_IS_MAIN: u32 = 1 << 0;
pub const AUDIO_PORT_SUPPORTS_64BITS: u32 = 1 << 1;
pub const AUDIO_PORT_REQUIRES_COMMON_SAMPLE_SIZE: u32 = 1 << 3;
pub const PARAM_IS_STEPPED: u32 = 1 << 0;
pub const PARAM_IS_HIDDEN: u32 = 1 << 2;
pub const PARAM_IS_READONLY: u32 = 1 << 3;
pub const PARAM_IS_BYPASS: u32 = 1 << 4;
pub const PARAM_IS_AUTOMATABLE: u32 = 1 << 5;
pub const PARAM_IS_MODULATABLE: u32 = 1 << 10;
pub const PARAM_IS_MODULATABLE_PER_NOTE_ID: u32 = 1 << 11;
pub const PARAM_IS_MODULATABLE_PER_KEY: u32 = 1 << 12;
pub const PARAM_IS_MODULATABLE_PER_CHANNEL: u32 = 1 << 13;
pub const PARAM_IS_MODULATABLE_PER_PORT: u32 = 1 << 14;
pub const PARAM_REQUIRES_PROCESS: u32 = 1 << 15;
pub const CLAP_INVALID_ID: u32 = u32::MAX;
pub const NOTE_DIALECT_CLAP: u32 = 1 << 0;
pub const NOTE_DIALECT_MIDI: u32 = 1 << 1;
pub const NOTE_DIALECT_MIDI_MPE: u32 = 1 << 2;
pub const TRANSPORT_HAS_TEMPO: u32 = 1 << 0;
pub const TRANSPORT_HAS_BEATS: u32 = 1 << 1;
pub const TRANSPORT_HAS_SECONDS: u32 = 1 << 2;
pub const TRANSPORT_HAS_SIGNATURE: u32 = 1 << 3;
pub const TRANSPORT_IS_PLAYING: u32 = 1 << 4;
pub const TRANSPORT_IS_RECORDING: u32 = 1 << 5;
pub const TRANSPORT_IS_LOOP_ACTIVE: u32 = 1 << 6;
pub const AMBISONIC_ORDERING_ACN: u32 = 1;
pub const AMBISONIC_NORMALIZATION_SN3D: u32 = 1;

pub const EVENT_NOTE_ON: u16 = 0;
pub const EVENT_NOTE_OFF: u16 = 1;
pub const EVENT_NOTE_CHOKE: u16 = 2;
/// `CLAP_EVENT_NOTE_END`: plugin to host, a voice has ended (`clap_event_note`).
pub const EVENT_NOTE_END: u16 = 3;
pub const EVENT_NOTE_EXPRESSION: u16 = 4;
pub const EVENT_PARAM_VALUE: u16 = 5;
pub const EVENT_PARAM_MOD: u16 = 6;
pub const EVENT_PARAM_GESTURE_BEGIN: u16 = 7;
pub const EVENT_PARAM_GESTURE_END: u16 = 8;
pub const EVENT_MIDI: u16 = 10;
pub const EVENT_MIDI_SYSEX: u16 = 11;

pub const EXT_AUDIO_PORTS: &[u8] = b"clap.audio-ports\0";
pub const EXT_AUDIO_PORTS_CONFIG: &[u8] = b"clap.audio-ports-config\0";
pub const EXT_AUDIO_PORTS_CONFIG_INFO: &[u8] = b"clap.audio-ports-config-info/1\0";
pub const EXT_NOTE_PORTS: &[u8] = b"clap.note-ports\0";
pub const EXT_LATENCY: &[u8] = b"clap.latency\0";
pub const EXT_PARAMS: &[u8] = b"clap.params\0";
pub const EXT_STATE: &[u8] = b"clap.state\0";
pub const EXT_TAIL: &[u8] = b"clap.tail\0";
/// `CLAP_EXT_VOICE_INFO` (`ext/voice-info.h`).
pub const EXT_VOICE_INFO: &[u8] = b"clap.voice-info\0";
/// `CLAP_VOICE_INFO_SUPPORTS_OVERLAPPING_NOTES`.
pub const VOICE_INFO_SUPPORTS_OVERLAPPING_NOTES: u64 = 1;
pub const EXT_RENDER: &[u8] = b"clap.render\0";
pub const RENDER_REALTIME: u32 = 0;
pub const RENDER_OFFLINE: u32 = 1;
pub const EXT_SURROUND: &[u8] = b"clap.surround/4\0";
pub const EXT_SURROUND_COMPAT: &[u8] = b"clap.surround.draft/4\0";
pub const EXT_AMBISONIC: &[u8] = b"clap.ambisonic/3\0";
pub const EXT_AMBISONIC_COMPAT: &[u8] = b"clap.ambisonic.draft/3\0";
pub const FACTORY_ID: &[u8] = b"clap.plugin-factory\0";
pub const EXT_GUI: &[u8] = b"clap.gui\0";
pub const WINDOW_API_COCOA: &[u8] = b"cocoa\0";

pub static PORT_MONO: &[u8] = b"mono\0";
pub static PORT_STEREO: &[u8] = b"stereo\0";
pub static PORT_SURROUND: &[u8] = b"surround\0";
pub static PORT_AMBISONIC: &[u8] = b"ambisonic\0";

#[repr(C)]
#[derive(Clone, Copy)]
pub struct clap_version {
    pub major: u32,
    pub minor: u32,
    pub revision: u32,
}

#[repr(C)]
pub struct clap_plugin_descriptor {
    pub clap_version: clap_version,
    pub id: *const c_char,
    pub name: *const c_char,
    pub vendor: *const c_char,
    pub url: *const c_char,
    pub manual_url: *const c_char,
    pub support_url: *const c_char,
    pub version: *const c_char,
    pub description: *const c_char,
    pub features: *const *const c_char,
}

#[repr(C)]
pub struct clap_host {
    pub clap_version: clap_version,
    pub host_data: *mut c_void,
    pub name: *const c_char,
    pub vendor: *const c_char,
    pub url: *const c_char,
    pub version: *const c_char,
    pub get_extension: Option<unsafe extern "C" fn(host: *const clap_host, extension_id: *const c_char) -> *const c_void>,
    pub request_restart: Option<unsafe extern "C" fn(host: *const clap_host)>,
    pub request_process: Option<unsafe extern "C" fn(host: *const clap_host)>,
    pub request_callback: Option<unsafe extern "C" fn(host: *const clap_host)>,
}

#[repr(C)]
pub struct clap_host_params {
    pub rescan: Option<unsafe extern "C" fn(host: *const clap_host, flags: u32)>,
    pub clear: Option<unsafe extern "C" fn(host: *const clap_host, param_id: u32, flags: u32)>,
    pub request_flush: Option<unsafe extern "C" fn(host: *const clap_host)>,
}

/// The host's `clap.state` extension (the same id as the plugin's): the plugin's state changed.
#[repr(C)]
pub struct clap_host_state {
    pub mark_dirty: Option<unsafe extern "C" fn(host: *const clap_host)>,
}

pub const CLAP_PARAM_RESCAN_VALUES: u32 = 1 << 0;
pub const CLAP_PARAM_RESCAN_TEXT: u32 = 1 << 1;
pub const CLAP_PARAM_RESCAN_INFO: u32 = 1 << 2;

#[repr(C)]
pub struct clap_event_header {
    pub size: u32,
    pub time: u32,
    pub space_id: u16,
    pub type_: u16,
    pub flags: u32,
}

#[repr(C)]
pub struct clap_event_param_value {
    pub header: clap_event_header,
    pub param_id: u32,
    pub cookie: *mut c_void,
    pub note_id: i32,
    pub port_index: i16,
    pub channel: i16,
    pub key: i16,
    pub value: f64,
}

#[repr(C)]
pub struct clap_event_note {
    pub header: clap_event_header,
    pub note_id: i32,
    pub port_index: i16,
    pub channel: i16,
    pub key: i16,
    pub velocity: f64,
}

/// `clap_event_note_expression`: `expression_id` is a `CLAP_NOTE_EXPRESSION_*`.
#[repr(C)]
pub struct clap_event_note_expression {
    pub header: clap_event_header,
    pub expression_id: i32,
    pub note_id: i32,
    pub port_index: i16,
    pub channel: i16,
    pub key: i16,
    pub value: f64,
}

/// `clap_event_param_mod`: `amount` in plain units, for the notes the
/// `note_id`, `port_index`, `channel` and `key` name (`-1`: any).
#[repr(C)]
pub struct clap_event_param_mod {
    pub header: clap_event_header,
    pub param_id: u32,
    pub cookie: *mut c_void,
    pub note_id: i32,
    pub port_index: i16,
    pub channel: i16,
    pub key: i16,
    pub amount: f64,
}

#[repr(C)]
pub struct clap_event_midi {
    pub header: clap_event_header,
    pub port_index: u16,
    pub data: [u8; 3],
}

#[repr(C)]
pub struct clap_event_midi_sysex {
    pub header: clap_event_header,
    pub port_index: u16,
    pub buffer: *const u8,
    pub size: u32,
}

#[repr(C)]
pub struct clap_input_events {
    pub ctx: *mut c_void,
    pub size: Option<unsafe extern "C" fn(list: *const clap_input_events) -> u32>,
    pub get: Option<unsafe extern "C" fn(list: *const clap_input_events, index: u32) -> *const clap_event_header>,
}

#[repr(C)]
pub struct clap_output_events {
    pub ctx: *mut c_void,
    pub try_push: Option<unsafe extern "C" fn(list: *const clap_output_events, event: *const clap_event_header) -> bool>,
}

#[repr(C)]
pub struct clap_audio_buffer {
    pub data32: *mut *mut f32,
    pub data64: *mut *mut f64,
    pub channel_count: u32,
    pub latency: u32,
    pub constant_mask: u64,
}

#[repr(C)]
pub struct clap_process {
    pub steady_time: i64,
    pub frames_count: u32,
    pub transport: *const clap_event_transport,
    pub audio_inputs: *const clap_audio_buffer,
    pub audio_outputs: *mut clap_audio_buffer,
    pub audio_inputs_count: u32,
    pub audio_outputs_count: u32,
    pub in_events: *const clap_input_events,
    pub out_events: *const clap_output_events,
}

#[repr(C)]
pub struct clap_plugin {
    pub desc: *const clap_plugin_descriptor,
    pub plugin_data: *mut c_void,
    pub init: Option<unsafe extern "C" fn(plugin: *const clap_plugin) -> bool>,
    pub destroy: Option<unsafe extern "C" fn(plugin: *const clap_plugin)>,
    pub activate: Option<unsafe extern "C" fn(plugin: *const clap_plugin, sample_rate: f64, min_frames: u32, max_frames: u32) -> bool>,
    pub deactivate: Option<unsafe extern "C" fn(plugin: *const clap_plugin)>,
    pub start_processing: Option<unsafe extern "C" fn(plugin: *const clap_plugin) -> bool>,
    pub stop_processing: Option<unsafe extern "C" fn(plugin: *const clap_plugin)>,
    pub reset: Option<unsafe extern "C" fn(plugin: *const clap_plugin)>,
    pub process: Option<unsafe extern "C" fn(plugin: *const clap_plugin, process: *const clap_process) -> i32>,
    pub get_extension: Option<unsafe extern "C" fn(plugin: *const clap_plugin, id: *const c_char) -> *const c_void>,
    pub on_main_thread: Option<unsafe extern "C" fn(plugin: *const clap_plugin)>,
}

#[repr(C)]
pub struct clap_audio_port_info {
    pub id: u32,
    pub name: [c_char; NAME_SIZE],
    pub flags: u32,
    pub channel_count: u32,
    pub port_type: *const c_char,
    pub in_place_pair: u32,
}

#[repr(C)]
pub struct clap_plugin_audio_ports {
    pub count: Option<unsafe extern "C" fn(plugin: *const clap_plugin, is_input: bool) -> u32>,
    pub get: Option<unsafe extern "C" fn(plugin: *const clap_plugin, index: u32, is_input: bool, info: *mut clap_audio_port_info) -> bool>,
}

#[repr(C)]
pub struct clap_note_port_info {
    pub id: u32,
    pub supported_dialects: u32,
    pub preferred_dialect: u32,
    pub name: [c_char; NAME_SIZE],
}

#[repr(C)]
pub struct clap_plugin_note_ports {
    pub count: Option<unsafe extern "C" fn(plugin: *const clap_plugin, is_input: bool) -> u32>,
    pub get: Option<unsafe extern "C" fn(plugin: *const clap_plugin, index: u32, is_input: bool, info: *mut clap_note_port_info) -> bool>,
}

#[repr(C)]
pub struct clap_plugin_latency {
    pub get: Option<unsafe extern "C" fn(plugin: *const clap_plugin) -> u32>,
}

#[repr(C)]
pub struct clap_param_info {
    pub id: u32,
    pub flags: u32,
    pub cookie: *mut c_void,
    pub name: [c_char; NAME_SIZE],
    pub module: [c_char; PATH_SIZE],
    pub min_value: f64,
    pub max_value: f64,
    pub default_value: f64,
}

#[repr(C)]
pub struct clap_plugin_params {
    pub count: Option<unsafe extern "C" fn(plugin: *const clap_plugin) -> u32>,
    pub get_info: Option<unsafe extern "C" fn(plugin: *const clap_plugin, index: u32, info: *mut clap_param_info) -> bool>,
    pub get_value: Option<unsafe extern "C" fn(plugin: *const clap_plugin, param_id: u32, out_value: *mut f64) -> bool>,
    pub value_to_text: Option<unsafe extern "C" fn(plugin: *const clap_plugin, param_id: u32, value: f64, out_buffer: *mut c_char, capacity: u32) -> bool>,
    pub text_to_value: Option<unsafe extern "C" fn(plugin: *const clap_plugin, param_id: u32, text: *const c_char, out_value: *mut f64) -> bool>,
    pub flush: Option<unsafe extern "C" fn(plugin: *const clap_plugin, input: *const clap_input_events, output: *const clap_output_events)>,
}

#[repr(C)]
pub struct clap_istream {
    pub ctx: *mut c_void,
    pub read: Option<unsafe extern "C" fn(stream: *const clap_istream, buffer: *mut c_void, size: u64) -> i64>,
}

#[repr(C)]
pub struct clap_ostream {
    pub ctx: *mut c_void,
    pub write: Option<unsafe extern "C" fn(stream: *const clap_ostream, buffer: *const c_void, size: u64) -> i64>,
}

#[repr(C)]
pub struct clap_plugin_state {
    pub save: Option<unsafe extern "C" fn(plugin: *const clap_plugin, stream: *const clap_ostream) -> bool>,
    pub load: Option<unsafe extern "C" fn(plugin: *const clap_plugin, stream: *const clap_istream) -> bool>,
}

#[repr(C)]
pub struct clap_plugin_factory {
    pub get_plugin_count: Option<unsafe extern "C" fn(factory: *const clap_plugin_factory) -> u32>,
    pub get_plugin_descriptor: Option<unsafe extern "C" fn(factory: *const clap_plugin_factory, index: u32) -> *const clap_plugin_descriptor>,
    pub create_plugin: Option<unsafe extern "C" fn(factory: *const clap_plugin_factory, host: *const clap_host, plugin_id: *const c_char) -> *const clap_plugin>,
}

#[repr(C)]
pub struct clap_plugin_entry {
    pub clap_version: clap_version,
    pub init: Option<unsafe extern "C" fn(plugin_path: *const c_char) -> bool>,
    pub deinit: Option<unsafe extern "C" fn()>,
    pub get_factory: Option<unsafe extern "C" fn(factory_id: *const c_char) -> *const c_void>,
}

/// `clap_voice_info`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct clap_voice_info {
    pub voice_count: u32,
    pub voice_capacity: u32,
    pub flags: u64,
}

/// `clap_plugin_voice_info`.
#[repr(C)]
pub struct clap_plugin_voice_info {
    pub get: Option<unsafe extern "C" fn(plugin: *const clap_plugin, info: *mut clap_voice_info) -> bool>,
}

#[repr(C)]
pub struct clap_plugin_tail {
    pub get: Option<unsafe extern "C" fn(plugin: *const clap_plugin) -> u32>,
}

#[repr(C)]
pub struct clap_plugin_render {
    pub has_hard_realtime_requirement: Option<unsafe extern "C" fn(plugin: *const clap_plugin) -> bool>,
    pub set: Option<unsafe extern "C" fn(plugin: *const clap_plugin, mode: u32) -> bool>,
}

#[repr(C)]
pub struct clap_host_latency {
    pub changed: Option<unsafe extern "C" fn(host: *const clap_host)>,
}

#[repr(C)]
pub struct clap_host_tail {
    pub changed: Option<unsafe extern "C" fn(host: *const clap_host)>,
}

#[repr(C)]
pub struct clap_audio_ports_config {
    pub id: u32,
    pub name: [c_char; NAME_SIZE],
    pub input_port_count: u32,
    pub output_port_count: u32,
    pub has_main_input: bool,
    pub main_input_channel_count: u32,
    pub main_input_port_type: *const c_char,
    pub has_main_output: bool,
    pub main_output_channel_count: u32,
    pub main_output_port_type: *const c_char,
}

#[repr(C)]
pub struct clap_plugin_audio_ports_config {
    pub count: Option<unsafe extern "C" fn(plugin: *const clap_plugin) -> u32>,
    pub get: Option<unsafe extern "C" fn(plugin: *const clap_plugin, index: u32, config: *mut clap_audio_ports_config) -> bool>,
    pub select: Option<unsafe extern "C" fn(plugin: *const clap_plugin, config_id: u32) -> bool>,
}

#[repr(C)]
pub struct clap_plugin_audio_ports_config_info {
    pub current_config: Option<unsafe extern "C" fn(plugin: *const clap_plugin) -> u32>,
    pub get: Option<unsafe extern "C" fn(plugin: *const clap_plugin, config_id: u32, port_index: u32, is_input: bool, info: *mut clap_audio_port_info) -> bool>,
}

#[repr(C)]
pub struct clap_plugin_surround {
    pub is_channel_mask_supported: Option<unsafe extern "C" fn(plugin: *const clap_plugin, channel_mask: u64) -> bool>,
    pub get_channel_map:
        Option<unsafe extern "C" fn(plugin: *const clap_plugin, is_input: bool, port_index: u32, channel_map: *mut u8, channel_map_capacity: u32) -> u32>,
}

#[repr(C)]
pub struct clap_ambisonic_config {
    pub ordering: u32,
    pub normalization: u32,
}

#[repr(C)]
pub struct clap_plugin_ambisonic {
    pub is_config_supported: Option<unsafe extern "C" fn(plugin: *const clap_plugin, config: *const clap_ambisonic_config) -> bool>,
    pub get_config: Option<unsafe extern "C" fn(plugin: *const clap_plugin, is_input: bool, port_index: u32, config: *mut clap_ambisonic_config) -> bool>,
}

/// Song position at the start of a block, or as a transport event.
/// Field order matches `clap_event_transport` in CLAP 1.2. Beat and second
/// positions are 31-bit fixed point stored in `i64`.
#[repr(C)]
pub struct clap_event_transport {
    pub header: clap_event_header,
    pub flags: u32,
    pub song_pos_beats: i64,
    pub song_pos_seconds: i64,
    pub tempo: f64,
    pub tempo_inc: f64,
    pub loop_start_beats: i64,
    pub loop_end_beats: i64,
    pub loop_start_seconds: i64,
    pub loop_end_seconds: i64,
    pub bar_start: i64,
    pub bar_number: i32,
    pub tsig_num: u16,
    pub tsig_denom: u16,
}

#[repr(C)]
pub struct clap_event_param_gesture {
    pub header: clap_event_header,
    pub param_id: u32,
}

#[repr(C)]
pub struct clap_window {
    pub api: *const c_char,
    /// `NSView` on macOS (a union of handles in the CLAP header).
    pub ptr: *mut c_void,
}

#[repr(C)]
pub struct clap_gui_resize_hints {
    pub can_resize_horizontally: bool,
    pub can_resize_vertically: bool,
    pub preserve_aspect_ratio: bool,
    pub aspect_ratio_width: u32,
    pub aspect_ratio_height: u32,
}

#[repr(C)]
pub struct clap_plugin_gui {
    pub is_api_supported: Option<unsafe extern "C" fn(plugin: *const clap_plugin, api: *const c_char, is_floating: bool) -> bool>,
    pub get_preferred_api: Option<unsafe extern "C" fn(plugin: *const clap_plugin, api: *mut *const c_char, is_floating: *mut bool) -> bool>,
    pub create: Option<unsafe extern "C" fn(plugin: *const clap_plugin, api: *const c_char, is_floating: bool) -> bool>,
    pub destroy: Option<unsafe extern "C" fn(plugin: *const clap_plugin)>,
    pub set_scale: Option<unsafe extern "C" fn(plugin: *const clap_plugin, scale: f64) -> bool>,
    pub get_size: Option<unsafe extern "C" fn(plugin: *const clap_plugin, width: *mut u32, height: *mut u32) -> bool>,
    pub can_resize: Option<unsafe extern "C" fn(plugin: *const clap_plugin) -> bool>,
    pub get_resize_hints: Option<unsafe extern "C" fn(plugin: *const clap_plugin, hints: *mut clap_gui_resize_hints) -> bool>,
    pub adjust_size: Option<unsafe extern "C" fn(plugin: *const clap_plugin, width: *mut u32, height: *mut u32) -> bool>,
    pub set_size: Option<unsafe extern "C" fn(plugin: *const clap_plugin, width: u32, height: u32) -> bool>,
    pub set_parent: Option<unsafe extern "C" fn(plugin: *const clap_plugin, window: *const clap_window) -> bool>,
    pub set_transient: Option<unsafe extern "C" fn(plugin: *const clap_plugin, window: *const clap_window) -> bool>,
    pub suggest_title: Option<unsafe extern "C" fn(plugin: *const clap_plugin, title: *const c_char)>,
    pub show: Option<unsafe extern "C" fn(plugin: *const clap_plugin) -> bool>,
    pub hide: Option<unsafe extern "C" fn(plugin: *const clap_plugin) -> bool>,
}

/// `clap_host_gui`: what the host offers a plugin's window under `clap.gui`
/// (the same id as the plugin side, `EXT_GUI`).
#[repr(C)]
pub struct clap_host_gui {
    pub resize_hints_changed: Option<unsafe extern "C" fn(host: *const clap_host)>,
    /// The plugin wants this size. If the host agrees it returns true and
    /// then calls the plugin's `set_size`.
    pub request_resize: Option<unsafe extern "C" fn(host: *const clap_host, width: u32, height: u32) -> bool>,
    pub request_show: Option<unsafe extern "C" fn(host: *const clap_host) -> bool>,
    pub request_hide: Option<unsafe extern "C" fn(host: *const clap_host) -> bool>,
    pub closed: Option<unsafe extern "C" fn(host: *const clap_host, was_destroyed: bool)>,
}

pub const EXT_CONTEXT_MENU: &[u8] = b"clap.context-menu/1\0";
pub const EXT_CONTEXT_MENU_COMPAT: &[u8] = b"clap.context-menu.draft/0\0";
pub const CONTEXT_MENU_TARGET_KIND_GLOBAL: u32 = 0;
pub const CONTEXT_MENU_TARGET_KIND_PARAM: u32 = 1;

/// What a context menu is for: the whole plugin or one parameter (`id` is the CLAP param id).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct clap_context_menu_target {
    pub kind: u32,
    pub id: u32,
}

/// The host's menu builder, given to the plugin's `populate`.
#[repr(C)]
pub struct clap_context_menu_builder {
    pub ctx: *mut c_void,
    pub add_item: Option<unsafe extern "C" fn(builder: *const clap_context_menu_builder, item_kind: u32, item_data: *const c_void) -> bool>,
    pub supports: Option<unsafe extern "C" fn(builder: *const clap_context_menu_builder, item_kind: u32) -> bool>,
}

/// `clap_plugin_context_menu`: the plugin's items for a host menu.
#[repr(C)]
pub struct clap_plugin_context_menu {
    pub populate: Option<unsafe extern "C" fn(plugin: *const clap_plugin, target: *const clap_context_menu_target, builder: *const clap_context_menu_builder) -> bool>,
    pub perform: Option<unsafe extern "C" fn(plugin: *const clap_plugin, target: *const clap_context_menu_target, action_id: u32) -> bool>,
}

/// `clap_host_context_menu`: the host's menu for a target.
#[repr(C)]
pub struct clap_host_context_menu {
    pub populate: Option<unsafe extern "C" fn(host: *const clap_host, target: *const clap_context_menu_target, builder: *const clap_context_menu_builder) -> bool>,
    pub perform: Option<unsafe extern "C" fn(host: *const clap_host, target: *const clap_context_menu_target, action_id: u32) -> bool>,
    pub can_popup: Option<unsafe extern "C" fn(host: *const clap_host) -> bool>,
    pub popup: Option<unsafe extern "C" fn(host: *const clap_host, target: *const clap_context_menu_target, screen_index: i32, x: i32, y: i32) -> bool>,
}

pub const EXT_TRACK_INFO: &[u8] = b"clap.track-info/1\0";
pub const EXT_TRACK_INFO_COMPAT: &[u8] = b"clap.track-info.draft/1\0";
pub const TRACK_INFO_HAS_TRACK_NAME: u64 = 1 << 0;
pub const TRACK_INFO_HAS_TRACK_COLOR: u64 = 1 << 1;
pub const TRACK_INFO_HAS_AUDIO_CHANNEL: u64 = 1 << 2;
pub const TRACK_INFO_IS_FOR_RETURN_TRACK: u64 = 1 << 3;
pub const TRACK_INFO_IS_FOR_BUS: u64 = 1 << 4;
pub const TRACK_INFO_IS_FOR_MASTER: u64 = 1 << 5;

/// `clap_color`: one byte per channel.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct clap_color {
    pub alpha: u8,
    pub red: u8,
    pub green: u8,
    pub blue: u8,
}

#[repr(C)]
pub struct clap_track_info {
    pub flags: u64,
    pub name: [c_char; NAME_SIZE],
    pub color: clap_color,
    pub audio_channel_count: i32,
    pub audio_port_type: *const c_char,
}

/// `clap_plugin_track_info`: the host says the track changed.
#[repr(C)]
pub struct clap_plugin_track_info {
    pub changed: Option<unsafe extern "C" fn(plugin: *const clap_plugin)>,
}

/// `clap_host_track_info`: what the host knows about the plugin's track.
#[repr(C)]
pub struct clap_host_track_info {
    pub get: Option<unsafe extern "C" fn(host: *const clap_host, info: *mut clap_track_info) -> bool>,
}

// ---- Factory presets: clap.preset-load and preset discovery ------------------
// From `clap/ext/preset-load.h` and `clap/factory/preset-discovery.h` (CLAP 1.2,
// MIT); field order matches the headers.

pub const EXT_PRESET_LOAD: &[u8] = b"clap.preset-load/2\0";
pub const EXT_PRESET_LOAD_COMPAT: &[u8] = b"clap.preset-load.draft/2\0";
pub const FACTORY_PRESET_DISCOVERY: &[u8] = b"clap.preset-discovery-factory/2\0";
pub const FACTORY_PRESET_DISCOVERY_COMPAT: &[u8] = b"clap.preset-discovery-factory/draft-2\0";
pub const PRESET_DISCOVERY_LOCATION_FILE: u32 = 0;
pub const PRESET_DISCOVERY_LOCATION_PLUGIN: u32 = 1;
pub const PRESET_DISCOVERY_IS_FACTORY_CONTENT: u32 = 1;

/// `clap_plugin_preset_load`: the plugin's preset-load extension.
#[repr(C)]
pub struct clap_plugin_preset_load {
    pub from_location: Option<unsafe extern "C" fn(plugin: *const clap_plugin, location_kind: u32, location: *const c_char, load_key: *const c_char) -> bool>,
}

/// `clap_host_preset_load`: the host's side of `clap.preset-load/2` (same id as the plugin's).
#[repr(C)]
pub struct clap_host_preset_load {
    pub on_error:
        Option<unsafe extern "C" fn(host: *const clap_host, location_kind: u32, location: *const c_char, load_key: *const c_char, os_error: i32, msg: *const c_char)>,
    pub loaded: Option<unsafe extern "C" fn(host: *const clap_host, location_kind: u32, location: *const c_char, load_key: *const c_char)>,
}

#[repr(C)]
pub struct clap_preset_discovery_provider_descriptor {
    pub clap_version: clap_version,
    pub id: *const c_char,
    pub name: *const c_char,
    pub vendor: *const c_char,
}

#[repr(C)]
pub struct clap_preset_discovery_filetype {
    pub name: *const c_char,
    pub description: *const c_char,
    pub file_extension: *const c_char,
}

#[repr(C)]
pub struct clap_preset_discovery_location {
    pub flags: u32,
    pub name: *const c_char,
    pub kind: u32,
    pub location: *const c_char,
}

#[repr(C)]
pub struct clap_universal_plugin_id {
    pub abi: *const c_char,
    pub id: *const c_char,
}

#[repr(C)]
pub struct clap_preset_discovery_metadata_receiver {
    pub receiver_data: *mut c_void,
    pub on_error: Option<unsafe extern "C" fn(receiver: *const clap_preset_discovery_metadata_receiver, os_error: i32, error_message: *const c_char)>,
    pub begin_preset: Option<unsafe extern "C" fn(receiver: *const clap_preset_discovery_metadata_receiver, name: *const c_char, load_key: *const c_char) -> bool>,
    pub add_plugin_id: Option<unsafe extern "C" fn(receiver: *const clap_preset_discovery_metadata_receiver, plugin_id: *const clap_universal_plugin_id)>,
    pub set_soundpack_id: Option<unsafe extern "C" fn(receiver: *const clap_preset_discovery_metadata_receiver, soundpack_id: *const c_char)>,
    pub set_flags: Option<unsafe extern "C" fn(receiver: *const clap_preset_discovery_metadata_receiver, flags: u32)>,
    pub add_creator: Option<unsafe extern "C" fn(receiver: *const clap_preset_discovery_metadata_receiver, creator: *const c_char)>,
    pub set_description: Option<unsafe extern "C" fn(receiver: *const clap_preset_discovery_metadata_receiver, description: *const c_char)>,
    pub set_timestamps: Option<unsafe extern "C" fn(receiver: *const clap_preset_discovery_metadata_receiver, creation_time: u64, modification_time: u64)>,
    pub add_feature: Option<unsafe extern "C" fn(receiver: *const clap_preset_discovery_metadata_receiver, feature: *const c_char)>,
    pub add_extra_info: Option<unsafe extern "C" fn(receiver: *const clap_preset_discovery_metadata_receiver, key: *const c_char, value: *const c_char)>,
}

#[repr(C)]
pub struct clap_preset_discovery_indexer {
    pub clap_version: clap_version,
    pub name: *const c_char,
    pub vendor: *const c_char,
    pub url: *const c_char,
    pub version: *const c_char,
    pub indexer_data: *mut c_void,
    pub declare_filetype: Option<unsafe extern "C" fn(indexer: *const clap_preset_discovery_indexer, filetype: *const clap_preset_discovery_filetype) -> bool>,
    pub declare_location: Option<unsafe extern "C" fn(indexer: *const clap_preset_discovery_indexer, location: *const clap_preset_discovery_location) -> bool>,
    pub declare_soundpack: Option<unsafe extern "C" fn(indexer: *const clap_preset_discovery_indexer, soundpack: *const c_void) -> bool>,
    pub get_extension: Option<unsafe extern "C" fn(indexer: *const clap_preset_discovery_indexer, extension_id: *const c_char) -> *const c_void>,
}

#[repr(C)]
pub struct clap_preset_discovery_provider {
    pub desc: *const clap_preset_discovery_provider_descriptor,
    pub provider_data: *mut c_void,
    pub init: Option<unsafe extern "C" fn(provider: *const clap_preset_discovery_provider) -> bool>,
    pub destroy: Option<unsafe extern "C" fn(provider: *const clap_preset_discovery_provider)>,
    pub get_metadata: Option<
        unsafe extern "C" fn(
            provider: *const clap_preset_discovery_provider,
            location_kind: u32,
            location: *const c_char,
            receiver: *const clap_preset_discovery_metadata_receiver,
        ) -> bool,
    >,
    pub get_extension: Option<unsafe extern "C" fn(provider: *const clap_preset_discovery_provider, extension_id: *const c_char) -> *const c_void>,
}

#[repr(C)]
pub struct clap_preset_discovery_factory {
    pub count: Option<unsafe extern "C" fn(factory: *const clap_preset_discovery_factory) -> u32>,
    pub get_descriptor: Option<unsafe extern "C" fn(factory: *const clap_preset_discovery_factory, index: u32) -> *const clap_preset_discovery_provider_descriptor>,
    pub create: Option<
        unsafe extern "C" fn(
            factory: *const clap_preset_discovery_factory,
            indexer: *const clap_preset_discovery_indexer,
            provider_id: *const c_char,
        ) -> *const clap_preset_discovery_provider,
    >,
}

// ---- Linux: the X11 window API, timers and file descriptors (`clap/ext/gui.h`,
// `timer-support.h`, `posix-fd-support.h`) -----------------------------------------

/// `CLAP_WINDOW_API_X11`. On X11 `clap_window` carries the parent's XID (an
/// `unsigned long`) in its handle union, and `clap.gui` sizes are physical pixels.
#[cfg(target_os = "linux")]
pub const WINDOW_API_X11: &[u8] = b"x11\0";

#[cfg(target_os = "linux")]
pub const EXT_TIMER_SUPPORT: &[u8] = b"clap.timer-support\0";

/// `clap_plugin_timer_support`: the host's timer fired. Main thread.
#[cfg(target_os = "linux")]
#[repr(C)]
pub struct clap_plugin_timer_support {
    pub on_timer: Option<unsafe extern "C" fn(plugin: *const clap_plugin, timer_id: u32)>,
}

/// `clap_host_timer_support`: a periodic main-thread call into the plugin.
#[cfg(target_os = "linux")]
#[repr(C)]
pub struct clap_host_timer_support {
    pub register_timer: Option<unsafe extern "C" fn(host: *const clap_host, period_ms: u32, timer_id: *mut u32) -> bool>,
    pub unregister_timer: Option<unsafe extern "C" fn(host: *const clap_host, timer_id: u32) -> bool>,
}

#[cfg(target_os = "linux")]
pub const EXT_POSIX_FD_SUPPORT: &[u8] = b"clap.posix-fd-support\0";
#[cfg(target_os = "linux")]
pub const POSIX_FD_READ: u32 = 1 << 0;
#[cfg(target_os = "linux")]
pub const POSIX_FD_WRITE: u32 = 1 << 1;
#[cfg(target_os = "linux")]
pub const POSIX_FD_ERROR: u32 = 1 << 2;

/// `clap_plugin_posix_fd_support`: a descriptor the plugin registered is ready. Main thread.
#[cfg(target_os = "linux")]
#[repr(C)]
pub struct clap_plugin_posix_fd_support {
    pub on_fd: Option<unsafe extern "C" fn(plugin: *const clap_plugin, fd: i32, flags: u32)>,
}

/// `clap_host_posix_fd_support`: the host watches descriptors in its event loop.
#[cfg(target_os = "linux")]
#[repr(C)]
pub struct clap_host_posix_fd_support {
    pub register_fd: Option<unsafe extern "C" fn(host: *const clap_host, fd: i32, flags: u32) -> bool>,
    pub modify_fd: Option<unsafe extern "C" fn(host: *const clap_host, fd: i32, flags: u32) -> bool>,
    pub unregister_fd: Option<unsafe extern "C" fn(host: *const clap_host, fd: i32) -> bool>,
}

// ---- Windows ---------------------------------------------------------------

/// `CLAP_WINDOW_API_WIN32`: `clap_window::ptr` is an `HWND`, and sizes are physical pixels.
#[cfg(windows)]
pub const WINDOW_API_WIN32: &[u8] = b"win32\0";
