// SPDX-License-Identifier: MIT
// In-process Audio Unit fake host for factory presets (shell ABI 14) and ABI compatibility.
// Registers bundles in this process only; installs nothing and starts no DAW.
//
//   AUPresetsProof <Example Gain.component> <PresetAbi.component> <pre_presets fixture dir>
#include "op_shell.h"
#include "proof_au.h"
#include <AudioToolbox/AudioUnitUtilities.h>
#include <algorithm>
#include <atomic>
#include <chrono>
#include <climits>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <limits>
#include <string>
#include <thread>
#include <vector>

namespace {

extern "C" {
typedef void (malloc_logger_t)(uint32_t type, uintptr_t arg1, uintptr_t arg2, uintptr_t arg3, uintptr_t result, uint32_t num_hot_frames_to_skip);
extern malloc_logger_t* malloc_logger;
}

pthread_key_t au_armed_key() {
    static pthread_key_t key = [] {
        pthread_key_t k;
        pthread_key_create(&k, nullptr);
        return k;
    }();
    return key;
}
std::atomic<long> g_renderLoggerAllocs{0};
void au_render_alloc_hook(uint32_t type, uintptr_t, uintptr_t, uintptr_t, uintptr_t, uint32_t) {
    if (pthread_getspecific(au_armed_key()) != nullptr && (type & 2u)) g_renderLoggerAllocs.fetch_add(1, std::memory_order_relaxed);
}

constexpr UInt32 kFrames = 256;

std::vector<AudioUnitParameterID> parameter_ids(AudioUnit unit) {
    UInt32 size = 0;
    CHECK(AudioUnitGetPropertyInfo(unit, kAudioUnitProperty_ParameterList, kAudioUnitScope_Global, 0, &size, nullptr) == noErr);
    const UInt32 count = size / sizeof(AudioUnitParameterID);
    std::vector<AudioUnitParameterID> ids(count);
    if (count) CHECK(AudioUnitGetProperty(unit, kAudioUnitProperty_ParameterList, kAudioUnitScope_Global, 0, ids.data(), &size) == noErr);
    return ids;
}

float param(AudioUnit unit, AudioUnitParameterID id) {
    AudioUnitParameterValue v = -999.0f;
    CHECK(AudioUnitGetParameter(unit, id, kAudioUnitScope_Global, 0, &v) == noErr);
    return v;
}

void set_param(AudioUnit unit, AudioUnitParameterID id, float v) {
    CHECK(AudioUnitSetParameter(unit, id, kAudioUnitScope_Global, 0, v, 0) == noErr);
}

std::string cfstr(CFStringRef s) {
    if (!s) return "";
    char buf[512] = {};
    CHECK(CFStringGetCString(s, buf, sizeof(buf), kCFStringEncodingUTF8));
    return buf;
}

struct PresetInfoCopy {
    SInt32 number = -1;
    std::string name;
};

std::vector<PresetInfoCopy> factory_presets(AudioUnit unit) {
    std::vector<PresetInfoCopy> out;
    CFArrayRef arr = nullptr;
    UInt32 size = sizeof(arr);
    CHECK(AudioUnitGetProperty(unit, kAudioUnitProperty_FactoryPresets, kAudioUnitScope_Global, 0, &arr, &size) == noErr && arr);
    CHECK(CFGetTypeID(arr) == CFArrayGetTypeID());
    const CFIndex n = CFArrayGetCount(arr);
    for (CFIndex i = 0; i < n; ++i) {
        const AUPreset* p = static_cast<const AUPreset*>(CFArrayGetValueAtIndex(arr, i));
        CHECK(p != nullptr && p->presetName != nullptr);
        out.push_back(PresetInfoCopy{p->presetNumber, cfstr(p->presetName)});
    }
    CFRelease(arr);
    return out;
}

PresetInfoCopy present_preset(AudioUnit unit) {
    AUPreset cur{-99, nullptr};
    UInt32 size = sizeof(cur);
    CHECK(AudioUnitGetProperty(unit, kAudioUnitProperty_PresentPreset, kAudioUnitScope_Global, 0, &cur, &size) == noErr);
    PresetInfoCopy out{cur.presetNumber, cur.presetName ? cfstr(cur.presetName) : std::string()};
    if (cur.presetName) CFRelease(cur.presetName);
    return out;
}

OSStatus set_present(AudioUnit unit, SInt32 number, CFStringRef name, UInt32 dataSize = sizeof(AUPreset), AudioUnitScope scope = kAudioUnitScope_Global) {
    AUPreset p{number, const_cast<CFStringRef>(name)};
    return AudioUnitSetProperty(unit, kAudioUnitProperty_PresentPreset, scope, 0, &p, dataSize);
}

CFDictionaryRef class_info(AudioUnit unit) {
    CFPropertyListRef saved = nullptr;
    UInt32 size = sizeof(saved);
    CHECK(AudioUnitGetProperty(unit, kAudioUnitProperty_ClassInfo, kAudioUnitScope_Global, 0, &saved, &size) == noErr && saved);
    CHECK(CFGetTypeID(saved) == CFDictionaryGetTypeID());
    return static_cast<CFDictionaryRef>(saved);
}

void set_class_info(AudioUnit unit, CFPropertyListRef plist) {
    CHECK(AudioUnitSetProperty(unit, kAudioUnitProperty_ClassInfo, kAudioUnitScope_Global, 0, &plist, sizeof(plist)) == noErr);
}

CFDictionaryRef read_file_plist(const std::string& path) {
    FILE* f = std::fopen(path.c_str(), "rb");
    CHECK(f != nullptr);
    std::fseek(f, 0, SEEK_END);
    const long n = std::ftell(f);
    CHECK(n > 0);
    std::fseek(f, 0, SEEK_SET);
    std::vector<uint8_t> bytes(static_cast<size_t>(n));
    CHECK(std::fread(bytes.data(), 1, bytes.size(), f) == bytes.size());
    std::fclose(f);
    CFDataRef data = CFDataCreate(nullptr, bytes.data(), static_cast<CFIndex>(bytes.size()));
    CHECK(data);
    CFPropertyListRef pl = CFPropertyListCreateWithData(nullptr, data, kCFPropertyListImmutable, nullptr, nullptr);
    CFRelease(data);
    CHECK(pl && CFGetTypeID(pl) == CFDictionaryGetTypeID());
    return static_cast<CFDictionaryRef>(pl);  // retained for process life: tiny test fixture
}

struct ListenerLog {
    AudioUnitParameterID ids[8]{};
    UInt32 nIds = 0;
    std::atomic<int> paramCalls[8]{};
    std::atomic<int> totalParam{0};
    std::atomic<int> classInfo{0};
    std::atomic<int> presentPreset{0};
    std::atomic<int> offMain{0};
    AUParameterListenerRef listener = nullptr;

