// SPDX-License-Identifier: MIT
// The ABI 12 half of the C++ stand-in plugins (test builds only): no session data. The shells call
// these for every instance; a stand-in holds nothing, attaches nothing, reports no change, and a
// kept state is copied unchanged. Include once, in one source of the stand-in.
#pragma once
#include "op_shell.h"
#include <cstring>

extern "C" {
void* op_shell_session_data_new(void) {
    static int holder;
    return &holder;
}
void op_shell_session_data_free(void*) {}
uint32_t op_shell_session_data_attach(void*, const void*) { return 0; }
uint32_t op_shell_session_data_compose(const void* data, const uint8_t* blob, uint32_t length, uint8_t* out, uint32_t capacity, uint32_t* needed) {
    if (!data || !blob || (!out && capacity > 0)) return OP_STATE_FAILED;
    if (needed) *needed = length;
    if (length > capacity) return OP_STATE_TOO_SMALL;
    std::memcpy(out, blob, length);
    return OP_STATE_OK;
}
uint32_t op_shell_session_data_take_changed(const void*) { return 0; }
}
