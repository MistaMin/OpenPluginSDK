// SPDX-License-Identifier: MIT
// What a host does before an offline render, against a plug-in that smooths its level (the
// stand-in in smooth_stub.cpp). A render is: activate, start processing, one block, stop
// processing, deactivate. Its first block must be the one a fresh instance gives with the same
// values from the start, however the values reach the plug-in:
//   - written while the plug-in is inactive, on the instance the host keeps, render after render;
//   - written after processing started, before the first block;
//   - sent as a parameter point at the first sample of the first block (bypass too), or as a
//     program point there (a factory preset), which gives the level once and the output once.
// A point in the middle of the block still takes effect at its own sample.
//
//   ctest --test-dir build-shell -R vst3_render_start_proof --output-on-failure
#include <CoreFoundation/CoreFoundation.h>
#include "pluginterfaces/base/ipluginbase.h"
#include "pluginterfaces/vst/ivstaudioprocessor.h"
#include "pluginterfaces/vst/ivstcomponent.h"
#include "pluginterfaces/vst/ivsteditcontroller.h"
#include "pluginterfaces/base/funknown.h"
#include "pluginterfaces/vst/ivstmessage.h"
#include "public.sdk/source/vst/hosting/hostclasses.h"
#include "public.sdk/source/vst/hosting/parameterchanges.h"
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <vector>
using namespace Steinberg;
using namespace Steinberg::Vst;
#define CHECK(cond) do { if (!(cond)) { std::fprintf(stderr, "VST3 render start proof failed line %d: %s\n", __LINE__, #cond); std::exit(1); } } while (0)

namespace {
constexpr int32 kFrames = 512;
// The stand-in's only parameter; its id is its index.
constexpr ParamID kLevel = 0;

// A point of a parameter for the first block: the sample it takes effect at, and its value.
struct Point {
    ParamID id;
    int32 offset;
    double value;
};

// One component and its controller, connected, set up for an offline render at 48 kHz, stereo.
class Plug {
public:
    explicit Plug(IPluginFactory* factory, const TUID effectId) {
        CHECK(factory->createInstance(effectId, IComponent::iid, reinterpret_cast<void**>(&component_)) == kResultOk && component_);
        // The host context lets the controller allocate its edit messages (without it, a write never reaches the processor).
        CHECK(component_->initialize(host_) == kResultOk);
        CHECK(component_->queryInterface(IAudioProcessor::iid, reinterpret_cast<void**>(&processor_)) == kResultOk && processor_);
        TUID controllerId{};
        CHECK(component_->getControllerClassId(controllerId) == kResultOk);
        CHECK(factory->createInstance(controllerId, IEditController::iid, reinterpret_cast<void**>(&controller_)) == kResultOk && controller_);
        CHECK(controller_->initialize(host_) == kResultOk);
        CHECK(component_->queryInterface(IConnectionPoint::iid, reinterpret_cast<void**>(&fromComponent_)) == kResultOk);
        CHECK(controller_->queryInterface(IConnectionPoint::iid, reinterpret_cast<void**>(&fromController_)) == kResultOk);
        CHECK(fromComponent_->connect(fromController_) == kResultOk && fromController_->connect(fromComponent_) == kResultOk);
        for (int32 i = 0; i < controller_->getParameterCount(); ++i) {
            ParameterInfo info{};
            CHECK(controller_->getParameterInfo(i, info) == kResultOk);
            if (info.flags & ParameterInfo::kIsBypass) bypass_ = info.id;
            if (info.flags & ParameterInfo::kIsProgramChange) {
                program_ = info.id;
                hasProgram_ = true;
            }
        }
        CHECK(bypass_ != 0);
        SpeakerArrangement stereo = SpeakerArr::kStereo;
        CHECK(processor_->setBusArrangements(&stereo, 1, &stereo, 1) == kResultOk);
        CHECK(component_->activateBus(kAudio, kInput, 0, true) == kResultOk);
        CHECK(component_->activateBus(kAudio, kOutput, 0, true) == kResultOk);
        ProcessSetup setup{kOffline, kSample32, kFrames, 48000.0};
        CHECK(processor_->setupProcessing(setup) == kResultOk);
    }
    // Every case stops and deactivates before it lets go.
    ~Plug() {
        fromComponent_->disconnect(fromController_);
        fromController_->disconnect(fromComponent_);
        fromComponent_->release();
        fromController_->release();
        processor_->release();
        CHECK(controller_->terminate() == kResultOk);
        controller_->release();
        CHECK(component_->terminate() == kResultOk);
        component_->release();
    }
    Plug(const Plug&) = delete;
    Plug& operator=(const Plug&) = delete;

