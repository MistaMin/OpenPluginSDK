// SPDX-License-Identifier: MIT
// In-process VST3 fake host for factory presets (shell ABI 14) and ABI compatibility.
// Loads bundles into this process only; installs nothing and starts no DAW.
//
//   VST3PresetsProof <Example Gain.vst3> <PresetAbi.vst3> <pre_presets fixture dir>
#include "op_shell.h"
#include "proof_shell.h"
#include "../au/alloc_hook.h"
#include <CoreFoundation/CoreFoundation.h>
#include "pluginterfaces/base/funknown.h"
#include "pluginterfaces/base/ipluginbase.h"
#include "pluginterfaces/base/ustring.h"
#include "pluginterfaces/vst/ivstaudioprocessor.h"
#include "pluginterfaces/vst/ivstcomponent.h"
#include "pluginterfaces/vst/ivsteditcontroller.h"
#include "pluginterfaces/vst/ivstmessage.h"
#include "pluginterfaces/vst/ivstprocesscontext.h"
#include "pluginterfaces/vst/ivstunits.h"
#include "base/source/fstreamer.h"
#include "public.sdk/source/common/memorystream.h"
#include "public.sdk/source/vst/hosting/hostclasses.h"
#include "public.sdk/source/vst/hosting/parameterchanges.h"
#include <algorithm>
#include <atomic>
#include <chrono>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <limits>
#include <pthread.h>
#include <string>
#include <thread>
#include <vector>

using namespace Steinberg;
using namespace Steinberg::Vst;
#define CHECK(cond) do { if (!(cond)) { std::fprintf(stderr, "VST3 presets proof failed line %d: %s\n", __LINE__, #cond); std::exit(1); } } while (0)

namespace {

constexpr double kPi = 3.14159265358979323846;

struct Bundle {
    CFBundleRef ref = nullptr;
    IPluginFactory* factory = nullptr;
    bool (*entry)(CFBundleRef) = nullptr;
    bool (*exitFn)() = nullptr;
    PClassInfo effect{};
    explicit Bundle(const char* path) {
        CFURLRef url = CFURLCreateFromFileSystemRepresentation(nullptr, reinterpret_cast<const UInt8*>(path), static_cast<CFIndex>(std::strlen(path)), true);
        CHECK(url);
        ref = CFBundleCreate(nullptr, url);
        CFRelease(url);
        CHECK(ref && CFBundleLoadExecutable(ref));
        entry = reinterpret_cast<bool (*)(CFBundleRef)>(CFBundleGetFunctionPointerForName(ref, CFSTR("bundleEntry")));
        exitFn = reinterpret_cast<bool (*)()>(CFBundleGetFunctionPointerForName(ref, CFSTR("bundleExit")));
        auto getFactory = reinterpret_cast<IPluginFactory* (*)()>(CFBundleGetFunctionPointerForName(ref, CFSTR("GetPluginFactory")));
        CHECK(entry && exitFn && getFactory && entry(ref));
        factory = getFactory();
        CHECK(factory);
        bool found = false;
        for (int32 i = 0; i < factory->countClasses(); ++i) {
            PClassInfo c{};
            CHECK(factory->getClassInfo(i, &c) == kResultOk);
            if (std::strcmp(c.category, kVstAudioEffectClass) == 0) { effect = c; found = true; }
        }
        CHECK(found);
    }
    void* symbol(const char* name) const {
        CFStringRef key = CFStringCreateWithCString(nullptr, name, kCFStringEncodingUTF8);
        void* p = CFBundleGetFunctionPointerForName(ref, key);
        CFRelease(key);
        return p;
    }
    ~Bundle() {
        if (exitFn) exitFn();
        if (ref) CFRelease(ref);
    }
};

std::string u16_to_utf8(const TChar* text) {
    std::string out;
    for (size_t i = 0; text && text[i];) {
        uint32_t cp = static_cast<uint16_t>(text[i++]);
        if (cp >= 0xD800 && cp < 0xDC00 && text[i]) {
            const uint32_t lo = static_cast<uint16_t>(text[i]);
            if (lo >= 0xDC00 && lo < 0xE000) { cp = 0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00); ++i; }
        }
        if (cp < 0x80) out.push_back(static_cast<char>(cp));
        else if (cp < 0x800) { out.push_back(static_cast<char>(0xC0 | (cp >> 6))); out.push_back(static_cast<char>(0x80 | (cp & 0x3F))); }
        else if (cp < 0x10000) { out.push_back(static_cast<char>(0xE0 | (cp >> 12))); out.push_back(static_cast<char>(0x80 | ((cp >> 6) & 0x3F))); out.push_back(static_cast<char>(0x80 | (cp & 0x3F))); }
        else { out.push_back(static_cast<char>(0xF0 | (cp >> 18))); out.push_back(static_cast<char>(0x80 | ((cp >> 12) & 0x3F))); out.push_back(static_cast<char>(0x80 | ((cp >> 6) & 0x3F))); out.push_back(static_cast<char>(0x80 | (cp & 0x3F))); }
    }
    return out;
}

std::string u16_string(const String128 text) { return u16_to_utf8(text); }

std::string rust_preset_name(uint32_t index) {
    char small[128];
    const size_t len = op_shell_preset_name(index, small, sizeof(small));
    if (len < sizeof(small)) return std::string(small, len);
    std::vector<char> big(len + 1, 0);
    op_shell_preset_name(index, big.data(), big.size());
    return std::string(big.data(), len);
}

std::vector<uint8_t> read_file(const std::string& path) {
    FILE* f = std::fopen(path.c_str(), "rb");
    CHECK(f != nullptr);
    std::fseek(f, 0, SEEK_END);
    const long size = std::ftell(f);
    CHECK(size >= 0);
    std::fseek(f, 0, SEEK_SET);
    std::vector<uint8_t> bytes(static_cast<size_t>(size));
    if (size > 0) CHECK(std::fread(bytes.data(), 1, bytes.size(), f) == bytes.size());
    std::fclose(f);
    return bytes;
}

std::vector<uint8_t> stream_bytes(MemoryStream& stream) {
    const int64 size = stream.getSize();
    CHECK(size >= 0);
    std::vector<uint8_t> out(static_cast<size_t>(size), 0);
    if (size > 0) {
        int32 read = 0;
        stream.seek(0, IBStream::kIBSeekSet, nullptr);
        CHECK(stream.read(out.data(), static_cast<int32>(size), &read) == kResultOk && read == size);
    }
    return out;
}

bool set_component_state(IComponent* component, const std::vector<uint8_t>& bytes) {
    MemoryStream stream;
    if (!bytes.empty()) {
        int32 written = 0;
        CHECK(stream.write(const_cast<uint8_t*>(bytes.data()), static_cast<int32>(bytes.size()), &written) == kResultOk);
    }
    stream.seek(0, IBStream::kIBSeekSet, nullptr);
    return component->setState(&stream) == kResultOk;
}

bool set_controller_state(IEditController* controller, const std::vector<uint8_t>& bytes, bool componentState) {
    MemoryStream stream;
    if (!bytes.empty()) {
        int32 written = 0;
        CHECK(stream.write(const_cast<uint8_t*>(bytes.data()), static_cast<int32>(bytes.size()), &written) == kResultOk);
    }
    stream.seek(0, IBStream::kIBSeekSet, nullptr);
    return (componentState ? controller->setComponentState(&stream) : controller->setState(&stream)) == kResultOk;
}

std::vector<double> component_head(IComponent* component, uint32_t expectedCount) {
    MemoryStream stream;
    CHECK(component->getState(&stream) == kResultOk);
    stream.seek(0, IBStream::kIBSeekSet, nullptr);
    IBStreamer reader(&stream, kLittleEndian);
    int32 version = 0, count = 0;
    CHECK(reader.readInt32(version) && reader.readInt32(count));
    CHECK(version == 1 && count == static_cast<int32>(expectedCount));
    std::vector<double> values(static_cast<size_t>(count));
    for (int32 i = 0; i < count; ++i) CHECK(reader.readDouble(values[static_cast<size_t>(i)]));
    return values;
}

double max_difference(const std::vector<float>& a, const std::vector<float>& b) {
    CHECK(a.size() == b.size());
    double worst = 0.0;
    for (size_t i = 0; i < a.size(); ++i) {
        CHECK(std::isfinite(a[i]) && std::isfinite(b[i]));
        worst = std::max(worst, std::fabs(static_cast<double>(a[i]) - static_cast<double>(b[i])));
    }
    return worst;
}

struct Handler final : IComponentHandler, IComponentHandler2 {
    std::atomic<int> dirty{0};
    std::atomic<int> offMain{0};
    std::atomic<int> valuesRestarts{0};
    std::atomic<int> totalRestarts{0};
    tresult PLUGIN_API beginEdit(ParamID) override { return kResultOk; }
    tresult PLUGIN_API performEdit(ParamID, ParamValue) override { return kResultOk; }
    tresult PLUGIN_API endEdit(ParamID) override { return kResultOk; }
    tresult PLUGIN_API restartComponent(int32 flags) override {
        if (!pthread_main_np()) ++offMain;
        ++totalRestarts;
        if (flags & kParamValuesChanged) ++valuesRestarts;
        return kResultOk;
    }
    tresult PLUGIN_API setDirty(TBool state) override {
        if (!pthread_main_np()) ++offMain;
        if (state) ++dirty;
        return kResultOk;
    }
    tresult PLUGIN_API requestOpenEditor(FIDString) override { return kResultFalse; }
    tresult PLUGIN_API startGroupEdit() override { return kNotImplemented; }
    tresult PLUGIN_API finishGroupEdit() override { return kNotImplemented; }
    tresult PLUGIN_API queryInterface(const TUID iid, void** obj) override {
        if (!obj) return kInvalidArgument;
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
    void reset() { dirty = 0; offMain = 0; valuesRestarts = 0; totalRestarts = 0; }
};

struct VstHost {
    HostApplication hostApp;
    Handler handler;
    IComponent* component = nullptr;
    IAudioProcessor* processor = nullptr;
    IEditController* controller = nullptr;
    IConnectionPoint* fromComponent = nullptr;
    IConnectionPoint* fromController = nullptr;
    bool active = false;

