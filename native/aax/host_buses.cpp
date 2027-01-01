// SPDX-License-Identifier: MIT
// The several-buses proof (road map 1.2) through the AAX shell: what GetEffectDescriptions
// describes, and what the real process callback puts on each buffer. One source, built once
// per plugin library, as a static library holds one plugin:
//
//   drums   Drum Outs (examples/aux_outputs): a stereo main output and two mono auxiliary
//           output stems. A note-on for key 38 clicks on the second, at its sample, only.
//   keys    Two Keys (examples/two_sidechains): AAX has one side chain, so it is refused.
//   plain   a plugin without a list (the shell's own example): described with no auxiliary
//           output and no side chain, processed through the main buffers alone.
//   stub    the stand-in ABI (proof_stub.cpp) with one listed sidechain, stereo and mono
//           outputs, every list AAX cannot carry, and a host without auxiliary outputs.
//
// Not a Pro Tools test.
//
//   ctest --test-dir build-shell -R aax_buses --output-on-failure
#include "OpenPluginAAX.h"
#include "AAX_CEffectParameters.h"
#include "host_collection.h"
#include "host_fakes.h"
#ifdef OP_STUB_PARAMS
#include "proof_stub.h"
#endif
#include <algorithm>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <memory>
#include <string>
#include <vector>
using namespace openplugin_aax;

#define CHECK(cond) do { if (!(cond)) { std::fprintf(stderr, "AAX buses proof failed line %d: %s\n", __LINE__, #cond); std::exit(1); } } while (0)

// The proof has no editor; the shell's createGUI is not part of this binary.
namespace openplugin_aax {
AAX_IEffectGUI* AAX_CALLBACK createGUI() { return nullptr; }
}
AAX_Result GetEffectDescriptions(AAX_ICollection* collection);

using Audio = std::vector<std::vector<float>>;
static bool all(const std::vector<float>& channel, float value) {
    for (float sample : channel)
        if (sample != value) return false;
    return true;
}
static const Component* component(const Collection& c, AAX_EStemFormat stem) {
    for (const auto& have : c.added.at(0)->components)
        if (have->processProps->get(AAX_eProperty_OutputStemFormat) == static_cast<int>(stem)) return have.get();
    return nullptr;
}

// One instance as the host runs it: the main input channels and the key after them, the main
// output channels and the auxiliary ones after them. Output buffers start with old data (7).
struct Rig {
    ProcessState state;
    PacketBuffer packet;
    FakeMidiNode midi;
    Audio in, out;
    std::vector<bool> given;   // false: the host has no buffer for this output channel
    int32_t frames, sideChain = 0;
    Rig(AAX_EStemFormat stem, size_t mainIn, size_t outputs, int32_t blockFrames)
        : in(mainIn + 1, std::vector<float>(static_cast<size_t>(blockFrames), 0.f)), out(outputs), given(outputs, true), frames(blockFrames) {
        CHECK(state.prepareStems(48000.0, stem, stem));
        OpShellInfo info{};
        CHECK(op_shell_info(&info));
        packet = PacketBuffer(info.param_count);
        for (uint32_t i = 0; i < info.param_count; ++i) {
            OpParamDesc desc{};
            CHECK(op_shell_param(i, &desc));
            packet.plain()[i] = static_cast<float>(desc.default_plain);
        }
    }
    void run(std::vector<AAX_CMidiPacket> notes = {}) {
        midi.setInput(std::move(notes));
        std::vector<float*> inPtr, outPtr;
        for (auto& c : in) inPtr.push_back(c.data());
        for (size_t c = 0; c < out.size(); ++c) {
            out[c].assign(static_cast<size_t>(frames), 7.f);
            outPtr.push_back(given[c] ? out[c].data() : nullptr);
        }
        ProcessState* statePtr = &state;
        Context context{inPtr.data(), outPtr.data(), &frames, packet.get(), &statePtr, &midi, nullptr, nullptr, &sideChain};
        Context* contexts[1] = {&context};
        process(contexts, contexts + 1);
    }
};