    // The host's edit: the controller takes the value (the plug-in is inactive or not processing).
    void write(ParamID id, double value) { CHECK(controller_->setParamNormalized(id, value) == kResultOk); }
    void activate() { CHECK(component_->setActive(true) == kResultOk); }
    void start() { CHECK(processor_->setProcessing(true) == kResultOk); }
    void stop() { CHECK(processor_->setProcessing(false) == kResultOk); }
    void deactivate() { CHECK(component_->setActive(false) == kResultOk); }
    ParamID bypass() const { return bypass_; }
    bool hasProgram() const { return hasProgram_; }
    ParamID program() const { return program_; }

    // One block of kFrames with a constant input of 1, so the output is the smoothed level.
    // `points` are parameter changes inside the block; none sends no parameter queue. `out`, when
    // given, is the output parameter queues the plug-in fills.
    std::vector<float> block(const std::vector<Point>& points, ParameterChanges* out = nullptr) {
        std::vector<float> inL(kFrames, 1.0f), inR(kFrames, 1.0f), outL(kFrames, 0.0f), outR(kFrames, 0.0f);
        float* inPtrs[] = {inL.data(), inR.data()};
        float* outPtrs[] = {outL.data(), outR.data()};
        AudioBusBuffers input{};
        input.numChannels = 2;
        input.channelBuffers32 = inPtrs;
        AudioBusBuffers output{};
        output.numChannels = 2;
        output.channelBuffers32 = outPtrs;
        ParameterChanges changes;
        for (const Point& point : points) {
            int32 index = 0;
            auto* queue = changes.addParameterData(point.id, index);
            CHECK(queue);
            queue->addPoint(point.offset, point.value, index);
        }
        ProcessData data{};
        data.processMode = kOffline;
        data.symbolicSampleSize = kSample32;
        data.numSamples = kFrames;
        data.numInputs = data.numOutputs = 1;
        data.inputs = &input;
        data.outputs = &output;
        data.inputParameterChanges = points.empty() ? nullptr : &changes;
        data.outputParameterChanges = out;
        CHECK(processor_->process(data) == kResultOk);
        return outL;
    }

private:
    IPtr<HostApplication> host_ = owned(new HostApplication);
    IComponent* component_ = nullptr;
    IAudioProcessor* processor_ = nullptr;
    IEditController* controller_ = nullptr;
    IConnectionPoint* fromComponent_ = nullptr;
    IConnectionPoint* fromController_ = nullptr;
    ParamID bypass_ = 0;
    ParamID program_ = 0;
    bool hasProgram_ = false;
};

// The first block of a render made the usual way: the value written while inactive, then the render.
std::vector<float> reference_level(IPluginFactory* factory, const TUID effectId, double level) {
    Plug plug(factory, effectId);
    plug.write(kLevel, level);
    plug.activate();
    plug.start();
    std::vector<float> out = plug.block({});
    plug.stop();
    plug.deactivate();
    return out;
}

// The first block of a render with the bypass on from the start.
std::vector<float> reference_bypass(IPluginFactory* factory, const TUID effectId) {
    Plug plug(factory, effectId);
    plug.write(plug.bypass(), 1.0);
    plug.activate();
    plug.start();
    std::vector<float> out = plug.block({});
    plug.stop();
    plug.deactivate();
    return out;
}

int failures = 0;

// Prints whether `got` equals `want` bit for bit; the first sample that differs and the largest difference otherwise.
void expect_same(const char* name, const std::vector<float>& got, const std::vector<float>& want) {
    CHECK(got.size() == want.size());
    size_t first = got.size();
    double largest = 0.0;
    for (size_t i = 0; i < got.size(); ++i) {
        const double diff = std::fabs(static_cast<double>(got[i]) - static_cast<double>(want[i]));
        if (diff != 0.0 && first == got.size()) first = i;
        if (diff > largest) largest = diff;
    }
    if (first == got.size()) {
        std::printf("%s: identical to a fresh instance's first block\n", name);
        return;
    }
    ++failures;
    std::printf("%s: FAILED, first sample that differs %zu (got %.6f, want %.6f), largest difference %.6f\n", name, first, got[first], want[first], largest);
}
}  // namespace

