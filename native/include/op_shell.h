// SPDX-License-Identifier: MIT
// C ABI exported by openplugin_targets::export_shell!.
#pragma once
#include <stddef.h>
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif
enum {
    OP_SHELL_ABI = 15,
    OP_PARAM_LOG = 1,
    OP_PARAM_DISCRETE = 2,
    OP_PARAM_AUTOMATABLE = 4,
    OP_SHELL_AAX_MAX_PARAMS = 64
};
typedef struct OpShellInfo {
    uint32_t abi;
    uint32_t param_count;
    uint8_t processor_cid[16];
    uint8_t controller_cid[16];
    uint32_t manufacturer_id;
    uint32_t product_id;
    uint32_t plugin_id_mono;
    uint32_t plugin_id_stereo;
    char name[64];
    char vendor[64];
    char version[32];
    char category[128];
    char id[128];
} OpShellInfo;
typedef struct OpParamDesc {
    double min;
    double max;
    double default_plain;
    double default_normalized;
    uint32_t steps;
    uint32_t flags;
    char name[64];
    char unit[16];
    char id[64];
} OpParamDesc;
uint32_t op_shell_info(OpShellInfo* out);
uint32_t op_shell_param(uint32_t index, OpParamDesc* out);
double op_shell_to_plain(uint32_t index, double normalized);
double op_shell_to_normalized(uint32_t index, double plain);
void* op_shell_create(double sample_rate, uint32_t max_block, uint32_t channels);
void op_shell_destroy(void* instance);
void op_shell_reset(void* instance);
uint32_t op_shell_latency(void* instance);
uint32_t op_shell_set_plain(void* instance, uint32_t index, float plain);
float op_shell_get_plain(void* instance, uint32_t index);
uint32_t op_shell_set_normalized(void* instance, uint32_t index, float normalized);
float op_shell_get_normalized(void* instance, uint32_t index);
uint32_t op_shell_process(void* instance, const float* in_left, const float* in_right, float* out_left, float* out_right, uint32_t frames);
// Whole plugin state: the parameter values plus the plugin's own chunk, as one
// opaque blob. Main thread only. Both calls allocate. Safe to call while the
// audio thread is inside op_shell_process: a block that starts during a call
// waits for it, microseconds in real time and the call's length offline
// (op_shell_set_offline). After that it is skipped (the input is copied to the
// output, op_shell_process still returns 1). docs/SHELL.md, Threading, has the
// limits. A call waits at most 2 seconds for a block already running (then
// fails and changes nothing). Never call them from the audio thread.
enum {
    OP_STATE_FAILED = 0,
    OP_STATE_OK = 1,
    OP_STATE_TOO_SMALL = 2
};
// Writes the state at `out` (room for `capacity` bytes) and its length to
// *needed (may be NULL). Returns OP_STATE_OK, or OP_STATE_TOO_SMALL with
// *needed set and nothing written, or OP_STATE_FAILED. `out` NULL with
// capacity 0 asks for the size. The size can change between that query and
// the copy: allocate *needed bytes, call again, and repeat while the result
// is OP_STATE_TOO_SMALL.
uint32_t op_shell_save_state(void* instance, uint8_t* out, uint32_t capacity, uint32_t* needed);
// Restores a blob from op_shell_save_state. Returns 1 or 0. All or nothing:
// a corrupt, truncated, foreign or refused blob returns 0 and changes no
// parameter and no plugin state (a plugin whose load_state refuses a chunk
// must itself have changed nothing).
uint32_t op_shell_load_state(void* instance, const uint8_t* data, uint32_t length);
// ---- ABI 10: states the plugin replaces ---------------------------------
//
// A plugin that replaces a shipped one can read the old plugin's own saved
// state. A shell that is handed bytes it did not write (a host session or
// preset made by the old plugin) offers them here before it refuses them.
// `kind` names the container the bytes came from. Returns 1 when the plugin
// recognised the bytes, read them whole and applied them, else 0 with nothing
// changed; the default plugin refuses every kind. After a 1 the values
// op_shell_get_plain and op_shell_get_normalized return are the plugin's.
// Main thread, never the audio thread. Same all-or-nothing rule as
// op_shell_load_state.
enum {
    OP_FOREIGN_VST3_COMPONENT = 1,   // what the old IComponent::getState wrote
    OP_FOREIGN_VST3_CONTROLLER = 2,  // what the old IEditController::getState wrote
    OP_FOREIGN_AU_CLASSINFO = 3,     // the old kAudioUnitProperty_ClassInfo, as a binary plist
    OP_FOREIGN_AAX_CHUNK = 4         // the old plug-in's chunk data
};
uint32_t op_shell_load_foreign_state(void* instance, uint32_t kind, const uint8_t* data, uint32_t length);
// The kinds the plugin reads, one bit each: bit (OP_FOREIGN_x - 1). 0 for a
// plugin that reads none, which a shell then never offers a state. Static:
// asked before any instance exists.
uint32_t op_shell_foreign_kinds(void);
// ---- ABI 2: events, transport, sidechain, MIDI out, layouts, kind --------
//
// Versioning: OP_SHELL_ABI is the version of this header. op_shell_abi_version()
// is the version of the library. A version only ever adds functions, enum
// values and struct fields at the end; nothing is removed or changed. A shell
// compiled against OP_SHELL_ABI = N works with a library of version >= N. A shell
// may also accept libraries below N down to the oldest ABI whose functions it
// calls unconditionally (its floor), calling each newer function only after
// checking op_shell_abi_version() >= the ABI that added it; the VST3 and Audio
// Unit shells have floor 13 and gate ABI 14's preset calls on >= 14 and ABI 15's
// op_shell_set_transport_extras, 64-bit, long MIDI and bus list calls on >= 15. A shell must
// refuse a library below its floor. A change that cannot be additive gets new
// symbol names instead. Channel order on every bus is the SDK's canonical order
// (the CLAP surround ids); the shell reorders from the host's order.
uint32_t op_shell_abi_version(void);

