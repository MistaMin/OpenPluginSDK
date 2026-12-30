// SPDX-License-Identifier: MIT
// A stand-in for a plugin's op_shell_* ABI with a non-zero latency, used only by
// the bypass proofs. The SDK examples report no latency, so they cannot show that
// a bypassed signal is delayed to match. This one halves the signal and reports
// kLatency samples. It is not a plugin and is never shipped. It also tells which of its
// engines are alive (op_stub_engine_alive), for the lifecycle proof's mode pin: it keeps the
// memory of a destroyed engine, so no later engine is made at its address and an address names
// one engine only.
#include "op_shell.h"
#include <algorithm>
#include <cstring>
#include <mutex>
#include <new>
#include <vector>

namespace {
constexpr uint32_t kLatency = 37;
struct Stub {
    float level = 0.5f;
};
std::mutex liveLock;
std::vector<void*> live;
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
        out->processor_cid[i] = static_cast<uint8_t>(0x10 + i);
        out->controller_cid[i] = static_cast<uint8_t>(0x80 + i);
    }
    put(out->name, sizeof(out->name), "Latency Stub");
    put(out->vendor, sizeof(out->vendor), "OpenPlugin proofs");
    put(out->version, sizeof(out->version), "0.0.0");
    put(out->category, sizeof(out->category), "Fx");
    put(out->id, sizeof(out->id), "proof.latency-stub");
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
void* op_shell_create(double, uint32_t, uint32_t) {
    Stub* stub = new (std::nothrow) Stub;
    std::lock_guard<std::mutex> lock(liveLock);
    if (stub) live.push_back(stub);
    return stub;
}
void op_shell_destroy(void* instance) {
    std::lock_guard<std::mutex> lock(liveLock);
    live.erase(std::remove(live.begin(), live.end(), instance), live.end());
}
// 1 while `engine` was made and not yet destroyed, else 0.
#if defined(_MSC_VER)
__declspec(dllexport)
#endif
int op_stub_engine_alive(const void* engine) {
    std::lock_guard<std::mutex> lock(liveLock);
    return std::find(live.begin(), live.end(), engine) != live.end() ? 1 : 0;
}
void op_shell_reset(void*) {}
uint32_t op_shell_latency(void*) { return kLatency; }
uint32_t op_shell_set_plain(void* instance, uint32_t index, float plain) {
    if (!instance || index != 0) return 0;
    static_cast<Stub*>(instance)->level = plain;
    return 1;
}
float op_shell_get_plain(void* instance, uint32_t) { return instance ? static_cast<Stub*>(instance)->level : 0.0f; }
uint32_t op_shell_set_normalized(void* instance, uint32_t index, float normalized) { return op_shell_set_plain(instance, index, normalized); }
float op_shell_get_normalized(void* instance, uint32_t index) { return op_shell_get_plain(instance, index); }
uint32_t op_shell_process(void* instance, const float* in_left, const float* in_right, float* out_left, float* out_right, uint32_t frames) {
    if (!instance || !in_left || !out_left) return 0;
    const float level = static_cast<Stub*>(instance)->level;
    for (uint32_t i = 0; i < frames; ++i) out_left[i] = in_left[i] * level;
    if (in_right && out_right)
        for (uint32_t i = 0; i < frames; ++i) out_right[i] = in_right[i] * level;
    return 1;
}
// The whole state is the level, four bytes. Whatever else is refused.
uint32_t op_shell_save_state(void* instance, uint8_t* out, uint32_t capacity, uint32_t* needed) {
    if (!instance) return OP_STATE_FAILED;
    if (needed) *needed = sizeof(float);
    if (!out || capacity < sizeof(float)) return capacity > 0 && !out ? OP_STATE_FAILED : OP_STATE_TOO_SMALL;
    std::memcpy(out, &static_cast<Stub*>(instance)->level, sizeof(float));
    return OP_STATE_OK;
}
uint32_t op_shell_load_state(void* instance, const uint8_t* data, uint32_t length) {
    if (!instance || !data || length != sizeof(float)) return 0;
    float level = 0.0f;
    std::memcpy(&level, data, sizeof(float));
    if (!(level >= 0.0f && level <= 1.0f)) return 0;
    static_cast<Stub*>(instance)->level = level;
    return 1;
}
#if OP_HAS_TAIL
double op_shell_tail_seconds(void*) { return 0.0; }
#endif
#if OP_STUB_F64
// Built with -DOP_STUB_F64=1 for the 64-bit proofs: the stand-in takes doubles (ABI 15) and
// scales them by the level in double, so a sample that float cannot hold shows any float on the way.
#define OP_STUB_OWN_F64 1
uint32_t op_shell_supports_f64(void) { return 1; }
uint32_t op_shell_process_events_f64(void* instance, const OpProcess64* args) {
    if (!instance || !args || args->struct_size < sizeof(OpProcess64) || !args->inputs || !args->outputs) return 0;
    for (uint32_t i = 0; i < args->event_count; ++i)
        if (args->events[i].kind == OP_EVENT_PARAM_NORMALIZED || args->events[i].kind == OP_EVENT_PARAM_PLAIN) op_shell_set_plain(instance, args->events[i].index, args->events[i].value);
    const double level = static_cast<Stub*>(instance)->level;
    for (uint32_t c = 0; c < args->output_channels; ++c) {
        const double* in = c < args->input_channels ? args->inputs[c] : nullptr;
        if (!args->outputs[c]) continue;
        // The 64-bit build's layout has a mono sidechain: when the host feeds it, it is the right output, untouched.
        if (c == 1 && args->sidechain && args->sidechain_channels > 0 && args->sidechain[0]) in = nullptr;
        for (uint32_t i = 0; i < args->frames; ++i) args->outputs[c][i] = in ? in[i] * level : c == 1 && args->sidechain && args->sidechain_channels > 0 && args->sidechain[0] ? args->sidechain[0][i] : 0.0;
    }
    return 1;
}
#endif
}
#include "stub_abi2.h"
