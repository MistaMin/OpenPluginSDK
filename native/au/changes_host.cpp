// SPDX-License-Identifier: MIT
// Telling an Audio Unit host about changes (shell ABI 6). The component is the
// Audio Unit shell over vst3/changes_stub.cpp, whose latency follows its one
// parameter (256 x its value, 0..1) the way the Rust library's does. The host
// listens to kAudioUnitProperty_Latency, kAudioUnitProperty_ParameterList and
// kAudioUnitProperty_ParameterInfo, renders on its own thread, and runs the
// main run loop, where the shell's timer polls the engine.
//
// Proved:
//  - a parameter that moves the latency mid-session is told once, as a
//    kAudioUnitProperty_Latency notification on the main thread, and the host
//    reads the new latency back (128 samples at 48 kHz);
//  - renders with an unchanged latency notify nothing;
//  - new parameter info is told once: kAudioUnitProperty_ParameterList on the
//    global scope, then kAudioUnitProperty_ParameterInfo for the parameter;
//  - the poll never runs on the render thread, and an uninitialized unit (no
//    engine) says nothing;
//  - saved state that is not a parameter changed (OP_CHANGE_STATE): one
//    kAudioUnitProperty_ClassInfo notification on the main thread, also when the
//    unit is uninitialized before the poll saw it;
//  - another sample rate: the latency stays the same number of samples and becomes another
//    time, which the host is told once; Initialize at the rate it knows says nothing;
//  - ABI 9, a renamed table: when the host hears, kAudioUnitProperty_ParameterInfo
//    has the new name and unit and kAudioUnitProperty_ParameterStringFromValue the
//    new text, and typed text is read by it; the first table before the rename,
//    and through the library's call without an instance (negative controls);
//  - ABI 9, the bypass follows the latency: bypassed, the output is the input
//    delayed by exactly the latency now (0 -> 128 -> 64 -> 192) with the delay
//    sized at Initialize for the declared largest latency (256); a plugin
//    that declares none keeps the latency of Initialize (the negative control:
//    delayed by 0, not by 128). au_alloc_changes_proof renders over the same
//    bundle with the counters armed while the latency moves;
//  - a value set before Initialize, between Initialize and the first render, or after
//    AudioUnitReset is in the engine when the next render resets it, so a plugin that
//    smooths its parameters starts on the new value;
//  - every engine is prepared once, with the values, the state and the render mode it starts
//    with: values set before Initialize, a restored state (loaded in the engine Initialize takes
//    over, or in a new one), Uninitialize and Initialize again at another rate and slice size,
//    offline. The latency, the bypass delay and the first block are those of these values.
//
//   ctest --test-dir build-shell -R au_changes_proof --output-on-failure
#include "proof_au.h"
#include <chrono>
#include <string>
#include <pthread.h>
#include <thread>