enum {
    OP_KIND_EFFECT = 0,
    OP_KIND_INSTRUMENT = 1,
    OP_KIND_NOTE_EFFECT = 2,
    OP_NOTE_PORT_INPUT = 1,
    OP_NOTE_PORT_OUTPUT = 2
};
// Plugin kind (OP_KIND_*) and note ports (OP_NOTE_PORT_* bits). No instance needed.
uint32_t op_shell_kind(void);
uint32_t op_shell_note_ports(void);

enum {
    OP_EVENT_NOTE_ON = 1,
    OP_EVENT_NOTE_OFF = 2,
    OP_EVENT_MIDI = 3,
    OP_EVENT_PARAM_PLAIN = 4,
    OP_EVENT_PARAM_NORMALIZED = 5,
    OP_MAX_EVENTS = 1024,
    OP_MAX_MIDI_OUT = 1024,
    OP_MAX_CHANNELS = 64
};
typedef struct OpEvent {
    uint32_t offset;     // sample offset in the block, < frames
    uint32_t kind;       // OP_EVENT_*
    uint32_t index;      // parameter index (parameter kinds)
    float value;         // plain value as op_shell_set_plain takes it, or normalized (parameter kinds)
    uint8_t channel;     // MIDI channel 0..15 (note kinds)
    uint8_t note;        // 0..127
    uint8_t velocity;    // 0..127
    uint8_t reserved;
    uint8_t midi[4];     // status + 2 data bytes (OP_EVENT_MIDI)
} OpEvent;
typedef struct OpMidiEvent {
    uint32_t offset;     // sample offset in the block just processed
    uint8_t data[4];     // 3 MIDI bytes + 0
} OpMidiEvent;

enum {
    OP_TRANSPORT_PLAYING = 1,
    OP_TRANSPORT_RECORDING = 2,
    OP_TRANSPORT_HAS_TEMPO = 4,
    OP_TRANSPORT_HAS_SIGNATURE = 8,
    OP_TRANSPORT_HAS_BEATS = 16,     // quarter_notes, bar_start, bar_number
    OP_TRANSPORT_HAS_SECONDS = 32
};
typedef struct OpTransport {
    uint32_t flags;
    uint32_t numerator;
    uint32_t denominator;
    uint32_t reserved;
    double tempo;
    int64_t sample_pos;
    double seconds;
    double quarter_notes;
    double bar_start;
    int64_t bar_number;
} OpTransport;

typedef struct OpProcess {
    uint32_t struct_size;            // sizeof(OpProcess)
    uint32_t frames;
    const float* const* inputs;      // input_channels pointers; NULL when 0 (instrument)
    uint32_t input_channels;
    uint32_t output_channels;
    float* const* outputs;           // output_channels pointers
    const float* const* sidechain;   // NULL and 0 for none
    uint32_t sidechain_channels;
    uint32_t event_count;
    const OpEvent* events;           // any order; at most OP_MAX_EVENTS
    const OpTransport* transport;    // NULL keeps the previous transport
} OpProcess;

// Audio thread. No allocation. Returns 1, or 0 when refused (struct too small,
// a NULL array with a non-zero count, too many events or channels, a block
// longer than the size given to op_shell_create); a refused block touches
// nothing. An event with offset >= frames, an unknown kind or an invalid value
// is skipped. Events are applied sample-accurately: the block is cut at each
// distinct offset. Inputs may alias outputs. One input channel feeds a wider
// engine bus on every channel. A block that starts during a state call is
// treated as in op_shell_process; the events of a skipped block are kept.
uint32_t op_shell_process_events(void* instance, const OpProcess* args);

// MIDI the plugin produced in the last block, after op_shell_process_events,
// on the same thread. Copies up to `capacity` events to `out` and returns the
// count; call again for the rest. The next block clears what was not read.
// No allocation. op_shell_midi_dropped returns the events lost to a full
// buffer (OP_MAX_MIDI_OUT per block) since its last call.
uint32_t op_shell_midi_out(void* instance, OpMidiEvent* out, uint32_t capacity);
uint32_t op_shell_midi_dropped(const void* instance);

// Layouts. Queries need no instance. A bus is absent (kind 0, 0 channels) or has
// a kind, a channel count and roles[i]: the CLAP surround id of channel i in the
// canonical order (0xFF: none, as for mono, ambisonic, discrete and channels
// past 16).
enum {
    OP_BUS_ABSENT = 0, OP_BUS_MONO = 1, OP_BUS_STEREO = 2,
    OP_BUS_SURROUND = 3, OP_BUS_AMBISONIC = 4, OP_BUS_DISCRETE = 5,
    OP_ROLE_NONE = 0xFF, OP_ROLE_SLOTS = 16
};
typedef struct OpBus {
    uint32_t kind;
    uint32_t channels;
    uint8_t roles[OP_ROLE_SLOTS];
} OpBus;
typedef struct OpLayout {
    OpBus input;
    OpBus output;
    OpBus sidechain;
    char name[64];
} OpLayout;
uint32_t op_shell_layout_count(void);
uint32_t op_shell_layout(uint32_t index, OpLayout* out);
// Select a layout before the first block (allocates; main thread). Returns 1 or 0.
uint32_t op_shell_set_layout(void* instance, uint32_t index);
uint32_t op_shell_layout_selected(void* instance);

// Offline (bounce) rendering; takes effect at the next block.
void op_shell_set_offline(void* instance, uint32_t offline);

// ---- ABI 3: the plugin's own parameter text ------------------------------
// Main thread only; both calls may allocate. Never call them from the audio thread.
//
// Writes the plugin's text for the plain value `plain` of parameter `index`
// (what its own display shows, e.g. "6.0 dB", "Hall", "On") to `buf` as UTF-8
// with a NUL (room for `cap` bytes). Returns the length of the whole text in
// bytes, not counting the NUL; the text was cut when that is >= `cap`. A cut
// falls on a UTF-8 boundary and the NUL is always written when `buf` is set
// and `cap` > 0. `buf` NULL writes nothing: with `cap` 0 it asks for the
// length. An unknown `index` returns 0 and writes an empty string. A
// non-finite `plain` shows the default.
size_t op_shell_param_format(uint32_t index, double plain, char* buf, size_t cap);
// Reads `text` (NUL-terminated UTF-8; units, choice labels, on/off; clamped to
// the range) as a value of parameter `index` and stores the plain value in
// *out_plain. Returns 1, or 0 and leaves *out_plain untouched for a NULL
// pointer, an unknown index, text that is not UTF-8 or is longer than 1024
// bytes, or text that is not a value. Never crashes on hostile input.
int op_shell_param_parse(uint32_t index, const char* text, double* out_plain);

