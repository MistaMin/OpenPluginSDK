// SPDX-License-Identifier: MIT
// A previous plug-in's chunk through the AAX shell (ABI 10), over examples/foreign_state: Ported
// Echo, the worked port of docs/porting/juce.md, which lists every foreign state kind. The old
// chunk has the id 'juce' and the old plug-in's state (include/foreign_fixture.h) as its data.
// The id is the example's own choice: no AAX chunk of a real plug-in was looked at.
// The real data model from createParameters without a controller, and the algorithm callback
// over its process state and its packet, as the host runs them.
//
// Proved:
//  - the old chunk sets the mapped parameters (time 250 ms from the old 0.25 s, feedback 60 %,
//    mix 45 %), the next block is mixed with the loaded value, and the chunk saved afterwards is
//    the shell's own ('OpSt', still the only one) and brings a new instance to the same values;
//  - a damaged chunk (every cut, a wrong number, a missing or unknown PARAM, another plug-in's
//    document, noise, no data) and a good state under another id or under the id read backwards
//    are refused and change no parameter and not one byte of the next saved chunk;
//  - the shell's own chunk still loads; damaged, or with an old state as its data, it is refused
//    and never offered to the plugin as an old one.
// Not a Pro Tools test.
//
//   ctest --test-dir build-shell -R aax_foreign_state_proof --output-on-failure
#include "OpenPluginAAX.h"
#include "OpenPluginAAXState.h"
#include "AAX_CEffectParameters.h"
#include "AAX_Errors.h"
#include "foreign_fixture.h"
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <memory>
#include <string>
#include <vector>

using namespace openplugin_aax;
using namespace foreign_fixture;

#define CHECK(cond) do { if (!(cond)) { std::fprintf(stderr, "AAX foreign state proof failed line %d: %s (%s)\n", __LINE__, #cond, gWhat.c_str()); std::exit(1); } } while (0)

namespace {
std::string gWhat = "start";
constexpr int32_t kFrames = 256;
constexpr AAX_CTypeID kOldId = 'juce';

// A chunk as the host holds it: the header, then the data.
Bytes chunkOf(AAX_CTypeID id, const Bytes& data) {
    Bytes storage(sizeof(AAX_SPlugInChunk) + data.size() + 8, 0);
    auto* chunk = reinterpret_cast<AAX_SPlugInChunk*>(storage.data());
    chunk->fChunkID = id;
    chunk->fVersion = 1;
    chunk->fSize = static_cast<int32_t>(data.size());
    if (!data.empty()) std::memcpy(chunk->fData, data.data(), data.size());
    return storage;
}

// The data model as the host holds it, stereo at 48 kHz.
struct Instance {
    std::unique_ptr<AAX_CEffectParameters> params;
    ProcessState* state = nullptr;
    Instance() : params(createParameters()) {
        CHECK(params && proofInit(params.get(), 48000.0, 2));
        CHECK(params->ResetFieldData(stateField, &state, sizeof state) == AAX_SUCCESS && state);
    }
    PacketBuffer packet() const {
        PacketBuffer out;
        CHECK(proofPacket(params.get(), &out));
        return out;
    }
    Values values() const {
        const PacketBuffer p = packet();
        return {p.plain()[0], p.plain()[1], p.plain()[2]};
    }
    // One block of a constant 0.5 with the packet the host would deliver: the echo's delay is
    // 250 ms or more and its line is empty, so every sample is the dry signal at (100 - mix) percent.
    float block() {
        std::vector<float> inL(kFrames, 0.5f), inR(kFrames, 0.5f), outL(kFrames), outR(kFrames);
        float* in[] = {inL.data(), inR.data()};
        float* out[] = {outL.data(), outR.data()};
        int32_t frames = kFrames;
        ProcessState* s = state;
        PacketBuffer p = packet();
        Context context{in, out, &frames, p.get(), &s, nullptr, nullptr, nullptr, nullptr};
        Context* contexts[] = {&context};
        process(contexts, contexts + 1);
        for (int32_t i = 0; i < kFrames; ++i) CHECK(outL[i] == outL[0] && outR[i] == outL[0]);
        return outL[0];
    }
    // The shell's chunk through the AAX calls, as a host saves it: the only chunk there is.
    Bytes save() const {
        int32_t count = 0;
        AAX_CTypeID id = 0;
        CHECK(params->GetNumberOfChunks(&count) == AAX_SUCCESS && count == 1);
        CHECK(params->GetChunkIDFromIndex(0, &id) == AAX_SUCCESS && id == state::kChunkId);
        uint32_t size = 0;
        CHECK(params->GetChunkSize(state::kChunkId, &size) == AAX_SUCCESS && size > 0);
        Bytes storage(sizeof(AAX_SPlugInChunk) + size + 8, 0);
        auto* chunk = reinterpret_cast<AAX_SPlugInChunk*>(storage.data());
        chunk->fChunkID = state::kChunkId;
        CHECK(params->GetChunk(state::kChunkId, chunk) == AAX_SUCCESS && static_cast<uint32_t>(chunk->fSize) == size);
        return storage;
    }
    AAX_Result load(AAX_CTypeID id, const Bytes& storage) const { return params->SetChunk(id, reinterpret_cast<const AAX_SPlugInChunk*>(storage.data())); }
    AAX_Result loadOld(const Bytes& data, AAX_CTypeID id = kOldId) const { return load(id, chunkOf(id, data)); }
};

bool same(const Values& a, const Values& b) {
    return std::fabs(a.time - b.time) < 1e-3 && std::fabs(a.feedback - b.feedback) < 1e-3 && std::fabs(a.mix - b.mix) < 1e-3;
}

// The instance holds `expected`: the packet for the algorithm; the next block; and its saved
// chunk, which is the shell's own, brings a new instance to the same values.
void expect(Instance& x, const Values& expected) {
    CHECK(same(x.values(), expected));
    CHECK(std::fabs(x.block() - 0.5 * (1.0 - expected.mix / 100.0)) < 1e-5);
    Instance fresh;
    CHECK(fresh.load(state::kChunkId, x.save()) == AAX_SUCCESS);
    CHECK(same(fresh.values(), expected));
    CHECK(std::fabs(fresh.block() - 0.5 * (1.0 - expected.mix / 100.0)) < 1e-5);
}
}

