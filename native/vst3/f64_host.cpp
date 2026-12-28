// SPDX-License-Identifier: MIT
// 64-bit audio through the VST3 shell, over latency_stub.cpp built with OP_STUB_F64 (a
// stand-in that takes doubles, scales them by its level and reports 37 samples of latency).
// The input holds samples that float cannot hold (1 + 2^-40 plus the sample index), so any
// float on the way changes the bits: processed, fully bypassed (the input 37 samples
// earlier) and through a block longer than the prepared size. A 32-bit activation of the
// same plugin still works, and a block of the other width is refused.
//
//   ctest --test-dir build-shell -R vst3_f64_proof --output-on-failure
#include "proof_shell.h"
#include <CoreFoundation/CoreFoundation.h>
#include "pluginterfaces/base/ipluginbase.h"
#include "pluginterfaces/vst/ivstaudioprocessor.h"
#include "pluginterfaces/vst/ivstcomponent.h"
#include "pluginterfaces/vst/ivsteditcontroller.h"
#include "public.sdk/source/vst/hosting/parameterchanges.h"
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <vector>
using namespace Steinberg;
using namespace Steinberg::Vst;
#define CHECK(cond) do { if (!(cond)) { std::fprintf(stderr, "VST3 f64 proof failed line %d: %s\n", __LINE__, #cond); std::exit(1); } } while (0)

namespace {
constexpr int kLatency = 37;
// Not exact in float: it rounds to 1.0 there.
const double kX = 1.0 + 1.0 / 1099511627776.0;
double inputAt(int t) { return t < 0 ? 0.0 : kX + t; }
bool same(double a, double b) { return std::memcmp(&a, &b, sizeof(double)) == 0; }

// One stereo block on doubles from global sample `start`; a non-null `change` sets `id` at sample 0.
tresult run64(IAudioProcessor* processor, int start, int frames, bool inPlace, ParamID id, const double* change, std::vector<double>& out) {
    std::vector<double> inL(frames), inR(frames), outL(frames), outR(frames);
    for (int i = 0; i < frames; ++i) inL[i] = inR[i] = inputAt(start + i);
    double* inPtrs[] = {inL.data(), inR.data()};
    double* outPtrs[] = {inPlace ? inL.data() : outL.data(), inPlace ? inR.data() : outR.data()};
    AudioBusBuffers input{};
    input.numChannels = 2;
    input.channelBuffers64 = inPtrs;
    AudioBusBuffers output{};
    output.numChannels = 2;
    output.channelBuffers64 = outPtrs;
    ParameterChanges changes;
    if (change) {
        int32 index = 0;
        changes.addParameterData(id, index)->addPoint(0, *change, index);
    }
    ProcessData data{};
    data.processMode = kRealtime;
    data.symbolicSampleSize = kSample64;
    data.numSamples = frames;
    data.numInputs = data.numOutputs = 1;
    data.inputs = &input;
    data.outputs = &output;
    data.inputParameterChanges = change ? &changes : nullptr;
    const tresult result = processor->process(data);
    out = inPlace ? inL : outL;
    const std::vector<double>& right = inPlace ? inR : outR;
    if (result == kResultOk) CHECK(std::memcmp(out.data(), right.data(), frames * sizeof(double)) == 0);
    return result;
}
tresult run32(IAudioProcessor* processor, int frames, std::vector<float>& out) {
    std::vector<float> inL(frames, 0.25f), inR(frames, 0.25f), outR(frames);
    out.assign(frames, 9.0f);
    float* inPtrs[] = {inL.data(), inR.data()};
    float* outPtrs[] = {out.data(), outR.data()};
    AudioBusBuffers input{};
    input.numChannels = 2;
    input.channelBuffers32 = inPtrs;
    AudioBusBuffers output{};
    output.numChannels = 2;
    output.channelBuffers32 = outPtrs;
    ProcessData data{};
    data.processMode = kRealtime;
    data.symbolicSampleSize = kSample32;
    data.numSamples = frames;
    data.numInputs = data.numOutputs = 1;
    data.inputs = &input;
    data.outputs = &output;
    return processor->process(data);
}
}