// ---- ABI 4: the host's track ---------------------------------------------
// What the host says about the track the plugin sits on: its name, colour and
// kind (VST3 Vst::ChannelContext::IInfoListener, CLAP track-info; the name
// alone from the Audio Unit's kAudioUnitProperty_ContextName and AAX's
// AAX_eNotificationEvent_TrackNameChanged). Delivered
// to Plugin::track_info_changed on the main thread, never on the audio thread.
enum {
    OP_TRACK_RETURN = 1,        // a return (send) track
    OP_TRACK_BUS = 2,           // a bus (group) track
    OP_TRACK_MASTER = 4,        // the master track
    OP_TRACK_HAS_COLOUR = 0x100 // `rgba` is valid
};
// Main thread only; allocates. Call it again whenever the host says something
// changed. `name_utf8` is NUL-terminated UTF-8, or NULL for no name (invalid
// bytes are replaced, more than 255 characters are cut). `rgba` is 0xRRGGBBAA
// and counts only with OP_TRACK_HAS_COLOUR in `flags`; bits of `flags` this
// header does not define are ignored. The plugin object is taken between
// blocks, like a state call: a block that starts meanwhile is passed through
// dry, and the call waits at most 2 seconds for one already running. Returns 1
// when delivered; 0 for a NULL instance, or when it gave up and delivered
// nothing. Safe to call while the audio thread is inside op_shell_process.
uint32_t op_shell_set_track_info(void* instance, const char* name_utf8, uint32_t rgba, uint32_t flags);

// ---- ABI 5: parameter groups -----------------------------------------------
// The group parameter `index` is listed under: names separated by '/',
// outermost first ("Filter/Envelope"), "" for the top level. Writes it to
// `buf` as UTF-8 with a NUL (room for `cap` bytes) and returns the length of
// the whole path in bytes, not counting the NUL; it was cut when that is
// >= `cap`. A cut falls on a UTF-8 boundary and the NUL is always written
// when `buf` is set and `cap` > 0; `buf` NULL with `cap` 0 asks for the
// length. An unknown `index` returns 0 and writes an empty string. A path is
// at most 255 bytes, no name in it is empty, and no name starts or ends with
// a space. No instance needed; any thread, no allocation after the first
// descriptor read.
size_t op_shell_param_group(uint32_t index, char* buf, size_t cap);

// ---- ABI 6: telling the host about changes --------------------------------
// The plugin's latency (op_shell_latency) or its parameter info (names, units,
// value text) changed at run time. The plugin says so through its
// HostNotifier, from any thread, process included; the library also compares
// the latency after every block. The shell polls op_shell_take_changes on its
// main thread (a timer, an idle call) and tells the host the way the format
// asks: VST3 restartComponent, Audio Unit property notifications, AAX
// SetSignalLatency and AAX_eNotificationEvent_ParameterNameChanged.
enum {
    OP_CHANGE_LATENCY = 1,      // read op_shell_latency again and tell the host
    OP_CHANGE_PARAM_INFO = 2,   // tell the host to read the parameter info again
    // Added while ABI 15 was unreleased. Saved state that is not a parameter changed: tell the host
    // the project has unsaved changes (VST3 IComponentHandler2::setDirty, Audio Unit
    // kAudioUnitProperty_ClassInfo changed, AAX GetNumberOfChanges). No version check: an older
    // library never raises it, an older shell ignores it. Not raised for a load or a prepare.
    OP_CHANGE_STATE = 4
};
// Returns the OP_CHANGE_* bits raised since the last call and clears them, so
// each change is reported once; 0 for a NULL instance. A latency equal to the
// one op_shell_latency last returned is not reported (the host knows it), so a
// new engine that comes up with the latency the host already read is quiet.
// Bits this header does not define may appear in a newer library; ignore them.
// Any thread; never blocks, never allocates. op_shell_reset now applies the
// parameter values stored so far before it resets, so op_shell_latency right
// after a reset is the latency of those values.
uint32_t op_shell_take_changes(void* instance);
// ---- end of ABI 6 -----------------------------------------------------------

