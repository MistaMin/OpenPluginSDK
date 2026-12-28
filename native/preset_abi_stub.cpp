// SPDX-License-Identifier: MIT
// C++ stand-in for a Rust plugin library with factory presets and a settable
// reported shell ABI, for the native preset and ABI compatibility proofs (test
// code only, linked into test bundles and never shipped).
//
// Two parameters, Level and Mix, both linear 0..1 (plain == normalized). Two
// presets: "One" (0.25, 0.75) and "Two" (0.8, 0.1), so a mixture of two presets
// is distinguishable from either one. Group paths are empty (no groups).
// Exports op_stub_* hooks (read through the bundle, never linked directly):
//   op_stub_set_abi(abi)         reported by op_shell_abi_version and OpShellInfo.abi
//   op_stub_preset_calls()       calls to the four op_shell_preset_* functions so far
//   op_stub_reset_preset_calls() resets that counter
//   op_stub_create_calls()       calls to op_shell_create so far
//   op_stub_reset_create_calls() resets that counter
//   op_stub_f64_calls()          calls to the two ABI 15 functions (op_shell_supports_f64, _process_events_f64) so far
//   op_stub_reset_f64_calls()    resets that counter
#include "op_shell.h"
#include <atomic>
#include <cmath>
#include <cstring>
#include <initializer_list>
#include <new>

#define OP_STUB_OWN_PRESETS 1
#define OP_STUB_OWN_ABI10 1
#define OP_STUB_OWN_EXTRAS 1
#define OP_STUB_OWN_F64 1
#include "vst3/stub_text.h"
#include "vst3/stub_session.h"

namespace {
constexpr uint32_t kPresetCount = 2;
constexpr float kPresetValues[kPresetCount][2] = {{0.25f, 0.75f}, {0.8f, 0.1f}};
const char* const kPresetNames[kPresetCount] = {"One", "Two"};

struct Engine {
    std::atomic<float> values[2];
    std::atomic<int32_t> preset{-1};
    Engine() {
        values[0].store(1.0f, std::memory_order_relaxed);
        values[1].store(0.5f, std::memory_order_relaxed);
    }
};

std::atomic<uint32_t> gAbi{OP_SHELL_ABI};
std::atomic<uint32_t> gPresetCalls{0};
std::atomic<uint32_t> gCreateCalls{0};
std::atomic<uint32_t> gExtrasCalls{0};
std::atomic<uint32_t> gF64Calls{0};

void put_text(char* dst, size_t size, const char* src) {
    if (!dst || size == 0) return;
    std::strncpy(dst, src, size - 1);
    dst[size - 1] = '\0';
}

float clamp01(float v) { return v < 0.0f ? 0.0f : (v > 1.0f ? 1.0f : v); }
}

