// SPDX-License-Identifier: MIT
// Session data through the Audio Unit shell (ABI 12), over examples/session_data: a
// parameters-only level of 0.5 that keeps the SDK's session data and reports, through
// op_stub_session_*, what each engine held at its first render. The unit is registered in this
// process only (proof_au.h); not a DAW test.
//
// Proved:
//  - every engine the shell makes has the unit's session data before its first render, the data
//    the plugin set while the unit was uninitialized included (the state kept over Uninitialize
//    carries the data held now, not the data of its moment);
//  - new data reaches the host as a kAudioUnitProperty_ClassInfo notice on the main thread, once
//    per change;
//  - the class info saved and restored with changing session data beside a running render
//    thread: every render is processed (none passes dry or silent), each restore brings its data;
//  - the class info carries the data, also while uninitialized, and a new unit that restores it
//    before it is initialized has it;
//  - a class info the base class refuses (another component's) changes nothing, the session data
//    included, with an engine and without one;
//  - a class info without session data, as every build before it wrote, has no record and
//    leaves the data empty;
//  - a parameter changed while uninitialized (after a restore, or after Uninitialize) is
//    in the next save and in a fresh unit that restores it, the session data with it.
//
//   ctest --test-dir build-shell -R au_session_data_proof --output-on-failure
#include "proof_au.h"
#include <atomic>
#include <chrono>
#include <pthread.h>
#include <thread>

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

std::atomic<int> notices{0}, offMain{0};
void onClassInfo(void*, AudioUnit, AudioUnitPropertyID id, AudioUnitScope, AudioUnitElement) {
    if (id != kAudioUnitProperty_ClassInfo) return;
    if (!pthread_main_np()) ++offMain;
    ++notices;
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

// One render of the proof tone at block `n`; true when every sample is the input times 0.5.
bool render(AudioUnit unit, ProofBuffers& buffers, long n) {
    if (proof_render(unit, buffers, kProofBlock, static_cast<double>(n) * kProofBlock) != noErr) return false;
    bool processed = true;
    for (UInt32 ch = 0; ch < 2; ++ch)
        for (long i = 0; i < static_cast<long>(kProofBlock); ++i)
            processed = processed && buffers.data[ch][static_cast<size_t>(i)] == 0.5f * proof_tone(n * kProofBlock + i);
    return processed;
}

// The class info as a host saves it, and its bytes (to look for the data in).
CFPropertyListRef save(AudioUnit unit) {
    CFPropertyListRef plist = nullptr;
    UInt32 size = sizeof(plist);
    CHECK(AudioUnitGetProperty(unit, kAudioUnitProperty_ClassInfo, kAudioUnitScope_Global, 0, &plist, &size) == noErr && plist);
    return plist;
}
OSStatus restore(AudioUnit unit, CFPropertyListRef plist) {
    return AudioUnitSetProperty(unit, kAudioUnitProperty_ClassInfo, kAudioUnitScope_Global, 0, &plist, sizeof(plist));
}
bool holds(CFPropertyListRef plist, const std::string& text) {
    CFDataRef bytes = CFPropertyListCreateData(nullptr, plist, kCFPropertyListBinaryFormat_v1_0, 0, nullptr);
    CHECK(bytes);
    const auto* begin = CFDataGetBytePtr(bytes);
    const auto* end = begin + CFDataGetLength(bytes);
    const bool found = std::search(begin, end, text.begin(), text.end()) != end;
    CFRelease(bytes);
    return found;
}
// The same class info for another component: the base class refuses it, the plugin's part would load.
CFPropertyListRef otherComponent(CFPropertyListRef plist) {
    CFMutableDictionaryRef copy = CFDictionaryCreateMutableCopy(nullptr, 0, static_cast<CFDictionaryRef>(plist));
    const SInt32 subtype = 'Othr';
    CFNumberRef number = CFNumberCreate(nullptr, kCFNumberSInt32Type, &subtype);
    CFDictionarySetValue(copy, CFSTR(kAUPresetSubtypeKey), number);
    CFRelease(number);
    return copy;
}
}