    void resetCounts() {
        for (int i = 0; i < 8; ++i) paramCalls[i] = 0;
        totalParam = 0;
        classInfo = 0;
        presentPreset = 0;
        offMain = 0;
    }
    void attach(AudioUnit unit) {
        nIds = 0;
        for (AudioUnitParameterID id : parameter_ids(unit)) {
            if (nIds < 8) ids[nIds++] = id;
        }
        CHECK(AUListenerCreate(on_param, this, nullptr, nullptr, 0.0f, &listener) == noErr && listener);
        for (UInt32 i = 0; i < nIds; ++i) {
            AudioUnitParameter p{unit, ids[i], kAudioUnitScope_Global, 0};
            CHECK(AUListenerAddParameter(listener, reinterpret_cast<void*>(unit), &p) == noErr);
        }
        CHECK(AudioUnitAddPropertyListener(unit, kAudioUnitProperty_ClassInfo, on_prop, this) == noErr);
        CHECK(AudioUnitAddPropertyListener(unit, kAudioUnitProperty_PresentPreset, on_prop, this) == noErr);
    }
    void detach(AudioUnit unit) {
        CHECK(AudioUnitRemovePropertyListenerWithUserData(unit, kAudioUnitProperty_ClassInfo, on_prop, this) == noErr);
        CHECK(AudioUnitRemovePropertyListenerWithUserData(unit, kAudioUnitProperty_PresentPreset, on_prop, this) == noErr);
        if (listener) {
            CHECK(AUListenerDispose(listener) == noErr);
            listener = nullptr;
        }
    }
    int countFor(AudioUnitParameterID id) const {
        for (UInt32 i = 0; i < nIds; ++i) {
            if (ids[i] == id) return paramCalls[i].load();
        }
        return -1;
    }

