// SPDX-License-Identifier: MIT
// Proves that the AAX shell's three ABI gates agree: the main gate (abiOk), the parameter table
// the state code reads, and the page table each accept a library of this header's ABI or newer
// and refuse an older one. The library is a stand-in here that reports a chosen ABI; the state
// and page code are the real ones. From the fixture of the independent review of the ARA pull
// request: with ABI 11 the state and page code still asked for the exact version, so a newer
// library passed the main gate and then lost its state table and its page generation.
//   AAXAbiGatesProof <page table path>
#include "OpenPluginAAXState.h"
#include <cstdio>
#include <cstdlib>
#include <cstring>

namespace op_aax { int write_page_table(const char* path); }

#define CHECK(cond) do { if (!(cond)) { std::fprintf(stderr, "AAX ABI gates proof failed line %d: %s\n", __LINE__, #cond); std::exit(1); } } while (0)

static uint32_t reportedAbi;
extern "C" uint32_t op_shell_identity() { return 0; }
extern "C" uint32_t op_shell_abi_version() { return reportedAbi; }
extern "C" uint32_t op_shell_info(OpShellInfo* info) {
    *info = {};
    info->abi = reportedAbi;
    info->param_count = 1;
    info->manufacturer_id = 'Make';
    info->product_id = 'Test';
    info->plugin_id_mono = 'Mono';
    info->plugin_id_stereo = 'Ster';
    std::strcpy(info->name, "Proof");
    std::strcpy(info->vendor, "Fixture");
    return 1;
}
extern "C" uint32_t op_shell_param(uint32_t, OpParamDesc* param) {
    *param = {};
    std::strcpy(param->id, "gain");
    param->max = 1;
    return 1;
}
extern "C" size_t op_shell_param_aax_id(uint32_t, char* out, size_t) {
    std::strcpy(out, "gain");
    return 4;
}
extern "C" size_t op_shell_param_group(uint32_t, char* out, size_t) {
    if (out) *out = 0;
    return 0;
}

int main(int argc, char** argv) {
    CHECK(argc == 2);
    const uint32_t header = static_cast<uint32_t>(OP_SHELL_ABI);
    for (uint32_t version : {header - 1, header, header + 1}) {
        reportedAbi = version;
        const bool newEnough = version >= header;
        const bool gate = openplugin_aax::abiOk();
        const size_t size = openplugin_aax::state::encodedSizeV1();
        openplugin_aax::state::Values values{};
        values.count = 1;
        values.plain[0] = 0.5f;
        uint8_t bytes[64]{};
        const bool encoded = size > 0 && size <= sizeof(bytes) && openplugin_aax::state::encodeV1(values, bytes, size);
        const bool pages = op_aax::write_page_table(argv[1]) == 0;
        std::printf("AAX ABI gates: header %u, library %u: main gate %d, state table %zu bytes, encoded %d, page table %d\n",
                    unsigned(header), unsigned(version), gate, size, encoded, pages);
        CHECK(gate == newEnough);
        CHECK((size > 0) == newEnough);
        CHECK(encoded == newEnough);
        CHECK(pages == newEnough);
    }
    std::puts("AAX ABI gates proof passed: the main gate, the state table and the page table accept the same libraries");
    return 0;
}
