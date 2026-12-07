// SPDX-License-Identifier: MIT
// Session data through the VST3 shell (ABI 12), over examples/session_data: a parameters-only
// level of 0.5 that keeps the SDK's session data and reports, through op_stub_session_*, what
// each engine held at its first block. The host is a DAW's minimum: a HostApplication, connected
// halves, and a component handler that counts IComponentHandler2::setDirty.
//
// Proved:
//  - every engine the shell makes has the instance's session data before its first block, the
//    data the plugin set while the instance was inactive included (the kept state a new engine
//    loads carries the data held now, not the data of its moment);
//  - new data reaches the host as setDirty(true), on the main thread, from the change timer, once
//    per change; data set while inactive is told once the instance is active again;
//  - saves and loads with changing session data beside a running audio thread: every block is
//    processed (none passes dry or silent), and each load brings its data;
//  - the component state carries the data, also while inactive, and a new instance that loads it
//    before it is ever activated has it;
//  - a state without session data (what every build before it wrote) leaves the data empty.
//
//   ctest --test-dir build-shell -R vst3_session_data_proof --output-on-failure
#include <CoreFoundation/CoreFoundation.h>
#include "pluginterfaces/base/ipluginbase.h"
#include "pluginterfaces/vst/ivstaudioprocessor.h"
#include "pluginterfaces/vst/ivstcomponent.h"
#include "pluginterfaces/vst/ivsteditcontroller.h"
#include "pluginterfaces/vst/ivstmessage.h"
#include "public.sdk/source/common/memorystream.h"
#include "public.sdk/source/vst/hosting/hostclasses.h"
#include <algorithm>
#include <atomic>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <pthread.h>
#include <string>
#include <thread>
#include <vector>
using namespace Steinberg;
using namespace Steinberg::Vst;
#define CHECK(cond) do { if (!(cond)) { std::fprintf(stderr, "VST3 session data proof failed line %d: %s\n", __LINE__, #cond); std::exit(1); } } while (0)

namespace {
using SetFn = uint32_t (*)(const uint8_t*, size_t);
using GetFn = size_t (*)(uint8_t*, size_t);
using U64Fn = uint64_t (*)(void);
using U32Fn = uint32_t (*)(void);
SetFn stubSet = nullptr;
GetFn stubGet = nullptr;
U64Fn stubGeneration = nullptr, stubFirstBlock = nullptr;
U32Fn stubEngines = nullptr;

// What the plugin (its editor, a worker) does: set the newest engine's session data.
void setData(const std::string& text) {
    CHECK(stubSet(reinterpret_cast<const uint8_t*>(text.data()), text.size()) == 1);
}
std::string data() {
    std::string out(stubGet(nullptr, 0), '\0');
    CHECK(stubGet(reinterpret_cast<uint8_t*>(out.data()), out.size()) == out.size());
    return out;
}

struct Handler final : IComponentHandler, IComponentHandler2 {
    std::atomic<int> dirty{0};
    std::atomic<int> offMain{0};
    tresult PLUGIN_API beginEdit(ParamID) override { return kResultOk; }
    tresult PLUGIN_API performEdit(ParamID, ParamValue) override { return kResultOk; }
    tresult PLUGIN_API endEdit(ParamID) override { return kResultOk; }
    tresult PLUGIN_API restartComponent(int32) override { return kResultOk; }
    tresult PLUGIN_API setDirty(TBool state) override {
        if (!pthread_main_np()) ++offMain;
        if (state) ++dirty;
        return kResultOk;
    }
    tresult PLUGIN_API requestOpenEditor(FIDString) override { return kResultFalse; }
    tresult PLUGIN_API startGroupEdit() override { return kNotImplemented; }
    tresult PLUGIN_API finishGroupEdit() override { return kNotImplemented; }
    tresult PLUGIN_API queryInterface(const TUID iid, void** obj) override {
        if (FUnknownPrivate::iidEqual(iid, IComponentHandler::iid) || FUnknownPrivate::iidEqual(iid, FUnknown::iid)) {
            *obj = static_cast<IComponentHandler*>(this);
            return kResultOk;
        }
        if (FUnknownPrivate::iidEqual(iid, IComponentHandler2::iid)) {
            *obj = static_cast<IComponentHandler2*>(this);
            return kResultOk;
        }
        *obj = nullptr;
        return kNoInterface;
    }
    uint32 PLUGIN_API addRef() override { return 1; }
    uint32 PLUGIN_API release() override { return 1; }
};

// Run the main run loop (the processor's change timer fires there) until `done` or two seconds.
template <class Done>
bool pump_until(Done done) {
    const auto deadline = std::chrono::steady_clock::now() + std::chrono::seconds(2);
    while (!done()) {
        if (std::chrono::steady_clock::now() > deadline) return false;
        CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.01, true);
    }
    return true;
}
void pump_for(int ms) {
    const auto until = std::chrono::steady_clock::now() + std::chrono::milliseconds(ms);
    while (std::chrono::steady_clock::now() < until) CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.01, true);
}