int main() {
    CHECK(op_shell_foreign_kinds() == 0xFu);  // the example lists every kind
    Instance a;
    expect(a, kDefaults);
    // 1. A session of the old plug-in opens.
    CHECK(a.loadOld(old()) == AAX_SUCCESS);
    expect(a, kLoaded);
    // 2. Damaged chunks, from values that are not the defaults.
    const Bytes before = a.save();
    auto refused = [&](const Bytes& data, AAX_CTypeID id = kOldId) {
        CHECK(a.loadOld(data, id) != AAX_SUCCESS);
        CHECK(same(a.values(), kLoaded));
        CHECK(a.save() == before);
    };
    for (const auto& [what, bytes] : bad()) {
        gWhat = what;
        refused(bytes);
    }
    gWhat = "a chunk without data";
    refused({});
    gWhat = "a good state under another plug-in's id";
    refused(old(kOtherXml), 'elck');
    gWhat = "a good state under the id read backwards";
    refused(old(kOtherXml), 'ecuj');
    expect(a, kLoaded);
    gWhat = "the legal cut";
    CHECK(a.loadOld(withBytesAfter(kOtherXml)) == AAX_SUCCESS);
    expect(a, kOther);
    CHECK(a.loadOld(withoutLastByte()) == AAX_SUCCESS);
    expect(a, kLoaded);
    // 3. The shell's own chunk still loads; damaged, or with an old state as its data, it is
    //    refused, and the plugin's reader of old states never sees it.
    gWhat = "the shell's own chunk";
    {
        Instance b;
        CHECK(b.loadOld(old(kOtherXml)) == AAX_SUCCESS);
        Bytes damaged = a.save();
        damaged[sizeof(AAX_SPlugInChunk)] ^= 0x01;
        CHECK(b.load(state::kChunkId, damaged) != AAX_SUCCESS);
        CHECK(b.loadOld(old(), state::kChunkId) != AAX_SUCCESS);
        expect(b, kOther);
        CHECK(b.load(state::kChunkId, a.save()) == AAX_SUCCESS);
        expect(b, kLoaded);
    }
    std::printf("AAX foreign state proof: the old chunk sets the parameters, the next block and the next save; %zu damaged or foreign chunks refused with nothing changed; own chunk kept. Not a Pro Tools test: PASS\n", bad().size() + 3);
    return 0;
}
