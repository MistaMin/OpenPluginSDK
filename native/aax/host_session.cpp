// SPDX-License-Identifier: MIT
// Session data through the AAX shell (ABI 12), over examples/session_data: a parameters-only
// level of 0.5 that keeps the SDK's session data and reports, through op_stub_session_*, what
// each engine held at its first block. The real data model from createParameters without a
// controller, its process state through ResetFieldData as the host gets it, and the algorithm
// callback on its own thread.
//
// Proved:
//  - every engine a process state makes has the instance's session data before its first block,
//    also an engine made after the plugin set data;
//  - chunks saved and loaded with changing session data beside a running audio thread: every
//    block is processed (none passes dry or silent), and each load brings its data;
//  - the chunk carries the data and a new instance that loads it has it; a chunk without session
//    data, as every build before it wrote, has no record and leaves the data empty.
// AAX has no call that tells the host the state changed: it reads the data at its next save.
// Not a Pro Tools test.
//
//   ctest --test-dir build-shell -R aax_session_data_proof --output-on-failure
#include "OpenPluginAAX.h"
#include "OpenPluginAAXState.h"
#include "AAX_CEffectParameters.h"
#include "AAX_Errors.h"
#include <algorithm>
#include <atomic>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <memory>
#include <string>
#include <thread>
#include <vector>

using namespace openplugin_aax;

extern "C" {
uint32_t op_stub_session_set(const uint8_t* data, size_t length);
size_t op_stub_session_get(uint8_t* out, size_t capacity);
uint64_t op_stub_session_generation(void);
uint64_t op_stub_session_first_block(void);
uint32_t op_stub_session_engines(void);
}

#define CHECK(cond) do { if (!(cond)) { std::fprintf(stderr, "AAX session data proof failed line %d: %s\n", __LINE__, #cond); std::exit(1); } } while (0)

namespace {
// What the plugin (its editor, a worker) does: set the newest engine's session data.
void setData(const std::string& text) {
    CHECK(op_stub_session_set(reinterpret_cast<const uint8_t*>(text.data()), text.size()) == 1);
}
std::string data() {
    std::string out(op_stub_session_get(nullptr, 0), '\0');
    CHECK(op_stub_session_get(reinterpret_cast<uint8_t*>(out.data()), out.size()) == out.size());
    return out;
}
bool holds(const std::vector<uint8_t>& bytes, const std::string& text) {
    return std::search(bytes.begin(), bytes.end(), text.begin(), text.end()) != bytes.end();
}

constexpr int32_t kFrames = 256;
// The input of block `n`, never zero, so a block passed dry (input) or silent (zero) shows.
float input(int64_t n, int32_t i) { return 0.25f + 0.001f * static_cast<float>((n * kFrames + i) % 97); }

// Stereo blocks through the algorithm callback over one process state.
struct Player {
    ProcessState* state;
    PacketBuffer packet;
    int64_t blocks = 0;
    // One block; true when every sample is the input times the level (0.5).
    bool block() {
        std::vector<float> inL(kFrames), inR(kFrames), outL(kFrames), outR(kFrames);
        for (int32_t i = 0; i < kFrames; ++i) inL[i] = inR[i] = input(blocks, i);
        float* in[] = {inL.data(), inR.data()};
        float* out[] = {outL.data(), outR.data()};
        int32_t frames = kFrames;
        ProcessState* s = state;
        Context context{in, out, &frames, packet.get(), &s, nullptr, nullptr, nullptr, nullptr};
        Context* contexts[] = {&context};
        process(contexts, contexts + 1);
        bool processed = true;
        for (int32_t i = 0; i < kFrames; ++i) processed = processed && outL[i] == 0.5f * inL[i] && outR[i] == outL[i];
        ++blocks;
        return processed;
    }
};

// The data model as the host holds it, stereo at 48 kHz.
struct Instance {
    std::unique_ptr<AAX_CEffectParameters> params;
    Instance() : params(createParameters()) { CHECK(params && proofInit(params.get(), 48000.0, 2)); }
    ProcessState* state() const {
        ProcessState* s = nullptr;
        CHECK(params->ResetFieldData(stateField, &s, sizeof s) == AAX_SUCCESS && s);
        return s;
    }
    PacketBuffer packet() const {
        PacketBuffer out;
        CHECK(proofPacket(params.get(), &out));
        return out;
    }
    // The chunk through the AAX calls, as a host saves it: header and data.
    std::vector<uint8_t> save() const {
        uint32_t size = 0;
        CHECK(params->GetChunkSize(state::kChunkId, &size) == AAX_SUCCESS && size > 0);
        std::vector<uint8_t> storage(sizeof(AAX_SPlugInChunk) + size + 8, 0);
        auto* chunk = reinterpret_cast<AAX_SPlugInChunk*>(storage.data());
        chunk->fChunkID = state::kChunkId;
        CHECK(params->GetChunk(state::kChunkId, chunk) == AAX_SUCCESS && static_cast<uint32_t>(chunk->fSize) == size);
        return storage;
    }
    bool load(std::vector<uint8_t>& storage) const {
        return params->SetChunk(state::kChunkId, reinterpret_cast<AAX_SPlugInChunk*>(storage.data())) == AAX_SUCCESS;
    }
};
}