#ifndef OP_STUB_PARAMS
// Silent but for 1 at `frame`.
static bool click(const std::vector<float>& channel, size_t frame) {
    for (size_t i = 0; i < channel.size(); ++i)
        if (channel[i] != (i == frame ? 1.0f : 0.0f)) return false;
    return true;
}
static AAX_CMidiPacket note(uint32_t at, unsigned key) { return midiPacket(at, 3, 0x90, key, 127); }
static void drums() {
    Collection c;
    CHECK(GetEffectDescriptions(&c) == AAX_SUCCESS && c.added.size() == 1);
    const Effect& effect = *c.added[0];
    CHECK(effect.components.size() == 1);
    const Component* stereo = component(c, AAX_eStemFormat_Stereo);
    CHECK(stereo && stereo->sideChain.empty() && stereo->auxOutputs.size() == 2);
    CHECK(stereo->auxOutputs[0].first == AAX_eStemFormat_Mono && stereo->auxOutputs[0].second == "Kick (mono)");
    CHECK(stereo->auxOutputs[1].first == AAX_eStemFormat_Mono && stereo->auxOutputs[1].second == "Snare (mono)");
    CHECK(effect.properties->has(AAX_eProperty_Constraint_MultiMonoSupport) && effect.properties->get(AAX_eProperty_Constraint_MultiMonoSupport) == 0);
    std::unique_ptr<AAX_CEffectParameters> parameters(createParameters());
    CHECK(proofInitStems(parameters.get(), 48000.0, AAX_eStemFormat_Stereo, AAX_eStemFormat_Stereo));
    std::puts("AAX buses: Drum Outs is described with the auxiliary output stems Kick (mono) and Snare (mono), and not as multi-mono");

    // 5000 frames: the shell cuts the buffer at 2048 and 4096. Snare clicks in the third piece.
    Rig rig(AAX_eStemFormat_Stereo, 2, 4, 5000);
    rig.run({note(3, 60), note(4100, 38)});
    CHECK(click(rig.out[0], 3) && click(rig.out[1], 3));
    CHECK(all(rig.out[2], 0.f));
    CHECK(click(rig.out[3], 4100));
    // No note: every output silent, not the old data.
    rig.run();
    for (const auto& channel : rig.out) CHECK(all(channel, 0.f));
    // No buffer for Kick: nothing written there, Snare keeps its place.
    rig.given[2] = false;
    rig.run({note(1, 36), note(5, 38)});
    CHECK(all(rig.out[0], 0.f) && all(rig.out[1], 0.f) && all(rig.out[2], 7.f) && click(rig.out[3], 5));
    // A refused packet, then bypass, without and with a buffer for Kick: the auxiliary outputs
    // are silent, clicks included.
    const float keep = rig.packet.plain()[0];
    for (const bool kick : {false, true}) {
        rig.given[2] = kick;
        rig.packet.plain()[0] = NAN;
        rig.run({note(5, 38)});
        CHECK(all(rig.out[0], 0.f) && all(rig.out[1], 0.f) && all(rig.out[2], kick ? 0.f : 7.f) && all(rig.out[3], 0.f));
        rig.packet.plain()[0] = keep;
        rig.packet.get()->bypass = 1;
        rig.run({note(1, 36), note(5, 38)});
        CHECK(all(rig.out[2], kick ? 0.f : 7.f) && all(rig.out[3], 0.f));
        rig.packet.get()->bypass = 0;
    }
    std::puts("AAX buses: a Snare click is on auxiliary output 2 at its sample and nowhere else; no buffer for Kick, a refused packet and bypass behave");
}

static void keys() {
    Collection c;
    CHECK(GetEffectDescriptions(&c) == AAX_ERROR_INVALID_ARGUMENT && c.added.empty());
    ProcessState state;
    CHECK(!state.prepareStems(48000.0, AAX_eStemFormat_Stereo, AAX_eStemFormat_Stereo));
    std::puts("AAX buses: Two Keys is refused: two sidechains, and AAX has one");
}