    VstHost(IPluginFactory* factory, const TUID effectId) {
        CHECK(factory->createInstance(effectId, IComponent::iid, reinterpret_cast<void**>(&component)) == kResultOk && component);
        CHECK(component->initialize(&hostApp) == kResultOk);
        CHECK(component->queryInterface(IAudioProcessor::iid, reinterpret_cast<void**>(&processor)) == kResultOk && processor);
        TUID controllerId{};
        CHECK(component->getControllerClassId(controllerId) == kResultOk);
        CHECK(factory->createInstance(controllerId, IEditController::iid, reinterpret_cast<void**>(&controller)) == kResultOk && controller);
        CHECK(controller->initialize(&hostApp) == kResultOk);
        CHECK(controller->setComponentHandler(&handler) == kResultOk);
        SpeakerArrangement arrangement = SpeakerArr::kStereo;
        CHECK(processor->setBusArrangements(&arrangement, 1, &arrangement, 1) == kResultOk);
        CHECK(component->activateBus(kAudio, kInput, 0, true) == kResultOk);
        CHECK(component->activateBus(kAudio, kOutput, 0, true) == kResultOk);
        ProcessSetup setup{kRealtime, kSample32, 512, 48000.0};
        CHECK(processor->setupProcessing(setup) == kResultOk);
        CHECK(component->queryInterface(IConnectionPoint::iid, reinterpret_cast<void**>(&fromComponent)) == kResultOk && fromComponent);
        CHECK(controller->queryInterface(IConnectionPoint::iid, reinterpret_cast<void**>(&fromController)) == kResultOk && fromController);
        CHECK(fromComponent->connect(fromController) == kResultOk && fromController->connect(fromComponent) == kResultOk);
    }
    void activate() {
        if (active) return;
        CHECK(component->setActive(true) == kResultOk);
        CHECK(processor->setProcessing(true) == kResultOk);
        active = true;
    }
    void deactivate() {
        if (!active) return;
        CHECK(processor->setProcessing(false) == kResultOk);
        CHECK(component->setActive(false) == kResultOk);
        active = false;
    }
    ~VstHost() {
        deactivate();
        fromComponent->disconnect(fromController);
        fromController->disconnect(fromComponent);
        fromComponent->release();
        fromController->release();
        processor->release();
        controller->setComponentHandler(nullptr);
        controller->terminate();
        controller->release();
        component->terminate();
        component->release();
    }
    ProcessContext* context = nullptr;  // given to every render_sine when set
    std::vector<float> render_sine(IParameterChanges* inChanges = nullptr, IParameterChanges* outChanges = nullptr, int frames = 256) {
        std::vector<float> inL(frames), inR(frames), outL(frames, 0.0f), outR(frames, 0.0f);
        for (int i = 0; i < frames; ++i) {
            const float s = static_cast<float>(0.2 * std::sin(2.0 * kPi * 1000.0 * i / 48000.0));
            inL[i] = s;
            inR[i] = s;
        }
        float* ip[2] = {inL.data(), inR.data()};
        float* op[2] = {outL.data(), outR.data()};
        AudioBusBuffers in{}, out{};
        in.numChannels = out.numChannels = 2;
        in.channelBuffers32 = ip;
        out.channelBuffers32 = op;
        ProcessData data{};
        data.processMode = kRealtime;
        data.symbolicSampleSize = kSample32;
        data.numSamples = frames;
        data.numInputs = data.numOutputs = 1;
        data.inputs = &in;
        data.outputs = &out;
        data.inputParameterChanges = inChanges;
        data.outputParameterChanges = outChanges;
        data.processContext = context;
        CHECK(processor->process(data) == kResultOk);
        return outL;
    }
    std::vector<uint8_t> state_bytes() const {
        MemoryStream s;
        CHECK(component->getState(&s) == kResultOk);
        return stream_bytes(s);
    }
};

void render_reference_sine(void* ref, std::vector<float>& out) {
    std::vector<float> inL(256), inR(256), outR(256, 0.0f);
    out.assign(256, 0.0f);
    for (int i = 0; i < 256; ++i) {
        inL[i] = static_cast<float>(0.2 * std::sin(2.0 * kPi * 1000.0 * i / 48000.0));
        inR[i] = inL[i];
    }
    CHECK(op_shell_process(ref, inL.data(), inR.data(), out.data(), outR.data(), 256) == 1);
}

// Long enough for a late tick or two of the shell's 30 ms change timer (kChangesPollMs).
constexpr int kNoticeWaitMs = 150;
void pump_runloop_ms(int ms) {
    const auto until = std::chrono::steady_clock::now() + std::chrono::milliseconds(ms);
    while (std::chrono::steady_clock::now() < until) CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.005, true);
}

template <class Done>
bool pump_until(Done done, int timeoutMs = 2000) {
    const auto deadline = std::chrono::steady_clock::now() + std::chrono::milliseconds(timeoutMs);
    while (!done()) {
        if (std::chrono::steady_clock::now() > deadline) return false;
        CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.01, true);
    }
    return true;
}

ParamID find_program_param(IEditController* controller, bool required) {
    ParamID found = 0;
    int n = 0;
    for (int32 i = 0; i < controller->getParameterCount(); ++i) {
        ParameterInfo info{};
        CHECK(controller->getParameterInfo(i, info) == kResultOk);
        if (info.flags & ParameterInfo::kIsProgramChange) { found = info.id; ++n; }
    }
    CHECK(n == (required ? 1 : 0));
    return found;
}

std::vector<double> preset_norms(uint32_t preset, uint32_t paramCount) {
    void* ref = op_shell_create(48000.0, 512, 2);
    CHECK(ref && op_shell_apply_preset(ref, preset) == 1);
    std::vector<double> out(paramCount);
    for (uint32_t i = 0; i < paramCount; ++i) out[i] = op_shell_get_normalized(ref, i);
    op_shell_destroy(ref);
    return out;
}

std::vector<float> preset_plain(uint32_t preset, uint32_t paramCount) {
    void* ref = op_shell_create(48000.0, 512, 2);
    CHECK(ref && op_shell_apply_preset(ref, preset) == 1);
    std::vector<float> out(paramCount);
    for (uint32_t i = 0; i < paramCount; ++i) out[i] = op_shell_get_plain(ref, i);
    op_shell_destroy(ref);
    return out;
}

void check_controller_norms(IEditController* controller, const std::vector<double>& expectedNorms) {
    for (size_t i = 0; i < expectedNorms.size(); ++i) {
        const ParamID id = op_shell_param_host_id(OP_HOST_VST3, static_cast<uint32_t>(i));
        const double got = controller->getParamNormalized(id);
        if (std::fabs(got - expectedNorms[i]) >= 1e-5) {
            std::fprintf(stderr, "controller param %zu norm %.9f, expected %.9f\n", i, got, expectedNorms[i]);
            CHECK(false);
        }
    }
}

void test_program_list_and_selection(IPluginFactory* factory, const TUID cid, const std::string& fixturesDir) {
    OpShellInfo info{};
    CHECK(op_shell_info(&info) == 1 && info.param_count == 2);
    CHECK(op_shell_preset_count() == 2);
    CHECK(rust_preset_name(0) == "Push" && rust_preset_name(1) == "Quiet");

    VstHost h(factory, cid);
    CHECK(h.controller->getParameterCount() == static_cast<int32>(info.param_count) + 2);
    for (int32 i = 0; i < 2; ++i) {
        ParameterInfo pi{};
        CHECK(h.controller->getParameterInfo(i, pi) == kResultOk && pi.id == static_cast<ParamID>(i));
    }
    ParameterInfo bypassInfo{};
    CHECK(h.controller->getParameterInfo(2, bypassInfo) == kResultOk && (bypassInfo.flags & ParameterInfo::kIsBypass));
    const ParamID progParam = find_program_param(h.controller, true);
    CHECK(progParam != bypassInfo.id && progParam != 0 && progParam != 1);
    int32 progIndex = -1;
    for (int32 i = 0; i < h.controller->getParameterCount(); ++i) {
        ParameterInfo tmp{};
        CHECK(h.controller->getParameterInfo(i, tmp) == kResultOk);
        if (tmp.id == progParam) progIndex = i;
    }
    CHECK(progIndex == h.controller->getParameterCount() - 1);  // appended last: nothing moved
    ParameterInfo progInfo{};
    CHECK(h.controller->getParameterInfo(progIndex, progInfo) == kResultOk && progInfo.id == progParam);
    CHECK(progInfo.stepCount == 1 && progInfo.unitId == kRootUnitId);
    CHECK((progInfo.flags & ParameterInfo::kIsProgramChange) && (progInfo.flags & ParameterInfo::kIsList) && (progInfo.flags & ParameterInfo::kCanAutomate));

    IUnitInfo* units = nullptr;
    CHECK(h.controller->queryInterface(IUnitInfo::iid, reinterpret_cast<void**>(&units)) == kResultOk && units);
    CHECK(units->getProgramListCount() == 1);
    ProgramListInfo list{};
    CHECK(units->getProgramListInfo(0, list) == kResultOk);
    const ProgramListID listId = list.id;
    CHECK(list.programCount == 2 && !u16_string(list.name).empty());
    String128 name0{}, name1{};
    CHECK(units->getProgramName(list.id, 0, name0) == kResultOk && u16_string(name0) == "Push");
    CHECK(units->getProgramName(list.id, 1, name1) == kResultOk && u16_string(name1) == "Quiet");
    int rootSeen = 0;
    for (int32 u = 0; u < units->getUnitCount(); ++u) {
        UnitInfo ui{};
        CHECK(units->getUnitInfo(u, ui) == kResultOk);
        if (ui.id == kRootUnitId) { ++rootSeen; CHECK(ui.programListId == listId && ui.parentUnitId == kNoParentUnitId); }
        else CHECK(ui.programListId == kNoProgramListId);
    }
    CHECK(rootSeen == 1);

    const size_t preCompSize = read_file(fixturesDir + "/vst3_component_state.bin").size();
    const size_t preCtrlSize = read_file(fixturesDir + "/vst3_controller_state.bin").size();
    const auto plain0 = preset_plain(0, 2), plain1 = preset_plain(1, 2);
    const auto norms0 = preset_norms(0, 2), norms1 = preset_norms(1, 2);
    CHECK(std::fabs(plain0[0] - 6.0f) < 1e-3f && plain0[1] > 0.5f && std::fabs(plain1[0] - (-12.0f)) < 1e-3f && plain1[1] < 0.5f);

    void* ref = op_shell_create(48000.0, 256, 2);
    CHECK(ref);
    h.activate();

    for (uint32_t p = 0; p < 2; ++p) {
        const std::vector<float> plain = p == 0 ? plain0 : plain1;
        const std::vector<double> norms = p == 0 ? norms0 : norms1;
        const double perturbGain = p == 0 ? -21.0 : 15.0;
        const double perturbNorm = h.controller->plainParamToNormalized(0, perturbGain);
        CHECK(h.controller->setParamNormalized(0, perturbNorm) == kResultOk);
        CHECK(h.controller->setParamNormalized(1, p == 0 ? 0.0 : 1.0) == kResultOk);
        ParameterChanges perturb;
        int32 idx = 0;
        auto* qg = perturb.addParameterData(0, idx); qg->addPoint(0, perturbNorm, idx);
        auto* qw = perturb.addParameterData(1, idx); qw->addPoint(0, p == 0 ? 0.0 : 1.0, idx);
        h.render_sine(&perturb);
        CHECK(std::fabs(h.controller->getParamNormalized(0) - perturbNorm) < 1e-6);
        CHECK(std::fabs(h.controller->getParamNormalized(0) - norms[0]) > 0.05);  // starts away from target

        // Way A: host program menu on the controller's program-change parameter.
        // Stopped stream (idle processor): controller sends kEditMessage, which the processor takes while idle.
        h.processor->setProcessing(false);
        h.handler.reset();
        const double normP = p / static_cast<double>(list.programCount - 1);
        CHECK(h.controller->setParamNormalized(progParam, normP) == kResultOk);
        CHECK(h.handler.valuesRestarts >= 1 && h.handler.dirty >= 1 && h.handler.offMain == 0);
        check_controller_norms(h.controller, norms);
        const auto headA = component_head(h.component, 2);
        for (uint32_t i = 0; i < 2; ++i) CHECK(std::fabs(headA[i] - norms[i]) < 1e-5);
        CHECK(op_shell_apply_preset(ref, p) == 1);
        std::vector<float> refAudio;
        render_reference_sine(ref, refAudio);
        CHECK(max_difference(h.render_sine(), refAudio) < 1e-4);

        String128 shown{};
        CHECK(h.controller->getParamStringByValue(progParam, h.controller->getParamNormalized(progParam), shown) == kResultOk);
        CHECK(u16_string(shown) == (p == 0 ? "Push" : "Quiet"));
        double fromText = -1.0;
        CHECK(h.controller->getParamValueByString(progParam, shown, fromText) == kResultOk);
        CHECK(std::fabs(fromText - normP) < 1e-6);
        (void)plain;

        // Way B: program point in the processor's input queue ONLY (controller setter not called for it).
        // Move current program to the other preset first so program p is a change, not a repeat (repeats are no-ops).
        ParameterChanges otherProg;
        otherProg.addParameterData(progParam, idx)->addPoint(0, p == 0 ? 1.0 : 0.0, idx);
        h.render_sine(&otherProg);
        CHECK(h.controller->setParamNormalized(0, perturbNorm) == kResultOk);
        CHECK(h.controller->setParamNormalized(1, p == 0 ? 0.0 : 1.0) == kResultOk);
        h.render_sine(&perturb);
        h.handler.reset();
        ParameterChanges progIn, progOut;
        auto* qp = progIn.addParameterData(progParam, idx);
        qp->addPoint(0, normP, idx);
        const auto hostAudioB = h.render_sine(&progIn, &progOut);
        CHECK(max_difference(hostAudioB, refAudio) < 1e-4);
        CHECK(progOut.getParameterCount() == 2);
        for (int32 q = 0; q < progOut.getParameterCount(); ++q) {
            IParamValueQueue* queue = progOut.getParameterData(q);
            CHECK(queue != nullptr);
            const ParamID qid = queue->getParameterId();
            CHECK(qid == 0 || qid == 1);
            CHECK(queue->getPointCount() >= 1);
            int32 at = 0;
            ParamValue value = 0.0;
            CHECK(queue->getPoint(queue->getPointCount() - 1, at, value) == kResultTrue);
            CHECK(std::fabs(value - norms[qid]) < 1e-5);
        }
        const auto headB = component_head(h.component, 2);
        for (uint32_t i = 0; i < 2; ++i) CHECK(std::fabs(headB[i] - norms[i]) < 1e-5);
        CHECK(pump_until([&] { return std::fabs(h.controller->getParamNormalized(0) - norms[0]) < 1e-5 && std::fabs(h.controller->getParamNormalized(1) - norms[1]) < 1e-5; }));
        CHECK(h.handler.valuesRestarts >= 1 && h.handler.dirty >= 1 && h.handler.offMain == 0);
        CHECK(std::fabs(h.controller->getParamNormalized(progParam) - normP) < 1e-5);
        h.handler.reset();
        pump_runloop_ms(kNoticeWaitMs);
        CHECK(h.handler.totalRestarts == 0 && h.handler.dirty == 0);

        // Component state has no new field; controller state appends the 12-byte record only when program > 0.
        CHECK(h.state_bytes().size() == preCompSize);
        MemoryStream cs;
        CHECK(h.controller->getState(&cs) == kResultOk);
        CHECK(static_cast<size_t>(cs.getSize()) == preCtrlSize + (p > 0 ? 12 : 0));
    }
    units->release();
    op_shell_destroy(ref);
    std::puts("VST3 presets: program list by name and order, program parameter placement/id, both selection paths set params, audio and tell host: PASS");
}