int main() {
    OpShellInfo info{};
    CHECK(op_shell_info(&info) && info.param_count == 1);
    OpParamDesc level{};
    CHECK(op_shell_param(0, &level) && level.default_plain == 0.5);

    // 1. Every engine a process state makes has the data before its first block, also one made
    //    after the plugin set data (another rate).
    {
        PacketBuffer packet(1);
        packet.plain()[0] = static_cast<float>(level.default_plain);
        ProcessState state;
        CHECK(state.prepareStems(48000.0, AAX_eStemFormat_Stereo, AAX_eStemFormat_Stereo));
        Player player{&state, packet};
        const uint32_t engines = op_stub_session_engines();
        CHECK(player.block());
        CHECK(op_stub_session_engines() == engines + 1 && op_stub_session_first_block() == op_stub_session_generation());
        setData("set by the first engine");
        const uint64_t generation = op_stub_session_generation();
        CHECK(state.prepareStems(44100.0, AAX_eStemFormat_Stereo, AAX_eStemFormat_Stereo));
        CHECK(player.block());
        CHECK(op_stub_session_engines() == engines + 2 && op_stub_session_first_block() == generation);
        CHECK(data() == "set by the first engine");
    }

    // A chunk from before any session data: what every build before it wrote.
    std::vector<uint8_t> bare;
    {
        Instance c;
        bare = c.save();
        CHECK(!holds(bare, "OPSD"));
    }

    std::vector<uint8_t> carried;
    {
        // 2. The data model's engine has the data before its first block.
        Instance a;
        Player player{a.state(), a.packet()};
        CHECK(player.block());
        CHECK(op_stub_session_first_block() == op_stub_session_generation() && data().empty());
        // 3. Saves and loads with changing data beside a running audio thread.
        std::atomic<bool> stop{false};
        std::atomic<int64_t> played{0}, wrong{0};
        std::thread audio([&] {
            while (!stop.load(std::memory_order_acquire)) {
                if (!player.block()) wrong.fetch_add(1);
                played.fetch_add(1, std::memory_order_release);
            }
        });
        while (played.load(std::memory_order_acquire) == 0) std::this_thread::yield();
        int rounds = 0;
        for (; rounds < 400 || played.load(std::memory_order_acquire) < 400; ++rounds) {
            const std::string text = "round " + std::to_string(rounds);
            setData(text);
            std::vector<uint8_t> chunk = a.save();
            if (!holds(chunk, text) || !a.load(chunk) || data() != text) break;
        }
        stop.store(true, std::memory_order_release);
        audio.join();
        std::printf("AAX session data: %d chunk save and load rounds beside %lld blocks\n", rounds, static_cast<long long>(played.load()));
        CHECK(rounds >= 400 && wrong.load() == 0);
        setData("carried");
        carried = a.save();
        CHECK(holds(carried, "OPSD") && holds(carried, "carried"));
    }

    // New data raises the change count the host polls, once; a load does not.
    {
        Instance d;
        const auto count = [&] {
            int32_t changes = -1;
            CHECK(proofTimerWakeup(d.params.get()) == AAX_SUCCESS && d.params->GetNumberOfChanges(&changes) == AAX_SUCCESS);
            return changes;
        };
        const int32_t before = count();
        setData("one");
        setData("two");
        CHECK(count() == before + 1 && count() == before + 1);
        CHECK(d.load(carried) && data() == "carried");
        const int32_t loaded = count();
        CHECK(loaded == count());
        setData("three");
        CHECK(count() == loaded + 1);
    }

    // 4. A new instance loads the chunk: it has the data. The old chunk empties it again.
    {
        Instance b;
        Player player{b.state(), b.packet()};
        CHECK(player.block());
        CHECK(data().empty());
        CHECK(b.load(carried));
        CHECK(data() == "carried");
        CHECK(b.load(bare));
        CHECK(data().empty());
        CHECK(player.block());
    }
    std::puts("AAX session data proof: every engine has the data before its first block, no block lost to a chunk save or load, chunk round trip, old chunks. Not a Pro Tools test: PASS");
    return 0;
}