// ---- ABI 7: per-note expression ---------------------------------------------
// Notes with the host's note id, and per-note expressions addressed by that id
// (VST3 kNoteExpressionValueEvent). Three event kinds for op_shell_process_events,
// in the same OpEvent:
//   OP_EVENT_NOTE_ON_ID, OP_EVENT_NOTE_OFF_ID: `channel`, `note`, `velocity` as
//     OP_EVENT_NOTE_ON / OFF (the off's velocity is the release velocity);
//     `index` is the host's note id as int32 bits, 0xFFFFFFFF (-1) for none.
//     A note with an id never goes through MPE; one without (-1) does, for a
//     plugin that asked for MPE, like OP_EVENT_NOTE_ON.
//   OP_EVENT_NOTE_EXPRESSION: `index` the note id (or -1), `midi[0]` the
//     expression (OP_EXPRESSION_*), `channel` and `note` the channel and key
//     the expression is for, OP_NOTE_ANY for any (a host with ids sends
//     OP_NOTE_ANY in both), `value` in the expression's own units
//     (OpExpressionInfo.min .. max). Reaches the plugin only for an expression
//     it lists (op_shell_expressions); the value is clamped, NaN is skipped.
// A plugin that asked for MPE gets OP_EVENT_NOTE_ON, OP_EVENT_NOTE_OFF and
// OP_EVENT_MIDI through the library's MPE receiver: MIDI is all the Audio Unit
// and AAX shells pass, so they need nothing new for MPE.
enum {
    OP_EVENT_NOTE_ON_ID = 6,
    OP_EVENT_NOTE_OFF_ID = 7,
    OP_EVENT_NOTE_EXPRESSION = 8,
    OP_NOTE_ANY = 0xFF,
    // Expression ids: the CLAP note expression ids.
    OP_EXPRESSION_VOLUME = 0,      // linear gain 0..4, 1 is unity (VST3 kVolumeTypeID: norm * 4)
    OP_EXPRESSION_PAN = 1,         // 0 left, 0.5 centre, 1 right
    OP_EXPRESSION_TUNING = 2,      // semitones -120..120
    OP_EXPRESSION_VIBRATO = 3,     // 0..1
    OP_EXPRESSION_EXPRESSION = 4,  // 0..1
    OP_EXPRESSION_BRIGHTNESS = 5,  // 0..1
    OP_EXPRESSION_PRESSURE = 6,    // 0..1
    OP_EXPRESSION_COUNT = 7,
    OP_EXPRESSION_BIPOLAR = 1      // OpExpressionInfo.flags: centred (pan, tuning)
};
// One expression as a host shows it. The range is linear in the expression's
// own units, so a normalized value is (value - min) / (max - min).
typedef struct OpExpressionInfo {
    double min;
    double max;
    double default_value;
    uint32_t flags;      // OP_EXPRESSION_BIPOLAR
    uint32_t reserved;
    char name[64];
    char short_name[16];
    char unit[16];
} OpExpressionInfo;
// Bit (1 << OP_EXPRESSION_*) for each expression the plugin reacts to; 0 for
// none. No instance; message thread (it builds a plugin to ask it).
uint32_t op_shell_expressions(void);
// Fills `out` for expression `id`. Returns 1, or 0 writing nothing for a NULL
// `out`, an unknown id or one the plugin does not list. No instance.
uint32_t op_shell_expression_info(uint32_t id, OpExpressionInfo* out);
// An op_shell_note_ports() bit, added with no new ABI version (on ABI 8): the plugin takes MPE on its
// note input (Plugin::mpe_input). A library from before it leaves the bit clear,
// which is the right answer for it, so no version check is needed. The Audio
// Unit shell reports it as kAudioUnitProperty_SupportsMPE.
enum { OP_NOTE_PORT_MPE = 4 };
// The text of `value` (the expression's units) with the length rules of
// op_shell_param_format; an unknown id returns 0 and writes "". Message thread.
size_t op_shell_expression_format(uint32_t id, double value, char* buf, size_t cap);
// Reads NUL-terminated UTF-8 as a value of expression `id`, clamped. Returns 1,
// or 0 leaving *out_value untouched for NULL, an unknown id, text over 1024
// bytes, invalid UTF-8 or text that is not a value. Message thread.
int op_shell_expression_parse(uint32_t id, const char* text, double* out_value);
// ---- end of ABI 7 -----------------------------------------------------------

// ---- ABI 8: identity pins -----------------------------------------------------
// The identifiers a host stores, where the plugin sets them explicitly instead
// of leaving them derived (docs/SHELL.md, Identity pins). The ABI itself still
// addresses every parameter by its index in the table; only a shell's edge to
// its host uses the numbers below. A plugin without pins answers with the
// derived identifiers: op_shell_param_host_id(format, i) == i,
// op_shell_param_aax_id(i) == OpParamDesc.id, op_shell_au_code == 0 and
// op_shell_identity() == 0. Pinned VST3 class IDs and AAX codes arrive in
// OpShellInfo, in the fields that carried the derived ones.
// What op_shell_param_host_id answers for an unknown format or index. A macro, not an
// enumerator: the value does not fit an int.
#define OP_NO_HOST_ID 0xFFFFFFFFu
enum {
    OP_HOST_VST3 = 1,               // Vst::ParamID
    OP_HOST_AU = 2,                 // AudioUnitParameterID
    OP_AU_CODE_SUBTYPE = 0,
    OP_AU_CODE_MANUFACTURER = 1,
    OP_IDENTITY_KEYED_STATE = 1,    // op_shell_save_state names values by parameter id:
                                    // the blob loads into a build with another parameter order
    OP_IDENTITY_VST3_CLASS = 2,     // processor_cid / controller_cid are pinned
    OP_IDENTITY_AU_CODES = 4,       // op_shell_au_code answers
    OP_IDENTITY_AAX_CODES = 8,      // manufacturer_id .. plugin_id_stereo are pinned
    OP_IDENTITY_VST3_PARAMS = 16,   // some op_shell_param_host_id(OP_HOST_VST3, i) != i
    OP_IDENTITY_AU_PARAMS = 32,     // some op_shell_param_host_id(OP_HOST_AU, i) != i
    OP_IDENTITY_AAX_PARAMS = 64     // some op_shell_param_aax_id(i) != OpParamDesc.id
};
// OP_IDENTITY_* bits: what the plugin pins. No instance; message thread (it
// builds a plugin to ask it). Bits this header does not define may appear in a
// newer library; ignore them.
uint32_t op_shell_identity(void);
// The number the host of `format` (OP_HOST_*) stores for parameter `index`.
// Unique per format, never OP_NO_HOST_ID, and for VST3 at most 0x7FFFFFFF and
// clear of the shell's bypass and MIDI parameters (a pin set that breaks this
// is ignored as a whole: the library answers `index`). OP_NO_HOST_ID for an
// unknown format or index. No instance; any thread; no allocation after the
// first call.
uint32_t op_shell_param_host_id(uint32_t format, uint32_t index);
// The AAX parameter ID of parameter `index`: at most 31 printable ASCII
// characters when pinned, OpParamDesc.id otherwise. Written to `buf` as UTF-8
// with a NUL, with the length rules of op_shell_param_group. An unknown
// `index` returns 0 and writes an empty string.
size_t op_shell_param_aax_id(uint32_t index, char* buf, size_t cap);
// A pinned Audio Unit code (OP_AU_CODE_*) as a four-character code, first
// character in the highest byte ('ExGn' is 0x4578476E); 0 when the plugin pins
// none or `which` is unknown. The codes reach a host through the bundle's
// Info.plist, so native/CMakeLists.txt asks at configure time (au/kind_probe.c).
uint32_t op_shell_au_code(uint32_t which);
// ---- end of ABI 8 -----------------------------------------------------------