void test_invalid_choices(IPluginFactory* factory, const TUID cid) {
    VstHost h(factory, cid);
    h.activate();
    const ParamID progParam = find_program_param(h.controller, true);
    IUnitInfo* units = nullptr;
    CHECK(h.controller->queryInterface(IUnitInfo::iid, reinterpret_cast<void**>(&units)) == kResultOk && units);
    ProgramListInfo list{};
    CHECK(units->getProgramListInfo(0, list) == kResultOk);

    CHECK(h.controller->setParamNormalized(progParam, 0.0) == kResultOk);
    h.render_sine();
    pump_runloop_ms(kNoticeWaitMs);
    const auto beforeState = h.state_bytes();
    const double beforeGain = h.controller->getParamNormalized(0), beforeWarm = h.controller->getParamNormalized(1);
    h.handler.reset();

    const double nan = std::numeric_limits<double>::quiet_NaN();
    const double inf = std::numeric_limits<double>::infinity();
    for (double bad : {-1.0, -0.25, 2.0, 5.0, nan, inf, -inf}) {
        CHECK(h.controller->setParamNormalized(progParam, bad) != kResultOk);
    }
    String128 text{};
    CHECK(units->getProgramName(list.id, -1, text) != kResultOk);
    CHECK(units->getProgramName(list.id, list.programCount, text) != kResultOk);
    CHECK(units->getProgramName(list.id, 999, text) != kResultOk);
    CHECK(units->getProgramName(list.id + 1, 0, text) != kResultOk);
    ProgramListInfo extra{};
    CHECK(units->getProgramListInfo(1, extra) != kResultOk);
    CHECK(units->getProgramListInfo(-1, extra) != kResultOk);

    pump_runloop_ms(kNoticeWaitMs);
    CHECK(h.state_bytes() == beforeState);
    CHECK(h.controller->getParamNormalized(0) == beforeGain && h.controller->getParamNormalized(1) == beforeWarm);
    CHECK(h.handler.valuesRestarts == 0 && h.handler.dirty == 0);
    units->release();

    // Shell ABI 14 index refusals (index too large, negative as uint32) and NULL instance.
    void* e = op_shell_create(48000.0, 256, 2);
    CHECK(e && op_shell_apply_preset(e, 1) == 1);
    const float g0 = op_shell_get_plain(e, 0), w0 = op_shell_get_plain(e, 1);
    for (uint32_t bad : {2u, 99u, 0xFFFFFFFFu}) CHECK(op_shell_apply_preset(e, bad) == 0);
    CHECK(op_shell_apply_preset(nullptr, 0) == 0);
    CHECK(op_shell_get_plain(e, 0) == g0 && op_shell_get_plain(e, 1) == w0);
    CHECK(op_shell_preset_index(e) == 1);
    CHECK(op_shell_apply_preset(e, 0) == 1 && op_shell_preset_index(e) == 0);
    op_shell_destroy(e);
    std::puts("VST3 presets: invalid indices, negative, NaN and infinity refused with nothing changed and no host notice: PASS");
}

void test_old_states(IPluginFactory* factory, const TUID cid, const std::string& fixturesDir) {
    const auto compBytes = read_file(fixturesDir + "/vst3_component_state.bin");
    const auto ctrlBytes = read_file(fixturesDir + "/vst3_controller_state.bin");
    const auto shellBlob = read_file(fixturesDir + "/shell_state.bin");
    CHECK(compBytes.size() >= 28 && ctrlBytes.size() > 12 && !shellBlob.empty());

    const double gainNorm = op_shell_to_normalized(0, -3.5f);
    const double warmNorm = op_shell_to_normalized(1, 1.0f);
    void* ref = op_shell_create(48000.0, 256, 2);
    CHECK(ref);
    CHECK(op_shell_set_plain(ref, 0, -3.5f) == 1 && op_shell_set_plain(ref, 1, 1.0f) == 1);
    std::vector<float> refAudio;
    render_reference_sine(ref, refAudio);

    // Shell blob saved before the change.
    void* e = op_shell_create(48000.0, 512, 2);
    CHECK(e && op_shell_load_state(e, shellBlob.data(), static_cast<uint32_t>(shellBlob.size())) == 1);
    CHECK(std::fabs(op_shell_get_plain(e, 0) - (-3.5f)) < 1e-4f && op_shell_get_plain(e, 1) == 1.0f);
    op_shell_destroy(e);

    // VST3 component state + setComponentState, restored before activation.
    {
        VstHost h(factory, cid);
        CHECK(set_component_state(h.component, compBytes));
        CHECK(set_controller_state(h.controller, compBytes, true));
        CHECK(std::fabs(h.controller->getParamNormalized(0) - gainNorm) < 1e-6);
        CHECK(std::fabs(h.controller->getParamNormalized(1) - warmNorm) < 1e-6);
        CHECK(std::fabs(h.controller->normalizedParamToPlain(0, h.controller->getParamNormalized(0)) - (-3.5)) < 1e-4);
        h.activate();
        CHECK(max_difference(h.render_sine(), refAudio) < 1e-4);
    }
    // Restored while active after other values played.
    {
        VstHost h(factory, cid);
        h.activate();
        CHECK(h.controller->setParamNormalized(0, 0.0) == kResultOk);
        h.render_sine();
        CHECK(set_component_state(h.component, compBytes));
        CHECK(set_controller_state(h.controller, compBytes, true));
        CHECK(std::fabs(h.controller->getParamNormalized(0) - gainNorm) < 1e-6);
        CHECK(max_difference(h.render_sine(), refAudio) < 1e-4);
    }
    // Pre-change controller's own getState state loads on the controller.
    {
        VstHost h(factory, cid);
        CHECK(set_controller_state(h.controller, ctrlBytes, false));
        CHECK(std::fabs(h.controller->getParamNormalized(0) - gainNorm) < 1e-12);
        CHECK(std::fabs(h.controller->getParamNormalized(1) - warmNorm) < 1e-12);
        h.activate();
        CHECK(max_difference(h.render_sine(), refAudio) < 1e-4);
    }
    // Choosing a preset saves its parameter values in the session; a fresh instance loads them.
    {
        VstHost a(factory, cid);
        a.activate();
        const ParamID prog = find_program_param(a.controller, true);
        CHECK(a.controller->setParamNormalized(prog, 0.0) == kResultOk);
        const auto savedComp = a.state_bytes();
        MemoryStream savedCtrl;
        CHECK(a.controller->getState(&savedCtrl) == kResultOk);

        VstHost b(factory, cid);
        CHECK(set_component_state(b.component, savedComp));
        CHECK(set_controller_state(b.controller, savedComp, true));
        b.activate();
        CHECK(std::fabs(b.controller->normalizedParamToPlain(0, b.controller->getParamNormalized(0)) - 6.0) < 1e-3);
        CHECK(std::fabs(b.controller->normalizedParamToPlain(1, b.controller->getParamNormalized(1)) - 1.0) < 1e-3);

        VstHost c(factory, cid);
        CHECK(set_controller_state(c.controller, stream_bytes(savedCtrl), false));
        CHECK(std::fabs(c.controller->normalizedParamToPlain(0, c.controller->getParamNormalized(0)) - 6.0) < 1e-3);
    }
    op_shell_destroy(ref);
    std::puts("VST3 state: pre-change component, controller and shell states load with their values; preset values and program record rules hold: PASS");
}

