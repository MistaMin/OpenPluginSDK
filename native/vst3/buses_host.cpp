// SPDX-License-Identifier: MIT
// The several-buses proof (road map 1.2) through the VST3 shell, over the two examples
// with a bus list and one plugin without:
//
//   Drum Outs (examples/aux_outputs): a stereo main output and two mono aux outputs.
//     A note-on for key 38 must click on the second aux output, at its sample, and
//     nowhere else; the host cannot arrange a bus the plugin did not list.
//   Two Keys (examples/two_sidechains): two sidechain inputs. The plugin writes the
//     peak of the first on the left main channel and of the second on the right.
//   Any plugin without a list (the shell's own example): one main bus each way.
//
// Not a DAW test.
//
//   VST3BusesProof <Drum Outs.vst3> <Two Keys.vst3> <a plugin without a list.vst3>
#include <CoreFoundation/CoreFoundation.h>
#include "pluginterfaces/base/funknown.h"
#include "pluginterfaces/base/ipluginbase.h"
#include "pluginterfaces/vst/ivstaudioprocessor.h"
#include "pluginterfaces/vst/ivstcomponent.h"
#include "pluginterfaces/vst/ivstevents.h"
#include "pluginterfaces/vst/vstspeaker.h"
#include "public.sdk/source/vst/hosting/parameterchanges.h"
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <string>
#include <vector>
using namespace Steinberg;
using namespace Steinberg::Vst;

#define CHECK(cond) do { if (!(cond)) { std::fprintf(stderr, "VST3 buses proof failed line %d: %s\n", __LINE__, #cond); std::exit(1); } } while (0)
constexpr int kBlock = 512;
constexpr int kFrames = 64;
constexpr ParamID kBypassId = 0x42595053;  // the shell's bypass parameter
using Audio = std::vector<std::vector<float>>;

// The note-ons of one block.
struct Notes : IEventList {
    std::vector<Event> events;
    void add(int32 offset, int16 pitch) {
        Event e{};
        e.type = Event::kNoteOnEvent;
        e.sampleOffset = offset;
        e.noteOn.pitch = pitch;
        e.noteOn.velocity = 1.0f;
        e.noteOn.noteId = -1;
        events.push_back(e);
    }
    int32 PLUGIN_API getEventCount() SMTG_OVERRIDE { return static_cast<int32>(events.size()); }
    tresult PLUGIN_API getEvent(int32 index, Event& e) SMTG_OVERRIDE {
        if (index < 0 || index >= getEventCount()) return kResultFalse;
        e = events[static_cast<size_t>(index)];
        return kResultOk;
    }
    tresult PLUGIN_API addEvent(Event&) SMTG_OVERRIDE { return kResultFalse; }
    tresult PLUGIN_API queryInterface(const TUID, void** obj) SMTG_OVERRIDE { *obj = nullptr; return kNoInterface; }
    uint32 PLUGIN_API addRef() SMTG_OVERRIDE { return 1; }
    uint32 PLUGIN_API release() SMTG_OVERRIDE { return 1; }
};

struct Plug {
    CFBundleRef bundle = nullptr;
    bool (*exitFn)() = nullptr;
    IPluginFactory* factory = nullptr;
    IComponent* component = nullptr;
    IAudioProcessor* processor = nullptr;
    bool active = false;