constexpr int32 kFrames = 256;
// The input of block `n`, never zero, so a block passed dry (input) or silent (zero) shows.
float input(int64_t n, int32 i) { return 0.25f + 0.001f * static_cast<float>((n * kFrames + i) % 97); }

struct Instance {
    HostApplication* host;
    Handler handler;
    IComponent* component = nullptr;
    IAudioProcessor* processor = nullptr;
    IEditController* controller = nullptr;
    IConnectionPoint* fromComponent = nullptr;
    IConnectionPoint* fromController = nullptr;
    bool active = false;
    int64_t blocks = 0;

    Instance(IPluginFactory* factory, const TUID effectId, HostApplication* h) : host(h) {
        CHECK(factory->createInstance(effectId, IComponent::iid, reinterpret_cast<void**>(&component)) == kResultOk && component);
        CHECK(component->initialize(host) == kResultOk);
        CHECK(component->queryInterface(IAudioProcessor::iid, reinterpret_cast<void**>(&processor)) == kResultOk && processor);
        TUID controllerId{};
        CHECK(component->getControllerClassId(controllerId) == kResultOk);
        CHECK(factory->createInstance(controllerId, IEditController::iid, reinterpret_cast<void**>(&controller)) == kResultOk && controller);
        CHECK(controller->initialize(host) == kResultOk);
        CHECK(controller->setComponentHandler(&handler) == kResultOk);
        SpeakerArrangement arrangement = SpeakerArr::kStereo;
        CHECK(processor->setBusArrangements(&arrangement, 1, &arrangement, 1) == kResultOk);
        CHECK(component->activateBus(kAudio, kInput, 0, true) == kResultOk);
        CHECK(component->activateBus(kAudio, kOutput, 0, true) == kResultOk);
        ProcessSetup setup{kRealtime, kSample32, kFrames, 48000.0};
        CHECK(processor->setupProcessing(setup) == kResultOk);
        CHECK(component->queryInterface(IConnectionPoint::iid, reinterpret_cast<void**>(&fromComponent)) == kResultOk);
        CHECK(controller->queryInterface(IConnectionPoint::iid, reinterpret_cast<void**>(&fromController)) == kResultOk);
        CHECK(fromComponent->connect(fromController) == kResultOk && fromController->connect(fromComponent) == kResultOk);
    }
    void activate() {
        CHECK(component->setActive(true) == kResultOk);
        CHECK(processor->setProcessing(true) == kResultOk);
        active = true;
    }
    void deactivate() {
        CHECK(processor->setProcessing(false) == kResultOk);
        CHECK(component->setActive(false) == kResultOk);
        active = false;
    }
    // One block, in place; true when every sample is the input times the level (0.5).
    bool block() {
        std::vector<float> left(kFrames), right(kFrames);
        for (int32 i = 0; i < kFrames; ++i) left[i] = right[i] = input(blocks, i);
        float* channels[] = {left.data(), right.data()};
        AudioBusBuffers in{}, out{};
        in.numChannels = out.numChannels = 2;
        in.channelBuffers32 = out.channelBuffers32 = channels;
        ProcessData data{};
        data.processMode = kRealtime;
        data.symbolicSampleSize = kSample32;
        data.numSamples = kFrames;
        data.numInputs = data.numOutputs = 1;
        data.inputs = &in;
        data.outputs = &out;
        if (processor->process(data) != kResultOk) return false;
        bool processed = true;
        for (int32 i = 0; i < kFrames; ++i) processed = processed && left[i] == 0.5f * input(blocks, i) && right[i] == left[i];
        ++blocks;
        return processed;
    }
    // A block on its own thread, as a host's audio thread runs it.
    bool blockOnAudioThread() {
        bool processed = false;
        std::thread audio([&] { processed = block(); });
        audio.join();
        return processed;
    }
    std::vector<uint8_t> save() {
        MemoryStream stream;
        CHECK(component->getState(&stream) == kResultOk);
        const auto* bytes = reinterpret_cast<const uint8_t*>(stream.getData());
        return std::vector<uint8_t>(bytes, bytes + stream.getSize());
    }
    bool load(const std::vector<uint8_t>& state) {
        MemoryStream stream;
        int32 written = 0;
        CHECK(stream.write(const_cast<uint8_t*>(state.data()), static_cast<int32>(state.size()), &written) == kResultOk);
        int64 at = 0;
        stream.seek(0, IBStream::kIBSeekSet, &at);
        return component->setState(&stream) == kResultOk;
    }
    ~Instance() {
        if (active) deactivate();
        fromComponent->disconnect(fromController);
        fromController->disconnect(fromComponent);
        fromComponent->release();
        fromController->release();
        processor->release();
        controller->terminate();
        controller->release();
        component->terminate();
        component->release();
    }
};

