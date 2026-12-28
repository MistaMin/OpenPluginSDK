// SPDX-License-Identifier: MIT
// A previous plugin's state through the VST3 shell (ABI 10), over examples/foreign_state: Ported
// Echo, the worked port of docs/porting/juce.md, which lists every foreign state kind. The old
// states are made in include/foreign_fixture.h. The host is a DAW's minimum: connected halves,
// setState on the component and setComponentState on the controller.
//
// Proved, before the first activation and while active:
//  - the old component state sets the mapped parameters on both halves (time 250 ms from the old
//    0.25 s, feedback 60 %, mix 45 %), the next block is mixed with the loaded value, and the
//    state saved afterwards is the shell's own and brings a new instance to the same values;
//  - the values stay over deactivation and activation;
//  - a damaged state (every cut, a wrong number, a missing or unknown PARAM, another plugin's
//    document, noise, an empty or oversized stream) is refused by both halves and changes no
//    parameter and not one byte of the next saved state;
//  - the shell's own state still loads, and a damaged one is refused, not taken for an old state;
//  - bypass, which an old state does not carry, stays as it was;
//  - the controller sends the processor no edit while a state loads (the host counts them);
//  - the old controller state (IEditController::setState) sets both halves, and a damaged one is
//    refused and changes neither.
//
//   ctest --test-dir build-shell -R vst3_foreign_state_proof --output-on-failure
#include <CoreFoundation/CoreFoundation.h>
#include "foreign_fixture.h"
#include "pluginterfaces/base/ipluginbase.h"
#include "pluginterfaces/vst/ivstaudioprocessor.h"
#include "pluginterfaces/vst/ivstcomponent.h"
#include "pluginterfaces/vst/ivsteditcontroller.h"
#include "pluginterfaces/vst/ivstmessage.h"
#include "public.sdk/source/common/memorystream.h"
#include "public.sdk/source/vst/hosting/hostclasses.h"
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <string>
#include <vector>
using namespace Steinberg;
using namespace Steinberg::Vst;
using namespace foreign_fixture;
#define CHECK(cond) do { if (!(cond)) { std::fprintf(stderr, "VST3 foreign state proof failed line %d: %s (%s)\n", __LINE__, #cond, gWhat.c_str()); std::exit(1); } } while (0)

namespace {
std::string gWhat = "start";
IPluginFactory* gFactory = nullptr;
TUID gEffect{};
HostApplication* gHost = nullptr;
constexpr int32 kFrames = 256;

struct Stream : MemoryStream {
    explicit Stream(const Bytes& bytes) {
        int32 written = 0;
        if (!bytes.empty()) CHECK(write(const_cast<uint8_t*>(bytes.data()), static_cast<int32>(bytes.size()), &written) == kResultOk);
        int64 at = 0;
        seek(0, IBStream::kIBSeekSet, &at);
    }
};

// The host's side of a connection, as a DAW puts itself between the halves: it passes each
// message on and counts the edits (openplugin.edit) the controller sends the processor.
struct Wire final : IConnectionPoint {
    IConnectionPoint* to = nullptr;
    int edits = 0;
    tresult PLUGIN_API connect(IConnectionPoint*) override { return kResultOk; }
    tresult PLUGIN_API disconnect(IConnectionPoint*) override { return kResultOk; }
    tresult PLUGIN_API notify(IMessage* message) override {
        if (message && message->getMessageID() && std::strcmp(message->getMessageID(), "openplugin.edit") == 0) ++edits;
        return to->notify(message);
    }
    tresult PLUGIN_API queryInterface(const TUID iid, void** obj) override {
        if (FUnknownPrivate::iidEqual(iid, IConnectionPoint::iid) || FUnknownPrivate::iidEqual(iid, FUnknown::iid)) {
            *obj = this;
            return kResultOk;
        }
        *obj = nullptr;
        return kNoInterface;
    }
    uint32 PLUGIN_API addRef() override { return 1; }
    uint32 PLUGIN_API release() override { return 1; }
};

struct Instance {
    IComponent* component = nullptr;
    IAudioProcessor* processor = nullptr;
    IEditController* controller = nullptr;
    IConnectionPoint* fromComponent = nullptr;
    IConnectionPoint* fromController = nullptr;
    Wire toComponent, toController;
    ParamID ids[3] = {};
    ParamID bypassId = 0;
    bool active = false;