std::vector<float> render_frames(VstHost& h, const std::vector<float>& input, IParameterChanges* inChanges = nullptr, IParameterChanges* outChanges = nullptr) {
    const int frames = static_cast<int>(input.size());
    std::vector<float> inL = input, inR = input, outL(frames, 0.0f), outR(frames, 0.0f);
    float* ip[2] = {inL.data(), inR.data()};
    float* op[2] = {outL.data(), outR.data()};
    AudioBusBuffers ib{}, ob{};
    ib.numChannels = ob.numChannels = 2;
    ib.channelBuffers32 = ip;
    ob.channelBuffers32 = op;
    ProcessData data{};
    data.processMode = kRealtime;
    data.symbolicSampleSize = kSample32;
    data.numSamples = frames;
    data.numInputs = data.numOutputs = 1;
    data.inputs = &ib;
    data.outputs = &ob;
    data.inputParameterChanges = inChanges;
    data.outputParameterChanges = outChanges;
    CHECK(h.processor->process(data) == kResultOk);
    return outL;
}

std::vector<float> sine_frames(int frames) {
    std::vector<float> out(frames);
    for (int i = 0; i < frames; ++i) out[i] = static_cast<float>(0.2 * std::sin(2.0 * kPi * 1000.0 * i / 48000.0));
    return out;
}

std::vector<float> render_ref_slice(void* ref, const std::vector<float>& input, int from, int to) {
    const int n = to - from;
    std::vector<float> inL(input.begin() + from, input.begin() + to), inR = inL, outL(n, 0.0f), outR(n, 0.0f);
    CHECK(op_shell_process(ref, inL.data(), inR.data(), outL.data(), outR.data(), static_cast<uint32_t>(n)) == 1);
    return outL;
}

void test_no_presets(const std::string& trackBundlePath) {
    Bundle b(trackBundlePath.c_str());
    VstHost h(b.factory, b.effect.cid);
    void* units = nullptr;
    CHECK(h.controller->queryInterface(IUnitInfo::iid, &units) != kResultOk && !units);
    int programParams = 0, bypassParams = 0, plainParams = 0;
    for (int32 i = 0; i < h.controller->getParameterCount(); ++i) {
        ParameterInfo info{};
        CHECK(h.controller->getParameterInfo(i, info) == kResultOk);
        if (info.flags & ParameterInfo::kIsProgramChange) ++programParams;
        if (info.flags & ParameterInfo::kIsBypass) ++bypassParams;
        else if (!(info.flags & ParameterInfo::kIsHidden)) ++plainParams;
        CHECK(info.unitId == kRootUnitId);
    }
    CHECK(programParams == 0 && bypassParams == 1 && plainParams > 0);
    CHECK(h.controller->getParameterCount() == plainParams + bypassParams);
    h.activate();
    CHECK(h.render_sine().size() == 256);
    // A plug-in without presets keeps its controller and component states byte for byte.
    MemoryStream cs;
    CHECK(h.controller->getState(&cs) == kResultOk);
    const auto ctrlBefore = stream_bytes(cs);
    CHECK(ctrlBefore.size() == 12 + static_cast<size_t>(h.controller->getParameterCount()) * 8);
    CHECK(set_controller_state(h.controller, ctrlBefore, false));
    MemoryStream csAfter;
    CHECK(h.controller->getState(&csAfter) == kResultOk);
    CHECK(stream_bytes(csAfter) == ctrlBefore);
    const auto compBefore = h.state_bytes();
    CHECK(set_component_state(h.component, compBefore));
    CHECK(h.state_bytes() == compBefore);
    std::puts("VST3 no presets: Track Stub shows no IUnitInfo program list, no program-change parameter, unchanged parameter list, state byte-identical: PASS");
}

void test_sample_offsets(IPluginFactory* factory, const TUID cid) {
    VstHost h(factory, cid);
    const ParamID prog = find_program_param(h.controller, true);
    h.activate();
    CHECK(h.controller->setParamNormalized(prog, 0.0) == kResultOk);
    h.render_sine();

    void* ref = op_shell_create(48000.0, 256, 2);
    CHECK(ref);
    const auto input = sine_frames(256);

    {
        CHECK(op_shell_apply_preset(ref, 0) == 1);
        auto expected = render_ref_slice(ref, input, 0, 64);
        CHECK(op_shell_apply_preset(ref, 1) == 1);
        auto tail = render_ref_slice(ref, input, 64, 256);
        expected.insert(expected.end(), tail.begin(), tail.end());
        ParameterChanges pc;
        int32 idx = 0;
        pc.addParameterData(prog, idx)->addPoint(64, 1.0, idx);
        const auto got = render_frames(h, input, &pc);
        CHECK(max_difference(got, expected) < 1e-4);
        const auto norms1 = preset_norms(1, 2);
        CHECK(pump_until([&] { return std::fabs(h.controller->getParamNormalized(0) - norms1[0]) < 1e-5 && std::fabs(h.controller->getParamNormalized(1) - norms1[1]) < 1e-5; }));
        check_controller_norms(h.controller, norms1);
    }

    {
        h.processor->setProcessing(false);
        CHECK(h.controller->setParamNormalized(prog, 0.0) == kResultOk);
        h.render_sine();
        CHECK(op_shell_apply_preset(ref, 0) == 1);

        const double perturbGain = -17.0;
        const double perturbNorm = h.controller->plainParamToNormalized(0, perturbGain);
        auto a = render_ref_slice(ref, input, 0, 32);
        CHECK(op_shell_apply_preset(ref, 1) == 1);
        auto b = render_ref_slice(ref, input, 32, 96);
        CHECK(op_shell_set_normalized(ref, 0, static_cast<float>(perturbNorm)) == 1);
        auto c = render_ref_slice(ref, input, 96, 256);
        a.insert(a.end(), b.begin(), b.end());
        a.insert(a.end(), c.begin(), c.end());

        ParameterChanges pc;
        int32 idx = 0;
        pc.addParameterData(prog, idx)->addPoint(32, 1.0, idx);
        pc.addParameterData(0, idx)->addPoint(96, perturbNorm, idx);
        const auto got = render_frames(h, input, &pc);
        CHECK(max_difference(got, a) < 1e-4);

        const auto norms1 = preset_norms(1, 2);
        const double expectedGainNorm = h.controller->plainParamToNormalized(0, perturbGain);
        CHECK(pump_until([&] { return std::fabs(h.controller->getParamNormalized(0) - expectedGainNorm) < 1e-4 && std::fabs(h.controller->getParamNormalized(1) - norms1[1]) < 1e-4; }));
        CHECK(std::fabs(h.controller->getParamNormalized(prog) - 1.0) < 1e-5);
        const auto head = component_head(h.component, 2);
        if (!(std::fabs(head[0] - expectedGainNorm) < 1e-4 && std::fabs(head[1] - norms1[1]) < 1e-4)) {
            std::fprintf(stderr, "head: %.9f %.9f expected: %.9f %.9f ctrl: %.9f %.9f\n", head[0], head[1], expectedGainNorm, norms1[1], h.controller->getParamNormalized(0), h.controller->getParamNormalized(1));
        }
        CHECK(std::fabs(head[0] - expectedGainNorm) < 1e-4 && std::fabs(head[1] - norms1[1]) < 1e-4);
    }
    op_shell_destroy(ref);
    std::puts("VST3 sample offsets: mid-block program points switch audio at exact sample offsets, later parameter and program points win in order: PASS");
}

extern "C" {
typedef void (malloc_logger_t)(uint32_t type, uintptr_t arg1, uintptr_t arg2, uintptr_t arg3, uintptr_t result, uint32_t num_hot_frames_to_skip);
extern malloc_logger_t* malloc_logger;
}
pthread_key_t make_armed_key() {
    pthread_key_t key;
    pthread_key_create(&key, nullptr);
    return key;
}
const pthread_key_t g_armedKey = make_armed_key();
std::atomic<long> g_audioAllocs{0};
void audio_alloc_hook(uint32_t type, uintptr_t, uintptr_t, uintptr_t, uintptr_t, uint32_t) {
    if (pthread_getspecific(g_armedKey) != nullptr && (type & 2u)) g_audioAllocs.fetch_add(1, std::memory_order_relaxed);
}
void* volatile g_allocSink = nullptr;