static void plain() {
    Collection c;
    CHECK(GetEffectDescriptions(&c) == AAX_SUCCESS && c.added.size() == 1);
    CHECK(component(c, AAX_eStemFormat_Stereo));
    for (const auto& have : c.added[0]->components) CHECK(have->auxOutputs.empty() && have->sideChain.empty());
    CHECK(!c.added[0]->properties->has(AAX_eProperty_Constraint_MultiMonoSupport));
    // Two output channels and one more the shell must not know of.
    Rig rig(AAX_eStemFormat_Stereo, 2, 3, 64);
    CHECK(!rig.state.busList && rig.state.auxIn == 0 && rig.state.auxOut == 0);
    rig.run();
    CHECK(all(rig.out[0], 0.f) && all(rig.out[1], 0.f) && all(rig.out[2], 7.f));
    std::puts("AAX buses: a plugin without a list is one bus each way");
}
#else
static OpAuxBus further(const char* name, uint32_t role, uint32_t kind, std::vector<uint8_t> roles) {
    OpAuxBus b{};
    b.bus.kind = kind;
    b.bus.channels = static_cast<uint32_t>(roles.size());
    std::memset(b.bus.roles, OP_ROLE_NONE, sizeof b.bus.roles);
    std::copy(roles.begin(), roles.end(), b.bus.roles);
    b.role = role;
    std::snprintf(b.name, sizeof b.name, "%s", name);
    return b;
}
static void list(std::vector<OpAuxBus> in, std::vector<OpAuxBus> out) {
    op_stub_set_bus_list(in.data(), static_cast<uint32_t>(in.size()), out.data(), static_cast<uint32_t>(out.size()));
}
static void refused(const char* what) {
    Collection c;
    ProcessState state;
    if (GetEffectDescriptions(&c) != AAX_ERROR_INVALID_ARGUMENT || !c.added.empty() || state.prepareStems(48000.0, AAX_eStemFormat_Stereo, AAX_eStemFormat_Stereo)) {
        std::fprintf(stderr, "AAX buses proof failed: %s is not refused\n", what);
        std::exit(1);
    }
}