// ---- ABI 9: the instance's own parameter table, and its largest latency -------
// A plugin may rename its parameters at run time (new names, units or value
// text; never new ids, ranges or order) and raise OP_CHANGE_PARAM_INFO. The
// calls of ABI 1 and 3 (op_shell_param, op_shell_param_format,
// op_shell_param_parse) take no instance, so they keep answering from the
// plugin type's first table. These answer from the table the instance's plugin
// returned last: the one a host should show after OP_CHANGE_PARAM_INFO, which
// op_shell_take_changes reports only once that table has been read. An
// `instance` that is NULL or not a live instance of this library (a pointer
// from another process, a destroyed one) answers from the first table, as the
// calls without an instance do. Main thread; the text calls allocate.
//
// op_shell_param with the instance's name and unit; the other fields (ranges,
// default, steps, flags, id) are always the first table's.
uint32_t op_shell_instance_param(const void* instance, uint32_t index, OpParamDesc* out);
// op_shell_param_format and op_shell_param_parse with the instance's text.
size_t op_shell_instance_param_format(const void* instance, uint32_t index, double plain, char* buf, size_t cap);
int op_shell_instance_param_parse(const void* instance, uint32_t index, const char* text, double* out_plain);
// The largest latency, in samples, the instance may report until it is next
// prepared (op_shell_create, op_shell_set_layout): the plugin's own
// Plugin::max_latency, or op_shell_latency if larger. A shell sizes its bypass
// delay for it off the audio thread. 0 for a NULL instance. Any thread; never
// blocks, never allocates.
uint32_t op_shell_max_latency(const void* instance);
// The latency as of the last block, like op_shell_latency, but not counted as
// the host's read: a latency read here is still reported by
// op_shell_take_changes. For the audio thread (a bypass delay that follows the
// latency). 0 for a NULL instance. Any thread; never blocks, never allocates.
uint32_t op_shell_latency_now(const void* instance);
// ---- end of ABI 9 -----------------------------------------------------------

// ---- ABI 11: ARA document model, instance binding and archive ---------------
// What native/ara (the ARA glue of the VST3, Audio Unit and CLAP entries, built
// with -DOP_ARA_SDK) tells the plugin's library about an ARA host's document:
// its audio sources and playback regions, which regions each instance plays,
// edits or has selected, and the plugin's own data in the ARA archive. The
// library keeps the model (openplugin_core::ara) and hands each instance its
// view of it (Plugin::set_ara). Every library exports these; a build without
// ARA never calls them. Called on the host's ARA model thread (its main thread),
// never on the audio thread. Keys are the glue's: unique in the process while it
// runs, never stored. Unknown `what` values, NULL or short structs and keys the
// library does not know are ignored. docs/SHELL.md (ABI 11) and docs/ARA.md.
enum {
    OP_ARA_DOCUMENT_OPEN = 1,        // op_ara_document: made (with its OpAraHost)
    OP_ARA_DOCUMENT_CLOSE = 2,       //   destroyed (willDestroyDocument)
    OP_ARA_EDIT_BEGIN = 3,           //   beginEditing
    OP_ARA_EDIT_END = 4,             //   endEditing
    OP_ARA_SET = 1,                  // op_ara_source / op_ara_region: added, or properties changed
    OP_ARA_REMOVE = 2,               //   removed
    OP_ARA_SAMPLES = 3,              // op_ara_source: samples readable again (maybe changed) or not
    OP_ARA_SOURCE_READABLE = 1,      // OpAraSource.flags: sample access is enabled
    OP_ARA_SOURCE_DEACTIVATED = 2,   //   deactivated for the undo history
    OP_ARA_REGION_TIME_STRETCH = 1,  // OpAraRegion.flags: kARAPlaybackTransformationTimestretch
    OP_ARA_REGION_STRETCH_FOLLOWS_TEMPO = 2, // ...TimestretchReflectingTempo
    OP_ARA_REGION_FADE_AT_HEAD = 4,  // ...ContentBasedFadeAtHead
    OP_ARA_REGION_FADE_AT_TAIL = 8,  // ...ContentBasedFadeAtTail
    OP_ARA_ROLE_PLAYBACK = 1,        // op_ara_link_assign: kARAPlaybackRendererRole
    OP_ARA_ROLE_EDITOR = 2,          //   kARAEditorRendererRole (regions and sequences)
    OP_ARA_ROLE_VIEW = 4,            //   kARAEditorViewRole: the host's selection
    OP_ARA_ARCHIVE_DOCUMENT = 1,     // op_ara_archive_*: the document data too
    OP_ARA_MAX_ARCHIVE = 0x40000000  // the largest archive the library writes or reads, in bytes
};
// What the glue does for one document. `context` and both functions stay valid
// until OP_ARA_DOCUMENT_CLOSE.
typedef struct OpAraHost {
    uint32_t struct_size;            // sizeof(OpAraHost)
    uint32_t reserved;
    void* context;
    // Copies `frames` samples of channels 0..channels-1 of `source` from `start`
    // into out[channel]. 1, or 0 (unknown source, out of range, not readable, or
    // not called on the ARA model thread).
    uint32_t (*read)(void* context, uint64_t source, int64_t start, int64_t frames, uint32_t channels, float* const* out);
    // The plugin's archive data changed: notifyDocumentDataChanged.
    void (*data_changed)(void* context);
} OpAraHost;
typedef struct OpAraSource {
    uint32_t struct_size;            // sizeof(OpAraSource)
    uint32_t flags;                  // OP_ARA_SOURCE_*
    uint64_t key;
    const char* persistent_id;       // NUL-terminated UTF-8, valid during the call
    const char* name;                // or NULL
    double sample_rate;
    int64_t sample_count;
    uint32_t channels;
    uint32_t reserved;
} OpAraSource;
typedef struct OpAraRegion {
    uint32_t struct_size;            // sizeof(OpAraRegion)
    uint32_t flags;                  // OP_ARA_REGION_*
    uint64_t key;
    uint64_t source;                 // OpAraSource.key
    uint64_t sequence;               // its region sequence (track lane), 0 for none
    double start_in_song;            // seconds, playback time
    double duration_in_song;
    double start_in_source;          // seconds, modification (source) time
    double duration_in_source;
    const char* name;                // or NULL; valid during the call
} OpAraRegion;
void op_ara_document(uint64_t document, uint32_t what, const OpAraHost* host);
void op_ara_source(uint64_t document, uint32_t what, const OpAraSource* source);
void op_ara_region(uint64_t document, uint32_t what, const OpAraRegion* region);
// One link per bound instance: made when the host binds the instance, freed
// when the instance goes. The plugin's own clones outlive op_ara_link_free.
// 0 is never a link.
uint64_t op_ara_link_new(void);
void op_ara_link_free(uint64_t link);
void op_ara_link_bind(uint64_t link, uint64_t document, uint32_t known_roles, uint32_t assigned_roles);
// The regions of `role` for the link's instance are now these (and, for
// OP_ARA_ROLE_EDITOR, every region on these sequences). Either array may be NULL
// when its count is 0.
void op_ara_link_assign(uint64_t link, uint32_t role, const uint64_t* regions, size_t region_count, const uint64_t* sequences, size_t sequence_count);
// Hands the link to the engine's plugin (Plugin::set_ara), taking the plugin
// between blocks like op_shell_set_track_info. Call it for every engine of a
// bound instance. 1 when delivered; 0 for a NULL instance, a link that is not
// live, or when it gave up. Message thread.
uint32_t op_shell_set_ara_link(void* instance, uint64_t link);
// The archive: the plugin's data, in the SDK's container (docs/ARA.md).
// store: writes the archive for storeObjectsToArchive through `write` (called
// at most once) for `sources` (the filter's audio sources) and, with
// OP_ARA_ARCHIVE_DOCUMENT, the document's section (empty when the plugin keeps
// no document data). Nothing to store writes nothing, which is an empty archive.
// 1, or 0 when it failed (unknown document, too large, write failed).
// restore: for restoreObjectsFromArchive (the whole archive in `data`, `size` 0
// for an empty one): each archived source goes onto the source `map` returns for
// its persistent ID (0 skips it); with OP_ARA_ARCHIVE_DOCUMENT the document data
// becomes the archive's document section, and an archive without that section
// (stored without the document data) leaves it as it is. 1, or 0 with nothing
// restored when the archive is damaged, truncated or from a newer SDK.
typedef uint32_t (*OpAraWrite)(void* context, const uint8_t* data, size_t size);
typedef uint64_t (*OpAraMap)(void* context, const char* archived_persistent_id);
uint32_t op_ara_archive_store(uint64_t document, uint32_t flags, const uint64_t* sources, size_t count, OpAraWrite write, void* context);
uint32_t op_ara_archive_restore(uint64_t document, uint32_t flags, const uint8_t* data, size_t size, OpAraMap map, void* context);
// ---- end of ABI 11 ----------------------------------------------------------