namespace {
struct Heard {
    int latency = 0, list = 0, info = 0, classInfo = 0, offMain = 0;
    AudioUnitElement infoElement = 0xFFFFFFFF;
};
void listener(void* refcon, AudioUnit, AudioUnitPropertyID id, AudioUnitScope scope, AudioUnitElement element) {
    auto* heard = static_cast<Heard*>(refcon);
    if (!pthread_main_np()) ++heard->offMain;
    if (id == kAudioUnitProperty_Latency && scope == kAudioUnitScope_Global) ++heard->latency;
    if (id == kAudioUnitProperty_ParameterList && scope == kAudioUnitScope_Global) ++heard->list;
    if (id == kAudioUnitProperty_ClassInfo && scope == kAudioUnitScope_Global) ++heard->classInfo;
    if (id == kAudioUnitProperty_ParameterInfo && scope == kAudioUnitScope_Global) {
        ++heard->info;
        heard->infoElement = element;
    }
}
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
// `blocks` renders on a thread of their own, as a host's render thread.
void render_on_audio_thread(AudioUnit unit, int blocks, double& clock) {
    std::thread audio([&] {
        ProofBuffers buffers(2, kProofBlock);
        for (int i = 0; i < blocks; ++i) {
            CHECK(proof_render(unit, buffers, kProofBlock, clock) == noErr);
            clock += kProofBlock;
        }
    });
    audio.join();
}
// What a host reads for parameter 0: its name, its unit, the text of `plain`.
std::string name0(AudioUnit unit, AudioUnitParameterUnit* unitOut = nullptr) {
    AudioUnitParameterInfo info{};
    UInt32 size = sizeof(info);
    CHECK(AudioUnitGetProperty(unit, kAudioUnitProperty_ParameterInfo, kAudioUnitScope_Global, 0, &info, &size) == noErr);
    CHECK((info.flags & kAudioUnitParameterFlag_HasCFNameString) && info.cfNameString);
    char name[128] = {};
    CHECK(CFStringGetCString(info.cfNameString, name, sizeof(name), kCFStringEncodingUTF8));
    if (info.flags & kAudioUnitParameterFlag_CFNameRelease) CFRelease(info.cfNameString);
    if (unitOut) *unitOut = info.unit;
    return name;
}
std::string text0(AudioUnit unit, float plain) {
    AudioUnitParameterStringFromValue request{0, &plain, nullptr};
    UInt32 size = sizeof(request);
    CHECK(AudioUnitGetProperty(unit, kAudioUnitProperty_ParameterStringFromValue, kAudioUnitScope_Global, 0, &request, &size) == noErr && request.outString);
    char text[128] = {};
    CHECK(CFStringGetCString(request.outString, text, sizeof(text), kCFStringEncodingUTF8));
    CFRelease(request.outString);
    return text;
}
float value0(AudioUnit unit, CFStringRef text) {
    AudioUnitParameterValueFromString request{0, text, -1.0f};
    UInt32 size = sizeof(request);
    CHECK(AudioUnitGetProperty(unit, kAudioUnitProperty_ParameterValueFromString, kAudioUnitScope_Global, 0, &request, &size) == noErr);
    return request.outValue;
}
// Is block `block` of a bypassed render (channel 0) the proof tone delayed by `latency`, exactly?
bool delayed_by(const std::vector<std::vector<float>>& out, int first, int block, UInt32 latency) {
    for (long i = 0; i < static_cast<long>(kProofBlock); ++i) {
        const long n = static_cast<long>(block) * kProofBlock + i;
        const float want = n >= static_cast<long>(latency) ? proof_tone(n - latency) : 0.0f;
        if (out[0][static_cast<size_t>((block - first) * static_cast<long>(kProofBlock) + i)] != want) return false;
    }
    return true;
}
UInt32 latency_samples(AudioUnit unit) {
    Float64 seconds = -1.0;
    UInt32 size = sizeof(seconds);
    CHECK(AudioUnitGetProperty(unit, kAudioUnitProperty_Latency, kAudioUnitScope_Global, 0, &seconds, &size) == noErr);
    return static_cast<UInt32>(std::lround(seconds * 48000.0));
}
}