void test_rapid_presets_no_alloc(IPluginFactory* factory, const TUID cid) {
    VstHost h(factory, cid);
    const ParamID prog = find_program_param(h.controller, true);
    h.activate();
    const auto norms0 = preset_norms(0, 2), norms1 = preset_norms(1, 2);

    constexpr int kFrames = 128;
    std::vector<float> inL = sine_frames(kFrames), inR = inL, outL(kFrames, 0.0f), outR(kFrames, 0.0f);
    float* ip[2] = {inL.data(), inR.data()};
    float* op[2] = {outL.data(), outR.data()};
    AudioBusBuffers ib{}, ob{};
    ib.numChannels = ob.numChannels = 2;
    ib.channelBuffers32 = ip;
    ob.channelBuffers32 = op;
    ParameterChanges q0, q1;
    int32 idx = 0;
    q0.addParameterData(prog, idx)->addPoint(0, 0.0, idx);
    q1.addParameterData(prog, idx)->addPoint(0, 1.0, idx);

    malloc_logger_t* previousLogger = malloc_logger;
    malloc_logger = audio_alloc_hook;
    const double nan = std::numeric_limits<double>::quiet_NaN();
    for (int phase = 0; phase < 2; ++phase) {
        std::atomic<bool> start{false}, done{false};
        std::atomic<long> blocks{0};
        std::thread audio([&] {
            while (!start.load(std::memory_order_acquire)) std::this_thread::yield();
            ProcessData data{};
            data.processMode = kRealtime;
            data.symbolicSampleSize = kSample32;
            data.numSamples = kFrames;
            data.numInputs = data.numOutputs = 1;
            data.inputs = &ib;
            data.outputs = &ob;
            pthread_setspecific(g_armedKey, reinterpret_cast<void*>(1));
            g_allocSink = std::malloc(64);
            const long selfSeen = g_audioAllocs.exchange(0, std::memory_order_relaxed);
            std::free(g_allocSink);
            CHECK(selfSeen >= 1);
            while (!done.load(std::memory_order_acquire)) {
                data.inputParameterChanges = phase == 1 ? (blocks.load(std::memory_order_relaxed) & 1 ? &q0 : &q1) : nullptr;
                const tresult r = h.processor->process(data);
                if (r != kResultOk) g_audioAllocs.fetch_add(1000000, std::memory_order_relaxed);
                blocks.fetch_add(1, std::memory_order_relaxed);
            }
            pthread_setspecific(g_armedKey, nullptr);
        });
        start.store(true, std::memory_order_release);
        const auto deadline = std::chrono::steady_clock::now() + std::chrono::milliseconds(180);
        uint32_t iter = 0;
        while (std::chrono::steady_clock::now() < deadline) {
            const double normP = (iter % 2 == 0) ? 0.0 : 1.0;
            if (h.controller->setParamNormalized(prog, normP) != kResultOk) CHECK(false);
            if (h.controller->setParamNormalized(prog, -0.5) == kResultOk) CHECK(false);
            if (h.controller->setParamNormalized(prog, 1.5) == kResultOk) CHECK(false);
            if (h.controller->setParamNormalized(prog, nan) == kResultOk) CHECK(false);
            ++iter;
        }
        done.store(true, std::memory_order_release);
        audio.join();
        malloc_logger = previousLogger;
        CHECK(blocks.load() > 20);
        CHECK(g_audioAllocs.load(std::memory_order_relaxed) == 0);
        g_audioAllocs.store(0, std::memory_order_relaxed);

        CHECK(h.controller->setParamNormalized(prog, 1.0) == kResultOk);
        pump_runloop_ms(kNoticeWaitMs);
        ParameterChanges lastOne;
        idx = 0;
        lastOne.addParameterData(prog, idx)->addPoint(0, 1.0, idx);
        h.render_sine(&lastOne);
        h.render_sine();
        pump_runloop_ms(kNoticeWaitMs);

        void* ref = op_shell_create(48000.0, 256, 2);
        CHECK(ref && op_shell_apply_preset(ref, 1) == 1);
        std::vector<float> refAudio;
        render_reference_sine(ref, refAudio);
        op_shell_destroy(ref);
        CHECK(max_difference(h.render_sine(), refAudio) < 1e-4);
        check_controller_norms(h.controller, norms1);
        CHECK(std::fabs(h.controller->getParamNormalized(0) - norms0[0]) > 0.05);
        const auto head = component_head(h.component, 2);
        for (uint32_t i = 0; i < 2; ++i) CHECK(std::fabs(head[i] - norms1[i]) < 1e-5);
        malloc_logger = audio_alloc_hook;
    }
    malloc_logger = previousLogger;
    std::puts("VST3 rapid presets while audio runs: thousands of preset and invalid choices, 0 audio-thread allocations, no torn mixture at the end: PASS");
}

ParamID progOf(IEditController* controller) { return find_program_param(controller, true); }

void test_abi_mix(const std::string& stubBundlePath) {
    Bundle b(stubBundlePath.c_str());
    auto setAbi = reinterpret_cast<void (*)(uint32_t)>(b.symbol("op_stub_set_abi"));
    auto presetCalls = reinterpret_cast<uint32_t (*)()>(b.symbol("op_stub_preset_calls"));
    auto resetCalls = reinterpret_cast<void (*)()>(b.symbol("op_stub_reset_preset_calls"));
    auto extrasCalls = reinterpret_cast<uint32_t (*)()>(b.symbol("op_stub_extras_calls"));
    CHECK(setAbi && presetCalls && resetCalls && extrasCalls);
    ProcessContext playing{};
    playing.state = ProcessContext::kPlaying;
    playing.sampleRate = 48000.0;

    auto expectedGainAudio = [](double level, double mix) {
        std::vector<float> out(256);
        for (int i = 0; i < 256; ++i) {
            const double x = 0.2 * std::sin(2.0 * kPi * 1000.0 * i / 48000.0);
            out[i] = static_cast<float>(x * level * (1.0 - 0.5 * mix));
        }
        return out;
    };

    setAbi(OP_SHELL_ABI);
    resetCalls();
    {
        VstHost h(b.factory, b.effect.cid);
        CHECK(h.controller->getParameterCount() == 4);
        CHECK(progOf(h.controller) != 0);
        IUnitInfo* units = nullptr;
        CHECK(h.controller->queryInterface(IUnitInfo::iid, reinterpret_cast<void**>(&units)) == kResultOk && units);
        ProgramListInfo list{};
        CHECK(units->getProgramListCount() == 1 && units->getProgramListInfo(0, list) == kResultOk && list.programCount == 2);
        String128 n0{}, n1{};
        CHECK(units->getProgramName(list.id, 0, n0) == kResultOk && u16_string(n0) == "One");
        CHECK(units->getProgramName(list.id, 1, n1) == kResultOk && u16_string(n1) == "Two");
        units->release();
        h.activate();
        CHECK(h.controller->setParamNormalized(progOf(h.controller), 1.0) == kResultOk);
        CHECK(std::fabs(h.controller->getParamNormalized(0) - 0.8) < 1e-5 && std::fabs(h.controller->getParamNormalized(1) - 0.1) < 1e-5);
        h.context = &playing;
        CHECK(max_difference(h.render_sine(), expectedGainAudio(0.8, 0.1)) < 1e-5);
        CHECK(extrasCalls() == 1);  // a block with a ProcessContext passes the ABI 15 extras
        const auto saved = h.state_bytes();
        CHECK(h.controller->setParamNormalized(0, 0.1) == kResultOk);
        CHECK(set_component_state(h.component, saved) && set_controller_state(h.controller, saved, true));
        CHECK(std::fabs(h.controller->getParamNormalized(0) - 0.8) < 1e-5);
    }

    setAbi(OP_SHELL_ABI + 1);
    {
        VstHost h(b.factory, b.effect.cid);
        CHECK(h.controller->setParamNormalized(progOf(h.controller), 0.0) == kResultOk);
        h.activate();
        CHECK(max_difference(h.render_sine(), expectedGainAudio(0.25, 0.75)) < 1e-5);
    }

    // A library of ABI 14: presets, and never a call to the ABI 15 function.
    setAbi(14);
    resetCalls();
    {
        VstHost h(b.factory, b.effect.cid);
        CHECK(h.controller->getParameterCount() == 4);
        h.activate();
        h.context = &playing;
        CHECK(h.render_sine().size() == 256);
        CHECK(extrasCalls() == 0);
    }

    setAbi(13);
    resetCalls();
    {
        VstHost h(b.factory, b.effect.cid);
        h.context = &playing;
        CHECK(h.controller->getParameterCount() == 3);
        CHECK(find_program_param(h.controller, false) == 0);
        void* units = nullptr;
        CHECK(h.controller->queryInterface(IUnitInfo::iid, &units) != kResultOk && !units);
        h.activate();
        CHECK(h.controller->setParamNormalized(0, 0.5) == kResultOk);
        CHECK(std::fabs(h.controller->getParamNormalized(0) - 0.5) < 1e-5);
        CHECK(max_difference(h.render_sine(), expectedGainAudio(0.5, 0.5)) < 1e-5);
        const auto saved = h.state_bytes();
        CHECK(h.controller->setParamNormalized(0, 0.9) == kResultOk);
        CHECK(set_component_state(h.component, saved) && set_controller_state(h.controller, saved, true));
        CHECK(std::fabs(h.controller->getParamNormalized(0) - 0.5) < 1e-5);
        CHECK(presetCalls() == 0 && extrasCalls() == 0);
    }

    // A library of ABI 13 or 14 that would report a bus list is never asked for it (ABI 15):
    // the component initializes and renders where an ABI 15 library with this list is refused.
    auto setAux = reinterpret_cast<void (*)(uint32_t)>(b.symbol("op_stub_set_aux_buses"));
    auto auxCalls = reinterpret_cast<uint32_t (*)()>(b.symbol("op_stub_aux_calls"));
    CHECK(setAux && auxCalls);
    setAux(1);
    for (uint32_t abi : {13u, 14u}) {
        setAbi(abi);
        const uint32_t before = auxCalls();
        VstHost h(b.factory, b.effect.cid);
        h.activate();
        h.render_sine();
        CHECK(auxCalls() == before);
    }
    setAux(0);

    setAbi(12);
    resetCalls();
    {
        HostApplication hostApp;
        IComponent* component = nullptr;
        CHECK(b.factory->createInstance(b.effect.cid, IComponent::iid, reinterpret_cast<void**>(&component)) == kResultOk && component);
        const tresult initRes = component->initialize(&hostApp);
        CHECK(initRes != kResultOk);
        component->terminate();
        component->release();
        for (int32 i = 0; i < b.factory->countClasses(); ++i) {
            PClassInfo ci{};
            if (b.factory->getClassInfo(i, &ci) == kResultOk && std::strcmp(ci.category, kVstAudioEffectClass) != 0) {
                TUID other{};
                std::memcpy(other, ci.cid, 16);
                IEditController* ctrl = nullptr;
                if (b.factory->createInstance(other, IEditController::iid, reinterpret_cast<void**>(&ctrl)) == kResultOk && ctrl) {
                    CHECK(ctrl->initialize(&hostApp) != kResultOk);
                    ctrl->terminate();
                    ctrl->release();
                }
            }
        }
        CHECK(presetCalls() == 0);
    }
    // ABI 15 (64-bit audio): a library of ABI 13 or 14 is never asked and is 32-bit only; one of 15 is asked.
    auto f64Calls = reinterpret_cast<uint32_t (*)()>(b.symbol("op_stub_f64_calls"));
    auto resetF64Calls = reinterpret_cast<void (*)()>(b.symbol("op_stub_reset_f64_calls"));
    CHECK(f64Calls && resetF64Calls);
    for (uint32_t abi : {13u, 14u, static_cast<uint32_t>(OP_SHELL_ABI)}) {
        setAbi(abi);
        resetF64Calls();
        VstHost h(b.factory, b.effect.cid);
        IAudioProcessor* processor = nullptr;
        CHECK(h.component->queryInterface(IAudioProcessor::iid, reinterpret_cast<void**>(&processor)) == kResultOk && processor);
        ProcessSetup wide{kRealtime, kSample64, 256, 48000.0};
        const bool offered = processor->canProcessSampleSize(kSample64) == kResultTrue;
        CHECK((processor->setupProcessing(wide) == kResultOk) == offered);
        ProcessSetup narrow{kRealtime, kSample32, 512, 48000.0};
        CHECK(processor->setupProcessing(narrow) == kResultOk);
        processor->release();
        h.activate();
        h.render_sine();
        CHECK(offered == (abi >= 15));
        CHECK(abi >= 15 ? f64Calls() > 0 : f64Calls() == 0);
    }
    setAbi(OP_SHELL_ABI);
    std::printf("VST3 ABI mix: a shell built for %d works with libraries of ABI %d, 14 and 13 (13 gets no presets, 0 preset calls; 13 and 14 get 0 transport extras calls); library 12 refused cleanly: PASS\n", OP_SHELL_ABI, OP_SHELL_ABI + 1);
}