// ---- ABI 12: session data -----------------------------------------------------
// A few bytes a plugin keeps with the host's session beside its parameters (Plugin::
// set_session_data; docs/SHELL.md, "Session data"). The library holds them; a shell makes one
// holder per plugin instance, attaches it to every engine it makes for that instance before the
// engine's first block, and frees it with the instance. A parameters-only plugin's saved state
// (op_shell_save_state) then carries the data, and op_shell_load_state loads it, without taking
// the plugin. Message thread, all of them.
void* op_shell_session_data_new(void);
// NULL is ignored. Engines the data was attached to keep their own share.
void op_shell_session_data_free(void* data);
// The engine's plugin gets the data, and the engine saves and loads it with its state. 1 when the
// plugin was given it; 0 for a NULL argument or a plugin that panicked.
uint32_t op_shell_session_data_attach(void* instance, const void* data);
// A saved state carrying the data held now, for the save of an instance without an engine: `blob`
// is a state op_shell_save_state wrote (kept from the last engine, or loaded). A plugin with a
// chunk, or bytes that are not such a state, are copied unchanged. Returns like
// op_shell_save_state (OP_STATE_OK with the length in *needed, OP_STATE_TOO_SMALL with the length
// needed, 0 for a NULL argument); a NULL `out` with capacity 0 is the size query.
uint32_t op_shell_session_data_compose(const void* data, const uint8_t* blob, uint32_t length, uint8_t* out, uint32_t capacity, uint32_t* needed);
// 1 when the plugin set new data since the last call: tell the host its state changed.
uint32_t op_shell_session_data_take_changed(const void* data);
// ---- end of ABI 12 ----------------------------------------------------------

// ---- ABI 13: one prepare, with the state and the values -------------------------
// op_shell_create prepares the plugin at once, on its default values, and op_shell_set_layout
// prepares it again. A shell that already holds what the engine starts with (the host's layout,
// state, values and mode) makes it with op_shell_create_unprepared, calls op_shell_set_layout,
// op_shell_load_state, op_shell_set_normalized and op_shell_set_offline as needed, and then
// op_shell_prepare. The plugin is prepared once, with all of that in place, as in CLAP, gets its
// own state again (a plugin may take its latency only from a load that finds it prepared), and
// op_shell_latency is the latency of those values. Message thread, both of them.
//
// The arguments and failures of op_shell_create. Until op_shell_prepare the calls that make a
// block return 0, op_shell_set_layout only selects, and op_shell_reset must not be called.
void* op_shell_create_unprepared(double sample_rate, uint32_t max_block, uint32_t channels);
// 1 when the engine is prepared (a prepared one stays as it is); 0 for a NULL instance, a plugin
// that panicked, or a state call on another thread that did not end within 2 seconds.
uint32_t op_shell_prepare(void* instance);
// ---- end of ABI 13 ----------------------------------------------------------

