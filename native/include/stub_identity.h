// SPDX-License-Identifier: MIT
// The ABI 8 identity calls of a stand-in plugin without pins: every identifier
// is the derived one (the parameter's index, OpParamDesc.id, no Audio Unit
// codes). Test builds only. A stand-in with pins of its own defines
// OP_STUB_OWN_IDENTITY before it includes this (or the header that includes it).
//
// Also the ABI 9 calls of a stand-in that never renames its parameters and
// whose latency never moves: the instance's table is the first table, and the
// largest latency is the latency. A stand-in with its own defines
// OP_STUB_OWN_ABI9. The ABI 10 foreign-state calls likewise, with OP_STUB_OWN_ABI10.
#pragma once
#include "op_shell.h"
#include <cstring>

#ifndef OP_STUB_OWN_IDENTITY
extern "C" {
uint32_t op_shell_identity(void) { return 0; }
uint32_t op_shell_param_host_id(uint32_t format, uint32_t index) {
    return format == OP_HOST_VST3 || format == OP_HOST_AU ? index : OP_NO_HOST_ID;
}
size_t op_shell_param_aax_id(uint32_t index, char* buf, size_t cap) {
    OpParamDesc desc{};
    const size_t length = op_shell_param(index, &desc) ? std::strlen(desc.id) : 0;
    if (buf && cap > 0) {
        const size_t count = length < cap - 1 ? length : cap - 1;
        std::memcpy(buf, desc.id, count);
        buf[count] = '\0';
    }
    return length;
}
uint32_t op_shell_au_code(uint32_t) { return 0; }
}
#endif

#ifndef OP_STUB_OWN_ABI9
extern "C" {
uint32_t op_shell_instance_param(const void*, uint32_t index, OpParamDesc* out) { return op_shell_param(index, out); }
size_t op_shell_instance_param_format(const void*, uint32_t index, double plain, char* buf, size_t cap) {
    return op_shell_param_format(index, plain, buf, cap);
}
int op_shell_instance_param_parse(const void*, uint32_t index, const char* text, double* out_plain) {
    return op_shell_param_parse(index, text, out_plain);
}
uint32_t op_shell_max_latency(const void* instance) { return instance ? op_shell_latency(const_cast<void*>(instance)) : 0; }
uint32_t op_shell_latency_now(const void* instance) { return instance ? op_shell_latency(const_cast<void*>(instance)) : 0; }
}
#endif

// ABI 10: a stand-in that reads no other plugin's state refuses every one and lists none.
#ifndef OP_STUB_OWN_ABI10
extern "C" {
uint32_t op_shell_load_foreign_state(void*, uint32_t, const uint8_t*, uint32_t) { return 0; }
uint32_t op_shell_foreign_kinds(void) { return 0; }
}
#endif

// ABI 14: a stand-in with no factory presets lists none and refuses to apply one.
// ABI 15: no stand-in has a bus list, unless a proof asks for `n` further outputs with
// op_stub_set_aux_buses(n) to see a shell refuse them (they have no info and no audio).
// op_stub_aux_calls() counts the calls of the four functions: a shell makes none to a
// library that reports an ABI below 15.
// A stand-in with a bus list of its own defines OP_STUB_OWN_BUSES and all of these but the counter.
#ifndef OP_STUB_OWN_BUSES
static uint32_t gStubAuxOutputs = 0, gStubAuxCalls = 0;
extern "C" void op_stub_set_aux_buses(uint32_t n) { gStubAuxOutputs = n; }
extern "C" uint32_t op_stub_aux_calls(void) { return gStubAuxCalls; }
uint32_t op_shell_has_bus_list(void) { return ++gStubAuxCalls, gStubAuxOutputs > 0; }
uint32_t op_shell_aux_bus_count(uint32_t input) { return ++gStubAuxCalls, input ? 0 : gStubAuxOutputs; }
uint32_t op_shell_aux_bus(uint32_t, uint32_t, OpAuxBus*) { return ++gStubAuxCalls, 0; }
uint32_t op_shell_process_aux(void*, const OpProcess*, const OpAux*) { return ++gStubAuxCalls, 0; }
#endif
// A stand-in with presets defines OP_STUB_OWN_PRESETS and these four itself.
#ifndef OP_STUB_OWN_PRESETS
extern "C" {
uint32_t op_shell_preset_count(void) { return 0; }
size_t op_shell_preset_name(uint32_t, char* buf, size_t cap) {
    if (buf && cap > 0) buf[0] = '\0';
    return 0;
}
uint32_t op_shell_apply_preset(void*, uint32_t) { return 0; }
int32_t op_shell_preset_index(const void*) { return -1; }
}
#endif

// ABI 15: a stand-in that does not record the transport extras takes and drops them.
// A stand-in that records them defines OP_STUB_OWN_EXTRAS and the function itself.
#ifndef OP_STUB_OWN_EXTRAS
extern "C" {
uint32_t op_shell_set_transport_extras(void* instance, const OpTransportExtras* extras) { return instance && extras ? 1 : 0; }
}
#endif

// ABI 15: a stand-in is 32-bit only. One that takes doubles defines OP_STUB_OWN_F64 and these two.
#ifndef OP_STUB_OWN_F64
extern "C" {
uint32_t op_shell_supports_f64(void) { return 0; }
uint32_t op_shell_process_events_f64(void*, const OpProcess64*) { return 0; }
}
#endif