bool holds(const std::vector<uint8_t>& state, const std::string& text) {
    return std::search(state.begin(), state.end(), text.begin(), text.end()) != state.end();
}
}

int main(int argc, char** argv) {
    CHECK(argc == 2);
    CHECK(pthread_main_np());
    CFURLRef url = CFURLCreateFromFileSystemRepresentation(nullptr, reinterpret_cast<const UInt8*>(argv[1]), static_cast<CFIndex>(std::strlen(argv[1])), true);
    CHECK(url);
    CFBundleRef bundle = CFBundleCreate(nullptr, url);
    CFRelease(url);
    CHECK(bundle && CFBundleLoadExecutable(bundle));
    auto entry = reinterpret_cast<bool (*)(CFBundleRef)>(CFBundleGetFunctionPointerForName(bundle, CFSTR("bundleEntry")));
    auto exitFn = reinterpret_cast<bool (*)()>(CFBundleGetFunctionPointerForName(bundle, CFSTR("bundleExit")));
    auto getFactory = reinterpret_cast<IPluginFactory* (*)()>(CFBundleGetFunctionPointerForName(bundle, CFSTR("GetPluginFactory")));
    stubSet = reinterpret_cast<SetFn>(CFBundleGetFunctionPointerForName(bundle, CFSTR("op_stub_session_set")));
    stubGet = reinterpret_cast<GetFn>(CFBundleGetFunctionPointerForName(bundle, CFSTR("op_stub_session_get")));
    stubGeneration = reinterpret_cast<U64Fn>(CFBundleGetFunctionPointerForName(bundle, CFSTR("op_stub_session_generation")));
    stubFirstBlock = reinterpret_cast<U64Fn>(CFBundleGetFunctionPointerForName(bundle, CFSTR("op_stub_session_first_block")));
    stubEngines = reinterpret_cast<U32Fn>(CFBundleGetFunctionPointerForName(bundle, CFSTR("op_stub_session_engines")));
    CHECK(entry && exitFn && getFactory && stubSet && stubGet && stubGeneration && stubFirstBlock && stubEngines && entry(bundle));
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
    {
        IPtr<HostApplication> host = owned(new HostApplication);
        std::vector<uint8_t> kept;
        {
            Instance a(factory, effectId, host);
            // 1. The first engine has the (empty) data at its first block.
            a.activate();
            CHECK(a.blockOnAudioThread());
            CHECK(stubEngines() == 1 && stubFirstBlock() == stubGeneration() && data().empty());
            // 2. New data: one setDirty(true), on the main thread, from the change timer.
            setData("alpha");
            CHECK(pump_until([&] { return a.handler.dirty.load() == 1; }));
            pump_for(150);
            CHECK(a.handler.dirty.load() == 1 && a.handler.offMain.load() == 0);
            // 3. Data set while inactive (a worker that kept the handle): the next engine has it at
            //    its first block, although the state kept for that engine was saved before it.
            a.deactivate();
            setData("set while inactive");
            const uint64_t generation = stubGeneration();
            a.activate();
            CHECK(a.blockOnAudioThread());
            CHECK(stubEngines() == 2 && stubFirstBlock() == generation && stubGeneration() == generation);
            CHECK(data() == "set while inactive");
            CHECK(pump_until([&] { return a.handler.dirty.load() == 2; }));
            // 4. Saves and loads with changing data beside a running audio thread: every block
            //    processed, every load brings its data.
            std::atomic<bool> stop{false};
            std::atomic<int64_t> played{0}, wrong{0};
            std::thread audio([&] {
                while (!stop.load(std::memory_order_acquire)) {
                    if (!a.block()) wrong.fetch_add(1);
                    played.fetch_add(1, std::memory_order_release);
                }
            });
            while (played.load(std::memory_order_acquire) == 0) std::this_thread::yield();
            int rounds = 0;
            for (; rounds < 400 || played.load(std::memory_order_acquire) < 400; ++rounds) {
                const std::string text = "round " + std::to_string(rounds);
                setData(text);
                const std::vector<uint8_t> state = a.save();
                if (!holds(state, text) || !a.load(state) || data() != text) break;
            }
            stop.store(true, std::memory_order_release);
            audio.join();
            std::printf("VST3 session data: %d save and load rounds beside %lld blocks\n", rounds, static_cast<long long>(played.load()));
            CHECK(rounds >= 400 && wrong.load() == 0);
            // 5. Inactive: the state carries the data held now.
            a.deactivate();
            setData("kept while inactive");
            kept = a.save();
            CHECK(holds(kept, "kept while inactive"));
        }
        // 6. A new instance loads that state before it is ever activated: it has the data, and its
        //    first engine has it at its first block.
        Instance b(factory, effectId, host);
        CHECK(b.load(kept));
        CHECK(data() == "kept while inactive");
        b.activate();
        CHECK(b.blockOnAudioThread());
        CHECK(stubFirstBlock() == stubGeneration() && data() == "kept while inactive");
        // 7. A state without session data, as every build before it wrote: the data is empty.
        std::vector<uint8_t> bare;
        {
            Instance c(factory, effectId, host);
            c.activate();
            CHECK(c.blockOnAudioThread());
            bare = c.save();
            CHECK(!holds(bare, "kept while inactive"));
        }
        CHECK(b.load(bare));
        b.deactivate();
        b.activate();  // a new engine of b, so the stub reads b's data again
        CHECK(b.blockOnAudioThread());
        CHECK(data().empty());
    }
    CHECK(exitFn());
    std::puts("VST3 session data proof: every engine has the data before its first block, setDirty on the main thread, no block lost to a save or load, state round trip, old states: PASS");
    return 0;
}