    explicit Plug(const char* path) {
        CFURLRef url = CFURLCreateFromFileSystemRepresentation(nullptr, reinterpret_cast<const UInt8*>(path), static_cast<CFIndex>(std::strlen(path)), true);
        CHECK(url);
        bundle = CFBundleCreate(nullptr, url);
        CFRelease(url);
        CHECK(bundle && CFBundleLoadExecutable(bundle));
        auto entry = reinterpret_cast<bool (*)(CFBundleRef)>(CFBundleGetFunctionPointerForName(bundle, CFSTR("bundleEntry")));
        exitFn = reinterpret_cast<bool (*)()>(CFBundleGetFunctionPointerForName(bundle, CFSTR("bundleExit")));
        auto getFactory = reinterpret_cast<IPluginFactory* (*)()>(CFBundleGetFunctionPointerForName(bundle, CFSTR("GetPluginFactory")));
        CHECK(entry && exitFn && getFactory && entry(bundle));
        factory = getFactory();
        CHECK(factory);
        bool found = false;
        for (int32 i = 0; i < factory->countClasses() && !found; ++i) {
            PClassInfo info{};
            CHECK(factory->getClassInfo(i, &info) == kResultOk);
            if (std::strcmp(info.category, kVstAudioEffectClass) != 0) continue;
            CHECK(factory->createInstance(info.cid, IComponent::iid, reinterpret_cast<void**>(&component)) == kResultOk && component);
            found = true;
        }
        CHECK(found);
        CHECK(component->initialize(nullptr) == kResultOk);
        CHECK(component->queryInterface(IAudioProcessor::iid, reinterpret_cast<void**>(&processor)) == kResultOk && processor);
    }
    ~Plug() {
        if (active) stop();
        processor->release();
        component->terminate();
        component->release();
        factory->release();
        exitFn();
        CFRelease(bundle);
    }
    struct BusDesc { std::string name; int32 channels; BusType type; };
    std::vector<BusDesc> buses(BusDirection dir) {
        std::vector<BusDesc> list;
        for (int32 i = 0; i < component->getBusCount(kAudio, dir); ++i) {
            BusInfo info{};
            CHECK(component->getBusInfo(kAudio, dir, i, info) == kResultOk);
            std::string name;
            for (int k = 0; k < 128 && info.name[k]; ++k) name.push_back(static_cast<char>(info.name[k]));
            list.push_back({name, info.channelCount, info.busType});
        }
        return list;
    }
    SpeakerArrangement arrangementOf(BusDirection dir, int32 bus) {
        SpeakerArrangement arr = ~0ull;
        CHECK(processor->getBusArrangement(dir, bus, arr) == kResultTrue);
        return arr;
    }
    void start() {
        for (int32 i = 0; i < component->getBusCount(kAudio, kInput); ++i) CHECK(component->activateBus(kAudio, kInput, i, true) == kResultOk);
        for (int32 i = 0; i < component->getBusCount(kAudio, kOutput); ++i) CHECK(component->activateBus(kAudio, kOutput, i, true) == kResultOk);
        for (int32 i = 0; i < component->getBusCount(kEvent, kInput); ++i) CHECK(component->activateBus(kEvent, kInput, i, true) == kResultOk);
        ProcessSetup setup{kRealtime, kSample32, kBlock, 48000.0};
        CHECK(processor->setupProcessing(setup) == kResultOk);
        CHECK(component->setActive(true) == kResultOk);
        CHECK(processor->setProcessing(true) == kResultOk);
        active = true;
    }
    void stop() {
        CHECK(processor->setProcessing(false) == kResultOk);
        CHECK(component->setActive(false) == kResultOk);
        active = false;
    }
    // One block. Each bus is its channels; an empty bus is one the host switched off
    // (no channels, no buffers). Output buffers start with old data (7), and every
    // output bus is flagged silent, which a written bus must clear.
    Audio process(const std::vector<Audio>& in, std::vector<Audio>& out, Notes* notes = nullptr, ParameterChanges* params = nullptr, tresult expected = kResultOk) {
        std::vector<std::vector<float*>> inPtrs(in.size()), outPtrs(out.size());
        std::vector<AudioBusBuffers> inputs(in.size()), outputs(out.size());
        std::vector<Audio> inCopy = in;
        for (size_t b = 0; b < in.size(); ++b) {
            for (auto& c : inCopy[b]) inPtrs[b].push_back(c.data());
            inputs[b].numChannels = static_cast<int32>(inCopy[b].size());
            inputs[b].channelBuffers32 = inPtrs[b].empty() ? nullptr : inPtrs[b].data();
        }
        for (size_t b = 0; b < out.size(); ++b) {
            for (auto& c : out[b]) {
                c.assign(kFrames, 7.0f);
                outPtrs[b].push_back(c.data());
            }
            outputs[b].numChannels = static_cast<int32>(out[b].size());
            outputs[b].channelBuffers32 = outPtrs[b].empty() ? nullptr : outPtrs[b].data();
            outputs[b].silenceFlags = ~0ull;
        }
        ProcessData data{};
        data.processMode = kRealtime;
        data.symbolicSampleSize = kSample32;
        data.numSamples = kFrames;
        data.numInputs = static_cast<int32>(inputs.size());
        data.inputs = inputs.empty() ? nullptr : inputs.data();
        data.numOutputs = static_cast<int32>(outputs.size());
        data.outputs = outputs.data();
        data.inputEvents = notes;
        data.inputParameterChanges = params;
        CHECK(processor->process(data) == expected);
        for (size_t b = 0; b < out.size(); ++b)
            if (!out[b].empty()) CHECK((outputs[b].silenceFlags == 0) == (expected == kResultOk));
        return out.empty() ? Audio{} : out[0];
    }
};

