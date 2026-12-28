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
        pump_runloop_ms(80);
        CHECK(h.handler.totalRestarts == 0 && h.handler.dirty == 0);

        // State saved after choosing a preset has no new field (same byte sizes as pre-change state).
        CHECK(h.state_bytes().size() == preCompSize);
        MemoryStream cs;
        CHECK(h.controller->getState(&cs) == kResultOk);
        CHECK(static_cast<size_t>(cs.getSize()) == preCtrlSize);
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
    pump_runloop_ms(60);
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

    pump_runloop_ms(30);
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
    std::puts("VST3 state: pre-change component, controller and shell states load with their values; preset saved as parameters only: PASS");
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
    std::puts("VST3 no presets: Track Stub shows no IUnitInfo program list, no program-change parameter, unchanged parameter list: PASS");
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
        pump_runloop_ms(40);
        check_controller_norms(h.controller, preset_norms(1, 2));
    }

    {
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
        pump_runloop_ms(30);
        ParameterChanges lastOne;
        idx = 0;
        lastOne.addParameterData(prog, idx)->addPoint(0, 1.0, idx);
        h.render_sine(&lastOne);
        h.render_sine();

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
    CHECK(setAbi && presetCalls && resetCalls);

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
        CHECK(max_difference(h.render_sine(), expectedGainAudio(0.8, 0.1)) < 1e-5);
        CHECK(presetCalls() > 0);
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

    setAbi(13);
    resetCalls();
    {
        VstHost h(b.factory, b.effect.cid);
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
        CHECK(presetCalls() == 0);
    }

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
    setAbi(OP_SHELL_ABI);
    std::puts("VST3 ABI mix: new shell with ABI 15 and ABI 13 libraries works (13 gets no presets, 0 preset calls); library 12 refused cleanly; stub ABI 14 presets work: PASS");
}

}  // namespace

int main(int argc, char** argv) {
    if (argc != 5) {
        std::fprintf(stderr, "usage: VST3PresetsProof <Example Gain.vst3> <PresetAbi.vst3> <Track Stub.vst3> <pre_presets fixture dir>\n");
        return 2;
    }
    {
        Bundle editor(argv[1]);
        test_program_list_and_selection(editor.factory, editor.effect.cid, argv[4]);
        test_invalid_choices(editor.factory, editor.effect.cid);
        test_old_states(editor.factory, editor.effect.cid, argv[4]);
        test_sample_offsets(editor.factory, editor.effect.cid);
        test_rapid_presets_no_alloc(editor.factory, editor.effect.cid);
    }
    test_no_presets(argv[3]);
    test_abi_mix(argv[2]);
    std::puts("VST3 factory presets proof: ALL PASS");
    return 0;
}