int main(int argc, char** argv) {
    CHECK(argc == 2);
    CHECK(static_cast<double>(static_cast<float>(kX)) != kX);
    CFURLRef url = CFURLCreateFromFileSystemRepresentation(nullptr, reinterpret_cast<const UInt8*>(argv[1]), static_cast<CFIndex>(std::strlen(argv[1])), true);
    CHECK(url);
    CFBundleRef bundle = CFBundleCreate(nullptr, url);
    CFRelease(url);
    CHECK(bundle && CFBundleLoadExecutable(bundle));
    auto entry = reinterpret_cast<bool (*)(CFBundleRef)>(CFBundleGetFunctionPointerForName(bundle, CFSTR("bundleEntry")));
    auto exitFn = reinterpret_cast<bool (*)()>(CFBundleGetFunctionPointerForName(bundle, CFSTR("bundleExit")));
    auto getFactory = reinterpret_cast<IPluginFactory* (*)()>(CFBundleGetFunctionPointerForName(bundle, CFSTR("GetPluginFactory")));
    CHECK(entry && exitFn && getFactory && entry(bundle));
    IPluginFactory* factory = getFactory();
    CHECK(factory);
    TUID effectId{};
    bool found = false;
    for (int32 i = 0; i < factory->countClasses(); ++i) {
        PClassInfo info{};
        CHECK(factory->getClassInfo(i, &info) == kResultOk);
        if (std::strcmp(info.category, kVstAudioEffectClass) == 0) {
            std::memcpy(effectId, info.cid, 16);
            found = true;
        }
    }
    CHECK(found);
    for (bool inPlace : {false, true}) {
        IComponent* component = nullptr;
        CHECK(factory->createInstance(effectId, IComponent::iid, reinterpret_cast<void**>(&component)) == kResultOk && component);
        CHECK(component->initialize(nullptr) == kResultOk);
        IAudioProcessor* processor = nullptr;
        CHECK(component->queryInterface(IAudioProcessor::iid, reinterpret_cast<void**>(&processor)) == kResultOk && processor);
        TUID controllerId{};
        CHECK(component->getControllerClassId(controllerId) == kResultOk);
        IEditController* controller = nullptr;
        CHECK(factory->createInstance(controllerId, IEditController::iid, reinterpret_cast<void**>(&controller)) == kResultOk && controller);
        CHECK(controller->initialize(nullptr) == kResultOk);
        ParamID bypassId = 0, levelId = 0;
        bool haveBypass = false, haveLevel = false;
        for (int32 i = 0; i < controller->getParameterCount(); ++i) {
            ParameterInfo host{};
            CHECK(controller->getParameterInfo(i, host) == kResultOk);
            if (host.flags & ParameterInfo::kIsBypass) { bypassId = host.id; haveBypass = true; }
            else if (!haveLevel && (host.flags & ParameterInfo::kCanAutomate) && !(host.flags & ParameterInfo::kIsProgramChange)) { levelId = host.id; haveLevel = true; }
        }
        CHECK(haveBypass && haveLevel);
        CHECK(processor->canProcessSampleSize(kSample32) == kResultTrue);
        CHECK(processor->canProcessSampleSize(kSample64) == kResultTrue);
        SpeakerArrangement arrangement = SpeakerArr::kStereo;
        CHECK(processor->setBusArrangements(&arrangement, 1, &arrangement, 1) == kResultOk);
        CHECK(component->activateBus(kAudio, kInput, 0, true) == kResultOk);
        CHECK(component->activateBus(kAudio, kOutput, 0, true) == kResultOk);
        ProcessSetup setup{kRealtime, kSample64, 512, 48000.0};
        CHECK(processor->setupProcessing(setup) == kResultOk);
        CHECK(component->setActive(true) == kResultOk);
        CHECK(processor->setProcessing(true) == kResultOk);
        CHECK(static_cast<int>(processor->getLatencySamples()) == kLatency);

        std::vector<double> out;
        std::vector<float> out32;
        // A 32-bit block in a 64-bit activation is refused, and nothing is written.
        CHECK(run32(processor, 64, out32) != kResultOk);
        CHECK(out32[0] == 9.0f && out32[63] == 9.0f);

        int start = 0;
        const double one = 1.0, half = 0.5, on = 1.0, off = 0.0;
        // Level 1: the sample comes back unchanged. 1300 frames is longer than the prepared 512,
        // so the shell cuts the block and every piece starts at its own offset.
        for (int frames : {1300, 61, 7}) {
            CHECK(run64(processor, start, frames, inPlace, levelId, start == 0 ? &one : nullptr, out) == kResultOk);
            for (int i = 0; i < frames; ++i) CHECK(same(out[i], inputAt(start + i)));
            start += frames;
        }
        // Level 0.5: processed in double.
        CHECK(run64(processor, start, 300, inPlace, levelId, &half, out) == kResultOk);
        for (int i = 0; i < 300; ++i) CHECK(same(out[i], inputAt(start + i) * 0.5));
        start += 300;
        // Bypass: a 10 ms fade (480 samples) between the two signals, then the input 37 samples earlier, exactly.
        CHECK(run64(processor, start, 500, inPlace, bypassId, &on, out) == kResultOk);
        for (int i = 0; i < 500; ++i) {
            const double wet = inputAt(start + i) * 0.5, dry = inputAt(start + i - kLatency);
            CHECK(out[i] >= wet && out[i] <= dry);
            if (i >= 480) CHECK(same(out[i], dry));
        }
        start += 500;
        for (int frames : {513 - 1, 33, 1024}) {
            CHECK(run64(processor, start, frames, inPlace, bypassId, nullptr, out) == kResultOk);
            for (int i = 0; i < frames; ++i) CHECK(same(out[i], inputAt(start + i - kLatency)));
            start += frames;
        }
        // And back: processed again once the fade is over.
        CHECK(run64(processor, start, 500, inPlace, bypassId, &off, out) == kResultOk);
        for (int i = 480; i < 500; ++i) CHECK(same(out[i], inputAt(start + i) * 0.5));
        start += 500;

        // The same instance activated for 32 bits: float blocks run, a 64-bit block is refused.
        CHECK(processor->setProcessing(false) == kResultOk);
        CHECK(component->setActive(false) == kResultOk);
        setup.symbolicSampleSize = kSample32;
        CHECK(processor->setupProcessing(setup) == kResultOk);
        CHECK(component->setActive(true) == kResultOk);
        CHECK(processor->setProcessing(true) == kResultOk);
        CHECK(run32(processor, 64, out32) == kResultOk);
        for (float sample : out32) CHECK(sample == 0.125f);
        CHECK(run64(processor, start, 64, inPlace, bypassId, nullptr, out) != kResultOk);
        // Back to 64 bits, bypassed from the first sample: the delay starts empty, with no audio of the earlier activation.
        CHECK(processor->setProcessing(false) == kResultOk);
        CHECK(component->setActive(false) == kResultOk);
        setup.symbolicSampleSize = kSample64;
        CHECK(processor->setupProcessing(setup) == kResultOk);
        CHECK(component->setActive(true) == kResultOk);
        CHECK(processor->setProcessing(true) == kResultOk);
        CHECK(run64(processor, 0, 100, inPlace, bypassId, &on, out) == kResultOk);
        CHECK(run64(processor, 100, 500, inPlace, bypassId, nullptr, out) == kResultOk);
        CHECK(run64(processor, 600, 100, inPlace, bypassId, nullptr, out) == kResultOk);
        for (int i = 0; i < 100; ++i) CHECK(same(out[i], inputAt(600 + i - kLatency)));

        CHECK(processor->setProcessing(false) == kResultOk);
        CHECK(component->setActive(false) == kResultOk);
        processor->release();
        CHECK(controller->terminate() == kResultOk);
        controller->release();
        CHECK(component->terminate() == kResultOk);
        component->release();
    }
    // The sidechain (the stand-in's mono aux bus): its doubles reach the plugin, which copies them
    // to the right output. 1300 frames against a prepared 512, so each piece reads its own offset.
    {
        IComponent* component = nullptr;
        CHECK(factory->createInstance(effectId, IComponent::iid, reinterpret_cast<void**>(&component)) == kResultOk && component);
        CHECK(component->initialize(nullptr) == kResultOk);
        IAudioProcessor* processor = nullptr;
        CHECK(component->queryInterface(IAudioProcessor::iid, reinterpret_cast<void**>(&processor)) == kResultOk && processor);
        CHECK(component->getBusCount(kAudio, kInput) == 2);
        SpeakerArrangement ins[] = {SpeakerArr::kStereo, SpeakerArr::kMono}, outArr = SpeakerArr::kStereo;
        CHECK(processor->setBusArrangements(ins, 2, &outArr, 1) == kResultOk);
        CHECK(component->activateBus(kAudio, kInput, 0, true) == kResultOk);
        CHECK(component->activateBus(kAudio, kInput, 1, true) == kResultOk);
        CHECK(component->activateBus(kAudio, kOutput, 0, true) == kResultOk);
        ProcessSetup setup{kRealtime, kSample64, 512, 48000.0};
        CHECK(processor->setupProcessing(setup) == kResultOk);
        CHECK(component->setActive(true) == kResultOk);
        CHECK(processor->setProcessing(true) == kResultOk);
        const int frames = 1300;
        std::vector<double> inL(frames), inR(frames), side(frames), outL(frames), outR(frames);
        for (int i = 0; i < frames; ++i) {
            inL[i] = inR[i] = inputAt(i);
            side[i] = kX * 3.0 + i;
        }
        double* inPtrs[] = {inL.data(), inR.data()};
        double* sidePtrs[] = {side.data()};
        double* outPtrs[] = {outL.data(), outR.data()};
        AudioBusBuffers inputs[2]{};
        inputs[0].numChannels = 2;
        inputs[0].channelBuffers64 = inPtrs;
        inputs[1].numChannels = 1;
        inputs[1].channelBuffers64 = sidePtrs;
        AudioBusBuffers output{};
        output.numChannels = 2;
        output.channelBuffers64 = outPtrs;
        ProcessData data{};
        data.processMode = kRealtime;
        data.symbolicSampleSize = kSample64;
        data.numSamples = frames;
        data.numInputs = 2;
        data.numOutputs = 1;
        data.inputs = inputs;
        data.outputs = &output;
        CHECK(processor->process(data) == kResultOk);
        for (int i = 0; i < frames; ++i) {
            CHECK(same(outL[i], inputAt(i) * 0.5));
            CHECK(same(outR[i], side[i]));
        }
        CHECK(processor->setProcessing(false) == kResultOk);
        CHECK(component->setActive(false) == kResultOk);
        processor->release();
        CHECK(component->terminate() == kResultOk);
        component->release();
    }
    factory->release();
    CHECK(exitFn());
    CFRelease(bundle);
    std::puts("VST3 f64 proof: kSample64 accepted for a plugin that opted in; 1 + 2^-40 comes back bit-equal processed, bypassed (delayed by the latency), on the sidechain and across cut blocks; 32-bit activation still runs; a block of the other width is refused: PASS");
    return 0;
}