static Audio bus(size_t channels, float level = 0.0f) { return Audio(channels, std::vector<float>(kFrames, level)); }
static bool all(const std::vector<float>& channel, float value) {
    for (float sample : channel)
        if (sample != value) return false;
    return true;
}
// Silent but for `value` at `frame`.
static bool click(const std::vector<float>& channel, int frame, float value) {
    for (int i = 0; i < kFrames; ++i)
        if (channel[static_cast<size_t>(i)] != (i == frame ? value : 0.0f)) return false;
    return true;
}

static void drumOuts(const char* path) {
    using namespace SpeakerArr;
    Plug p(path);
    CHECK(p.buses(kInput).empty());
    const auto outs = p.buses(kOutput);
    CHECK(outs.size() == 3);
    CHECK(outs[0].name == "Output" && outs[0].channels == 2 && outs[0].type == kMain);
    CHECK(outs[1].name == "Kick" && outs[1].channels == 1 && outs[1].type == kAux);
    CHECK(outs[2].name == "Snare" && outs[2].channels == 1 && outs[2].type == kAux);

    // The host arranges the listed buses and no others.
    SpeakerArrangement listed[] = {kStereo, kMono, kMono, kMono};
    CHECK(p.processor->setBusArrangements(nullptr, 0, listed, 3) == kResultTrue);
    CHECK(p.processor->setBusArrangements(nullptr, 0, listed, 1) == kResultTrue);
    CHECK(p.processor->setBusArrangements(nullptr, 0, listed, 4) == kResultFalse);  // a bus more than listed
    SpeakerArrangement wide[] = {kStereo, kStereo, kMono};
    CHECK(p.processor->setBusArrangements(nullptr, 0, wide, 3) == kResultFalse);    // Kick is mono
    SpeakerArrangement in = kStereo;
    CHECK(p.processor->setBusArrangements(&in, 1, listed, 3) == kResultFalse);      // no input was listed
    CHECK(p.arrangementOf(kOutput, 0) == kStereo && p.arrangementOf(kOutput, 1) == kMono && p.arrangementOf(kOutput, 2) == kMono);
    std::puts("VST3 buses: Drum Outs lists Output (stereo), Kick and Snare (mono aux); a fourth bus, a stereo Kick and an input are refused");

    p.start();
    // A main click (key 60) at sample 3 splits the block; the Snare click (key 38) is at 5.
    Notes notes;
    notes.add(3, 60);
    notes.add(5, 38);
    std::vector<Audio> out = {bus(2), bus(1), bus(1)};
    // A bypass point at sample 4 (bypass stays off) makes the shell cut the block there:
    // the Snare click is in the second piece.
    ParameterChanges params;
    int32 index = 0;
    IParamValueQueue* queue = params.addParameterData(kBypassId, index);
    CHECK(queue && queue->addPoint(4, 0.0, index) == kResultOk);
    p.process({}, out, &notes, &params);
    CHECK(click(out[0][0], 3, 1.0f) && click(out[0][1], 3, 1.0f));
    CHECK(all(out[1][0], 0.0f));
    CHECK(click(out[2][0], 5, 1.0f));
    std::puts("VST3 buses: a Snare click is on aux output 2 at its sample; main has only its own click, Kick is silent");

    // Kick switched off by the host: no buffers. Snare keeps its place.
    Notes both;
    both.add(1, 36);
    both.add(5, 38);
    out = {bus(2), Audio{}, bus(1)};
    p.process({}, out, &both);
    CHECK(all(out[0][0], 0.0f) && click(out[2][0], 5, 1.0f));
    // A host that passes the main bus only.
    out = {bus(2)};
    p.process({}, out, &both);
    CHECK(all(out[0][0], 0.0f) && all(out[0][1], 0.0f));
    // A block with no note: every bus silent, not the old data.
    out = {bus(2), bus(1), bus(1)};
    p.process({}, out);
    CHECK(all(out[0][0], 0.0f) && all(out[1][0], 0.0f) && all(out[2][0], 0.0f));
    // Bypassed from the first sample: the further outputs are silent, clicks included.
    ParameterChanges bypass;
    queue = bypass.addParameterData(kBypassId, index);
    CHECK(queue && queue->addPoint(0, 1.0, index) == kResultOk);
    p.process({}, out, &both, &bypass);
    CHECK(all(out[1][0], 0.0f) && all(out[2][0], 0.0f));
    // The main output switched off (no channels) with the further outputs on: the block is
    // refused, and the further outputs are silent and flagged so, not the old data.
    out = {Audio{}, bus(1), bus(1)};
    p.process({}, out, &both, nullptr, kResultFalse);
    CHECK(all(out[1][0], 0.0f) && all(out[2][0], 0.0f));
    p.stop();
    std::puts("VST3 buses: a switched-off Kick is skipped and Snare keeps its place; unwritten buses come back silent; bypass silences the further outputs; a refused block leaves them silent");
}

