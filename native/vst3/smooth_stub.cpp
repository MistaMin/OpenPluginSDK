// SPDX-License-Identifier: MIT
// A stand-in plugin ABI for the VST3 render start proof (render_start_host.cpp). Test builds only;
// never shipped. Its level moves towards the value the host set through a one-pole smoother, as a
// plugin that smooths its parameters does: a reset starts the smoother on the value it holds, and
// process moves it a fraction per sample. So a stream whose reset comes before the host's value
// reaches the plugin starts on the old value and glides to the new one. Two factory presets set
// the level too (Quiet, Loud); the proof counts how often the engine is given Loud's level.
#define OP_STUB_OWN_PRESETS 1
#include "op_shell.h"
#include <cstring>
#include <new>

namespace {
// The fraction of the distance to the target covered per sample (about 10 ms at 48 kHz).
constexpr float kSmoothing = 0.002f;
constexpr uint32_t kPresetCount = 2;
constexpr const char* kPresetNames[kPresetCount] = {"Quiet", "Loud"};
constexpr float kPresetLevels[kPresetCount] = {0.25f, 0.8f};
// The times the engine was given Loud's level, over every instance (the proof takes differences).
uint32_t gLoudSets = 0;
struct Stub {
    float target = 0.5f;   // the value the host set
    float current = 0.5f;  // the value the audio uses
    int32_t preset = -1;   // the preset last applied with op_shell_apply_preset
};
void put(char* dst, size_t size, const char* src) {
    std::memset(dst, 0, size);
    std::strncpy(dst, src, size - 1);
}
}

extern "C" {
uint32_t op_shell_info(OpShellInfo* out) {
    if (!out) return 0;
    std::memset(out, 0, sizeof(*out));
    out->abi = OP_SHELL_ABI;
    out->param_count = 1;
    for (int i = 0; i < 16; ++i) {
        out->processor_cid[i] = static_cast<uint8_t>(0x50 + i);
        out->controller_cid[i] = static_cast<uint8_t>(0xD0 + i);
    }
    put(out->name, sizeof(out->name), "Smooth Stub");
    put(out->vendor, sizeof(out->vendor), "OpenPlugin proofs");
    put(out->version, sizeof(out->version), "0.0.0");
    put(out->category, sizeof(out->category), "Fx");
    put(out->id, sizeof(out->id), "proof.smooth-stub");
    return 1;
}
uint32_t op_shell_param(uint32_t index, OpParamDesc* out) {
    if (index != 0 || !out) return 0;
    std::memset(out, 0, sizeof(*out));
    out->min = 0.0;
    out->max = 1.0;
    out->default_plain = 0.5;
    out->default_normalized = 0.5;
    out->flags = OP_PARAM_AUTOMATABLE;
    put(out->name, sizeof(out->name), "Level");
    put(out->id, sizeof(out->id), "level");
    return 1;
}
double op_shell_to_plain(uint32_t, double normalized) { return normalized; }
double op_shell_to_normalized(uint32_t, double plain) { return plain; }
void* op_shell_create(double, uint32_t, uint32_t) { return new (std::nothrow) Stub; }
void op_shell_destroy(void* instance) { delete static_cast<Stub*>(instance); }
// The smoother starts on the value the plugin holds: nothing to glide from.
void op_shell_reset(void* instance) {
    if (!instance) return;
    auto& s = *static_cast<Stub*>(instance);
    s.current = s.target;
}
uint32_t op_shell_latency(void*) { return 0; }
uint32_t op_shell_set_plain(void* instance, uint32_t index, float plain) {
    if (!instance || index != 0) return 0;
    if (plain == kPresetLevels[1]) ++gLoudSets;
    static_cast<Stub*>(instance)->target = plain;
    return 1;
}
float op_shell_get_plain(void* instance, uint32_t) { return instance ? static_cast<Stub*>(instance)->target : 0.0f; }
uint32_t op_shell_set_normalized(void* instance, uint32_t index, float normalized) { return op_shell_set_plain(instance, index, normalized); }
float op_shell_get_normalized(void* instance, uint32_t index) { return op_shell_get_plain(instance, index); }
uint32_t op_shell_process(void* instance, const float* in_left, const float* in_right, float* out_left, float* out_right, uint32_t frames) {
    if (!instance || !in_left || !out_left) return 0;
    auto& s = *static_cast<Stub*>(instance);
    for (uint32_t i = 0; i < frames; ++i) {
        s.current += (s.target - s.current) * kSmoothing;
        out_left[i] = in_left[i] * s.current;
        if (in_right && out_right) out_right[i] = in_right[i] * s.current;
    }
    return 1;
}
// The whole state is the value the host set, four bytes. Whatever else is refused.
uint32_t op_shell_save_state(void* instance, uint8_t* out, uint32_t capacity, uint32_t* needed) {
    if (!instance) return OP_STATE_FAILED;
    if (needed) *needed = sizeof(float);
    if (!out || capacity < sizeof(float)) return capacity > 0 && !out ? OP_STATE_FAILED : OP_STATE_TOO_SMALL;
    std::memcpy(out, &static_cast<Stub*>(instance)->target, sizeof(float));
    return OP_STATE_OK;
}
uint32_t op_shell_load_state(void* instance, const uint8_t* data, uint32_t length) {
    if (!instance || !data || length != sizeof(float)) return 0;
    float level = 0.0f;
    std::memcpy(&level, data, sizeof(float));
    if (!(level >= 0.0f && level <= 1.0f)) return 0;
    static_cast<Stub*>(instance)->target = level;
    return 1;
}
uint32_t op_shell_preset_count(void) { return kPresetCount; }
size_t op_shell_preset_name(uint32_t index, char* buf, size_t cap) {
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
    if (!instance || index >= kPresetCount) return 0;
    auto& s = *static_cast<Stub*>(instance);
    s.target = kPresetLevels[index];
    s.preset = static_cast<int32_t>(index);
    return 1;
}
int32_t op_shell_preset_index(const void* instance) { return instance ? static_cast<const Stub*>(instance)->preset : -1; }
// For the proof: how many times the engine was given Loud's level so far.
#if defined(_MSC_VER)
__declspec(dllexport)
#endif
uint32_t smooth_stub_loud_sets(void) { return gLoudSets; }
#if OP_HAS_TAIL
double op_shell_tail_seconds(void*) { return 0.0; }
#endif
}
#include "stub_abi2.h"