    static void on_param(void* user, void*, const AudioUnitParameter* p, AudioUnitParameterValue) {
        auto* log = static_cast<ListenerLog*>(user);
        if (!pthread_main_np()) log->offMain.fetch_add(1);
        log->totalParam.fetch_add(1);
        for (UInt32 i = 0; i < log->nIds; ++i) {
            if (log->ids[i] == p->mParameterID) log->paramCalls[i].fetch_add(1);
        }
    }
    static void on_prop(void* user, AudioUnit, AudioUnitPropertyID id, AudioUnitScope scope, AudioUnitElement) {
        auto* log = static_cast<ListenerLog*>(user);
        if (!pthread_main_np()) log->offMain.fetch_add(1);
        if (id == kAudioUnitProperty_ClassInfo && scope == kAudioUnitScope_Global) log->classInfo.fetch_add(1);
        if (id == kAudioUnitProperty_PresentPreset && scope == kAudioUnitScope_Global) log->presentPreset.fetch_add(1);
    }
};

void render_and_compare(AudioUnit unit, void* refEngine, ProofBuffers& buffers, UInt32 frames, double startSample, const char* label) {
    std::vector<float> inL(frames), inR(frames), expL(frames), expR(frames);
    fill_sine(inL.data(), static_cast<int>(frames), 48000.0, 1000.0, 0.25, startSample);
    fill_sine(inR.data(), static_cast<int>(frames), 48000.0, 1000.0, 0.25, startSample);
    CHECK(op_shell_process(refEngine, inL.data(), inR.data(), expL.data(), expR.data(), frames) == 1);
    CHECK(proof_render(unit, buffers, frames, startSample) == noErr);
    double worst = 0.0;
    for (UInt32 i = 0; i < frames; ++i) {
        CHECK(std::isfinite(buffers.data[0][i]));
        worst = std::max(worst, std::fabs(static_cast<double>(buffers.data[0][i]) - static_cast<double>(expL[i])));
    }
    if (worst >= 1e-4) {
        std::fprintf(stderr, "AU preset audio mismatch (%s): worst %.9f\n", label, worst);
        CHECK(false);
    }
}

void check_params_plain(AudioUnit unit, const std::vector<float>& plain, const char* label) {
    for (size_t i = 0; i < plain.size(); ++i) {
        const float got = param(unit, static_cast<AudioUnitParameterID>(i));
        if (std::fabs(got - plain[i]) >= 1e-4f) {
            std::fprintf(stderr, "AU param %zu got %.6f expected %.6f (%s)\n", i, got, plain[i], label);
            CHECK(false);
        }
    }
}

std::vector<float> preset_plain(uint32_t preset, uint32_t count) {
    void* ref = op_shell_create(48000.0, 512, 2);
    CHECK(ref && op_shell_apply_preset(ref, preset) == 1);
    std::vector<float> out(count);
    for (uint32_t i = 0; i < count; ++i) out[i] = op_shell_get_plain(ref, i);
    op_shell_destroy(ref);
    return out;
}

void check_fixture_keys(CFDictionaryRef dict, CFDictionaryRef fixtureDict) {
    CHECK(CFDictionaryGetCount(dict) == CFDictionaryGetCount(fixtureDict));
    CFIndex n = CFDictionaryGetCount(fixtureDict);
    std::vector<const void*> keys(static_cast<size_t>(n));
    CFDictionaryGetKeysAndValues(fixtureDict, keys.data(), nullptr);
    for (CFIndex i = 0; i < n; ++i) CHECK(CFDictionaryContainsKey(dict, keys[static_cast<size_t>(i)]));
}

void test_example_presets(const char* bundlePath, const std::string& fixturesDir) {
    AudioComponent comp = proof_register_component(bundlePath);
    AudioUnit unit = proof_make_unit(comp, 2);
    const auto ids = parameter_ids(unit);
    CHECK(ids.size() == 2 && ids[0] == 0 && ids[1] == 1);

    UInt32 size = 0;
    Boolean writable = true;
    CHECK(AudioUnitGetPropertyInfo(unit, kAudioUnitProperty_FactoryPresets, kAudioUnitScope_Global, 0, &size, &writable) == noErr);
    CHECK(size == sizeof(CFArrayRef) && !writable);

    const auto presets = factory_presets(unit);
    CHECK(presets.size() == 2);
    CHECK(presets[0].number == 0 && presets[0].name == "Push");
    CHECK(presets[1].number == 1 && presets[1].name == "Quiet");

    void* ref = op_shell_create(48000.0, 512, 2);
    CHECK(ref);
    CHECK(AudioUnitInitialize(unit) == noErr);
    ProofBuffers buffers(2, kProofBlock);

    ListenerLog log;
    log.attach(unit);
    CFDictionaryRef fixturePlist = read_file_plist(fixturesDir + "/au_classinfo_pre.bin");

    for (UInt32 p = 0; p < 2; ++p) {
        const auto plain = preset_plain(p, 2);
        CHECK(plain.size() == 2);
        // Perturb away from the target values and render so engine and listeners settle elsewhere.
        set_param(unit, 0, p == 0 ? -20.0f : 20.0f);
        set_param(unit, 1, p == 0 ? 0.0f : 1.0f);
        CHECK(proof_render(unit, buffers, kFrames, 0) == noErr);
        log.resetCounts();

        AUPreset chosen{static_cast<SInt32>(p), nullptr};
        CFArrayRef arr = nullptr;
        UInt32 asz = sizeof(arr);
        CHECK(AudioUnitGetProperty(unit, kAudioUnitProperty_FactoryPresets, kAudioUnitScope_Global, 0, &arr, &asz) == noErr);
        const AUPreset* entry = static_cast<const AUPreset*>(CFArrayGetValueAtIndex(arr, p));
        chosen.presetName = entry->presetName;
        CHECK(AudioUnitSetProperty(unit, kAudioUnitProperty_PresentPreset, kAudioUnitScope_Global, 0, &chosen, sizeof(chosen)) == noErr);
        CFRelease(arr);

        // Every parameter set to preset value, host told for each parameter and session changed.
        check_params_plain(unit, plain, "after PresentPreset");
        for (UInt32 i = 0; i < 2; ++i) CHECK(log.paramCalls[i].load() >= 1);
        CHECK(log.presentPreset.load() == 1);
        CHECK(log.classInfo.load() >= 1);
        CHECK(log.offMain.load() == 0);

        const PresetInfoCopy cur = present_preset(unit);
        CHECK(cur.number == static_cast<SInt32>(p) && cur.name == presets[p].name);

        // Session state holds the parameter values and NO new key; round-trips into a fresh unit.
        CFDictionaryRef saved = class_info(unit);
        check_fixture_keys(saved, fixturePlist);
        AudioUnit fresh = proof_make_unit(comp, 2);
        set_class_info(fresh, saved);
        CFRelease(saved);
        check_params_plain(fresh, plain, "ClassInfo preset round trip");
        CHECK(AudioComponentInstanceDispose(fresh) == noErr);

        op_shell_apply_preset(ref, p);
        render_and_compare(unit, ref, buffers, kFrames, 256, "preset render");
        // Choosing by number with a NULL name also works and fills canonical name.
        CHECK(set_present(unit, chosen.presetNumber, nullptr) == noErr);
        CHECK(present_preset(unit).name == presets[p].name);
        log.resetCounts();
    }

    // Choosing before Initialize applies on first render.
    {
        AudioUnit early = proof_make_unit(comp, 2);
        CHECK(set_present(early, 1, nullptr) == noErr);
        CHECK(present_preset(early).number == 1);
        CHECK(AudioUnitInitialize(early) == noErr);
        check_params_plain(early, preset_plain(1, 2), "pre-init preset");
        ProofBuffers earlyBuf(2, kProofBlock);
        void* refEarly = op_shell_create(48000.0, 512, 2);
        CHECK(refEarly && op_shell_apply_preset(refEarly, 1) == 1);
        render_and_compare(early, refEarly, earlyBuf, kFrames, 0, "pre-init render");
        op_shell_destroy(refEarly);
        CHECK(AudioUnitUninitialize(early) == noErr);
        CHECK(AudioComponentInstanceDispose(early) == noErr);
    }

    log.detach(unit);
    op_shell_destroy(ref);
    CHECK(AudioUnitUninitialize(unit) == noErr);
    CHECK(AudioComponentInstanceDispose(unit) == noErr);
    std::puts("AU presets: FactoryPresets names and order, PresentPreset sets every parameter, listener per parameter, PresentPreset and ClassInfo notices, no new state key, pre-init choice: PASS");
}

void test_invalid_and_old_states(const char* bundlePath, const std::string& fixturesDir) {
    AudioComponent comp = proof_register_component(bundlePath, 1);
    AudioUnit unit = proof_make_unit(comp, 2);
    CHECK(AudioUnitInitialize(unit) == noErr);
    const auto presets = factory_presets(unit);
    CHECK(presets.size() == 2);
    CHECK(set_present(unit, 0, nullptr) == noErr);

    ListenerLog log;
    log.attach(unit);
    log.resetCounts();

    const float g0 = param(unit, 0), w0 = param(unit, 1);
    CFDictionaryRef beforeDict = class_info(unit);
    const CFIndex beforeKeyCount = CFDictionaryGetCount(beforeDict);
    CFDataRef beforeData = static_cast<CFDataRef>(CFDictionaryGetValue(beforeDict, CFSTR("OpenPluginState")));
    std::vector<uint8_t> beforeBlob(CFDataGetLength(beforeData));
    if (!beforeBlob.empty()) std::memcpy(beforeBlob.data(), CFDataGetBytePtr(beforeData), beforeBlob.size());
    CFRelease(beforeDict);

    CFStringRef nameOne = CFStringCreateWithCString(nullptr, presets[0].name.c_str(), kCFStringEncodingUTF8);
    CFStringRef nameBogus = CFStringCreateWithCString(nullptr, "NoSuchPresetKey", kCFStringEncodingUTF8);
    CFStringRef nameUser = CFStringCreateWithCString(nullptr, "My User Preset", kCFStringEncodingUTF8);
    CHECK(nameOne && nameBogus && nameUser);

    // A negative presetNumber with a name is AUBase's named user preset (NewCustomPresetSet
    // not overridden): the name is stored for PresentPreset and ClassInfo, no parameter
    // moves, AUBase posts one PresentPreset notice and no parameter or ClassInfo notice.
    log.resetCounts();
    CHECK(set_present(unit, -7, nameUser) == noErr);
    CHECK(param(unit, 0) == g0 && param(unit, 1) == w0);
    const PresetInfoCopy customCur = present_preset(unit);
    CHECK(customCur.number == -7 && customCur.name == "My User Preset");
    CHECK(log.totalParam.load() == 0 && log.presentPreset.load() == 1 && log.classInfo.load() == 0 && log.offMain.load() == 0);
    CFDictionaryRef customDict = class_info(unit);
    CHECK(CFDictionaryGetCount(customDict) == beforeKeyCount);
    const void* nameVal = CFDictionaryGetValue(customDict, CFSTR(kAUPresetNameKey));
    CHECK(nameVal && CFGetTypeID(static_cast<CFTypeRef>(const_cast<void*>(nameVal))) == CFStringGetTypeID());
    CHECK(cfstr(static_cast<CFStringRef>(const_cast<void*>(nameVal))) == "My User Preset");
    CFRelease(customDict);

    // A fresh unit before Initialize accepts a named custom preset too, also with a factory preset's name.
    AudioUnit earlyCustom = proof_make_unit(comp, 2);
    CHECK(set_present(earlyCustom, -2, nameOne) == noErr);
    const PresetInfoCopy earlyCur = present_preset(earlyCustom);
    CHECK(earlyCur.number == -2 && earlyCur.name == presets[0].name);
    CHECK(AudioComponentInstanceDispose(earlyCustom) == noErr);

    log.resetCounts();
    for (SInt32 badNum : {2, 3, 99, INT32_MAX}) {
        CHECK(set_present(unit, badNum, nullptr) != noErr);
        CHECK(set_present(unit, badNum, nameOne) != noErr);
        CHECK(set_present(unit, badNum, nameBogus) != noErr);
    }
    for (SInt32 negNum : {-1, -5, INT32_MIN}) {
        CHECK(set_present(unit, negNum, nullptr) != noErr);
    }
    CHECK(set_present(unit, 0, nullptr, sizeof(AUPreset) - 1) != noErr);
    CHECK(set_present(unit, 0, nullptr, sizeof(AUPreset), kAudioUnitScope_Input) != noErr);

    CHECK(param(unit, 0) == g0 && param(unit, 1) == w0);
    const PresetInfoCopy afterCur = present_preset(unit);
    CHECK(afterCur.number == customCur.number && afterCur.name == customCur.name);
    CHECK(log.totalParam.load() == 0 && log.classInfo.load() == 0 && log.presentPreset.load() == 0 && log.offMain.load() == 0);
    CFDictionaryRef afterDict = class_info(unit);
    CFDataRef afterData = static_cast<CFDataRef>(CFDictionaryGetValue(afterDict, CFSTR("OpenPluginState")));
    CHECK(CFDataGetLength(afterData) == static_cast<CFIndex>(beforeBlob.size()));
    CHECK(std::memcmp(CFDataGetBytePtr(afterData), beforeBlob.data(), beforeBlob.size()) == 0);
    CFRelease(afterDict);
    CFRelease(nameOne);
    CFRelease(nameBogus);
    CFRelease(nameUser);
    std::puts("AU invalid and custom presets: negative with name stored without parameter change, negative without name, bad factory number, wrong size/scope refused with nothing changed and no host notice: PASS");

    // Pre-change AU ClassInfo fixtures: with OpenPluginState and base-only (no OpenPluginState key).
    for (const char* file : {"au_classinfo_pre.bin", "au_classinfo_base_only.bin"}) {
        AudioUnit u = proof_make_unit(comp, 2);
        CFDictionaryRef dict = read_file_plist(fixturesDir + "/" + file);
        set_class_info(u, dict);
        check_params_plain(u, {-3.5f, 1.0f}, file);
        CHECK(AudioUnitInitialize(u) == noErr);
        void* ref = op_shell_create(48000.0, 512, 2);
        CHECK(ref && op_shell_set_plain(ref, 0, -3.5f) == 1 && op_shell_set_plain(ref, 1, 1.0f) == 1);
        ProofBuffers b(2, kProofBlock);
        render_and_compare(u, ref, b, kFrames, 0, file);
        op_shell_destroy(ref);
        // Restoring while initialized after other values played restores again.
        set_param(u, 0, 10.0f);
        CHECK(proof_render(u, b, kFrames, 512) == noErr);
        set_class_info(u, dict);
        check_params_plain(u, {-3.5f, 1.0f}, file);
        CHECK(AudioUnitUninitialize(u) == noErr);
        CHECK(AudioComponentInstanceDispose(u) == noErr);
    }

    log.detach(unit);
    CHECK(AudioUnitUninitialize(unit) == noErr);
    CHECK(AudioComponentInstanceDispose(unit) == noErr);
    std::puts("AU old states: pre-change ClassInfo with and without OpenPluginState load with same parameter values and audio: PASS");
}

void test_rapid_no_alloc_on_render(const char* bundlePath) {
    AudioComponent comp = proof_register_component(bundlePath, 2);
    AudioUnit unit = proof_make_unit(comp, 2);
    CHECK(AudioUnitInitialize(unit) == noErr);
    ProofBuffers buffers(2, kProofBlock);
    // Warm up render once before measuring.
    CHECK(proof_render(unit, buffers, kFrames, 0) == noErr);

    std::atomic<bool> done{false};
    std::atomic<long> renders{0};
    std::atomic<int> renderError{0};
    std::atomic<uint64_t> allocBefore{0}, allocDelta{0};

    g_renderLoggerAllocs.store(0, std::memory_order_relaxed);
    malloc_logger_t* prevLogger = malloc_logger;
    malloc_logger = au_render_alloc_hook;

    std::thread renderThread([&] {
        ProofBuffers localBuf(2, kProofBlock);
        double t = 0.0;
        // Self-check: allocation on this thread is seen by the logger while armed.
        pthread_setspecific(au_armed_key(), reinterpret_cast<void*>(1));
        void* probe = std::malloc(64);
        asm volatile("" : : "g"(probe) : "memory");
        const long seen = g_renderLoggerAllocs.exchange(0, std::memory_order_relaxed);
        std::free(probe);
        pthread_setspecific(au_armed_key(), nullptr);
        if (seen < 1) {
            renderError.store(99, std::memory_order_relaxed);
            return;
        }
        // Warm up render once more before measuring.
        if (proof_render(unit, localBuf, kFrames, 0) != noErr) {
            renderError.store(98, std::memory_order_relaxed);
            return;
        }
        pthread_setspecific(au_armed_key(), reinterpret_cast<void*>(1));
        while (!done.load(std::memory_order_acquire)) {
            const OSStatus st = proof_render(unit, localBuf, kFrames, t);
            t += static_cast<double>(kFrames);
            if (st != noErr) renderError.store(static_cast<int>(st), std::memory_order_relaxed);
            renders.fetch_add(1, std::memory_order_relaxed);
        }
        pthread_setspecific(au_armed_key(), nullptr);
    });

    while (renders.load() < 3 && renderError.load() == 0) {
        std::this_thread::yield();
    }
    const auto hammerDeadline = std::chrono::steady_clock::now() + std::chrono::milliseconds(200);
    uint32_t iter = 0;
    while (std::chrono::steady_clock::now() < hammerDeadline) {
        const OSStatus st = set_present(unit, (iter % 2) == 0 ? 0 : 1, nullptr);
        if (st != noErr) CHECK(false);
        if (set_present(unit, -1, nullptr) == noErr) CHECK(false);
        if (set_present(unit, 99, nullptr) == noErr) CHECK(false);
        ++iter;
    }
    done.store(true, std::memory_order_release);
    renderThread.join();
    malloc_logger = prevLogger;
    CHECK(g_renderLoggerAllocs.load() == 0);
    if (renderError.load() != 0) std::fprintf(stderr, "AU render thread error status: %d (0x%x)\n", renderError.load(), unsigned(renderError.load()));
    CHECK(renderError.load() == 0);
    CHECK(renders.load() > 50);

    // Final preset settles every parameter with no torn mixture of the two presets left.
    CHECK(set_present(unit, 0, nullptr) == noErr);
    check_params_plain(unit, {6.0f, 1.0f}, "final preset 0");
    ProofBuffers afterBuf(2, kProofBlock);
    void* ref = op_shell_create(48000.0, 512, 2);
    CHECK(ref && op_shell_apply_preset(ref, 0) == 1);
    render_and_compare(unit, ref, afterBuf, kFrames, 100000.0, "after rapid apply");
    op_shell_destroy(ref);

    CHECK(AudioUnitUninitialize(unit) == noErr);
    CHECK(AudioComponentInstanceDispose(unit) == noErr);
    std::printf("AU rapid presets while rendering: %u preset/invalid calls, %ld renders, 0 render-thread allocations (malloc_logger), no torn mixture at end: PASS\n", iter * 3, renders.load());
}

std::vector<float> stub_expected_audio(double level, double mix, double startSample) {
    std::vector<float> in(256), expected(256);
    fill_sine(in.data(), 256, 48000.0, 1000.0, 0.25, startSample);
    const float gain = static_cast<float>(level * (1.0 - 0.5 * mix));
    for (int i = 0; i < 256; ++i) expected[i] = in[i] * gain;
    return expected;
}

void check_stub_audio(AudioUnit unit, double level, double mix, double startSample) {
    ProofBuffers b(2, kProofBlock);
    CHECK(proof_render(unit, b, kFrames, startSample) == noErr);
    const auto expected = stub_expected_audio(level, mix, startSample);
    for (UInt32 i = 0; i < kFrames; ++i) {
        CHECK(std::fabs(static_cast<double>(b.data[0][i]) - static_cast<double>(expected[i])) < 1e-4);
    }
}

void test_abi_mix(const char* presetAbiBundlePath) {
    AudioComponent comp = proof_register_component(presetAbiBundlePath, 0);
    auto setAbi = reinterpret_cast<void (*)(uint32_t)>(proof_bundle_symbol("op_stub_set_abi"));
    auto presetCalls = reinterpret_cast<uint32_t (*)()>(proof_bundle_symbol("op_stub_preset_calls"));
    auto resetCalls = reinterpret_cast<void (*)()>(proof_bundle_symbol("op_stub_reset_preset_calls"));
    auto extrasCalls = reinterpret_cast<uint32_t (*)()>(proof_bundle_symbol("op_stub_extras_calls"));
    CHECK(setAbi && presetCalls && resetCalls && extrasCalls);

    // A library of ABI 14 (presets, no transport extras): the list is there, and a render never calls the ABI 15 function.
    setAbi(14);
    resetCalls();
    {
        AudioUnit u = proof_make_unit(comp, 2);
        CHECK(factory_presets(u).size() == 2);
        CHECK(AudioUnitInitialize(u) == noErr);
        check_stub_audio(u, 1.0, 0.5, 0.0);
        CHECK(extrasCalls() == 0);
        CHECK(AudioUnitUninitialize(u) == noErr);
        CHECK(AudioComponentInstanceDispose(u) == noErr);
    }

    // A library of the header's ABI: two factory presets "One" and "Two", and each render passes the extras.
    setAbi(OP_SHELL_ABI);
    {
        AudioUnit u = proof_make_unit(comp, 2);
        const auto ids = parameter_ids(u);
        CHECK(ids.size() == 2 && ids[0] == 0 && ids[1] == 1);
        const auto ps = factory_presets(u);
        CHECK(ps.size() == 2 && ps[0].name == "One" && ps[1].name == "Two");
        CHECK(AudioUnitInitialize(u) == noErr);
        CHECK(set_present(u, 1, nullptr) == noErr);
        check_params_plain(u, {0.8f, 0.1f}, "stub preset Two");
        check_stub_audio(u, 0.8, 0.1, 0.0);
        CHECK(extrasCalls() == 1);
        CHECK(present_preset(u).number == 1);
        CHECK(set_present(u, 5, nullptr) != noErr && set_present(u, -1, nullptr) != noErr);
        check_params_plain(u, {0.8f, 0.1f}, "stub invalid untouched");
        CHECK(AudioUnitUninitialize(u) == noErr);
        CHECK(AudioComponentInstanceDispose(u) == noErr);
    }

    // A library newer than the shell's header: presets still listed and work.
    setAbi(OP_SHELL_ABI + 1);
    {
        AudioUnit u = proof_make_unit(comp, 2);
        CHECK(factory_presets(u).size() == 2);
        CHECK(set_present(u, 0, nullptr) == noErr);  // before Initialize too
        CHECK(AudioUnitInitialize(u) == noErr);
        check_params_plain(u, {0.25f, 0.75f}, "stub newer lib preset One");
        check_stub_audio(u, 0.25, 0.75, 0.0);
        CHECK(AudioUnitUninitialize(u) == noErr);
        CHECK(AudioComponentInstanceDispose(u) == noErr);
    }

    // New shell with older library (ABI 13): loads, renders, saves/restores state, no list, 0 preset calls.
    setAbi(13);
    resetCalls();
    {
        AudioUnit u = proof_make_unit(comp, 2);
        const auto ids = parameter_ids(u);
        CHECK(ids.size() == 2);
        UInt32 sz = 0;
        Boolean wr = false;
        CHECK(AudioUnitGetPropertyInfo(u, kAudioUnitProperty_FactoryPresets, kAudioUnitScope_Global, 0, &sz, &wr) != noErr);
        CFArrayRef arr = nullptr;
        sz = sizeof(arr);
        CHECK(AudioUnitGetProperty(u, kAudioUnitProperty_FactoryPresets, kAudioUnitScope_Global, 0, &arr, &sz) != noErr && !arr);
        CHECK(set_present(u, 0, nullptr) != noErr);
        CHECK(AudioUnitInitialize(u) == noErr);
        set_param(u, 0, 0.5f);
        check_stub_audio(u, 0.5, 0.5, 0.0);
        CFDictionaryRef ci = class_info(u);
        set_param(u, 0, 0.9f);
        set_class_info(u, ci);
        CFRelease(ci);
        CHECK(std::fabs(param(u, 0) - 0.5f) < 1e-5f);
        // A plug-in without presets also keeps AUBase's named custom preset behaviour.
        CFStringRef userName = CFStringCreateWithCString(nullptr, "User Named", kCFStringEncodingUTF8);
        CHECK(userName && set_present(u, -4, userName) == noErr);
        const PresetInfoCopy uc = present_preset(u);
        CHECK(uc.number == -4 && uc.name == "User Named");
        CHECK(std::fabs(param(u, 0) - 0.5f) < 1e-5f);
        CHECK(set_present(u, -4, nullptr) != noErr);
        CHECK(present_preset(u).name == "User Named");
        CFRelease(userName);
        CHECK(presetCalls() == 0 && extrasCalls() == 0);
        CHECK(AudioUnitUninitialize(u) == noErr);
        CHECK(AudioComponentInstanceDispose(u) == noErr);
    }

    // A library of ABI 13 or 14 that would report a bus list is never asked for it (ABI 15):
    // the unit initializes where an ABI 15 library with this list is refused.
    auto setAux = reinterpret_cast<void (*)(uint32_t)>(proof_bundle_symbol("op_stub_set_aux_buses"));
    auto auxCalls = reinterpret_cast<uint32_t (*)()>(proof_bundle_symbol("op_stub_aux_calls"));
    CHECK(setAux && auxCalls);
    setAux(1);
    for (uint32_t abi : {13u, 14u}) {
        setAbi(abi);
        const uint32_t before = auxCalls();
        AudioUnit u = proof_make_unit(comp, 2);
        CHECK(AudioUnitInitialize(u) == noErr);
        set_param(u, 0, 0.5f);
        check_stub_audio(u, 0.5, 0.5, 0.0);
        CHECK(auxCalls() == before);
        CHECK(AudioUnitUninitialize(u) == noErr);
        CHECK(AudioComponentInstanceDispose(u) == noErr);
    }
    setAux(0);

    // Library below floor (ABI 12): refused at Initialize and never calls ABI 14 functions.
    setAbi(12);
    resetCalls();
    {
        AudioUnit u = proof_make_unit(comp, 2);
        CHECK(AudioUnitInitialize(u) == kAudioUnitErr_FailedInitialization);
        CHECK(presetCalls() == 0);
        CHECK(AudioComponentInstanceDispose(u) == noErr);
    }
    // ABI 15 (64-bit audio): a library of ABI 13 or 14 is never asked and takes Float32 only; one of 15 is asked.
    auto f64Calls = reinterpret_cast<uint32_t (*)()>(proof_bundle_symbol("op_stub_f64_calls"));
    auto resetF64Calls = reinterpret_cast<void (*)()>(proof_bundle_symbol("op_stub_reset_f64_calls"));
    CHECK(f64Calls && resetF64Calls);
    for (uint32_t abi : {13u, 14u, static_cast<uint32_t>(OP_SHELL_ABI)}) {
        setAbi(abi);
        resetF64Calls();
        AudioUnit u = proof_make_unit(comp, 2);
        AudioStreamBasicDescription wide{};
        UInt32 size = sizeof(wide);
        CHECK(AudioUnitGetProperty(u, kAudioUnitProperty_StreamFormat, kAudioUnitScope_Output, 0, &wide, &size) == noErr);
        wide.mBitsPerChannel = 64;
        wide.mBytesPerFrame = wide.mBytesPerPacket = sizeof(double);
        const OSStatus status = AudioUnitSetProperty(u, kAudioUnitProperty_StreamFormat, kAudioUnitScope_Output, 0, &wide, sizeof(wide));
        CHECK(status == (abi >= 15 ? noErr : kAudioUnitErr_FormatNotSupported));
        if (abi < 15) {
            CHECK(AudioUnitInitialize(u) == noErr);
            check_stub_audio(u, 1.0, 0.5, 0.0);
            CHECK(AudioUnitUninitialize(u) == noErr);
        }
        CHECK(abi >= 15 ? f64Calls() > 0 : f64Calls() == 0);
        CHECK(AudioComponentInstanceDispose(u) == noErr);
    }
    setAbi(OP_SHELL_ABI);
    std::printf("AU ABI mix: a shell built for %d works with libraries of ABI %d, 14 and 13 (13 has no list and 0 preset calls; 13 and 14 get 0 transport extras calls), refuses ABI 12 at Initialize: PASS\n", OP_SHELL_ABI, OP_SHELL_ABI + 1);
}

}  // namespace

int main(int argc, char** argv) {
    if (argc != 4 && argc != 5) {
        std::fprintf(stderr, "usage: AUPresetsProof <Example Gain.component> <PresetAbi.component> <pre_presets fixture dir> [test name]\n");
        return 2;
    }
    const std::string only = argc == 5 ? argv[4] : "";
    auto run = [&](const char* name) { return only.empty() || only == name; };
    if (run("example_presets")) test_example_presets(argv[1], argv[3]);
    if (run("invalid_and_custom")) test_invalid_and_old_states(argv[1], argv[3]);
    if (run("rapid_no_alloc")) test_rapid_no_alloc_on_render(argv[1]);
    if (run("abi_mix")) test_abi_mix(argv[2]);
    std::puts("AU factory presets proof: ALL PASS");
    return 0;
}