static void twoKeys(const char* path) {
    using namespace SpeakerArr;
    Plug p(path);
    const auto ins = p.buses(kInput);
    CHECK(ins.size() == 3 && p.buses(kOutput).size() == 1);
    CHECK(ins[0].name == "Input" && ins[0].channels == 2 && ins[0].type == kMain);
    CHECK(ins[1].name == "Key A" && ins[1].channels == 2 && ins[1].type == kAux);
    CHECK(ins[2].name == "Key B" && ins[2].channels == 1 && ins[2].type == kAux);
    SpeakerArrangement listed[] = {kStereo, kStereo, kMono, kMono};
    SpeakerArrangement out = kStereo;
    CHECK(p.processor->setBusArrangements(listed, 3, &out, 1) == kResultTrue);
    CHECK(p.processor->setBusArrangements(listed, 4, &out, 1) == kResultFalse);     // a third sidechain
    SpeakerArrangement swapped[] = {kStereo, kMono, kStereo};
    CHECK(p.processor->setBusArrangements(swapped, 3, &out, 1) == kResultFalse);
    CHECK(p.arrangementOf(kInput, 1) == kStereo && p.arrangementOf(kInput, 2) == kMono);

    p.start();
    std::vector<Audio> main = {bus(2)};
    // Key A carries its level on its second channel only.
    auto keyA = [](float level) { Audio a = bus(2); a[1].assign(kFrames, level); return a; };
    Audio got = p.process({bus(2), keyA(0.5f), bus(1, 0.25f)}, main);
    CHECK(all(got[0], 0.5f) && all(got[1], 0.25f));
    got = p.process({bus(2), keyA(0.25f), bus(1, 0.5f)}, main);
    CHECK(all(got[0], 0.25f) && all(got[1], 0.5f));
    // Key B switched off, then not passed at all: silence, not the last block.
    got = p.process({bus(2), keyA(0.125f), Audio{}}, main);
    CHECK(all(got[0], 0.125f) && all(got[1], 0.0f));
    got = p.process({bus(2), keyA(0.5f)}, main);
    CHECK(all(got[0], 0.5f) && all(got[1], 0.0f));
    // Key A off, Key B on: B keeps its place.
    got = p.process({bus(2), Audio{}, bus(1, 0.75f)}, main);
    CHECK(all(got[0], 0.0f) && all(got[1], 0.75f));
    p.stop();
    std::puts("VST3 buses: Two Keys meters Key A and Key B apart; swapped inputs swap them; a missing sidechain is silent; a third is refused");
}

static void plain(const char* path) {
    Plug p(path);
    const auto ins = p.buses(kInput), outs = p.buses(kOutput);
    CHECK(ins.size() == 1 && outs.size() == 1);
    CHECK(ins[0].channels == 2 && ins[0].type == kMain && outs[0].channels == 2 && outs[0].type == kMain);
    std::puts("VST3 buses: a plugin without a list is one stereo bus each way");
}

int main(int argc, char** argv) {
    CHECK(argc == 4);
    drumOuts(argv[1]);
    twoKeys(argv[2]);
    plain(argv[3]);
    std::puts("VST3 buses proof: PASS");
    return 0;
}
