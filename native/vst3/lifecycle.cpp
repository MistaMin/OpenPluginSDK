// SPDX-License-Identifier: MIT
// Proves that the VST3 shell survives a host that calls setActive from two threads at once while
// a third thread runs process. The standard says a host must not; REAPER does it when it sets up
// a hidden ARA instance (its main thread through a channel change, its audio thread inside its
// own process call), and before the shell took that into account the two calls destroyed the
// same engine: a double free, or a block running on an engine being freed.
//
//   VST3LifeProof <bundle> [rounds]
// Run from the native build (see native/CMakeLists.txt):
//   ctest --test-dir build-shell -R vst3_lifecycle_proof --output-on-failure
#include <CoreFoundation/CoreFoundation.h>
#include "pluginterfaces/base/funknown.h"
#include "pluginterfaces/base/ipluginbase.h"
#include "pluginterfaces/vst/ivstaudioprocessor.h"
#include "pluginterfaces/vst/ivstcomponent.h"
#include <atomic>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <thread>
#include <vector>
using namespace Steinberg;
using namespace Steinberg::Vst;

#define CHECK(cond) do { if (!(cond)) { std::fprintf(stderr, "VST3 lifecycle proof failed line %d: %s\n", __LINE__, #cond); std::exit(1); } } while (0)

constexpr int32 kFrames = 256;

// One block of a stereo sine through the processor; its result.
static tresult block(IAudioProcessor* processor, std::vector<float>& l, std::vector<float>& r, long n) {
    for (int32 i = 0; i < kFrames; ++i) l[i] = r[i] = 0.25f * static_cast<float>(((n * kFrames + i) % 97) - 48) / 48.0f;
    float* ptrs[] = {l.data(), r.data()};
    AudioBusBuffers input{}, output{};
    input.numChannels = output.numChannels = 2;
    input.channelBuffers32 = output.channelBuffers32 = ptrs;
    ProcessData data{};
    data.processMode = kRealtime;
    data.symbolicSampleSize = kSample32;
    data.numSamples = kFrames;
    data.numInputs = data.numOutputs = 1;
    data.inputs = &input;
    data.outputs = &output;
    return processor->process(data);
}

int main(int argc, char** argv) {
    CHECK(argc == 2 || argc == 3);
    const int rounds = argc == 3 ? std::atoi(argv[2]) : 200;
    CHECK(rounds > 0);
    CFURLRef url = CFURLCreateFromFileSystemRepresentation(nullptr, reinterpret_cast<const UInt8*>(argv[1]), static_cast<CFIndex>(std::strlen(argv[1])), true);
    CHECK(url);
    CFBundleRef bundle = CFBundleCreate(nullptr, url);
    CFRelease(url);
    CHECK(bundle && CFBundleLoadExecutable(bundle));
    auto entry = reinterpret_cast<bool (*)(CFBundleRef)>(CFBundleGetFunctionPointerForName(bundle, CFSTR("bundleEntry")));
    auto getFactory = reinterpret_cast<IPluginFactory* (*)()>(CFBundleGetFunctionPointerForName(bundle, CFSTR("GetPluginFactory")));
    CHECK(entry && getFactory && entry(bundle));
    IPluginFactory* factory = getFactory();
    CHECK(factory);
    TUID id{};
    bool found = false;
    for (int32 i = 0; i < factory->countClasses(); ++i) {
        PClassInfo info{};
        CHECK(factory->getClassInfo(i, &info) == kResultOk);
        if (std::strcmp(info.category, kVstAudioEffectClass) == 0) {
            std::memcpy(id, info.cid, 16);
            found = true;
        }
    }
    CHECK(found);
    IComponent* component = nullptr;
    CHECK(factory->createInstance(id, IComponent::iid, reinterpret_cast<void**>(&component)) == kResultOk && component);
    CHECK(component->initialize(nullptr) == kResultOk);
    IAudioProcessor* processor = nullptr;
    CHECK(component->queryInterface(IAudioProcessor::iid, reinterpret_cast<void**>(&processor)) == kResultOk && processor);
    SpeakerArrangement stereo = SpeakerArr::kStereo;
    CHECK(processor->setBusArrangements(&stereo, 1, &stereo, 1) == kResultOk);
    CHECK(component->activateBus(kAudio, kInput, 0, true) == kResultOk);
    CHECK(component->activateBus(kAudio, kOutput, 0, true) == kResultOk);
    ProcessSetup setup{kRealtime, kSample32, kFrames, 48000.0};
    CHECK(processor->setupProcessing(setup) == kResultOk);
    CHECK(component->setActive(true) == kResultOk);
    CHECK(processor->setProcessing(true) == kResultOk);

    // A third thread processes all along: a block either runs on a whole engine or finds none.
    std::atomic<bool> stop{false};
    std::atomic<long> blocks{0}, ran{0};
    std::thread audio([&] {
        std::vector<float> l(kFrames), r(kFrames);
        for (long n = 0; !stop.load(); ++n) {
            if (block(processor, l, r, n) == kResultOk) ran.fetch_add(1);
            blocks.fetch_add(1);
        }
    });
    // Two threads switch the instance off and on, at the same time, `rounds` times each.
    std::atomic<int> ready{0};
    auto flip = [&] {
        ready.fetch_add(1);
        while (ready.load() < 2) std::this_thread::yield();
        for (int i = 0; i < rounds; ++i) {
            component->setActive(false);
            component->setActive(true);
        }
    };
    std::thread a(flip), b(flip);
    a.join();
    b.join();
    stop.store(true);
    audio.join();

    // Both ended with setActive(true): the instance is active and processes.
    std::vector<float> l(kFrames), r(kFrames);
    CHECK(block(processor, l, r, 0) == kResultOk);
    CHECK(processor->setProcessing(false) == kResultOk);
    CHECK(component->setActive(false) == kResultOk);
    processor->release();
    CHECK(component->terminate() == kResultOk);
    component->release();
    factory->release();
    std::printf("VST3 lifecycle proof: %d rounds of setActive(false) and setActive(true) on two threads at once, "
                "%ld blocks on a third (%ld with an engine): no engine destroyed twice or used while destroyed\n",
                rounds, blocks.load(), ran.load());
    return 0;
}