// ---- ABI 14: factory presets ------------------------------------------------
// The plugin's factory presets (Plugin::preset_count, preset_name, preset_values).
// A plugin with no presets answers op_shell_preset_count() == 0 and shows no list.
// Indexes in the list are 0 .. op_shell_preset_count()-1. A preset whose values
// are None (missing) is not listed; choosing a preset whose value count differs
// from the parameter count is refused.
// Number of factory presets. No instance; message thread (it builds a plugin to
// ask it on the first call; does not allocate after that).
uint32_t op_shell_preset_count(void);
// Preset name as UTF-8 plus a NUL, with the length rules of op_shell_param_group:
// returns the whole byte length, a cut falls on a UTF-8 boundary, `buf` NULL with
// `cap` 0 asks for the length, an unknown index returns 0 and writes an empty
// string. No instance; message thread (it builds a plugin to ask it on the first call).
size_t op_shell_preset_name(uint32_t index, char* buf, size_t cap);
// Sets every parameter to preset `index`'s plain values, as HostSession::apply_preset
// does: a NaN value becomes the parameter's default, out-of-range values are
// clamped to the range and steps. Message thread, safe while audio runs: it only
// writes the parameter plane (no plugin gate, so no block is passed dry for it),
// serialises preset writers on message threads (never the audio
// thread) and stores inside a versioned window, so the audio thread never
// locks or allocates and pulls the whole preset together. Returns 1, or 0 with nothing changed for a NULL instance or an
// unknown index (negative values arrive as large uint32_t and are refused). Does
// not add any field to the saved state: a session saves the parameter values as today.
uint32_t op_shell_apply_preset(void* instance, uint32_t index);
// The preset last applied with op_shell_apply_preset on this instance (as an int,
// -1 when none has been), or -1 for a NULL instance. Storing a parameter afterwards
// does not clear it. Any thread; never blocks, never allocates.
int32_t op_shell_preset_index(const void* instance);
// ---- end of ABI 14 ----------------------------------------------------------
// ---- ABI 15: another prepare before the first block --------------------------
// For a host that hands the state over after the engine was made, as Pro Tools does. Prepares a
// prepared engine once more, on the state, the values and the mode it holds now, and then gives
// the plugin its own state again, as op_shell_prepare does. The instance stays the same, so a view
// or a session data object keeps it. Afterwards op_shell_reset, and op_shell_latency and
// op_shell_max_latency are those of the new values.
// 1 when it did. 0, with nothing changed, for a NULL instance, an engine that was never prepared,
// or a state call on another thread that did not end within 2 seconds. 0 for a plugin that
// panicked: that engine is no longer prepared and makes no block (op_shell_process_events is 0).
// Allocates and may take long: message thread, never the audio thread, and not while a block runs.
uint32_t op_shell_prepare_again(void* instance);
// ---- end of ABI 15 ----------------------------------------------------------

// ---- ABI 15: an ARA source at another sample rate ---------------------------
// (14 is the factory programs.) One channel of an ARA audio source, `frames` samples at
// `from_rate`, resampled for playback at `to_rate` (docs/ARA.md): out[i] is the source at
// position i * from_rate / to_rate, no delay. Returns the samples written, at most `capacity`;
// with a NULL `out` the length of the whole result, ceil(frames * to_rate / from_rate). 0 for a
// NULL input, a rate that is not finite and positive, from_rate / to_rate outside 1/64..16, or
// more than 2^40 frames.
// Allocates on its first call: the ARA model thread, never the audio thread.
uint64_t op_shell_ara_resample(const float* input, uint64_t frames, double from_rate, double to_rate, float* out, uint64_t capacity);
// ---- end of ABI 15 ----------------------------------------------------------

// ---- ABI 15: loop, timecode, host time, edit origin -------------------------
// What OpTransport has no room for (it carries no size). A value whose OP_EXTRA_
// flag is clear is absent, and the plugin reads it as None.
enum {
    OP_EXTRA_LOOP = 1,         // loop_start, loop_end: the host is looping this range
    OP_EXTRA_TIMECODE = 2,     // timecode_base, timecode_flags
    OP_EXTRA_HOST_TIME = 4,    // host_time_ns
    OP_EXTRA_EDIT_ORIGIN = 8,  // edit_origin
    OP_TIMECODE_DROP = 1,      // drop-frame counting
    OP_TIMECODE_PULL_DOWN = 2  // the real rate is timecode_base / 1.001
};
typedef struct OpTransportExtras {
    uint32_t struct_size;     // sizeof(OpTransportExtras)
    uint32_t flags;           // OP_EXTRA_*
    double loop_start;        // quarter notes
    double loop_end;          // quarter notes, above loop_start
    uint32_t timecode_base;   // nominal frames per second (24, 25, 30, 60, ...): 29.97 drop is 30 with both flags
    uint32_t timecode_flags;  // OP_TIMECODE_*
    uint64_t host_time_ns;    // the host's clock at the block's first sample, nanoseconds
    double edit_origin;       // where the song starts in timecode, seconds
} OpTransportExtras;
// Audio thread, before op_shell_process_events (or its _f64 form); no lock, no
// allocation. The values belong to the next such call on this instance only: it hands
// them to the plugin with its OpTransport and forgets them, whether the block ran,
// was refused, was passed dry or had a NULL transport (which keeps the plugin's
// previous transport, these values included). A block not preceded by this call
// has none of the four. A loop that is not finite or not longer than zero, a
// timecode_base of 0 and an edit_origin that is not finite are absent. Returns 1,
// or 0 with nothing pending for a NULL instance, NULL `extras` or a struct_size
// below sizeof(OpTransportExtras).
uint32_t op_shell_set_transport_extras(void* instance, const OpTransportExtras* extras);
// ---- end of ABI 15 ----------------------------------------------------------

// ---- ABI 15: 64-bit audio ---------------------------------------------------
// 1 when the plugin processes doubles itself (Plugin::supports_f64), else 0. A
// shell offers its host 64-bit buffers only for 1. No instance; message thread
// (it builds a plugin to ask it).
uint32_t op_shell_supports_f64(void);
// OpProcess with doubles: the same fields in the same places.
typedef struct OpProcess64 {
    uint32_t struct_size;            // sizeof(OpProcess64)
    uint32_t frames;
    const double* const* inputs;
    uint32_t input_channels;
    uint32_t output_channels;
    double* const* outputs;
    const double* const* sidechain;
    uint32_t sidechain_channels;
    uint32_t event_count;
    const OpEvent* events;
    const OpTransport* transport;
} OpProcess64;
// op_shell_process_events on doubles, with every rule of that call. A plugin
// with op_shell_supports_f64() == 1 gets the samples in process_buses_f64 and
// they never pass through float; for any other plugin they are converted to
// float and back. Audio thread. No allocation.
uint32_t op_shell_process_events_f64(void* instance, const OpProcess64* args);
// ---- end of ABI 15 ----------------------------------------------------------