int main(int argc, char** argv) {
    CHECK(argc == 2);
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

    // The stand-in's count of Loud's level being given (smooth_stub.cpp), found by name in the bundle.
    auto loudSets = reinterpret_cast<uint32_t (*)()>(CFBundleGetFunctionPointerForName(bundle, CFSTR("smooth_stub_loud_sets")));
    CHECK(loudSets);
    constexpr double kLow = 0.25;
    constexpr double kHigh = 0.8;
    // 1. Written while inactive on the instance the host keeps: every render starts on the value.
    {
        const std::vector<float> lowWant = reference_level(factory, effectId, kLow);
        const std::vector<float> highWant = reference_level(factory, effectId, kHigh);
        CHECK(lowWant.front() == static_cast<float>(kLow));
        CHECK(highWant.front() == static_cast<float>(kHigh));
        Plug plug(factory, effectId);
        for (int render = 0; render < 6; ++render) {
            const double level = render % 2 ? kHigh : kLow;
            char name[96];
            std::snprintf(name, sizeof(name), "written while inactive, render %d (level %.2f)", render + 1, level);
            plug.write(kLevel, level);
            plug.activate();
            plug.start();
            const std::vector<float> got = plug.block({});
            plug.stop();
            plug.deactivate();
            expect_same(name, got, render % 2 ? highWant : lowWant);
        }
    }
    // 1b. The same instance, render after render, with each value sent as a point at the first sample.
    {
        const std::vector<float> lowWant = reference_level(factory, effectId, kLow);
        const std::vector<float> highWant = reference_level(factory, effectId, kHigh);
        Plug plug(factory, effectId);
        for (int render = 0; render < 6; ++render) {
            const double level = render % 2 ? kHigh : kLow;
            char name[96];
            std::snprintf(name, sizeof(name), "point at the first sample, render %d on one instance (level %.2f)", render + 1, level);
            plug.activate();
            plug.start();
            const std::vector<float> got = plug.block({{kLevel, 0, level}});
            plug.stop();
            plug.deactivate();
            expect_same(name, got, render % 2 ? highWant : lowWant);
        }
    }
    // 2. Written after processing started, before the first block (a fresh instance).
    for (double level : {kLow, kHigh}) {
        char name[96];
        std::snprintf(name, sizeof(name), "written after start, before the first block (level %.2f)", level);
        const std::vector<float> want = reference_level(factory, effectId, level);
        Plug plug(factory, effectId);
        plug.activate();
        plug.start();
        plug.write(kLevel, level);
        const std::vector<float> got = plug.block({});
        plug.stop();
        plug.deactivate();
        expect_same(name, got, want);
    }
    // 3. A parameter point at the first sample of the first block, and no write (a fresh instance).
    for (double level : {kLow, kHigh}) {
        char name[96];
        std::snprintf(name, sizeof(name), "point at the first sample of the first block (level %.2f)", level);
        const std::vector<float> want = reference_level(factory, effectId, level);
        Plug plug(factory, effectId);
        plug.activate();
        plug.start();
        const std::vector<float> got = plug.block({{kLevel, 0, level}});
        plug.stop();
        plug.deactivate();
        expect_same(name, got, want);
    }
    // 4. The bypass switched on by a point at the first sample of the first block.
    {
        const std::vector<float> want = reference_bypass(factory, effectId);
        CHECK(want.front() == 1.0f && want.back() == 1.0f);
        Plug plug(factory, effectId);
        plug.activate();
        plug.start();
        const std::vector<float> got = plug.block({{plug.bypass(), 0, 1.0}});
        plug.stop();
        plug.deactivate();
        expect_same("bypass point at the first sample of the first block", got, want);
    }
    // 6. A program point at the first sample of the first block (Loud, the level kHigh): the level is
    // given once in that block, and the output parameter queues get each value once.
    {
        const std::vector<float> want = reference_level(factory, effectId, kHigh);
        Plug plug(factory, effectId);
        CHECK(plug.hasProgram());
        plug.activate();
        plug.start();
        const uint32_t before = loudSets();
        ParameterChanges out;
        const std::vector<float> got = plug.block({{plug.program(), 0, 1.0}}, &out);
        const uint32_t given = loudSets() - before;
        plug.stop();
        plug.deactivate();
        expect_same("program point at the first sample of the first block (Loud)", got, want);
        bool once = out.getParameterCount() > 0;
        for (int32 i = 0; i < out.getParameterCount(); ++i) once = once && out.getParameterData(i)->getPointCount() == 1;
        std::printf("program point at the first sample: Loud's level given %u time(s) in that block, output values %s\n", given, once ? "once" : "more than once");
        if (given != 1 || !once) ++failures;
    }
    // 5. A point in the middle of the first block: the samples before it keep the old value, and
    // the level moves to the new one from its own sample (the guard the fix must not change).
    {
        Plug plug(factory, effectId);
        plug.activate();
        plug.start();
        const std::vector<float> got = plug.block({{kLevel, 100, kHigh}});
        plug.stop();
        plug.deactivate();
        bool before = true;
        for (int32 i = 0; i < 100; ++i) before = before && got[static_cast<size_t>(i)] == 0.5f;
        const bool after = got.back() > 0.5f && got.back() < static_cast<float>(kHigh);
        std::printf("point in the middle of the first block: samples before it %s, the level moves from it %s\n", before ? "keep 0.5" : "DIFFER", after ? "yes" : "NO");
        if (!before || !after) ++failures;
    }
    std::printf(failures == 0 ? "VST3 render start proof: every first block is the fresh instance's\n" : "VST3 render start proof: %d case(s) differ\n", failures);
    CHECK(exitFn());
    return failures == 0 ? 0 : 1;
}