tresult flush_process(VstHost& h, IParameterChanges* in) {
    ProcessData data{};
    data.processMode = kRealtime;
    data.symbolicSampleSize = kSample32;
    data.numSamples = 0;
    data.inputParameterChanges = in;
    return h.processor->process(data);
}

void check_head_values(IComponent* component, const std::vector<double>& want, const char* what) {
    const auto head = component_head(component, static_cast<uint32_t>(want.size()));
    for (size_t i = 0; i < want.size(); ++i) {
        if (std::fabs(head[i] - want[i]) >= 1e-5) {
            std::fprintf(stderr, "%s: processor value %zu is %.9f, expected %.9f (all: %.9f, %.9f)\n", what, i, head[i], want[i],
                         want.size() > 0 ? head[0] : 0.0, want.size() > 1 ? head[1] : 0.0);
            CHECK(false);
        }
    }
}

// After a foreign-state load, program 0 counts as current on processor and controller, and shows in
// the program parameter, so repeating program 0 (controller or queue) keeps the loaded values. Part 1
// loads a foreign component state (controller setComponentState + processor setState), part 2 loads a
// foreign controller state over a previous program 1 (Controller::setState kForeignMessage and display),
// part 3 loads a foreign controller state on a fresh instance and checks the queue repeat (processor).
void test_foreign_program(IPluginFactory* factory, const TUID cid, int part) {
    // PresetAbi stub: presets (0.25, 0.75) and (0.8, 0.1), plain == normalized.
    const double fc0 = 0.62, fc1 = 0.41, fx0 = 0.34, fx1 = 0.87;
    const std::vector<double> loadedComp = {fc0, fc1}, loadedCtrl = {fx0, fx1};
    auto foreignBytes = [](uint32_t kind, float v0, float v1) {
        std::vector<uint8_t> b(16, 0);
        std::memcpy(b.data(), "PFST", 4);
        std::memcpy(b.data() + 4, &kind, 4);
        std::memcpy(b.data() + 8, &v0, 4);
        std::memcpy(b.data() + 12, &v1, 4);
        return b;
    };
    auto addProgramPoint = [](ParameterChanges& pc, ParamID prog, double value) {
        int32 idx = 0;
        pc.addParameterData(prog, idx)->addPoint(0, value, idx);
    };
    const auto checkBoth = [](VstHost& h, const char* label, const std::vector<double>& want) {
        const auto head = component_head(h.component, static_cast<uint32_t>(want.size()));
        const double c0 = h.controller->getParamNormalized(0), c1 = h.controller->getParamNormalized(1);
        const double p0 = head[0], p1 = head[1];
        if (std::fabs(c0 - want[0]) >= 1e-5 || std::fabs(c1 - want[1]) >= 1e-5 || std::fabs(p0 - want[0]) >= 1e-5 || std::fabs(p1 - want[1]) >= 1e-5) {
            std::fprintf(stderr, "%s: controller (%.9f, %.9f), processor (%.9f, %.9f), expected (%.9f, %.9f)\n", label, c0, c1, p0, p1, want[0], want[1]);
            CHECK(false);
        }
    };
    const double preset1[2] = {0.8, 0.1};
    const std::vector<double> presetOne(preset1, preset1 + 2);

    VstHost h(factory, cid);
    const ParamID prog = find_program_param(h.controller, true);
    CHECK(prog != 0);
    const std::vector<uint8_t> compForeign = foreignBytes(OP_FOREIGN_VST3_COMPONENT, static_cast<float>(fc0), static_cast<float>(fc1));
    const std::vector<uint8_t> ctrlForeign = foreignBytes(OP_FOREIGN_VST3_CONTROLLER, static_cast<float>(fx0), static_cast<float>(fx1));

    if (part == 1) {
        h.activate();
        CHECK(set_component_state(h.component, compForeign));
        CHECK(set_controller_state(h.controller, compForeign, true));
        checkBoth(h, "foreign component state loaded", loadedComp);
        CHECK(std::fabs(h.controller->getParamNormalized(prog)) < 1e-9);
        h.render_sine();  // stream running so processor is not idle
        h.handler.reset();
        CHECK(h.controller->setParamNormalized(prog, 0.0) == kResultOk);
        checkBoth(h, "repeated program 0 via controller after foreign component load", loadedComp);
        CHECK(h.handler.totalRestarts == 0 && h.handler.dirty == 0);
        ParameterChanges pq;
        addProgramPoint(pq, prog, 0.0);
        h.render_sine(&pq);
        checkBoth(h, "repeated program 0 via queue after foreign component load", loadedComp);
        pump_runloop_ms(kNoticeWaitMs);
        checkBoth(h, "values still agree after notices", loadedComp);
        h.processor->setProcessing(false);
        CHECK(h.controller->setParamNormalized(prog, 1.0) == kResultOk);
        checkBoth(h, "program 1 applies after foreign component load", presetOne);
        std::puts("VST3 foreign program (component): program 0 current on both halves after foreign component load, repeats keep values, program 1 applies: PASS");
        return;
    }

    if (part == 2) {
        h.activate();
        h.processor->setProcessing(false);
        CHECK(h.controller->setParamNormalized(prog, 1.0) == kResultOk);  // program 1 shown and current before load
        CHECK(std::fabs(h.controller->getParamNormalized(prog) - 1.0) < 1e-9);
        CHECK(set_controller_state(h.controller, ctrlForeign, false));
        check_head_values(h.component, loadedCtrl, "processor values after foreign controller load via kForeignMessage");
        const double shown = h.controller->getParamNormalized(prog);
        if (std::fabs(shown) >= 1e-9) std::fprintf(stderr, "displayed program after foreign controller load is %.9f, expected program 0 (0.000000000)\n", shown);
        CHECK(std::fabs(shown) < 1e-9);
        // Put controller parameters at the loaded values so both halves hold the loaded values before repeats.
        CHECK(h.controller->setParamNormalized(0, fx0) == kResultOk);
        CHECK(h.controller->setParamNormalized(1, fx1) == kResultOk);
        checkBoth(h, "loaded values on both halves before repeats", loadedCtrl);
        h.handler.reset();
        CHECK(h.controller->setParamNormalized(prog, 0.0) == kResultOk);
        checkBoth(h, "repeated program 0 via controller after foreign controller load", loadedCtrl);
        CHECK(h.handler.totalRestarts == 0 && h.handler.dirty == 0);
        ParameterChanges pq;
        addProgramPoint(pq, prog, 0.0);
        h.render_sine(&pq);
        checkBoth(h, "repeated program 0 via queue after foreign controller load", loadedCtrl);
        h.processor->setProcessing(false);
        CHECK(h.controller->setParamNormalized(prog, 1.0) == kResultOk);
        checkBoth(h, "program 1 applies after foreign controller load", presetOne);
        std::puts("VST3 foreign program (controller setState): display and current program 0, repeats keep loaded values, program 1 applies: PASS");
        return;
    }

    CHECK(part == 3);
    // Fresh instance, no program chosen yet: controller values set to the foreign ones so both agree at load.
    CHECK(h.controller->setParamNormalized(0, fx0) == kResultOk);
    CHECK(h.controller->setParamNormalized(1, fx1) == kResultOk);
    CHECK(set_controller_state(h.controller, ctrlForeign, false));
    checkBoth(h, "foreign controller state loaded", loadedCtrl);
    h.activate();
    h.render_sine();
    ParameterChanges pq;
    addProgramPoint(pq, prog, 0.0);
    h.render_sine(&pq);
    checkBoth(h, "repeated program 0 via queue after foreign controller load", loadedCtrl);
    pump_runloop_ms(kNoticeWaitMs);
    checkBoth(h, "values still agree after queue repeat", loadedCtrl);
    h.processor->setProcessing(false);
    CHECK(h.controller->setParamNormalized(prog, 1.0) == kResultOk);
    checkBoth(h, "program 1 applies after foreign controller queue check", presetOne);
    std::puts("VST3 foreign program (processor kForeignMessage): program 0 current on processor after foreign controller load, queue repeat keeps values, program 1 applies: PASS");
}

// Review item 5: preset table and its scratch engine are built once per loaded library.
void test_preset_table_once_per_library(const std::string& stubBundlePath) {
    Bundle b(stubBundlePath.c_str());
    auto setAbi = reinterpret_cast<void (*)(uint32_t)>(b.symbol("op_stub_set_abi"));
    auto createCalls = reinterpret_cast<uint32_t (*)()>(b.symbol("op_stub_create_calls"));
    auto resetCreateCalls = reinterpret_cast<void (*)()>(b.symbol("op_stub_reset_create_calls"));
    auto presetCalls = reinterpret_cast<uint32_t (*)()>(b.symbol("op_stub_preset_calls"));
    auto resetPresetCalls = reinterpret_cast<void (*)()>(b.symbol("op_stub_reset_preset_calls"));
    CHECK(setAbi && createCalls && resetCreateCalls && presetCalls && resetPresetCalls);
    TUID ctrlCid{};
    bool foundCtrl = false;
    for (int32 i = 0; i < b.factory->countClasses(); ++i) {
        PClassInfo ci{};
        if (b.factory->getClassInfo(i, &ci) == kResultOk && std::strcmp(ci.category, kVstComponentControllerClass) == 0) {
            std::memcpy(ctrlCid, ci.cid, 16);
            foundCtrl = true;
        }
    }
    CHECK(foundCtrl);
    setAbi(OP_SHELL_ABI);
    resetCreateCalls();
    resetPresetCalls();
    HostApplication hostApp;
    IComponent* comps[3]{};
    IEditController* ctrls[3]{};
    for (int i = 0; i < 3; ++i) {
        CHECK(b.factory->createInstance(b.effect.cid, IComponent::iid, reinterpret_cast<void**>(&comps[i])) == kResultOk && comps[i]);
        CHECK(comps[i]->initialize(&hostApp) == kResultOk);
        CHECK(b.factory->createInstance(ctrlCid, IEditController::iid, reinterpret_cast<void**>(&ctrls[i])) == kResultOk && ctrls[i]);
        CHECK(ctrls[i]->initialize(&hostApp) == kResultOk);
        CHECK(ctrls[i]->getParameterCount() == 4);
        find_program_param(ctrls[i], true);
    }
    const uint32_t creates = createCalls();
    std::printf("VST3 preset table: op_shell_create calls over 3 instances (3 processors + 3 controllers) = %u (expected 1)\n", creates);
    std::fflush(stdout);
    CHECK(creates == 1);
    for (int i = 0; i < 3; ++i) {
        comps[i]->terminate();
        comps[i]->release();
        ctrls[i]->terminate();
        ctrls[i]->release();
    }
    // New instances reuse the table with no further scratch engine.
    for (int i = 0; i < 3; ++i) {
        CHECK(b.factory->createInstance(ctrlCid, IEditController::iid, reinterpret_cast<void**>(&ctrls[i])) == kResultOk && ctrls[i]);
        CHECK(ctrls[i]->initialize(&hostApp) == kResultOk && ctrls[i]->getParameterCount() == 4);
        ctrls[i]->terminate();
        ctrls[i]->release();
    }
    CHECK(createCalls() == 1);

    // Version check is outside the static: ABI 13 gets no list and makes no preset calls even after the cache is warm.
    setAbi(13);
    resetPresetCalls();
    IEditController* oldCtrl = nullptr;
    CHECK(b.factory->createInstance(ctrlCid, IEditController::iid, reinterpret_cast<void**>(&oldCtrl)) == kResultOk && oldCtrl);
    CHECK(oldCtrl->initialize(&hostApp) == kResultOk);
    CHECK(find_program_param(oldCtrl, false) == 0 && oldCtrl->getParameterCount() == 3);
    CHECK(presetCalls() == 0);
    oldCtrl->terminate();
    oldCtrl->release();

    setAbi(OP_SHELL_ABI);
    IEditController* newCtrl = nullptr;
    CHECK(b.factory->createInstance(ctrlCid, IEditController::iid, reinterpret_cast<void**>(&newCtrl)) == kResultOk && newCtrl);
    CHECK(newCtrl->initialize(&hostApp) == kResultOk && newCtrl->getParameterCount() == 4);
    find_program_param(newCtrl, true);
    newCtrl->terminate();
    newCtrl->release();
    CHECK(createCalls() == 1);
    std::puts("VST3 preset table: one scratch engine per library across processors/controllers and later instances, ABI check outside cache: PASS");
}