extern "C" {

__attribute__((visibility("default"))) void op_stub_set_abi(uint32_t abi) { gAbi.store(abi, std::memory_order_relaxed); }
__attribute__((visibility("default"))) uint32_t op_stub_preset_calls(void) { return gPresetCalls.load(std::memory_order_relaxed); }
__attribute__((visibility("default"))) void op_stub_reset_preset_calls(void) {
    gPresetCalls.store(0, std::memory_order_relaxed);
    gExtrasCalls.store(0, std::memory_order_relaxed);
}
// Calls to ABI 15's op_shell_set_transport_extras so far; op_stub_reset_preset_calls resets it too.
__attribute__((visibility("default"))) uint32_t op_stub_extras_calls(void) { return gExtrasCalls.load(std::memory_order_relaxed); }
__attribute__((visibility("default"))) uint32_t op_stub_create_calls(void) { return gCreateCalls.load(std::memory_order_relaxed); }
__attribute__((visibility("default"))) void op_stub_reset_create_calls(void) { gCreateCalls.store(0, std::memory_order_relaxed); }

__attribute__((visibility("default"))) uint32_t op_stub_f64_calls(void) { return gF64Calls.load(std::memory_order_relaxed); }
__attribute__((visibility("default"))) void op_stub_reset_f64_calls(void) { gF64Calls.store(0, std::memory_order_relaxed); }
// ABI 15: the stand-in says it takes doubles, so a shell that asked a library below 15 would show it.
uint32_t op_shell_supports_f64(void) {
    ++gF64Calls;
    return 1;
}
uint32_t op_shell_process_events_f64(void*, const OpProcess64*) {
    ++gF64Calls;
    return 0;
}

uint32_t op_shell_abi_version(void) { return gAbi.load(std::memory_order_relaxed); }

uint32_t op_shell_info(OpShellInfo* out) {
    if (!out) return 0;
    std::memset(out, 0, sizeof(*out));
    out->abi = gAbi.load(std::memory_order_relaxed);
    out->param_count = 2;
    for (int i = 0; i < 16; ++i) {
        out->processor_cid[i] = static_cast<uint8_t>(0x31 + i);
        out->controller_cid[i] = static_cast<uint8_t>(0xB1 + i);
    }
    out->manufacturer_id = 0x50727374;
    out->product_id = 0x50724162;
    out->plugin_id_mono = 0x5072414D;
    out->plugin_id_stereo = 0x50724153;
    put_text(out->name, sizeof(out->name), "Preset ABI Stub");
    put_text(out->vendor, sizeof(out->vendor), "OpenPlugin proofs");
    put_text(out->version, sizeof(out->version), "1.0.0");
    put_text(out->category, sizeof(out->category), "Fx|Tools");
    put_text(out->id, sizeof(out->id), "proof.preset-abi-stub");
    return 1;
}

uint32_t op_shell_param(uint32_t index, OpParamDesc* out) {
    if (index > 1 || !out) return 0;
    std::memset(out, 0, sizeof(*out));
    out->min = 0.0;
    out->max = 1.0;
    out->default_plain = index == 0 ? 1.0 : 0.5;
    out->default_normalized = out->default_plain;
    out->steps = 0;
    out->flags = OP_PARAM_AUTOMATABLE;
    put_text(out->name, sizeof(out->name), index == 0 ? "Level" : "Mix");
    put_text(out->unit, sizeof(out->unit), "");
    put_text(out->id, sizeof(out->id), index == 0 ? "level" : "mix");
    return 1;
}

double op_shell_to_plain(uint32_t index, double normalized) { return index < 2 ? normalized : 0.0; }
double op_shell_to_normalized(uint32_t index, double plain) { return index < 2 ? plain : 0.0; }

void* op_shell_create(double rate, uint32_t, uint32_t channels) {
    ++gCreateCalls;
    if (channels != 1 && channels != 2) return nullptr;
    if (!(rate >= 1000.0 && rate <= 768000.0)) return nullptr;
    return new (std::nothrow) Engine();
}
void* op_shell_create_unprepared(double rate, uint32_t max_block, uint32_t channels) { return op_shell_create(rate, max_block, channels); }
uint32_t op_shell_prepare(void* instance) { return instance ? 1u : 0u; }
void op_shell_destroy(void* instance) { delete static_cast<Engine*>(instance); }
void op_shell_reset(void*) {}
uint32_t op_shell_latency(void*) { return 0; }

uint32_t op_shell_set_plain(void* instance, uint32_t index, float plain) {
    if (!instance || index > 1 || !std::isfinite(plain)) return 0;
    static_cast<Engine*>(instance)->values[index].store(clamp01(plain), std::memory_order_relaxed);
    return 1;
}
float op_shell_get_plain(void* instance, uint32_t index) {
    if (!instance || index > 1) return 0.0f;
    return static_cast<Engine*>(instance)->values[index].load(std::memory_order_relaxed);
}
uint32_t op_shell_set_normalized(void* instance, uint32_t index, float normalized) { return op_shell_set_plain(instance, index, normalized); }
float op_shell_get_normalized(void* instance, uint32_t index) { return op_shell_get_plain(instance, index); }

uint32_t op_shell_process(void* instance, const float* in_left, const float* in_right, float* out_left, float* out_right, uint32_t frames) {
    if (!instance || !in_left || !out_left) return 0;
    Engine* engine = static_cast<Engine*>(instance);
    const float level = engine->values[0].load(std::memory_order_relaxed);
    const float mix = engine->values[1].load(std::memory_order_relaxed);
    const float gain = level * (1.0f - 0.5f * mix);
    for (uint32_t i = 0; i < frames; ++i) out_left[i] = in_left[i] * gain;
    if (in_right && out_right) {
        for (uint32_t i = 0; i < frames; ++i) out_right[i] = in_right[i] * gain;
    }
    return 1;
}

uint32_t op_shell_set_transport_extras(void* instance, const OpTransportExtras* extras) {
    gExtrasCalls.fetch_add(1, std::memory_order_relaxed);
    return instance && extras ? 1 : 0;
}
uint32_t op_shell_process_events(void* instance, const OpProcess* args) {
    if (!instance || !args || args->struct_size < sizeof(OpProcess)) return 0;
    if (args->frames == 0) return 1;
    if (!args->outputs || args->output_channels < 1) return 0;
    uint32_t pos = 0;
    while (pos < args->frames) {
        uint32_t next = args->frames;
        for (uint32_t i = 0; i < args->event_count; ++i) {
            const OpEvent& e = args->events[i];
            if (e.kind != OP_EVENT_PARAM_NORMALIZED && e.kind != OP_EVENT_PARAM_PLAIN) continue;
            if (e.offset < pos || e.offset >= args->frames) continue;
            if (e.offset <= pos) {
                if (e.kind == OP_EVENT_PARAM_NORMALIZED) op_shell_set_normalized(instance, e.index, e.value);
                else op_shell_set_plain(instance, e.index, e.value);
            } else if (e.offset < next) {
                next = e.offset;
            }
        }
        const bool stereo = args->output_channels > 1;
        const float* inL = args->input_channels > 0 && args->inputs ? args->inputs[0] : nullptr;
        const float* inR = args->input_channels > 1 && args->inputs ? args->inputs[1] : nullptr;
        float* outL = args->outputs[0];
        float* outR = stereo ? args->outputs[1] : nullptr;
        const float* srcL = inL ? inL + pos : nullptr;
        const float* srcR = inR ? inR + pos : nullptr;
        if (srcL) {
            if (!op_shell_process(instance, srcL, stereo ? srcR : nullptr, outL + pos, outR ? outR + pos : nullptr, next - pos)) return 0;
        } else {
            std::memset(outL + pos, 0, (next - pos) * sizeof(float));
            if (outR) std::memset(outR + pos, 0, (next - pos) * sizeof(float));
        }
        pos = next;
    }
    return 1;
}

uint32_t op_shell_midi_out(void*, OpMidiEvent*, uint32_t) { return 0; }
uint32_t op_shell_midi_dropped(const void*) { return 0; }
uint32_t op_shell_midi_long_in(void*, const uint8_t*, uint32_t) { return OP_MIDI_LONG_REFUSED; }
const uint8_t* op_shell_midi_long_out(void*, uint32_t, uint32_t*, uint32_t*) { return nullptr; }

uint32_t op_shell_save_state(void* instance, uint8_t* out, uint32_t capacity, uint32_t* needed) {
    if (!instance || (!out && capacity > 0)) return OP_STATE_FAILED;
    const uint32_t size = 8;
    if (needed) *needed = size;
    if (!out || capacity < size) return OP_STATE_TOO_SMALL;
    const float v0 = op_shell_get_plain(instance, 0);
    const float v1 = op_shell_get_plain(instance, 1);
    std::memcpy(out, &v0, 4);
    std::memcpy(out + 4, &v1, 4);
    return OP_STATE_OK;
}
uint32_t op_shell_load_state(void* instance, const uint8_t* data, uint32_t length) {
    if (!instance || !data || length != 8) return 0;
    float v0 = 0.0f, v1 = 0.0f;
    std::memcpy(&v0, data, 4);
    std::memcpy(&v1, data + 4, 4);
    if (!std::isfinite(v0) || !std::isfinite(v1) || v0 < 0.0f || v0 > 1.0f || v1 < 0.0f || v1 > 1.0f) return 0;
    op_shell_set_plain(instance, 0, v0);
    op_shell_set_plain(instance, 1, v1);
    static_cast<Engine*>(instance)->preset.store(-1, std::memory_order_relaxed);
    return 1;
}

// Foreign state stand-in (ABI 10): kinds OP_FOREIGN_VST3_COMPONENT and OP_FOREIGN_VST3_CONTROLLER
// read a 16-byte record: "PFST", uint32 kind (matching the offered kind), float v0, float v1 in 0..1.
// Anything else (including shell states and the 8-byte state blob above) is refused unchanged.
uint32_t op_shell_load_foreign_state(void* instance, uint32_t kind, const uint8_t* data, uint32_t length) {
    if (!instance || !data || length != 16 || std::memcmp(data, "PFST", 4) != 0) return 0;
    if (kind != OP_FOREIGN_VST3_COMPONENT && kind != OP_FOREIGN_VST3_CONTROLLER) return 0;
    uint32_t recordKind = 0;
    float v0 = 0.0f, v1 = 0.0f;
    std::memcpy(&recordKind, data + 4, 4);
    std::memcpy(&v0, data + 8, 4);
    std::memcpy(&v1, data + 12, 4);
    if (recordKind != kind || !std::isfinite(v0) || !std::isfinite(v1) || v0 < 0.0f || v0 > 1.0f || v1 < 0.0f || v1 > 1.0f) return 0;
    op_shell_set_plain(instance, 0, v0);
    op_shell_set_plain(instance, 1, v1);
    static_cast<Engine*>(instance)->preset.store(-1, std::memory_order_relaxed);
    return 1;
}

uint32_t op_shell_foreign_kinds(void) {
    return (1u << (OP_FOREIGN_VST3_COMPONENT - 1)) | (1u << (OP_FOREIGN_VST3_CONTROLLER - 1));
}

uint32_t op_shell_preset_count(void) {
    ++gPresetCalls;
    return kPresetCount;
}
size_t op_shell_preset_name(uint32_t index, char* buf, size_t cap) {
    ++gPresetCalls;
    const char* name = index < kPresetCount ? kPresetNames[index] : "";
    const size_t length = std::strlen(name);
    if (buf && cap > 0) {
        const size_t count = length < cap - 1 ? length : cap - 1;
        std::memcpy(buf, name, count);
        buf[count] = '\0';
    }
    return length;
}
uint32_t op_shell_apply_preset(void* instance, uint32_t index) {
    ++gPresetCalls;
    if (!instance || index >= kPresetCount) return 0;
    op_shell_set_plain(instance, 0, kPresetValues[index][0]);
    op_shell_set_plain(instance, 1, kPresetValues[index][1]);
    static_cast<Engine*>(instance)->preset.store(static_cast<int32_t>(index), std::memory_order_relaxed);
    return 1;
}
int32_t op_shell_preset_index(const void* instance) {
    ++gPresetCalls;
    return instance ? static_cast<Engine*>(const_cast<void*>(instance))->preset.load(std::memory_order_relaxed) : -1;
}

uint32_t op_shell_kind(void) { return OP_KIND_EFFECT; }
uint32_t op_shell_note_ports(void) { return 0; }
uint32_t op_shell_layout_count(void) { return 1; }
uint32_t op_shell_layout(uint32_t index, OpLayout* out) {
    if (index != 0 || !out) return 0;
    std::memset(out, 0, sizeof(*out));
    for (OpBus* bus : {&out->input, &out->output}) {
        bus->kind = OP_BUS_STEREO;
        bus->channels = 2;
        std::memset(bus->roles, OP_ROLE_NONE, sizeof(bus->roles));
        bus->roles[0] = 0;
        bus->roles[1] = 1;
    }
    std::memset(out->sidechain.roles, OP_ROLE_NONE, sizeof(out->sidechain.roles));
    put_text(out->name, sizeof(out->name), "Stereo");
    return 1;
}
uint32_t op_shell_set_layout(void*, uint32_t index) { return index == 0 ? 1u : 0u; }
uint32_t op_shell_layout_selected(void*) { return 0; }
void op_shell_set_offline(void*, uint32_t) {}
uint32_t op_shell_set_track_info(void*, const char*, uint32_t, uint32_t) { return 1; }
uint32_t op_shell_take_changes(void*) { return 0; }
uint32_t op_shell_set_ara_link(void*, uint64_t) { return 0; }
#if OP_HAS_TAIL
double op_shell_tail_seconds(void*) { return 0.0; }
#endif
}