static void stub() {
    const OpAuxBus key = further("Key", OP_AUX_ROLE_SIDECHAIN, OP_BUS_MONO, {OP_ROLE_NONE});
    const OpAuxBus wideKey = further("Key", OP_AUX_ROLE_SIDECHAIN, OP_BUS_STEREO, {0, 1});
    const OpAuxBus room = further("Room", OP_AUX_ROLE_AUX, OP_BUS_STEREO, {0, 1});
    const OpAuxBus kick = further("Kick", OP_AUX_ROLE_AUX, OP_BUS_MONO, {OP_ROLE_NONE});

    list({key, key}, {});
    refused("a second sidechain");
    list({kick}, {});
    refused("an aux input");
    list({}, {kick, further("Bed", OP_AUX_ROLE_AUX, OP_BUS_SURROUND, {0, 1, 2, 3, 4, 5})});
    refused("a 5.1 output");
    list({}, {further("Pair", OP_AUX_ROLE_AUX, OP_BUS_DISCRETE, {OP_ROLE_NONE, OP_ROLE_NONE})});
    refused("a discrete output");
    // A host without auxiliary outputs refuses the stem: the plugin is not offered there.
    list({}, {kick});
    Component::refuseAuxOutputs = true;
    Collection old;
    CHECK(GetEffectDescriptions(&old) != AAX_SUCCESS && old.added.empty());
    Component::refuseAuxOutputs = false;
    std::puts("AAX buses: a second sidechain, an aux input, a 5.1 and a discrete output, and a host without auxiliary outputs are refused");

    // One stereo sidechain, a stereo and a mono output, on a stereo effect (offered as mono too).
    list({wideKey}, {room, kick});
    Collection c;
    CHECK(GetEffectDescriptions(&c) == AAX_SUCCESS && c.added.size() == 1);
    OpShellInfo info{};
    CHECK(op_shell_info(&info));
    for (AAX_EStemFormat stem : {AAX_eStemFormat_Mono, AAX_eStemFormat_Stereo}) {
        const Component* have = component(c, stem);
        CHECK(have && have->sideChain.size() == 1 && have->sideChain[0] == sideChainField);
        CHECK(have->processProps->has(AAX_eProperty_SupportsSideChainInput));
        CHECK(have->auxOutputs.size() == 2);
        CHECK(have->auxOutputs[0].first == AAX_eStemFormat_Stereo && have->auxOutputs[0].second == "Room (stereo)");
        CHECK(have->auxOutputs[1].first == AAX_eStemFormat_Mono && have->auxOutputs[1].second == "Kick (mono)");
        const uint32_t id = stem == AAX_eStemFormat_Mono ? info.plugin_id_mono : info.plugin_id_stereo;
        CHECK(have->processProps->get(AAX_eProperty_PlugInID_Native) == static_cast<int>(id));
    }
    // An offline render has no track for a further output, and does have a key.
    for (const Config& config : buildConfigs(info)) CHECK(config.audioSuiteId == 0);
    list({wideKey}, {});
    for (const Config& config : buildConfigs(info)) CHECK(config.audioSuiteId != 0);
    list({wideKey}, {room, kick});
    CHECK(c.added[0]->properties->has(AAX_eProperty_Constraint_MultiMonoSupport));

    // The stand-in: output 0 gets the key (twice a second key channel), further channel c gets 10 * (c + 1).
    for (AAX_EStemFormat stem : {AAX_eStemFormat_Mono, AAX_eStemFormat_Stereo}) {
        const size_t main = stem == AAX_eStemFormat_Mono ? 1 : 2;
        Rig rig(stem, main, main + 3, 3000);  // cut at 2048
        std::vector<float>& keyIn = rig.in[main];
        for (size_t i = 0; i < keyIn.size(); ++i) keyIn[i] = static_cast<float>(i);
        const auto further = [&] { return all(rig.out[main], 10.f) && all(rig.out[main + 1], 20.f) && all(rig.out[main + 2], 30.f); };
        rig.run();  // side-chain field 0: no key connected
        CHECK(all(rig.out[0], 0.f) && further());
        rig.sideChain = static_cast<int32_t>(main);
        rig.run();
        CHECK(rig.out[0] == keyIn && further());
        if (main == 2) CHECK(all(rig.out[1], 0.f));
        // Bypass goes on: the main output fades to dry, the further outputs are silent at once.
        std::fill(keyIn.begin(), keyIn.end(), 1.f);
        rig.run();
        rig.packet.get()->bypass = 1;
        rig.run();
        CHECK(rig.out[0][0] > 0.9f && rig.out[0][0] < 1.f && rig.out[0][2999] == 0.f);
        for (size_t a = 0; a < 3; ++a) CHECK(all(rig.out[main + a], 0.f));
        rig.packet.get()->bypass = 0;
        rig.run();
        rig.run();
        CHECK(all(rig.out[0], 1.f) && further());
        // The engine refuses the block (its list is another one now): silence, not the old data.
        list({wideKey}, {kick});
        rig.run();
        for (const auto& channel : rig.out) CHECK(all(channel, 0.f));
        list({wideKey}, {room, kick});
    }
    std::puts("AAX buses: one listed sidechain reads the key at its samples, and silence without one; stereo and mono outputs follow a mono and a stereo main; bypass silences them at once; a refused block is silent");
}
#endif

int main(int argc, char** argv) {
    CHECK(argc == 2);
    const std::string which = argv[1];
#ifdef OP_STUB_PARAMS
    CHECK(which == "stub");
    stub();
#else
    CHECK(which == "drums" || which == "keys" || which == "plain");
    if (which == "drums") drums();
    else if (which == "keys") keys();
    else plain();
#endif
    std::printf("AAX buses proof (%s), not in Pro Tools: PASS\n", which.c_str());
    return 0;
}