// Review item 2: a 0-sample flush on a live engine applies program and parameter points in (offset, order) sequence.
void test_flush_program_and_param_points(IPluginFactory* factory, const TUID cid) {
    VstHost h(factory, cid);
    const ParamID prog = find_program_param(h.controller, true);
    h.activate();
    h.render_sine();
    const auto norms1 = preset_norms(1, 2);
    const double wEarly = 1.0;  // Warm before the program point in order; program 1 sets Warm to norms1[1] (0).
    const double gAfter = op_shell_to_normalized(0, -3.5f);  // Gain point after the program point in order.
    CHECK(std::fabs(norms1[1] - wEarly) > 0.5 && std::fabs(gAfter - norms1[0]) > 0.05);

    // Queue order decides `order` at equal sample offsets: Warm (order 0), program 1 (order 1), Gain (order 2).
    ParameterChanges pc;
    int32 idx = 0;
    pc.addParameterData(1, idx)->addPoint(0, wEarly, idx);
    pc.addParameterData(prog, idx)->addPoint(0, 1.0, idx);
    pc.addParameterData(0, idx)->addPoint(0, gAfter, idx);

    h.handler.reset();
    CHECK(flush_process(h, &pc) == kResultOk);
    const double expectedGain = static_cast<double>(static_cast<float>(gAfter));
    check_head_values(h.component, {expectedGain, norms1[1]}, "flush (live engine) program+param order");

    // The engine itself received the same values: next block's audio equals the reference with those values.
    void* ref = op_shell_create(48000.0, 512, 2);
    CHECK(ref);
    CHECK(op_shell_apply_preset(ref, 1) == 1);
    CHECK(op_shell_set_normalized(ref, 0, static_cast<float>(gAfter)) == 1);
    std::vector<float> refAudio;
    render_reference_sine(ref, refAudio);
    CHECK(max_difference(h.render_sine(), refAudio) < 1e-4);
    op_shell_destroy(ref);

    // Host is told of the program choice from the flush on the main thread.
    CHECK(pump_until([&] { return std::fabs(h.controller->getParamNormalized(0) - expectedGain) < 1e-5 && std::fabs(h.controller->getParamNormalized(1) - norms1[1]) < 1e-5; }));
    CHECK(h.handler.valuesRestarts >= 1 && h.handler.dirty >= 1 && h.handler.offMain == 0);
    std::puts("VST3 flush (live engine): program and parameter points applied in (offset, order) into values_ and engine, host told: PASS");
}

// Review item 3: controller program choice sends openplugin.edit (idle-only on processor), not kValuesMessage.
void test_controller_program_edit_running(IPluginFactory* factory, const TUID cid) {
    VstHost h(factory, cid);
    const ParamID prog = find_program_param(h.controller, true);
    h.activate();
    const auto norms1 = preset_norms(1, 2);

    // Program point at offset 0 (program 1) and a gain point later (offset 64) go through the host queue.
    const double gNorm = op_shell_to_normalized(0, -6.0f);
    CHECK(std::fabs(gNorm - norms1[0]) > 0.05);
    ParameterChanges pc;
    int32 idx = 0;
    pc.addParameterData(prog, idx)->addPoint(0, 1.0, idx);
    pc.addParameterData(0, idx)->addPoint(64, gNorm, idx);
    h.render_sine(&pc);  // no run-loop pump: processor lastBlockMs_ and processing_ keep idle() false
    check_head_values(h.component, {gNorm, norms1[1]}, "after queue block");

    // Controller call arrives after the gain point while a stream runs: processor must not take it.
    h.handler.reset();
    CHECK(h.controller->setParamNormalized(prog, 0.0) == kResultOk);
    check_head_values(h.component, {gNorm, norms1[1]}, "gain point after program must win over late controller program call");

    void* ref = op_shell_create(48000.0, 512, 2);
    CHECK(ref && op_shell_apply_preset(ref, 1) == 1);
    CHECK(op_shell_set_normalized(ref, 0, static_cast<float>(gNorm)) == 1);
    std::vector<float> refAudio;
    render_reference_sine(ref, refAudio);
    CHECK(max_difference(h.render_sine(), refAudio) < 1e-4);
    op_shell_destroy(ref);

    // When the processor is idle, the same openplugin.edit path writes the preset row into values_ and raises generation_.
    VstHost h2(factory, cid);
    const ParamID prog2 = find_program_param(h2.controller, true);
    h2.activate();
    h2.processor->setProcessing(false);
    CHECK(h2.controller->setParamNormalized(prog2, 1.0) == kResultOk);
    check_head_values(h2.component, norms1, "idle processor applies kEditMessage program row");
    void* ref2 = op_shell_create(48000.0, 512, 2);
    CHECK(ref2 && op_shell_apply_preset(ref2, 1) == 1);
    std::vector<float> refAudio2;
    render_reference_sine(ref2, refAudio2);
    CHECK(max_difference(h2.render_sine(), refAudio2) < 1e-4);
    op_shell_destroy(ref2);
    std::puts("VST3 controller program openplugin.edit: ignored while stream runs (later gain point wins), applies preset row into values_ when idle: PASS");
}