int main(int argc, char** argv) {
    CHECK(argc == 2);
    CHECK(pthread_main_np());
    AudioComponent component = proof_register_component(argv[1]);
    stubSet = reinterpret_cast<SetFn>(proof_bundle_symbol("op_stub_session_set"));
    stubGet = reinterpret_cast<GetFn>(proof_bundle_symbol("op_stub_session_get"));
    stubGeneration = reinterpret_cast<U64Fn>(proof_bundle_symbol("op_stub_session_generation"));
    stubFirstBlock = reinterpret_cast<U64Fn>(proof_bundle_symbol("op_stub_session_first_block"));
    stubEngines = reinterpret_cast<U32Fn>(proof_bundle_symbol("op_stub_session_engines"));
    CHECK(stubSet && stubGet && stubGeneration && stubFirstBlock && stubEngines);
    ProofBuffers buffers(2, kProofBlock);

    // A class info from before any session data: what every build before it wrote.
    CFPropertyListRef bare = nullptr;
    {
        AudioUnit c = proof_make_unit(component, 2);
        CHECK(AudioUnitInitialize(c) == noErr);
        CHECK(render(c, buffers, 0));
        bare = save(c);
        CHECK(!holds(bare, "OPSD"));
        CHECK(AudioUnitUninitialize(c) == noErr);
        CHECK(AudioComponentInstanceDispose(c) == noErr);
    }

    CFPropertyListRef kept = nullptr, other = nullptr;
    {
        AudioUnit a = proof_make_unit(component, 2);
        CHECK(AudioUnitAddPropertyListener(a, kAudioUnitProperty_ClassInfo, onClassInfo, nullptr) == noErr);
        // 1. The first engine has the (empty) data at its first render.
        CHECK(AudioUnitInitialize(a) == noErr);
        const uint32_t engines = stubEngines();
        CHECK(render(a, buffers, 0));
        CHECK(stubEngines() == engines + 1 && stubFirstBlock() == stubGeneration() && data().empty());
        // 2. New data: one ClassInfo notice, on the main thread.
        setData("alpha");
        CHECK(pump_until([] { return notices.load() == 1; }));
        pump_for(150);
        CHECK(notices.load() == 1 && offMain.load() == 0);
        // 3. Data set while uninitialized (a worker that kept the handle): the next engine has it at
        //    its first render, although the state kept for that engine was saved before it.
        CHECK(AudioUnitUninitialize(a) == noErr);
        setData("set while uninitialized");
        const uint64_t generation = stubGeneration();
        CHECK(AudioUnitInitialize(a) == noErr);
        CHECK(render(a, buffers, 1));
        CHECK(stubEngines() == engines + 2 && stubFirstBlock() == generation && stubGeneration() == generation);
        CHECK(data() == "set while uninitialized");
        CHECK(pump_until([] { return notices.load() == 2; }));
        // 4. Saves and restores with changing data beside a running render thread.
        std::atomic<bool> stop{false};
        std::atomic<long> played{0}, wrong{0};
        std::thread audio([&] {
            ProofBuffers own(2, kProofBlock);
            for (long n = 2; !stop.load(std::memory_order_acquire); ++n) {
                if (!render(a, own, n)) wrong.fetch_add(1);
                played.fetch_add(1, std::memory_order_release);
            }
        });
        while (played.load(std::memory_order_acquire) == 0) std::this_thread::yield();
        int rounds = 0;
        for (; rounds < 400 || played.load(std::memory_order_acquire) < 400; ++rounds) {
            const std::string text = "round " + std::to_string(rounds);
            setData(text);
            CFPropertyListRef state = save(a);
            const bool ok = holds(state, text) && restore(a, state) == noErr && data() == text;
            if (other) CFRelease(other);
            other = state;
            if (!ok) break;
        }
        stop.store(true, std::memory_order_release);
        audio.join();
        std::printf("AU session data: %d class info save and restore rounds beside %ld renders\n", rounds, played.load());
        CHECK(rounds >= 400 && wrong.load() == 0);
        // 5. Uninitialized: the class info carries the data held now.
        CHECK(AudioUnitUninitialize(a) == noErr);
        setData("kept while uninitialized");
        kept = save(a);
        CHECK(holds(kept, "OPSD") && holds(kept, "kept while uninitialized"));
        CHECK(AudioUnitRemovePropertyListenerWithUserData(a, kAudioUnitProperty_ClassInfo, onClassInfo, nullptr) == noErr);
        CHECK(AudioComponentInstanceDispose(a) == noErr);
    }

    {
        // 6. A new unit restores the class info before it is initialized: it has the data, and its
        //    first engine has it at its first render.
        AudioUnit b = proof_make_unit(component, 2);
        CHECK(restore(b, kept) == noErr);
        CHECK(data() == "kept while uninitialized");
        CHECK(AudioUnitInitialize(b) == noErr);
        CHECK(render(b, buffers, 0));
        CHECK(stubFirstBlock() == stubGeneration() && data() == "kept while uninitialized");
        // 7. Another component's class info, whose plugin part would load: refused, and the data
        //    stays, with an engine and without one.
        CFPropertyListRef refused = otherComponent(other);
        CHECK(holds(refused, "round"));
        CHECK(restore(b, refused) != noErr);
        CHECK(data() == "kept while uninitialized");
        CHECK(AudioUnitUninitialize(b) == noErr);
        CHECK(restore(b, refused) != noErr);
        CHECK(data() == "kept while uninitialized");
        CFRelease(refused);
        // 8. The class info from before any session data empties it.
        CHECK(restore(b, bare) == noErr);
        CHECK(data().empty());
        CHECK(AudioUnitInitialize(b) == noErr);
        CHECK(render(b, buffers, 1));
        CHECK(data().empty());
        CHECK(AudioUnitUninitialize(b) == noErr);
        CHECK(AudioComponentInstanceDispose(b) == noErr);
    }

    {
        // 9. Changed while uninitialized: restore, set Level (parameter 0), save. A fresh
        //    unit that restores the save has the new level and the session data; on a
        //    restore the saved blob wins over the base keys, so both must be in it.
        const auto level = [](AudioUnit unit) {
            AudioUnitParameterValue value = -1.0f;
            CHECK(AudioUnitGetParameter(unit, 0, kAudioUnitScope_Global, 0, &value) == noErr);
            return value;
        };
        const auto renders_at = [&buffers](AudioUnit unit, float gain) {
            if (proof_render(unit, buffers, kProofBlock, 0.0) != noErr) return false;
            bool ok = true;
            for (UInt32 ch = 0; ch < 2; ++ch)
                for (long i = 0; i < static_cast<long>(kProofBlock); ++i)
                    ok = ok && buffers.data[ch][static_cast<size_t>(i)] == gain * proof_tone(i);
            return ok;
        };
        AudioUnit c = proof_make_unit(component, 2);
        CHECK(restore(c, kept) == noErr);
        CHECK(level(c) == 0.5f);
        CHECK(AudioUnitSetParameter(c, 0, kAudioUnitScope_Global, 0, 0.25f, 0) == noErr);
        CFPropertyListRef changed = save(c);
        CHECK(holds(changed, "kept while uninitialized"));
        AudioUnit d = proof_make_unit(component, 2);
        CHECK(restore(d, changed) == noErr);
        CHECK(level(d) == 0.25f && data() == "kept while uninitialized");
        // Saving again before Initialize keeps the new level for the next unit.
        CFPropertyListRef again = save(d);
        AudioUnit e = proof_make_unit(component, 2);
        CHECK(restore(e, again) == noErr);
        CHECK(level(e) == 0.25f && data() == "kept while uninitialized");
        CHECK(AudioComponentInstanceDispose(e) == noErr);
        CFRelease(again);
        CFRelease(changed);
        CHECK(AudioComponentInstanceDispose(c) == noErr);
        // Initialize and render: the engine uses the new level. Then Uninitialize, change
        // again, save: a fresh unit has that level and the data.
        CHECK(AudioUnitInitialize(d) == noErr);
        CHECK(renders_at(d, 0.25f));
        CHECK(AudioUnitUninitialize(d) == noErr);
        CHECK(AudioUnitSetParameter(d, 0, kAudioUnitScope_Global, 0, 0.75f, 0) == noErr);
        CFPropertyListRef stopped = save(d);
        CHECK(holds(stopped, "kept while uninitialized"));
        AudioUnit f = proof_make_unit(component, 2);
        CHECK(restore(f, stopped) == noErr);
        CHECK(level(f) == 0.75f && data() == "kept while uninitialized");
        CHECK(AudioUnitInitialize(f) == noErr);
        CHECK(renders_at(f, 0.75f));
        CHECK(AudioUnitUninitialize(f) == noErr);
        CHECK(AudioComponentInstanceDispose(f) == noErr);
        CFRelease(stopped);
        CHECK(AudioComponentInstanceDispose(d) == noErr);
        std::puts("AU session data: a level changed while uninitialized, after a restore and after Uninitialize, reaches a fresh unit with the session data");
    }
    CFRelease(bare);
    CFRelease(kept);
    CFRelease(other);
    std::puts("AU session data proof: every engine has the data before its first render, ClassInfo notice on the main thread, no render lost to a save or restore, round trip, refused class info changes nothing, old class info: PASS");
    return 0;
}