// ---- ABI 15: long MIDI -------------------------------------------------------
// A long message is one whole SysEx: 0xF0, data bytes below 0x80, 0xF7, at most
// OP_MIDI_LONG_MAX bytes with both ends counted. Every SysEx goes this way, also
// one of two or three bytes; OP_EVENT_MIDI never carries one. One block holds
// at most OP_MIDI_LONG_BLOCK_BYTES and OP_MIDI_LONG_BLOCK_MESSAGES in each
// direction. What does not fit is refused whole, never cut. No allocation.
enum {
    OP_EVENT_MIDI_LONG = 9,  // `index`: the handle op_shell_midi_long_in returned
    OP_MIDI_LONG_MAX = 8192,
    OP_MIDI_LONG_BLOCK_BYTES = 16384,
    OP_MIDI_LONG_BLOCK_MESSAGES = 64
};
#define OP_MIDI_LONG_REFUSED 0xFFFFFFFFu
// In: copies `size` bytes and returns a handle, or OP_MIDI_LONG_REFUSED with
// nothing kept (NULL, not a whole SysEx, over the cap, the block's storage
// full). Audio thread, before the op_shell_process_events call whose event list
// names the handle in an OP_EVENT_MIDI_LONG at the message's offset: the place
// in that list gives the order among events of one offset. `bytes` may be freed
// when the call returns. Handles end with the next block that runs; a block
// skipped by a state call keeps its messages for the block after it.
// Plugin::midi_long gets the message, also when the plugin asked for MPE.
uint32_t op_shell_midi_long_in(void* instance, const uint8_t* bytes, uint32_t size);
// Out: long message `index` (0, 1, ...) of the last block, after
// op_shell_process_events, on the same thread: its bytes, with the block offset
// in `*offset` and the length in `*size`. NULL past the last one, for a NULL
// argument, and during a state call. The bytes stay valid until the next
// op_shell_process_events. Offsets rise with the index. A message the plugin
// gave that was refused counts in op_shell_midi_dropped.
const uint8_t* op_shell_midi_long_out(void* instance, uint32_t index, uint32_t* offset, uint32_t* size);
// ---- end of ABI 15 ----------------------------------------------------------

// ---- ABI 15: several further buses -------------------------------------------
// A plugin with a bus list (Plugin::bus_list) has, besides the main input and
// output of its layouts, the further inputs (sidechains, aux inputs) and further
// outputs (aux outputs) of that list, the same for every layout. Its layouts
// report no sidechain. The queries need no instance and allocate (main thread).
// A shell offers the host these buses and no others, and refuses a plugin whose
// list its format cannot express (docs/SHELL.md, Several buses).
enum { OP_AUX_ROLE_SIDECHAIN = 1, OP_AUX_ROLE_AUX = 2 };
typedef struct OpAuxBus {
    OpBus bus;
    uint32_t role;   // OP_AUX_ROLE_*; an output is always OP_AUX_ROLE_AUX
    char name[64];   // UTF-8, NUL-terminated
} OpAuxBus;
// 1 when the plugin has a bus list, also an empty one; 0 for a plugin without.
uint32_t op_shell_has_bus_list(void);
// How many further inputs (input != 0) or further outputs the list has. Buses
// past 64 channels in total on one side are left out.
uint32_t op_shell_aux_bus_count(uint32_t input);
// Fills *out with further bus `index`; 0 for NULL or an index past the count.
uint32_t op_shell_aux_bus(uint32_t input, uint32_t index, OpAuxBus* out);
// The channels of every further bus, one after the other in list order. A NULL
// channel pointer is a bus the host switched off: an input reads as silence, an
// output is not written. Outputs the plugin does not write come back silent.
typedef struct OpAux {
    uint32_t struct_size;            // sizeof(OpAux)
    uint32_t input_channels;         // must be the total of the listed inputs
    const float* const* inputs;
    uint32_t output_channels;        // must be the total of the listed outputs
    float* const* outputs;
} OpAux;
// op_shell_process_events with the further buses; args->sidechain is not read.
// Returns 0 with nothing touched, besides the cases of op_shell_process_events,
// for a plugin without a list or channel counts that are not the list's totals.
// Every input is read before an output is written. Audio thread.
uint32_t op_shell_process_aux(void* instance, const OpProcess* args, const OpAux* aux);
// ---- end of ABI 15 ----------------------------------------------------------

#if OP_HAS_TAIL
// Optional, with -DOP_TAIL=ON: how long the output rings after the input
// stops, in seconds. Infinity means it never ends. Safe to call from any
// thread while the instance exists.
double op_shell_tail_seconds(void* instance);
#endif

#if OP_HAS_ARA
// The three hooks below are the plugin's own exports (not export_shell!'s), required with
// -DOP_ARA_SDK. A plugin that reads ARA through Plugin::set_ara (ABI 11) defines them with
// openplugin_targets::export_ara!(url); a plugin written before ABI 11 keeps its own.
//
// Required with -DOP_ARA_SDK=<ARA SDK>: an ARA host gave the plugin a whole audio source
// (a clip's file). `id` is the source's persistent ID (stable across sessions), `data` holds
// `channels` pointers to `frames` samples each, at `sample_rate`. Called on the host's main
// thread when the host enables sample access and again when the samples change; the plugin
// analyses it and keeps the result by `id` (no instance: a document is shared by them).
// The data is valid only during the call.
void op_ara_analyze(const char* id, uint32_t channels, uint64_t frames, double sample_rate, const float* const* data);
// Required with -DOP_ARA_SDK too: the plugin's web page for the ARA factory (ARA requires one),
// a NUL-terminated string that lives as long as the module.
const char* op_ara_url(void);
// Required with -DOP_ARA_SDK too: the clips the user selected in the host (the audio sources of
// the selected playback regions and region sequences), by persistent ID; `count` may be 0 (the
// selection was cleared). Main thread; the strings are valid only during the call.
void op_ara_select(const char* const* ids, uint32_t count);
#endif
#ifdef __cplusplus
}
#endif
