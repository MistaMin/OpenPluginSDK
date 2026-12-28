// SPDX-License-Identifier: MIT
// A previous plugin's state through the Audio Unit shell (ABI 10), over examples/foreign_state:
// Ported Echo, the worked port of docs/porting/juce.md, which lists every foreign state kind. The
// old dictionary is a ClassInfo without the shell's "OpenPluginState" key and with the old
// plugin's state (include/foreign_fixture.h) as data under "jucePluginState".
//
// Proved, on a unit that is initialized and on one that is not yet:
//  - the old dictionary sets the mapped parameters (time 250 ms from the old 0.25 s, feedback
//    60 %, mix 45 %), the next render is mixed with the loaded value, and the ClassInfo saved
//    afterwards is the shell's own and brings a new unit to the same values;
//  - the values stay over Uninitialize and Initialize;
//  - a damaged old state (every cut, a wrong number, a missing or unknown PARAM, another
//    plugin's document, noise, empty data, a key of another type) changes no parameter and not
//    the next saved state; the dictionary's base keys are then restored as for any old preset,
//    which is why they hold the unit's own values here, and the case with other base values is
//    shown apart;
//  - the plugin's values win over the base keys, and an old state the plugin takes is a success
//    also when the base class refuses the dictionary (another subtype);
//  - the shell's own state still loads, and a damaged one is refused, not taken for an old state;
//  - bypass, which an old state does not carry, stays as it was.
//
//   ctest --test-dir build-shell -R au_foreign_state_proof --output-on-failure
#include "foreign_fixture.h"
#include "proof_au.h"
#undef CHECK
#define CHECK(cond) do { if (!(cond)) { std::fprintf(stderr, "AU foreign state proof failed line %d: %s (%s)\n", __LINE__, #cond, gWhat.c_str()); std::exit(1); } } while (0)

using namespace foreign_fixture;

