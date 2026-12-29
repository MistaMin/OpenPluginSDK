// SPDX-License-Identifier: MIT
// Test hooks of the stand-in ABI in proof_stub.cpp. Not part of the shell ABI.
#pragma once
#include "op_shell.h"
#ifdef __cplusplus
extern "C" {
#endif
// What the stand-in saw. Positions in `log` are in frames since the instance was created, so a
// block the shell split in pieces still shows each event at its place in the AAX buffer.
enum { OP_STUB_LOG = 512, OP_STUB_CHANNELS = 16 };
typedef struct StubLogEvent {
    uint64_t position;
    uint32_t kind;
    uint32_t index;
    float value;
    uint8_t channel, note, velocity, midi[4];
} StubLogEvent;
typedef struct StubSeen {
    uint32_t calls;              // op_shell_process_events calls
    uint32_t refused;            // calls whose channel counts did not match the layout
    uint32_t frames;             // the last call
    uint32_t inputChannels, outputChannels, sidechainChannels;
    uint32_t transportCalls;     // calls with a transport
    uint32_t transportMissing;   // calls without one
    OpTransport transport;       // the last one
    uint32_t extrasCalls;        // op_shell_set_transport_extras calls (ABI 15)
    OpTransportExtras extras;    // what it gave for the last call with a transport; all zero if it was not called for it
    uint32_t offline;
    uint32_t logCount;
    StubLogEvent log[OP_STUB_LOG];
    float input0[OP_STUB_CHANNELS];     // sample 0 of each canonical input channel, last call
    float sidechain0;                   // sample 0 of the sidechain, last call; 0 if none
    uint64_t frameCounter;
    // The prepares so far, and p0, the first byte of the plugin's chunk (0: none) and the render
    // mode the last one found.
    uint32_t prepares;
    float preparedValue;
    uint32_t preparedChunk, preparedOffline;
    double rate;
    uint32_t resetSince;                // was the engine reset after its last prepare?
} StubSeen;
// The plugin's kind, note ports and layouts (default: effect, no notes, stereo in and out).
void op_stub_configure(uint32_t kind, uint32_t ports, uint32_t layoutCount, const OpLayout* layouts);
// The version op_shell_abi_version reports (default OP_SHELL_ABI).
void op_stub_set_abi(uint32_t version);
// Further outputs without a width, which no shell can carry (ABI 15; default 0, no list).
void op_stub_set_aux_buses(uint32_t n);
// A whole bus list; 0 and 0 for none. op_shell_process_aux then runs the plugin as without a list,
// adds (c + 1) * each given further input channel c to output 0, and writes 10 * (c + 1) on each
// further output channel c. It refuses channel counts that are not the list's.
void op_stub_set_bus_list(const OpAuxBus* inputs, uint32_t inputCount, const OpAuxBus* outputs, uint32_t outputCount);
// Output = input * gain + 100 * (canonical channel + 1) when on: shows which canonical channel each AAX channel reached.
void op_stub_tag(uint32_t on);
// OpShellInfo.category (default "Fx").
void op_stub_set_category(const char* category);
void op_stub_seen(void* instance, StubSeen* out);
// ABI 6: give the engine a new latency (raises OP_CHANGE_LATENCY when it moves), raise any
// OP_CHANGE_* bits, and count the op_shell_take_changes calls so far.
void op_stub_set_latency(void* instance, uint32_t samples);
void op_stub_raise_changes(void* instance, uint32_t flags);
uint32_t op_stub_takes(void);
// ABI 9: rename the engine's table (op_shell_instance_param* show "Param N (renamed)" and
// "0.500 renamed") and raise OP_CHANGE_PARAM_INFO; make the engines made from now on declare
// `samples` as their largest latency (op_shell_max_latency; 0: none, the default).
void op_stub_rename(void* instance);
void op_stub_set_max_latency(uint32_t samples);
uint32_t op_stub_param_count(void);
// The prepares (ABI 13 and 15): settle p0 only there (latency 200 * p0, gain 1 + p0); keep each one
// from going on until told; make each one fail. How many run now, and how often one met a block or
// another prepare of its engine.
void op_stub_settle(uint32_t on);
void op_stub_hold_prepare(uint32_t on);
void op_stub_fail_prepare(uint32_t on);
uint32_t op_stub_preparing(void);
uint32_t op_stub_overlaps(void);
// The previous plug-ins' states it reads (op_shell_foreign_kinds, default none): p0 as a float.
void op_stub_set_foreign_kinds(uint32_t kinds);
// ABI 4: what op_shell_set_track_info was told, call by call (0 is the first).
typedef struct StubTrack {
    void* instance;
    uint32_t hasName;        // 0: the name was NULL
    char name[300];
    uint32_t rgba, flags;
    uint32_t onThisThread;   // the call ran on the thread that is asking
} StubTrack;
uint32_t op_stub_track_count(void);
uint32_t op_stub_track_call(uint32_t n, StubTrack* out);
#ifdef __cplusplus
}
#endif