int main(int argc, char** argv) {
    CHECK(argc == 2);
    CHECK(pthread_main_np());
    AudioComponent component = proof_register_component(argv[1]);
    auto rename = reinterpret_cast<uint32_t (*)(void)>(proof_bundle_symbol("op_stub_changes_rename"));
    auto takes = reinterpret_cast<void (*)(uint32_t*, uint32_t*)>(proof_bundle_symbol("op_stub_changes_takes"));
    CHECK(rename && takes);

    Heard heard;
    AudioUnit unit = proof_make_unit(component, 2);
    for (AudioUnitPropertyID id : {kAudioUnitProperty_Latency, kAudioUnitProperty_ParameterList, kAudioUnitProperty_ParameterInfo})
        CHECK(AudioUnitAddPropertyListener(unit, id, listener, &heard) == noErr);
    // Not initialized: no engine, nothing to say.
    pump_for(100);
    CHECK(heard.latency == 0 && heard.list == 0 && heard.info == 0);

    CHECK(AudioUnitInitialize(unit) == noErr);
    CHECK(latency_samples(unit) == 0);
    double clock = 0.0;
    render_on_audio_thread(unit, 4, clock);
    pump_for(120);
    CHECK(heard.latency == 0);

    // 1. The parameter moves the latency mid-session.
    CHECK(AudioUnitSetParameter(unit, 0, kAudioUnitScope_Global, 0, 0.5f, 0) == noErr);
    render_on_audio_thread(unit, 8, clock);
    CHECK(pump_until([&] { return heard.latency > 0; }));
    pump_for(120);
    CHECK(heard.latency == 1);
    CHECK(heard.offMain == 0);
    CHECK(latency_samples(unit) == 128);
    std::printf("AU changes: lookahead 0.5 -> one kAudioUnitProperty_Latency notification on the main thread, latency read back 128 samples\n");
    render_on_audio_thread(unit, 4, clock);
    pump_for(120);
    CHECK(heard.latency == 1);

    // 2. New parameter info, and the renamed table the host then reads (ABI 9).
    CHECK(name0(unit) == "Lookahead");
    const std::string before = text0(unit, 0.5f);
    CHECK(before.rfind("0.50 ", 0) == 0);  // the stand-ins' first-table text
    CHECK(rename() == 1);
    CHECK(pump_until([&] { return heard.list > 0; }));
    pump_for(120);
    CHECK(heard.list == 1 && heard.info == 1 && heard.infoElement == 0);
    CHECK(heard.latency == 1 && heard.offMain == 0);
    std::printf("AU changes: new parameter info -> kAudioUnitProperty_ParameterList once, kAudioUnitProperty_ParameterInfo for parameter 0\n");
    CHECK(name0(unit) == "Lookahead (renamed)");
    CHECK(text0(unit, 0.5f) == "128 smp (renamed)");
    CHECK(value0(unit, CFSTR("64 smp")) == 0.25f);
    {
        auto typeName = reinterpret_cast<uint32_t (*)(char*, uint32_t)>(proof_bundle_symbol("op_stub_changes_type_name"));
        char name[64] = {};
        CHECK(typeName && typeName(name, sizeof(name)) && std::strcmp(name, "Lookahead") == 0);  // negative control
    }
    std::printf("AU changes: renamed table -> ParameterInfo \"%s\", ParameterStringFromValue(0.5) \"%s\" (was \"Lookahead\", \"%s\"); the call without an instance keeps the first table\n",
                name0(unit).c_str(), text0(unit, 0.5f).c_str(), before.c_str());

    // 3. Another latency, read back as soon as the host hears.
    CHECK(AudioUnitSetParameter(unit, 0, kAudioUnitScope_Global, 0, 0.25f, 0) == noErr);
    render_on_audio_thread(unit, 2, clock);
    CHECK(pump_until([&] { return heard.latency == 2; }));
    CHECK(latency_samples(unit) == 64);
    pump_for(120);
    CHECK(heard.latency == 2 && heard.offMain == 0);

    // Saved state that is not a parameter changed.
    {
        auto changed = reinterpret_cast<uint32_t (*)(void)>(proof_bundle_symbol("op_stub_changes_state"));
        CHECK(changed);
        CHECK(AudioUnitAddPropertyListener(unit, kAudioUnitProperty_ClassInfo, listener, &heard) == noErr);
        pump_for(120);
        CHECK(heard.classInfo == 0);
        CHECK(changed() == 1 && changed() == 1);
        CHECK(pump_until([&] { return heard.classInfo > 0; }));
        pump_for(120);
        CHECK(heard.classInfo == 1);
        CHECK(changed() == 1);
        CHECK(AudioUnitUninitialize(unit) == noErr);
        CHECK(pump_until([&] { return heard.classInfo == 2; }));
        CHECK(AudioUnitInitialize(unit) == noErr);
        pump_for(120);
        CHECK(heard.classInfo == 2 && heard.offMain == 0 && heard.latency == 2 && heard.list == 1);
        CHECK(AudioUnitRemovePropertyListenerWithUserData(unit, kAudioUnitProperty_ClassInfo, listener, &heard) == noErr);
        std::printf("AU changes: changed state -> one kAudioUnitProperty_ClassInfo notification on the main thread, also across Uninitialize\n");
    }

    // The property is in seconds: 64 samples are another time at another rate.
    {
        const auto restart_at = [&](Float64 rate) {
            CHECK(AudioUnitUninitialize(unit) == noErr);
            for (AudioUnitScope scope : {kAudioUnitScope_Input, kAudioUnitScope_Output})
                CHECK(AudioUnitSetProperty(unit, kAudioUnitProperty_SampleRate, scope, 0, &rate, sizeof(rate)) == noErr);
            CHECK(AudioUnitInitialize(unit) == noErr);
            pump_for(120);
        };
        const int before_rates = heard.latency;
        CHECK(latency_samples(unit) == 64);
        restart_at(96000.0);
        CHECK(heard.latency == before_rates + 1);
        restart_at(96000.0);  // told, though the host has not read it: not again
        CHECK(heard.latency == before_rates + 1);
        CHECK(latency_samples(unit) == 32);  // 64 samples at 96 kHz, counted at 48 kHz
        restart_at(48000.0);
        CHECK(latency_samples(unit) == 64);
        restart_at(48000.0);
        CHECK(heard.latency == before_rates + 2 && heard.offMain == 0);
        std::printf("AU changes: 64 samples at 48, 96 and 48 kHz -> one kAudioUnitProperty_Latency notification per new rate, none at a known one\n");
    }

    uint32_t mainTakes = 0, otherTakes = 0;
    takes(&mainTakes, &otherTakes);
    CHECK(mainTakes > 0 && otherTakes == 0);
    std::printf("AU changes: %u polls, all on the main thread, none on the render thread\n", mainTakes);

    for (AudioUnitPropertyID id : {kAudioUnitProperty_Latency, kAudioUnitProperty_ParameterList, kAudioUnitProperty_ParameterInfo})
        CHECK(AudioUnitRemovePropertyListenerWithUserData(unit, id, listener, &heard) == noErr);
    CHECK(AudioUnitUninitialize(unit) == noErr);
    CHECK(AudioComponentInstanceDispose(unit) == noErr);

    // 4. ABI 9: the bypass follows the latency. Bypassed from the start, the latency moved by
    // the parameter between renders; the render that applies a value is the switch, the two
    // after it are compared.
    auto declareMax = reinterpret_cast<void (*)(uint32_t)>(proof_bundle_symbol("op_stub_changes_declare_max"));
    CHECK(declareMax);
    struct Step { float value; UInt32 latency; };
    auto bypassRun = [&](const std::vector<Step>& steps, int& block, std::vector<bool>& delayed) {
        AudioUnit bypassed = proof_make_unit(component, 2);
        CHECK(AudioUnitInitialize(bypassed) == noErr);
        proof_set_bypass(bypassed, true);
        const auto warm = proof_render_run(bypassed, 2, block, 2);
        block += 2;
        delayed.push_back(delayed_by(warm, block - 2, block - 1, 0));
        for (const Step& step : steps) {
            CHECK(AudioUnitSetParameter(bypassed, 0, kAudioUnitScope_Global, 0, step.value, 0) == noErr);
            const auto out = proof_render_run(bypassed, 2, block, 3);
            delayed.push_back(delayed_by(out, block, block + 1, step.latency) && delayed_by(out, block, block + 2, step.latency));
            block += 3;
        }
        CHECK(AudioUnitUninitialize(bypassed) == noErr);
        CHECK(AudioComponentInstanceDispose(bypassed) == noErr);
    };
    int block = 0;
    std::vector<bool> follows;
    declareMax(1);
    bypassRun({{0.5f, 128}, {0.25f, 64}, {0.75f, 192}}, block, follows);
    CHECK(follows == std::vector<bool>({true, true, true, true}));
    // Controls of the check itself: it tells these latencies apart (the tone repeats every 48).
    {
        std::vector<bool> wrong;
        block = 0;
        bypassRun({{0.5f, 64}, {0.25f, 128}}, block, wrong);
        CHECK(wrong == std::vector<bool>({true, false, false}));
    }
    std::printf("AU changes: bypassed output follows the latency 0 -> 128 -> 64 -> 192, delayed exactly by each\n");
    // Negative control: a plugin that declares no largest latency keeps the latency of Initialize (0).
    declareMax(0);
    {
        std::vector<bool> stays, old;
        block = 0;
        bypassRun({{0.5f, 128}}, block, stays);
        block = 0;
        bypassRun({{0.5f, 0}}, block, old);
        CHECK(stays == std::vector<bool>({true, false}) && old == std::vector<bool>({true, true}));
    }
    declareMax(1);
    std::printf("AU changes: negative control: without a declared largest latency the bypass keeps 0 after a change to 128\n");

    // 5. The values a reset finds: the ones set before it, not the ones before those.
    {
        auto resetValue = reinterpret_cast<float (*)(void)>(proof_bundle_symbol("op_stub_changes_reset_value"));
        CHECK(resetValue);
        AudioUnit fresh = proof_make_unit(component, 2);
        auto set = [&](float value) { CHECK(AudioUnitSetParameter(fresh, 0, kAudioUnitScope_Global, 0, value, 0) == noErr); };
        double at = 0.0;
        set(0.25f);
        CHECK(AudioUnitInitialize(fresh) == noErr);
        render_on_audio_thread(fresh, 1, at);
        CHECK(resetValue() == 0.25f);
        CHECK(AudioUnitUninitialize(fresh) == noErr);
        CHECK(AudioUnitInitialize(fresh) == noErr);
        set(0.75f);
        render_on_audio_thread(fresh, 1, at);
        CHECK(resetValue() == 0.75f);
        CHECK(AudioUnitReset(fresh, kAudioUnitScope_Global, 0) == noErr);
        set(0.5f);
        render_on_audio_thread(fresh, 1, at);
        CHECK(resetValue() == 0.5f);
        // Negative control: a value alone resets nothing.
        set(1.0f);
        render_on_audio_thread(fresh, 1, at);
        CHECK(resetValue() == 0.5f);
        CHECK(AudioUnitUninitialize(fresh) == noErr);
        CHECK(AudioComponentInstanceDispose(fresh) == noErr);
        std::printf("AU changes: a reset finds the values set before Initialize, before the first render and after AudioUnitReset\n");
    }
    // 6. A new engine is prepared once, with everything it starts with.
    {
        auto prepared = reinterpret_cast<uint32_t (*)(uint32_t*, float*, uint32_t*)>(proof_bundle_symbol("op_stub_changes_prepared"));
        auto audible = reinterpret_cast<void (*)(uint32_t)>(proof_bundle_symbol("op_stub_changes_audible"));
        auto failPrepare = reinterpret_cast<void (*)(void)>(proof_bundle_symbol("op_stub_changes_fail_prepare"));
        CHECK(prepared && audible && failPrepare);
        audible(1);      // the output shows the value of the last prepare
        declareMax(0);   // the bypass delay keeps the latency Initialize found
        const auto once = [&](const char* what, float wantedValue, uint32_t wantedOffline) {
            uint32_t prepares = 0, offline = 0;
            float value = -1.0f;
            CHECK(prepared(&prepares, &value, &offline) == 1);
            std::printf("AU changes: %s: %u prepare(s), the last with value %.3f, %s\n", what, prepares, static_cast<double>(value), offline ? "offline" : "real time");
            CHECK(value == wantedValue);
            CHECK(offline == wantedOffline);
            CHECK(prepares == 1);
        };
        const auto set = [](AudioUnit u, float value) { CHECK(AudioUnitSetParameter(u, 0, kAudioUnitScope_Global, 0, value, 0) == noErr); };
        const auto mode = [](AudioUnit u, UInt32 offline) { CHECK(AudioUnitSetProperty(u, kAudioUnitProperty_OfflineRender, kAudioUnitScope_Global, 0, &offline, sizeof(offline)) == noErr); };
        const auto slice = [](AudioUnit u, UInt32 frames) { CHECK(AudioUnitSetProperty(u, kAudioUnitProperty_MaximumFramesPerSlice, kAudioUnitScope_Global, 0, &frames, sizeof(frames)) == noErr); };
        const auto rate = [](AudioUnit u, Float64 hertz) {
            for (AudioUnitScope scope : {kAudioUnitScope_Input, kAudioUnitScope_Output}) CHECK(AudioUnitSetProperty(u, kAudioUnitProperty_SampleRate, scope, 0, &hertz, sizeof(hertz)) == noErr);
        };
        const auto done = [](AudioUnit u) {
            CHECK(AudioUnitUninitialize(u) == noErr);
            CHECK(AudioComponentInstanceDispose(u) == noErr);
        };
        for (UInt32 channels : {1u, 2u}) {
            // The value is there from the start: the reference for the first block.
            AudioUnit a = proof_make_unit(component, channels);
            set(a, 0.5f);
            CHECK(AudioUnitInitialize(a) == noErr);
            once("a value set before Initialize", 0.5f, 0);
            CHECK(latency_samples(a) == 128);
            const auto reference = proof_render_run(a, channels, 0, 1);
            CHECK(reference[0][7] == proof_tone(7) * 1.5f);
            once("after its first block", 0.5f, 0);
            CFPropertyListRef saved = nullptr;
            UInt32 size = sizeof(saved);
            CHECK(AudioUnitGetProperty(a, kAudioUnitProperty_ClassInfo, kAudioUnitScope_Global, 0, &saved, &size) == noErr && saved);
            // Initialize again: offline, then at another rate and slice size.
            CHECK(AudioUnitUninitialize(a) == noErr);
            mode(a, 1);
            CHECK(AudioUnitInitialize(a) == noErr);
            once("initialized again, offline", 0.5f, 1);
            CHECK(proof_render_run(a, channels, 0, 1) == reference);
            CHECK(AudioUnitUninitialize(a) == noErr);
            mode(a, 0);
            rate(a, 96000.0);
            slice(a, 1024);
            set(a, 0.25f);  // changed while uninitialized
            CHECK(AudioUnitInitialize(a) == noErr);
            once("initialized again at 96 kHz, a value changed in between", 0.25f, 0);
            done(a);
            // A restored state. The engine that checked it becomes the unit's; with another slice
            // size it does not fit, and a new one is made.
            for (bool fits : {true, false}) {
                AudioUnit b = proof_make_unit(component, channels);
                CHECK(AudioUnitSetProperty(b, kAudioUnitProperty_ClassInfo, kAudioUnitScope_Global, 0, &saved, sizeof(saved)) == noErr);
                if (!fits) slice(b, 1024);
                CHECK(AudioUnitInitialize(b) == noErr);
                once(fits ? "a restored state" : "a restored state, then another slice size", 0.5f, 0);
                CHECK(latency_samples(b) == 128);
                CHECK(proof_render_run(b, channels, 0, 1) == reference);
                done(b);
                // The bypass delay is that of the restored value from the first block on.
                AudioUnit c = proof_make_unit(component, channels);
                CHECK(AudioUnitSetProperty(c, kAudioUnitProperty_ClassInfo, kAudioUnitScope_Global, 0, &saved, sizeof(saved)) == noErr);
                if (!fits) slice(c, 1024);
                proof_set_bypass(c, true);
                CHECK(AudioUnitInitialize(c) == noErr);
                CHECK(delayed_by(proof_render_run(c, channels, 0, 1), 0, 0, 128));
                done(c);
            }
            // A value changed after the restore wins over the state, and the mode was set first.
            AudioUnit d = proof_make_unit(component, channels);
            mode(d, 1);
            CHECK(AudioUnitSetProperty(d, kAudioUnitProperty_ClassInfo, kAudioUnitScope_Global, 0, &saved, sizeof(saved)) == noErr);
            set(d, 0.75f);
            CHECK(AudioUnitInitialize(d) == noErr);
            once("a restored state with a value changed after it, offline", 0.75f, 1);
            CHECK(latency_samples(d) == 192);
            done(d);
            // A prepare that fails refuses Initialize and keeps the state for the next one.
            AudioUnit e = proof_make_unit(component, channels);
            CHECK(AudioUnitSetProperty(e, kAudioUnitProperty_ClassInfo, kAudioUnitScope_Global, 0, &saved, sizeof(saved)) == noErr);
            failPrepare();
            CHECK(AudioUnitInitialize(e) == kAudioUnitErr_FailedInitialization);
            CFPropertyListRef kept = nullptr;
            size = sizeof(kept);
            CHECK(AudioUnitGetProperty(e, kAudioUnitProperty_ClassInfo, kAudioUnitScope_Global, 0, &kept, &size) == noErr && kept);
            CHECK(CFDictionaryContainsKey(static_cast<CFDictionaryRef>(kept), CFSTR("OpenPluginState")));
            CFRelease(kept);
            CHECK(AudioUnitInitialize(e) == noErr);
            once("initialized again after a prepare that failed", 0.5f, 0);
            CHECK(proof_render_run(e, channels, 0, 1) == reference);
            done(e);
            CFRelease(saved);
        }
        audible(0);
        declareMax(1);
        std::printf("AU changes: every new engine is prepared once, with the values, the state and the mode it starts with\n");
    }
    std::printf("AU changes proof passed\n");
    return 0;
}