namespace {
std::string gWhat = "start";
AudioComponent gComponent = nullptr;

struct Unit {
    AudioUnit unit = proof_make_unit(gComponent, 2);
    AudioUnitParameterID ids[3] = {};
    bool initialized = false;
    bool touched = false;  // initialized or restored once: from then on a save has the shell's key
    int block = 0;
    Unit() {
        UInt32 size = sizeof ids;
        CHECK(AudioUnitGetProperty(unit, kAudioUnitProperty_ParameterList, kAudioUnitScope_Global, 0, ids, &size) == noErr && size == sizeof ids);
    }
    Unit(const Unit&) = delete;
    ~Unit() { AudioComponentInstanceDispose(unit); }
    void initialize() {
        CHECK(AudioUnitInitialize(unit) == noErr);
        initialized = touched = true;
        block = 0;
    }
    void uninitialize() {
        CHECK(AudioUnitUninitialize(unit) == noErr);
        initialized = false;
    }
    Values values() {
        AudioUnitParameterValue v[3];
        for (int i = 0; i < 3; ++i) CHECK(AudioUnitGetParameter(unit, ids[i], kAudioUnitScope_Global, 0, &v[i]) == noErr);
        return {v[0], v[1], v[2]};
    }
    void set(const Values& v) {
        const double plain[3] = {v.time, v.feedback, v.mix};
        for (int i = 0; i < 3; ++i) CHECK(AudioUnitSetParameter(unit, ids[i], kAudioUnitScope_Global, 0, static_cast<float>(plain[i]), 0) == noErr);
    }
    CFDictionaryRef classInfo() {
        CFPropertyListRef saved = nullptr;
        UInt32 size = sizeof saved;
        CHECK(AudioUnitGetProperty(unit, kAudioUnitProperty_ClassInfo, kAudioUnitScope_Global, 0, &saved, &size) == noErr && saved);
        return static_cast<CFDictionaryRef>(saved);
    }
    OSStatus restore(CFPropertyListRef plist) {
        touched = true;
        return AudioUnitSetProperty(unit, kAudioUnitProperty_ClassInfo, kAudioUnitScope_Global, 0, &plist, sizeof plist);
    }
    // The shell's own state of this unit, as bytes that compare.
    Bytes saved() {
        CFDictionaryRef info = classInfo();
        auto data = static_cast<CFDataRef>(CFDictionaryGetValue(info, CFSTR("OpenPluginState")));
        CHECK(data && CFGetTypeID(data) == CFDataGetTypeID());
        Bytes out(CFDataGetBytePtr(data), CFDataGetBytePtr(data) + CFDataGetLength(data));
        CFRelease(info);
        return out;
    }
    void skip(int blocks) {
        proof_render_run(unit, 2, block, blocks);
        block += blocks;
    }
    // One render of the proof tone: the echo's delay is 250 ms or more and its line is empty, so
    // the output is the tone at (100 - mix) percent, or the tone itself when bypassed.
    void expectRender(double gain) {
        CHECK(initialized);
        const auto out = proof_render_run(unit, 2, block, 1);
        for (UInt32 ch = 0; ch < 2; ++ch)
            for (size_t n = 0; n < out[ch].size(); ++n) CHECK(std::fabs(out[ch][n] - proof_tone(static_cast<long>(block) * kProofBlock + static_cast<long>(n)) * gain) < 1e-5);
        ++block;
    }
};

bool same(const Values& a, const Values& b) {
    return std::fabs(a.time - b.time) < 1e-3 && std::fabs(a.feedback - b.feedback) < 1e-3 && std::fabs(a.mix - b.mix) < 1e-3;
}

// The dictionary the old plugin saved, with `base`'s values under the base keys: no key of the
// shell, and the old state as data under the old plugin's key (or `value`, when given).
CFMutableDictionaryRef oldDictionary(Unit& base, const Bytes& state, CFTypeRef value = nullptr) {
    CFDictionaryRef info = base.classInfo();
    CFMutableDictionaryRef out = CFDictionaryCreateMutableCopy(nullptr, 0, info);
    CFRelease(info);
    CFDictionaryRemoveValue(out, CFSTR("OpenPluginState"));
    CFDataRef data = CFDataCreate(nullptr, state.data(), static_cast<CFIndex>(state.size()));
    CFDictionarySetValue(out, CFSTR("jucePluginState"), value ? value : data);
    CFRelease(data);
    return out;
}
OSStatus restoreOld(Unit& x, Unit& base, const Bytes& state, CFTypeRef value = nullptr) {
    CFMutableDictionaryRef dict = oldDictionary(base, state, value);
    const OSStatus status = x.restore(dict);
    CFRelease(dict);
    return status;
}

// The unit holds `expected`: its parameters; its saved ClassInfo, which is the shell's own, brings
// a new unit to them; and, when initialized, the next render is mixed with them.
void expect(Unit& x, const Values& expected, bool bypassed = false) {
    CHECK(same(x.values(), expected));
    CFDictionaryRef info = x.classInfo();
    CHECK(!CFDictionaryContainsKey(info, CFSTR("jucePluginState")));
    CHECK(CFDictionaryContainsKey(info, CFSTR("OpenPluginState")) || !x.touched);
    {
        Unit fresh;
        fresh.initialize();
        CHECK(fresh.restore(info) == noErr);
        CHECK(same(fresh.values(), expected));
        fresh.expectRender(1.0 - expected.mix / 100.0);
    }
    CFRelease(info);
    if (x.initialized) x.expectRender(bypassed ? 1.0 : 1.0 - expected.mix / 100.0);
}

void run(bool initialized) {
    gWhat = initialized ? "initialized" : "not initialized yet";
    Unit defaults;  // never changed: the base keys of its ClassInfo hold the defaults
    Unit a;
    if (initialized) a.initialize();
    expect(a, kDefaults);
    // 1. A project of the old plugin opens. The base keys say the defaults; the plugin's values win.
    CHECK(restoreOld(a, defaults, old()) == noErr);
    expect(a, kLoaded);
    // 2. Damaged old states, from values that are neither the defaults nor the ones a damaged
    //    state would set if it were taken. The base keys hold the unit's own values, as a host's
    //    copy of this state would.
    CHECK(restoreOld(a, defaults, old(kOtherXml)) == noErr);
    expect(a, kOther);
    const Bytes before = a.saved();
    for (const auto& [what, bytes] : bad()) {
        gWhat = what;
        CHECK(restoreOld(a, a, bytes) == noErr);
        CHECK(same(a.values(), kOther));
        CHECK(a.saved() == before);
    }
    gWhat = "empty data, and a key of another type";
    CHECK(restoreOld(a, a, {}) == noErr);
    CHECK(restoreOld(a, a, {}, CFSTR("text")) == noErr);
    CHECK(a.saved() == before);
    expect(a, kOther);
    //    With other base values the dictionary is an old preset to the shell, which restores the
    //    base keys when the plugin does not take the state (docs/SHELL.md): the parameters follow
    //    them, and the damaged state itself still sets nothing.
    gWhat = "a damaged old state beside other base values";
    {
        Unit b;
        if (initialized) b.initialize();
        CHECK(restoreOld(b, defaults, old()) == noErr);
        Unit other;
        other.set({700.0, 5.0, 10.0});
        CHECK(restoreOld(b, other, bad().back().second) == noErr);
        CHECK(same(b.values(), {700.0, 5.0, 10.0}));
        if (!initialized) b.initialize();
        expect(b, {700.0, 5.0, 10.0});
    }
    gWhat = "the legal cut";
    CHECK(restoreOld(a, defaults, withBytesAfter(kOtherXml)) == noErr);
    expect(a, kOther);
    CHECK(restoreOld(a, defaults, withoutLastByte()) == noErr);
    expect(a, kLoaded);
    // 3. The values stay over Uninitialize and Initialize.
    gWhat = "initialization";
    if (initialized) a.uninitialize();
    expect(a, kLoaded);
    a.initialize();
    expect(a, kLoaded);
    a.uninitialize();
    a.initialize();
    expect(a, kLoaded);
    // 4. A dictionary the base class refuses (another subtype): the plugin takes the old state
    //    and the host is told so; with a damaged state it is an error and nothing changes.
    gWhat = "another subtype";
    {
        const SInt32 subtype = 'Oth2';
        CFNumberRef number = CFNumberCreate(nullptr, kCFNumberSInt32Type, &subtype);
        CFMutableDictionaryRef dict = oldDictionary(defaults, old(kOtherXml));
        CFDictionarySetValue(dict, CFSTR(kAUPresetSubtypeKey), number);
        Unit b;
        if (initialized) b.initialize();
        CHECK(restoreOld(b, defaults, old()) == noErr);
        CHECK(b.restore(dict) == noErr);
        expect(b, kOther);
        CFRelease(dict);
        dict = oldDictionary(defaults, bad().back().second);
        CFDictionarySetValue(dict, CFSTR(kAUPresetSubtypeKey), number);
        const Bytes held = b.saved();
        CHECK(b.restore(dict) != noErr);
        CHECK(b.saved() == held);
        expect(b, kOther);
        CFRelease(dict);
        CFRelease(number);
    }
    // 5. The shell's own state still loads; damaged, it is refused whole, also beside a good old
    //    state, which is not looked at when the shell's key is there.
    gWhat = "the shell's own state";
    {
        Unit b;
        if (initialized) b.initialize();
        CHECK(restoreOld(b, defaults, old(kOtherXml)) == noErr);
        CFDictionaryRef own = a.classInfo();
        Bytes blob = a.saved();
        blob.resize(blob.size() / 2);
        CFMutableDictionaryRef damaged = oldDictionary(a, old());
        CFDataRef data = CFDataCreate(nullptr, blob.data(), static_cast<CFIndex>(blob.size()));
        CFDictionarySetValue(damaged, CFSTR("OpenPluginState"), data);
        CFRelease(data);
        CHECK(b.restore(damaged) == kAudioUnitErr_InvalidPropertyValue);
        expect(b, kOther);
        CHECK(b.restore(own) == noErr);
        expect(b, kLoaded);
        CFRelease(damaged);
        CFRelease(own);
    }
    // 6. Bypass is not in an old state: it stays as the host set it.
    gWhat = "bypass";
    proof_set_bypass(a.unit, true);
    a.skip(4);  // the switch crossfades
    CHECK(restoreOld(a, defaults, old(kOtherXml)) == noErr);
    expect(a, kOther, true);
    proof_set_bypass(a.unit, false);
    a.skip(4);
    expect(a, kOther);
}
}

int main(int argc, char** argv) {
    CHECK(argc == 2);
    gComponent = proof_register_component(argv[1]);
    run(false);
    run(true);
    std::printf("AU foreign state proof: the old dictionary sets the parameters, the next render and the next save; %zu damaged states set nothing; own state, another subtype, bypass and initialization: PASS\n", bad().size() + 2);
    return 0;
}