// Review item 4: repeated program number is a no-op on every path; current program survives save/load via controller state.
void test_repeat_program_and_state(IPluginFactory* factory, const TUID cid, const std::string& fixturesDir) {
    const size_t preCompSize = read_file(fixturesDir + "/vst3_component_state.bin").size();
    const size_t preCtrlSize = read_file(fixturesDir + "/vst3_controller_state.bin").size();
    const auto norms0 = preset_norms(0, 2), norms1 = preset_norms(1, 2);
    const double gCustom = op_shell_to_normalized(0, -2.5f), wCustom = 0.0;
    const double gCustomF = static_cast<double>(static_cast<float>(gCustom));
    CHECK(std::fabs(gCustom - norms0[0]) > 0.05 && std::fabs(gCustom - norms1[0]) > 0.05);

    auto setCustomBoth = [&](VstHost& h) {
        CHECK(h.controller->setParamNormalized(0, gCustom) == kResultOk);
        CHECK(h.controller->setParamNormalized(1, wCustom) == kResultOk);
        ParameterChanges pc;
        int32 idx = 0;
        pc.addParameterData(0, idx)->addPoint(0, gCustom, idx);
        pc.addParameterData(1, idx)->addPoint(0, wCustom, idx);
        h.render_sine(&pc);
        check_head_values(h.component, {gCustomF, wCustom}, "custom values set via queue");
        pump_runloop_ms(kNoticeWaitMs);
        check_controller_norms(h.controller, {gCustom, wCustom});
        h.handler.reset();
    };

    // holdFlush (no live engine): first program 0 choice on a new instance applies; a repeat then changes nothing.
    {
        VstHost h(factory, cid);  // not activated: processor has no engine yet, numSamples == 0 calls holdFlush
        const ParamID prog = find_program_param(h.controller, true);
        ParameterChanges first;
        int32 idx = 0;
        first.addParameterData(prog, idx)->addPoint(0, 0.0, idx);
        CHECK(flush_process(h, &first) == kResultOk);
        check_head_values(h.component, norms0, "holdFlush first program 0 on new instance applies");

        ParameterChanges custom;
        custom.addParameterData(0, idx)->addPoint(0, gCustom, idx);
        custom.addParameterData(1, idx)->addPoint(0, wCustom, idx);
        CHECK(flush_process(h, &custom) == kResultOk);
        check_head_values(h.component, {gCustomF, wCustom}, "holdFlush custom values");

        CHECK(flush_process(h, &first) == kResultOk);  // repeat program 0: ignored
        check_head_values(h.component, {gCustomF, wCustom}, "holdFlush repeat of current program 0");
    }

    // Live engine: controller repeat, queue repeat and flush repeat all change nothing and tell host nothing.
    {
        VstHost h(factory, cid);
        h.activate();
        const ParamID prog = find_program_param(h.controller, true);
        // New instance: program parameter shows 0, yet no program is current, so choosing program 0 applies (controller and queue).
        setCustomBoth(h);
        CHECK(std::fabs(h.controller->getParamNormalized(prog) - 0.0) < 1e-9);
        CHECK(h.controller->setParamNormalized(prog, 0.0) == kResultOk);
        check_controller_norms(h.controller, norms0);
        ParameterChanges p0;
        int32 pidx = 0;
        p0.addParameterData(prog, pidx)->addPoint(0, 0.0, pidx);
        h.render_sine(&p0);  // processor's first choice of program 0 via queue (its currentProgram_ was still -1)
        check_head_values(h.component, norms0, "first queue program 0 on new processor instance applies");
        pump_runloop_ms(kNoticeWaitMs);

        setCustomBoth(h);
        // Controller repeat of current program 0.
        CHECK(h.controller->setParamNormalized(prog, 0.0) == kResultOk);
        check_controller_norms(h.controller, {gCustom, wCustom});
        check_head_values(h.component, {gCustomF, wCustom}, "controller repeat of current program");
        CHECK(h.handler.totalRestarts == 0 && h.handler.dirty == 0);

        // Queue repeat in a normal block: values stay, no outputParameterChanges, no host notice.
        ParameterChanges pq;
        int32 idx = 0;
        pq.addParameterData(prog, idx)->addPoint(0, 0.0, idx);
        ParameterChanges outQ;
        h.render_sine(&pq, &outQ);
        check_head_values(h.component, {gCustomF, wCustom}, "queue repeat of current program");
        CHECK(outQ.getParameterCount() == 0);

        // Flush repeat with live engine.
        CHECK(flush_process(h, &pq) == kResultOk);
        check_head_values(h.component, {gCustomF, wCustom}, "flush repeat of current program");
        pump_runloop_ms(kNoticeWaitMs);
        CHECK(h.handler.totalRestarts == 0 && h.handler.dirty == 0 && h.handler.valuesRestarts == 0);
        check_controller_norms(h.controller, {gCustom, wCustom});
    }

    // Old state without the program record: after load program 0 counts as current; host repeating 0 keeps loaded values.
    {
        const auto compBytes = read_file(fixturesDir + "/vst3_component_state.bin");
        const auto ctrlBytes = read_file(fixturesDir + "/vst3_controller_state.bin");
        const double oldGain = op_shell_to_normalized(0, -3.5f);
        VstHost h(factory, cid);
        const ParamID prog = find_program_param(h.controller, true);
        CHECK(set_component_state(h.component, compBytes));
        CHECK(set_controller_state(h.controller, compBytes, true));
        CHECK(set_controller_state(h.controller, ctrlBytes, false));  // old OPCS controller state (no record)
        MemoryStream reSaved;
        CHECK(h.controller->getState(&reSaved) == kResultOk);
        CHECK(stream_bytes(reSaved) == ctrlBytes);  // byte for byte unchanged for program 0
        h.activate();
        h.render_sine();
        check_head_values(h.component, {oldGain, 1.0}, "old state values loaded");

        h.handler.reset();
        CHECK(h.controller->setParamNormalized(prog, 0.0) == kResultOk);
        check_controller_norms(h.controller, {oldGain, 1.0});
        check_head_values(h.component, {oldGain, 1.0}, "old state: repeated program 0 via controller");
        ParameterChanges pq;
        int32 idx = 0;
        pq.addParameterData(prog, idx)->addPoint(0, 0.0, idx);
        h.render_sine(&pq);
        check_head_values(h.component, {oldGain, 1.0}, "old state: repeated program 0 via queue");
        CHECK(flush_process(h, &pq) == kResultOk);
        check_head_values(h.component, {oldGain, 1.0}, "old state: repeated program 0 via flush");
        pump_runloop_ms(kNoticeWaitMs);
        CHECK(h.handler.totalRestarts == 0 && h.handler.dirty == 0);
    }

    // New controller state with current program N = 1 and changed parameter values.
    {
        VstHost a(factory, cid);
        const ParamID prog = find_program_param(a.controller, true);
        // Choose program 1 on both halves while idle, then tweak parameters to custom values.
        a.activate();
        a.processor->setProcessing(false);
        CHECK(a.controller->setParamNormalized(prog, 1.0) == kResultOk);
        check_head_values(a.component, norms1, "program 1 chosen before custom tweak");
        setCustomBoth(a);
        CHECK(a.controller->getParamNormalized(prog) == 1.0);

        MemoryStream cs;
        CHECK(a.controller->getState(&cs) == kResultOk);
        const auto savedCtrl = stream_bytes(cs);
        CHECK(savedCtrl.size() == preCtrlSize + 12);
        const auto savedComp = a.state_bytes();
        CHECK(savedComp.size() == preCompSize);
        int32 recTag = 0, recVer = 0, recProg = -1;
        std::memcpy(&recTag, savedCtrl.data() + preCtrlSize, 4);
        std::memcpy(&recVer, savedCtrl.data() + preCtrlSize + 4, 4);
        std::memcpy(&recProg, savedCtrl.data() + preCtrlSize + 8, 4);
        CHECK(recTag == 0x4F505250 && recVer == 1 && recProg == 1);

        // Malformed records and sizes are refused with nothing changed.
        {
            VstHost bad(factory, cid);
            const double d0 = bad.controller->getParamNormalized(0), d1 = bad.controller->getParamNormalized(1);
            auto putBad = [&](size_t off, int32 v) {
                std::vector<uint8_t> b = savedCtrl;
                std::memcpy(b.data() + off, &v, 4);
                return b;
            };
            auto badSize = [&](size_t bytes) { std::vector<uint8_t> b = savedCtrl; b.resize(bytes, 0); return b; };
            CHECK(!set_controller_state(bad.controller, putBad(preCtrlSize, 123), false));
            CHECK(!set_controller_state(bad.controller, putBad(preCtrlSize + 4, 2), false));
            CHECK(!set_controller_state(bad.controller, badSize(preCtrlSize + 8), false));
            CHECK(!set_controller_state(bad.controller, badSize(preCtrlSize + 16), false));
            CHECK(bad.controller->getParamNormalized(0) == d0 && bad.controller->getParamNormalized(1) == d1);
        }
        for (int32 badProg : {99, -3}) {
            VstHost outRange(factory, cid);
            const ParamID oprog = find_program_param(outRange.controller, true);
            std::vector<uint8_t> b = savedCtrl;
            std::memcpy(b.data() + preCtrlSize + 8, &badProg, 4);
            CHECK(set_controller_state(outRange.controller, b, false));
            check_controller_norms(outRange.controller, {gCustom, wCustom});
            outRange.handler.reset();
            CHECK(outRange.controller->setParamNormalized(oprog, 0.0) == kResultOk);
            check_controller_norms(outRange.controller, {gCustom, wCustom});
            CHECK(outRange.handler.totalRestarts == 0 && outRange.handler.dirty == 0);
        }

        // Load into a fresh instance in host order; repeated saved program N stays values through controller, queue and flush.
        VstHost b(factory, cid);
        b.activate();
        CHECK(set_component_state(b.component, savedComp));
        CHECK(set_controller_state(b.controller, savedComp, true));
        CHECK(set_controller_state(b.controller, savedCtrl, false));
        b.render_sine();
        check_head_values(b.component, {gCustomF, wCustom}, "loaded component+controller state values");
        check_controller_norms(b.controller, {gCustom, wCustom});

        b.handler.reset();
        CHECK(b.controller->setParamNormalized(prog, 1.0) == kResultOk);
        check_controller_norms(b.controller, {gCustom, wCustom});
        check_head_values(b.component, {gCustomF, wCustom}, "after load repeated saved program N via controller");
        ParameterChanges pq;
        int32 idx = 0;
        pq.addParameterData(prog, idx)->addPoint(0, 1.0, idx);
        ParameterChanges outQ;
        b.render_sine(&pq, &outQ);
        check_head_values(b.component, {gCustomF, wCustom}, "after load repeated saved program N via queue");
        CHECK(outQ.getParameterCount() == 0);
        CHECK(flush_process(b, &pq) == kResultOk);
        check_head_values(b.component, {gCustomF, wCustom}, "after load repeated saved program N via flush");
        pump_runloop_ms(kNoticeWaitMs);
        check_controller_norms(b.controller, {gCustom, wCustom});
        CHECK(b.handler.totalRestarts == 0 && b.handler.dirty == 0);

        // Host that does not load controller state falls back to program 0: after component load + setComponentState (even over
        // a previous program 1 selection) repeating 0 keeps the component values.
        VstHost c(factory, cid);
        const ParamID cprog = find_program_param(c.controller, true);
        c.activate();
        c.processor->setProcessing(false);
        CHECK(c.controller->setParamNormalized(cprog, 1.0) == kResultOk);  // program 1 current before load
        CHECK(set_component_state(c.component, savedComp));
        CHECK(set_controller_state(c.controller, savedComp, true));
        c.processor->setProcessing(false);
        CHECK(c.controller->setParamNormalized(cprog, 0.0) == kResultOk);
        check_controller_norms(c.controller, {gCustom, wCustom});
        check_head_values(c.component, {gCustomF, wCustom}, "component-only load: repeated program 0 via controller");
        ParameterChanges q0;
        q0.addParameterData(cprog, idx)->addPoint(0, 0.0, idx);
        c.render_sine(&q0);
        check_head_values(c.component, {gCustomF, wCustom}, "component-only load: repeated program 0 via queue");

        // Choosing another program (program 0) after loaded program N applies on controller and processor.
        CHECK(b.controller->setParamNormalized(prog, 0.0) == kResultOk);  // b current is still N=1 (above repeats kept it)
        check_controller_norms(b.controller, norms0);
        ParameterChanges qChoose0;
        qChoose0.addParameterData(prog, idx)->addPoint(0, 0.0, idx);
        b.render_sine(&qChoose0);
        check_head_values(b.component, norms0, "choosing another program (0) after saved program N applies via queue");
    }
    std::puts("VST3 repeat program and state: repeats no-op on controller/queue/flush/holdFlush with no notice, current program kept in controller state record, old states program 0: PASS");
}

}  // namespace

int main(int argc, char** argv) {
    if (argc != 5 && argc != 6) {
        std::fprintf(stderr, "usage: VST3PresetsProof <Example Gain.vst3> <PresetAbi.vst3> <Track Stub.vst3> <pre_presets fixture dir> [test name]\n");
        return 2;
    }
    const std::string only = argc == 6 ? argv[5] : "";
    auto run = [&](const char* name) { return only.empty() || only == name; };
    // once_table first: its static table must be cold when run with the rest.
    if (run("once_table")) test_preset_table_once_per_library(argv[2]);
    if (run("program_list") || run("invalid_choices") || run("old_states") || run("sample_offsets") || run("rapid_no_alloc") ||
        run("flush_points") || run("controller_edit") || run("repeat_state")) {
        Bundle editor(argv[1]);
        if (run("program_list")) test_program_list_and_selection(editor.factory, editor.effect.cid, argv[4]);
        if (run("invalid_choices")) test_invalid_choices(editor.factory, editor.effect.cid);
        if (run("old_states")) test_old_states(editor.factory, editor.effect.cid, argv[4]);
        if (run("sample_offsets")) test_sample_offsets(editor.factory, editor.effect.cid);
        if (run("rapid_no_alloc")) test_rapid_presets_no_alloc(editor.factory, editor.effect.cid);
        if (run("flush_points")) test_flush_program_and_param_points(editor.factory, editor.effect.cid);
        if (run("controller_edit")) test_controller_program_edit_running(editor.factory, editor.effect.cid);
        if (run("repeat_state")) test_repeat_program_and_state(editor.factory, editor.effect.cid, argv[4]);
    }
    if (run("foreign_comp") || run("foreign_ctrl_set") || run("foreign_ctrl_queue")) {
        Bundle presetsStub(argv[2]);
        auto setAbi = reinterpret_cast<void (*)(uint32_t)>(presetsStub.symbol("op_stub_set_abi"));
        CHECK(setAbi != nullptr);
        setAbi(OP_SHELL_ABI);
        if (run("foreign_comp")) test_foreign_program(presetsStub.factory, presetsStub.effect.cid, 1);
        if (run("foreign_ctrl_set")) test_foreign_program(presetsStub.factory, presetsStub.effect.cid, 2);
        if (run("foreign_ctrl_queue")) test_foreign_program(presetsStub.factory, presetsStub.effect.cid, 3);
        setAbi(OP_SHELL_ABI);
    }
    if (run("no_presets")) test_no_presets(argv[3]);
    if (run("abi_mix")) test_abi_mix(argv[2]);
    std::puts("VST3 factory presets proof: ALL PASS");
    return 0;
}
