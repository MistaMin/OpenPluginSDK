// SPDX-License-Identifier: MIT
// Long MIDI storage for the stand-in plugin ABIs of the native proofs. Test builds
// only; never shipped.
#pragma once
#include "op_shell.h"
#include <cstdio>
#include <cstdlib>
#include <cstring>

// A proof sets OP_STUB_ABI to make a stand-in report an older library. A shell that then
// makes an ABI 15 call ends the proof.
inline uint32_t stubAbi(uint32_t own) {
    const char* set = std::getenv("OP_STUB_ABI");
    return set ? static_cast<uint32_t>(std::atoi(set)) : own;
}
inline void stubLongCall(uint32_t own) {
    if (stubAbi(own) >= 15) return;
    std::fputs("an ABI 15 call reached a library that reports an older version\n", stderr);
    std::abort();
}

// ABI 15, long MIDI, with the library's rules: a whole SysEx of at most OP_MIDI_LONG_MAX
// bytes, a block's storage of OP_MIDI_LONG_BLOCK_BYTES and OP_MIDI_LONG_BLOCK_MESSAGES.
struct LongStore {
    uint8_t bytes[OP_MIDI_LONG_BLOCK_BYTES];
    uint32_t start[OP_MIDI_LONG_BLOCK_MESSAGES], size[OP_MIDI_LONG_BLOCK_MESSAGES], offset[OP_MIDI_LONG_BLOCK_MESSAGES];
    uint32_t used = 0, count = 0;
    uint32_t push(uint32_t at, const uint8_t* msg, uint32_t n) {
        if (!msg || n < 2 || n > OP_MIDI_LONG_MAX || msg[0] != 0xF0 || msg[n - 1] != 0xF7) return OP_MIDI_LONG_REFUSED;
        for (uint32_t i = 1; i + 1 < n; ++i)
            if (msg[i] & 0x80) return OP_MIDI_LONG_REFUSED;
        if (count >= OP_MIDI_LONG_BLOCK_MESSAGES || n > OP_MIDI_LONG_BLOCK_BYTES - used) return OP_MIDI_LONG_REFUSED;
        std::memcpy(bytes + used, msg, n);
        start[count] = used;
        size[count] = n;
        offset[count] = at;
        used += n;
        return count++;
    }
    void clear() { used = count = 0; }
};