    Instance() {
        CHECK(gFactory->createInstance(gEffect, IComponent::iid, reinterpret_cast<void**>(&component)) == kResultOk && component);
        CHECK(component->initialize(gHost) == kResultOk);
        CHECK(component->queryInterface(IAudioProcessor::iid, reinterpret_cast<void**>(&processor)) == kResultOk && processor);
        TUID controllerId{};
        CHECK(component->getControllerClassId(controllerId) == kResultOk);
        CHECK(gFactory->createInstance(controllerId, IEditController::iid, reinterpret_cast<void**>(&controller)) == kResultOk && controller);
        CHECK(controller->initialize(gHost) == kResultOk);
        SpeakerArrangement arrangement = SpeakerArr::kStereo;
        CHECK(processor->setBusArrangements(&arrangement, 1, &arrangement, 1) == kResultOk);
        CHECK(component->activateBus(kAudio, kInput, 0, true) == kResultOk);
        CHECK(component->activateBus(kAudio, kOutput, 0, true) == kResultOk);
        ProcessSetup setup{kRealtime, kSample32, kFrames, 48000.0};
        CHECK(processor->setupProcessing(setup) == kResultOk);
        CHECK(component->queryInterface(IConnectionPoint::iid, reinterpret_cast<void**>(&fromComponent)) == kResultOk);
        CHECK(controller->queryInterface(IConnectionPoint::iid, reinterpret_cast<void**>(&fromController)) == kResultOk);
        toComponent.to = fromComponent;
        toController.to = fromController;
        CHECK(fromComponent->connect(&toController) == kResultOk && fromController->connect(&toComponent) == kResultOk);
        // Time, Feedback and Mix come first, in the plugin's order; bypass is flagged.
        const char* titles[3] = {"Time", "Feedback", "Mix"};
        bool haveBypass = false;
        for (int32 i = 0; i < controller->getParameterCount(); ++i) {
            ParameterInfo info{};
            CHECK(controller->getParameterInfo(i, info) == kResultOk);
            if (i < 3) {
                for (size_t c = 0; c <= std::strlen(titles[i]); ++c) CHECK(info.title[c] == static_cast<TChar>(titles[i][c]));
                ids[i] = info.id;
            }
            if (info.flags & ParameterInfo::kIsBypass) {
                bypassId = info.id;
                haveBypass = true;
            }
        }
        CHECK(controller->getParameterCount() >= 4 && haveBypass);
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
    // One block of a constant 0.5: the echo's delay is 250 ms or more and its line is empty, so
    // every output sample is the dry signal at (100 - mix) percent. Returns the first sample;
    // every other one must equal it, unless the block is one of a bypass crossfade (`steady` false).
    float block(bool steady = true) {
        std::vector<float> left(kFrames, 0.5f), right(kFrames, 0.5f);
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
        CHECK(processor->process(data) == kResultOk);
        for (int32 i = 0; steady && i < kFrames; ++i) CHECK(left[i] == left[0] && right[i] == left[0]);
        return left[0];
    }
    Bytes save() {
        MemoryStream stream;
        CHECK(component->getState(&stream) == kResultOk);
        const auto* bytes = reinterpret_cast<const uint8_t*>(stream.getData());
        return Bytes(bytes, bytes + stream.getSize());
    }
    // What a host does with a component state: the component, then the controller. The processor
    // has read the state itself, so the controller sends it no edit, old state or not.
    bool load(const Bytes& state) {
        Stream forComponent(state), forController(state);
        const int edits = toComponent.edits;
        const bool component_ok = component->setState(&forComponent) == kResultOk;
        const bool controller_ok = controller->setComponentState(&forController) == kResultOk;
        CHECK(component_ok == controller_ok);
        CHECK(toComponent.edits == edits);
        return component_ok;
    }
    // The component alone, for a state a host would not pass on to the controller once refused.
    bool loadComponent(const Bytes& state) {
        Stream stream(state);
        return component->setState(&stream) == kResultOk;
    }
    // The old controller state goes to the processor whole, not as one edit per value.
    bool loadControllerState(const Bytes& state) {
        Stream stream(state);
        const int edits = toComponent.edits;
        const bool ok = controller->setState(&stream) == kResultOk;
        CHECK(toComponent.edits == edits);
        return ok;
    }
    Values shown() {
        double plain[3];
        for (int i = 0; i < 3; ++i) plain[i] = controller->normalizedParamToPlain(ids[i], controller->getParamNormalized(ids[i]));
        return {plain[0], plain[1], plain[2]};
    }
    ~Instance() {
        if (active) deactivate();
        fromComponent->disconnect(&toController);
        fromController->disconnect(&toComponent);
        fromComponent->release();
        fromController->release();
        processor->release();
        controller->terminate();
        controller->release();
        component->terminate();
        component->release();
    }
};

bool same(const Values& a, const Values& b) {
    return std::fabs(a.time - b.time) < 1e-3 && std::fabs(a.feedback - b.feedback) < 1e-3 && std::fabs(a.mix - b.mix) < 1e-3;
}

// Both halves hold `expected`: the controller shows it; the processor's saved state, which is the
// shell's own, brings a new instance to it; and, when active, the next block is mixed with it.
void expect(Instance& x, const Values& expected, bool bypassed = false) {
    CHECK(same(x.shown(), expected));
    {
        const Bytes state = x.save();
        Instance fresh;
        CHECK(fresh.load(state));
        CHECK(same(fresh.shown(), expected));
        fresh.activate();
        for (int i = 0; bypassed && i < 4; ++i) fresh.block(false);  // the switch crossfades
        CHECK(std::fabs(fresh.block() - (bypassed ? 0.5 : 0.5 * (1.0 - expected.mix / 100.0))) < 1e-5);
    }
    if (x.active) CHECK(std::fabs(x.block() - (bypassed ? 0.5 : 0.5 * (1.0 - expected.mix / 100.0))) < 1e-5);
    CHECK((x.controller->getParamNormalized(x.bypassId) >= 0.5) == bypassed);
}

// Every damaged state is refused by both halves and by the controller's own setState, and
// nothing moves: not a parameter and not a byte of the next saved state.
void refuseAll(Instance& x, const Values& held) {
    const Bytes before = x.save();
    for (const auto& [what, bytes] : bad()) {
        gWhat = what;
        CHECK(!x.load(bytes));
        CHECK(!x.loadControllerState(bytes));
        CHECK(same(x.shown(), held));
        CHECK(x.save() == before);
    }
    gWhat = "an empty stream";
    CHECK(!x.load({}));
    x.loadControllerState({});
    gWhat = "a state over 16 MiB";
    Bytes large = old(kOtherXml);
    large.resize((16u << 20) + 1, 0);
    CHECK(!x.load(large));
    x.loadControllerState(large);
    CHECK(x.save() == before);
    expect(x, held);
}

void run(bool active) {
    gWhat = active ? "active" : "not activated yet";
    Instance a;
    if (active) a.activate();
    expect(a, kDefaults);
    // 1. A project of the old plugin opens.
    CHECK(a.load(old()));
    expect(a, kLoaded);
    // 2. Damaged states, from values that are not the defaults.
    refuseAll(a, kLoaded);
    gWhat = "the legal cut";
    CHECK(a.load(withBytesAfter(kOtherXml)));  // as an old component state has them
    expect(a, kOther);
    CHECK(a.load(withoutLastByte()));
    expect(a, kLoaded);
    // 3. The values stay over deactivation and activation.
    gWhat = "activation";
    if (active) a.deactivate();
    expect(a, kLoaded);
    a.activate();
    expect(a, kLoaded);
    a.deactivate();
    a.activate();
    expect(a, kLoaded);
    // 4. The shell's own state still loads; damaged, it is refused and not taken for an old one.
    gWhat = "the shell's own state";
    const Bytes own = a.save();
    {
        Instance b;
        if (active) b.activate();
        CHECK(b.load(old(kOtherXml)));
        Bytes damaged = own;
        damaged[0] ^= 0x01;
        CHECK(!b.load(damaged));
        damaged = own;
        damaged.insert(damaged.end(), {'<', 'a', '/', '>'});
        CHECK(!b.loadComponent(damaged));  // the controller reads the head only
        expect(b, kOther);
        CHECK(b.load(own));
        expect(b, kLoaded);
    }
    // 5. Bypass is not in an old state: it stays as the host set it.
    gWhat = "bypass";
    a.deactivate();  // the processor takes a controller's edit only while idle
    const int edits = a.toComponent.edits;
    CHECK(a.controller->setParamNormalized(a.bypassId, 1.0) == kResultOk);
    CHECK(a.toComponent.edits == edits + 1);  // the count does see an edit
    a.activate();
    for (int i = 0; i < 4; ++i) a.block(false);
    expect(a, kLoaded, true);
    CHECK(a.load(old(kOtherXml)));
    expect(a, kOther, true);
    a.deactivate();
    CHECK(a.controller->setParamNormalized(a.bypassId, 0.0) == kResultOk);
    a.activate();
    for (int i = 0; i < 4; ++i) a.block(false);
    expect(a, kOther);
    // 6. The old controller state: both halves, and a damaged one neither (refuseAll).
    gWhat = "the old controller state";
    Instance c;
    if (active) c.activate();
    CHECK(c.loadControllerState(old()));
    expect(c, kLoaded);
    refuseAll(c, kLoaded);
    CHECK(c.loadControllerState(old(kOtherXml)));
    expect(c, kOther);
}
}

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
    gFactory = getFactory();
    CHECK(gFactory);
    bool found = false;
    for (int32 i = 0; i < gFactory->countClasses(); ++i) {
        PClassInfo info{};
        CHECK(gFactory->getClassInfo(i, &info) == kResultOk);
        if (std::strcmp(info.category, kVstAudioEffectClass) == 0) {
            std::memcpy(gEffect, info.cid, 16);
            found = true;
        }
    }
    CHECK(found);
    gHost = new HostApplication();
    run(false);
    run(true);
    gHost->release();
    CHECK(exitFn());
    std::printf("VST3 foreign state proof: old component and controller states set both halves, the next block and the next save; %zu damaged states refused with nothing changed; own state, bypass and activation kept: PASS\n", bad().size() + 2);
    return 0;
}
