// SPDX-License-Identifier: MIT
// The several-buses proof (road map 1.2) through the Audio Unit shell, over the two examples
// with a bus list, a probe with a surround bus each way, and one plugin without a list:
//
//   Drum Outs (examples/aux_outputs): a stereo main output and two mono aux outputs. A note-on
//     for key 38 must click on output element 2, at its sample, and nowhere else, whatever the
//     order the host pulls the elements in, also when it leaves some out or asks twice.
//   Two Keys (examples/two_sidechains): two sidechain inputs. The plugin writes the peak of
//     the first on the left main channel and of the second on the right.
//   Probe (probe_shell.cpp with OP_PROBE_BUSES): a music effect with a 5.1 input and a 5.1
//     output, for what the examples have not: channel orders, bypass and MIDI output.
//   Any plugin without a list: one main bus each way.
//
// Every render counts the allocations and frees in the process. Not a DAW test, and nothing
// is installed.
//
//   AUBusesProof <Drum Outs.component> <Two Keys.component> <ProbeBuses.component> <a plugin without a list.component>
#include "proof_au.h"
#include "alloc_hook.h"
#include "probe.h"
#include <CoreMIDI/CoreMIDI.h>

namespace {
constexpr float kOld = 7.0f;  // what an output buffer holds before the call
constexpr UInt32 kMax = 512;
using Audio = std::vector<std::vector<float>>;

AudioStreamBasicDescription format(UInt32 channels, double rate = 48000.0, UInt32 bits = 32) {
    AudioStreamBasicDescription f{};
    f.mSampleRate = rate;
    f.mFormatID = kAudioFormatLinearPCM;
    f.mFormatFlags = static_cast<UInt32>(kAudioFormatFlagsNativeFloatPacked) | static_cast<UInt32>(kAudioFormatFlagIsNonInterleaved);
    f.mBytesPerPacket = f.mBytesPerFrame = bits / 8;
    f.mFramesPerPacket = 1;
    f.mChannelsPerFrame = channels;
    f.mBitsPerChannel = bits;
    return f;
}
OSStatus set_format(AudioUnit u, AudioUnitScope scope, AudioUnitElement element, const AudioStreamBasicDescription& f) {
    return AudioUnitSetProperty(u, kAudioUnitProperty_StreamFormat, scope, element, &f, sizeof(f));
}
AudioStreamBasicDescription get_format(AudioUnit u, AudioUnitScope scope, AudioUnitElement element) {
    AudioStreamBasicDescription f{};
    UInt32 size = sizeof(f);
    CHECK(AudioUnitGetProperty(u, kAudioUnitProperty_StreamFormat, scope, element, &f, &size) == noErr);
    return f;
}
UInt32 count(AudioUnit u, AudioUnitScope scope) {
    UInt32 n = 99, size = sizeof(n);
    CHECK(AudioUnitGetProperty(u, kAudioUnitProperty_ElementCount, scope, 0, &n, &size) == noErr);
    return n;
}
std::string name(AudioUnit u, AudioUnitScope scope, AudioUnitElement element) {
    CFStringRef text = nullptr;
    UInt32 size = sizeof(text);
    if (AudioUnitGetProperty(u, kAudioUnitProperty_ElementName, scope, element, &text, &size) != noErr || !text) return {};
    char buf[128] = {};
    CHECK(CFStringGetCString(text, buf, sizeof(buf), kCFStringEncodingUTF8));
    CFRelease(text);
    return buf;
}
OSStatus set_layout(AudioUnit u, AudioUnitScope scope, AudioUnitElement element, AudioChannelLayoutTag tag) {
    AudioChannelLayout layout{};
    layout.mChannelLayoutTag = tag;
    return AudioUnitSetProperty(u, kAudioUnitProperty_AudioChannelLayout, scope, element, &layout, sizeof(layout));
}
std::vector<AudioChannelLayoutTag> tags(AudioUnit u, AudioUnitScope scope, AudioUnitElement element) {
    UInt32 size = 0;
    CHECK(AudioUnitGetPropertyInfo(u, kAudioUnitProperty_SupportedChannelLayoutTags, scope, element, &size, nullptr) == noErr);
    std::vector<AudioChannelLayoutTag> list(size / sizeof(AudioChannelLayoutTag));
    CHECK(AudioUnitGetProperty(u, kAudioUnitProperty_SupportedChannelLayoutTags, scope, element, list.data(), &size) == noErr);
    return list;
}
// A width the list does not have is refused and changes nothing.
void refuses_width(AudioUnit u, AudioUnitScope scope, AudioUnitElement element, UInt32 channels) {
    const UInt32 before = get_format(u, scope, element).mChannelsPerFrame;
    CHECK(before != channels);
    CHECK(set_format(u, scope, element, format(channels)) == kAudioUnitErr_FormatNotSupported);
    CHECK(get_format(u, scope, element).mChannelsPerFrame == before);
}
void refuses_count(AudioUnit u, AudioUnitScope scope, UInt32 n) {
    const UInt32 before = count(u, scope);
    CHECK(AudioUnitSetProperty(u, kAudioUnitProperty_ElementCount, scope, 0, &n, sizeof(n)) != noErr);
    CHECK(count(u, scope) == before);
}

AudioUnit make(AudioComponent component) {
    AudioUnit u = nullptr;
    CHECK(AudioComponentInstanceNew(component, &u) == noErr && u);
    const UInt32 frames = kMax;
    CHECK(AudioUnitSetProperty(u, kAudioUnitProperty_MaximumFramesPerSlice, kAudioUnitScope_Global, 0, &frames, sizeof(frames)) == noErr);
    return u;
}
void finish(AudioUnit u) {
    CHECK(AudioUnitUninitialize(u) == noErr);
    CHECK(AudioComponentInstanceDispose(u) == noErr);
}

// One pull of one output element. The buffers start with old data; `own` lets the unit hand out
// its own buffers. Nothing in the process may allocate while the unit renders.
bool g_count = true;
OSStatus pull(AudioUnit u, AudioUnitElement element, UInt32 channels, UInt32 frames, double start, Audio& out, bool own = false) {
    out.assign(channels, std::vector<float>(frames, kOld));
    std::vector<uint8_t> raw(sizeof(AudioBufferList) + sizeof(AudioBuffer) * channels, 0);
    auto* list = reinterpret_cast<AudioBufferList*>(raw.data());
    list->mNumberBuffers = channels;
    for (UInt32 c = 0; c < channels; ++c) list->mBuffers[c] = {1, frames * static_cast<UInt32>(sizeof(float)), own ? nullptr : out[c].data()};
    AudioTimeStamp stamp{};
    stamp.mFlags = kAudioTimeStampSampleTimeValid;
    stamp.mSampleTime = start;
    AudioUnitRenderActionFlags flags = 0;
    const uint64_t before = op_alloc_count() + op_free_count();
    op_alloc_arm();
    const OSStatus status = AudioUnitRender(u, &flags, &stamp, element, frames, list);
    op_alloc_disarm();
    if (status == noErr && g_count) CHECK(op_alloc_count() + op_free_count() == before);
    if (own && status == noErr) {
        for (UInt32 c = 0; c < channels; ++c) {
            const auto* samples = static_cast<const float*>(list->mBuffers[c].mData);
            CHECK(samples);
            out[c].assign(samples, samples + frames);
        }
    }
    return status;
}
bool all(const std::vector<float>& channel, float value) {
    return std::all_of(channel.begin(), channel.end(), [value](float s) { return s == value; });
}
// Silent but for `value` at `frame`.
bool click(const std::vector<float>& channel, size_t frame, float value) {
    for (size_t i = 0; i < channel.size(); ++i)
        if (channel[i] != (i == frame ? value : 0.0f)) return false;
    return true;
}

void drum_outs(AudioComponent component) {
    AudioUnit u = make(component);
    CHECK(count(u, kAudioUnitScope_Input) == 0 && count(u, kAudioUnitScope_Output) == 3);
    CHECK(name(u, kAudioUnitScope_Output, 1) == "Kick" && name(u, kAudioUnitScope_Output, 2) == "Snare");
    const UInt32 widths[] = {2, 1, 1};
    for (UInt32 e = 0; e < 3; ++e) CHECK(get_format(u, kAudioUnitScope_Output, e).mChannelsPerFrame == widths[e]);
    CHECK(tags(u, kAudioUnitScope_Output, 1) == std::vector<AudioChannelLayoutTag>{kAudioChannelLayoutTag_Mono});
    refuses_width(u, kAudioUnitScope_Output, 1, 2);
    refuses_width(u, kAudioUnitScope_Output, 2, 6);
    refuses_count(u, kAudioUnitScope_Output, 4);
    refuses_count(u, kAudioUnitScope_Output, 1);
    refuses_count(u, kAudioUnitScope_Input, 1);
    CHECK(set_format(u, kAudioUnitScope_Output, 3, format(1)) == kAudioUnitErr_InvalidElement);
    CHECK(set_format(u, kAudioUnitScope_Output, 0, format(2, 48000.0, 64)) == kAudioUnitErr_FormatNotSupported);

    // The further elements follow the main output's rate; one set apart is refused.
    CHECK(set_format(u, kAudioUnitScope_Output, 0, format(2)) == noErr);
    CHECK(get_format(u, kAudioUnitScope_Output, 1).mSampleRate == 48000.0 && get_format(u, kAudioUnitScope_Output, 2).mSampleRate == 48000.0);
    CHECK(set_format(u, kAudioUnitScope_Output, 2, format(1, 44100.0)) == noErr);
    CHECK(AudioUnitInitialize(u) == kAudioUnitErr_FormatNotSupported);
    CHECK(set_format(u, kAudioUnitScope_Output, 2, format(1)) == noErr);
    CHECK(AudioUnitInitialize(u) == noErr);
    std::puts("AU buses: Drum Outs has output elements main (stereo), Kick and Snare (mono); another width, count, element or rate is refused");

    double at = 0.0;
    Audio out;
    auto note = [u](UInt32 key, UInt32 offset) { CHECK(MusicDeviceMIDIEvent(u, 0x90, key, 127, offset) == noErr); };
    // A main click (key 60) at sample 3 splits the block; the Snare click (key 38) is at 5. The
    // elements in every order, some left out, some twice, at several block sizes.
    const std::vector<std::vector<UInt32>> orders = {{0, 1, 2}, {2, 1, 0}, {1, 2, 0}, {2, 0, 1}, {1}, {2}, {0}, {2, 2, 0}, {0, 2, 1, 2, 0, 1}};
    int cycles = 0;
    for (const UInt32 frames : {64u, 17u, 512u, 6u, 333u}) {
        for (const auto& order : orders) {
            for (const bool own : {false, true}) {
                note(60, 3);
                note(38, 5);
                for (const UInt32 e : order) {
                    CHECK(pull(u, e, widths[e], frames, at, out, own) == noErr);
                    if (e == 0) CHECK(click(out[0], 3, 1.0f) && click(out[1], 3, 1.0f));
                    if (e == 1) CHECK(all(out[0], 0.0f));
                    if (e == 2) CHECK(click(out[0], 5, 1.0f));
                }
                at += frames;
                ++cycles;
            }
        }
    }
    std::printf("AU buses: a Snare click is on output element 2 alone, at its sample, in %d cycles of 9 pull orders and 5 block sizes; 0 allocations\n", cycles);

    // A cycle without a note is silent, not the cycle before; a click nobody pulled is gone.
    note(38, 5);
    CHECK(pull(u, 1, 1, 64, at, out) == noErr && all(out[0], 0.0f));
    at += 64;
    for (UInt32 e = 0; e < 3; ++e) CHECK(pull(u, e, widths[e], 64, at, out) == noErr && all(out[0], 0.0f));
    at += 64;
    // A note between two pulls of one cycle belongs to the next.
    CHECK(pull(u, 0, 2, 64, at, out) == noErr);
    note(38, 5);
    CHECK(pull(u, 2, 1, 64, at, out) == noErr && all(out[0], 0.0f));
    at += 64;
    // Fewer frames than the cycle has is its start; more is refused and writes nothing.
    CHECK(pull(u, 0, 2, 64, at, out) == noErr);
    CHECK(pull(u, 2, 1, 16, at, out) == noErr && click(out[0], 5, 1.0f));
    CHECK(pull(u, 2, 1, 65, at, out) == kAudioUnitErr_TooManyFramesToProcess && all(out[0], kOld));
    CHECK(pull(u, 2, 1, 64, at, out) == noErr && click(out[0], 5, 1.0f));
    at += 64;
    // An element that is not listed.
    CHECK(pull(u, 3, 1, 64, at, out) != noErr && all(out[0], kOld));
    // After a reset the same time stamp is a new cycle.
    CHECK(pull(u, 0, 2, 64, at, out) == noErr);
    CHECK(AudioUnitReset(u, kAudioUnitScope_Global, 0) == noErr);
    note(38, 7);
    CHECK(pull(u, 2, 1, 64, at, out) == noErr && click(out[0], 7, 1.0f));
    at += 64;
    // Level, saved and restored: the state calls work with a list.
    CHECK(AudioUnitSetParameter(u, 0, kAudioUnitScope_Global, 0, 0.5f, 0) == noErr);
    CFPropertyListRef saved = nullptr;
    UInt32 size = sizeof(saved);
    CHECK(AudioUnitGetProperty(u, kAudioUnitProperty_ClassInfo, kAudioUnitScope_Global, 0, &saved, &size) == noErr && saved);
    CHECK(AudioUnitSetParameter(u, 0, kAudioUnitScope_Global, 0, 1.0f, 0) == noErr);
    CHECK(AudioUnitSetProperty(u, kAudioUnitProperty_ClassInfo, kAudioUnitScope_Global, 0, &saved, sizeof(saved)) == noErr);
    CFRelease(saved);
    note(38, 5);
    CHECK(pull(u, 2, 1, 64, at, out) == noErr && click(out[0], 5, 0.5f));
    finish(u);
    std::puts("AU buses: unpulled audio is dropped, a short pull gets the start, a long one and element 3 are refused, a reset starts a new cycle, the state restores");
}

/// A constant per channel; a source that fails when `fail` is set.
struct Source {
    std::vector<float> values;
    bool fail = false;
};
OSStatus source_proc(void* ref, AudioUnitRenderActionFlags*, const AudioTimeStamp*, UInt32, UInt32 frames, AudioBufferList* data) {
    const auto* s = static_cast<const Source*>(ref);
    for (UInt32 c = 0; c < data->mNumberBuffers; ++c) {
        auto* samples = static_cast<float*>(data->mBuffers[c].mData);
        if (!samples) return kAudio_ParamError;
        std::fill(samples, samples + frames, c < s->values.size() ? s->values[c] : 0.0f);
    }
    return s->fail ? static_cast<OSStatus>(kAudioUnitErr_NoConnection) : static_cast<OSStatus>(noErr);
}
void set_source(AudioUnit u, AudioUnitElement element, Source* s) {
    const AURenderCallbackStruct callback{s ? source_proc : nullptr, s};
    CHECK(AudioUnitSetProperty(u, kAudioUnitProperty_SetRenderCallback, kAudioUnitScope_Input, element, &callback, sizeof(callback)) == noErr);
}

void two_keys(AudioComponent component, AudioComponent drums) {
    AudioUnit u = make(component);
    CHECK(count(u, kAudioUnitScope_Input) == 3 && count(u, kAudioUnitScope_Output) == 1);
    CHECK(name(u, kAudioUnitScope_Input, 1) == "Key A" && name(u, kAudioUnitScope_Input, 2) == "Key B");
    CHECK(get_format(u, kAudioUnitScope_Input, 1).mChannelsPerFrame == 2 && get_format(u, kAudioUnitScope_Input, 2).mChannelsPerFrame == 1);
    CHECK(tags(u, kAudioUnitScope_Input, 1) == std::vector<AudioChannelLayoutTag>{kAudioChannelLayoutTag_Stereo});
    refuses_width(u, kAudioUnitScope_Input, 1, 1);
    refuses_width(u, kAudioUnitScope_Input, 2, 2);
    refuses_count(u, kAudioUnitScope_Input, 4);
    refuses_count(u, kAudioUnitScope_Input, 2);
    CHECK(set_format(u, kAudioUnitScope_Input, 0, format(2)) == noErr);
    CHECK(set_format(u, kAudioUnitScope_Output, 0, format(2)) == noErr);
    CHECK(get_format(u, kAudioUnitScope_Input, 2).mSampleRate == 48000.0);
    Source main{{0.3f, 0.4f}}, keyA{{0.0f, 0.5f}}, keyB{{0.25f}};  // Key A on its second channel only
    set_source(u, 0, &main);
    CHECK(AudioUnitInitialize(u) == noErr);
    double at = 0.0;
    Audio out;
    auto meters = [&](float a, float b) {
        for (const UInt32 frames : {64u, 512u, 7u}) {
            CHECK(pull(u, 0, 2, frames, at, out) == noErr);
            CHECK(all(out[0], a) && all(out[1], b));
            at += frames;
        }
    };
    meters(0.0f, 0.0f);  // neither has a source
    set_source(u, 1, &keyA);
    set_source(u, 2, &keyB);
    meters(0.5f, 0.25f);
    keyA.values = {0.0f, 0.25f};
    keyB.values = {0.5f};
    meters(0.25f, 0.5f);
    set_source(u, 2, nullptr);  // silence, not the last block
    meters(0.25f, 0.0f);
    set_source(u, 1, nullptr);
    set_source(u, 2, &keyB);    // Key B keeps its place
    meters(0.0f, 0.5f);
    keyB.fail = true;
    meters(0.0f, 0.0f);
    keyB.fail = false;
    // Bypass: the main output is the main input once the 10 ms fade is over.
    proof_set_bypass(u, true);
    for (int i = 0; i < 2; ++i, at += kMax) CHECK(pull(u, 0, 2, kMax, at, out) == noErr);
    CHECK(all(out[0], 0.3f) && all(out[1], 0.4f));
    finish(u);
    std::puts("AU buses: Two Keys meters Key A and Key B apart; one without a source, or whose source fails, is silent; bypass gives the main input");

    // One unit's further output is another's further input: only element 2 of Drum Outs is pulled.
    AudioUnit d = make(drums);
    CHECK(set_format(d, kAudioUnitScope_Output, 0, format(2)) == noErr);
    CHECK(AudioUnitInitialize(d) == noErr);
    u = make(component);
    CHECK(set_format(u, kAudioUnitScope_Input, 0, format(2)) == noErr);
    CHECK(set_format(u, kAudioUnitScope_Output, 0, format(2)) == noErr);
    set_source(u, 0, &main);
    const AudioUnitConnection wrong{d, 0, 2}, snare{d, 2, 2};
    CHECK(AudioUnitSetProperty(u, kAudioUnitProperty_MakeConnection, kAudioUnitScope_Input, 2, &wrong, sizeof(wrong)) != noErr);  // stereo into Key B
    CHECK(AudioUnitSetProperty(u, kAudioUnitProperty_MakeConnection, kAudioUnitScope_Input, 2, &snare, sizeof(snare)) == noErr);
    CHECK(AudioUnitInitialize(u) == noErr);
    CHECK(MusicDeviceMIDIEvent(d, 0x90, 38, 127, 5) == noErr);
    at = 0.0;
    CHECK(pull(u, 0, 2, 64, at, out) == noErr && all(out[0], 0.0f) && all(out[1], 1.0f));
    CHECK(pull(u, 0, 2, 64, at + 64, out) == noErr && all(out[1], 0.0f));
    finish(u);
    finish(d);
    std::puts("AU buses: the Snare element connected to Key B arrives there alone");
}

int g_midi = 0;
OSStatus midi_proc(void*, const AudioTimeStamp*, UInt32, const MIDIPacketList* list) {
    g_midi += static_cast<int>(list->numPackets);
    return noErr;
}

void surround(AudioComponent component) {
    auto report = reinterpret_cast<const ProbeReport* (*)()>(proof_bundle_symbol("op_probe_report"));
    auto odd = reinterpret_cast<void (*)(uint32_t)>(proof_bundle_symbol("op_probe_odd_bus"));
    CHECK(report && odd);
    odd(1);
    AudioUnit u = make(component);
    CHECK(AudioUnitInitialize(u) == kAudioUnitErr_FailedInitialization);
    CHECK(AudioComponentInstanceDispose(u) == noErr);
    odd(0);
    std::puts("AU buses: a speaker set without a channel layout tag is refused at Initialize");

    u = make(component);
    CHECK(count(u, kAudioUnitScope_Input) == 2 && count(u, kAudioUnitScope_Output) == 2);
    CHECK(name(u, kAudioUnitScope_Input, 1) == "Key" && name(u, kAudioUnitScope_Output, 1) == "Stems");
    CHECK(set_format(u, kAudioUnitScope_Input, 0, format(2)) == noErr);
    CHECK(set_format(u, kAudioUnitScope_Output, 0, format(2)) == noErr);
    // The library claims doubles; with a bus list the unit does not offer them.
    CHECK(set_format(u, kAudioUnitScope_Output, 0, format(2, 48000.0, 64)) == kAudioUnitErr_FormatNotSupported);
    // Two different orders of the host: the key as C L R Ls Rs LFE, the stems as L C R Ls Rs LFE.
    CHECK(tags(u, kAudioUnitScope_Input, 1).front() == kAudioChannelLayoutTag_MPEG_5_1_A);
    CHECK(set_layout(u, kAudioUnitScope_Input, 1, kAudioChannelLayoutTag_Stereo) != noErr);
    CHECK(set_layout(u, kAudioUnitScope_Input, 1, kAudioChannelLayoutTag_MPEG_5_1_D) == noErr);
    CHECK(set_layout(u, kAudioUnitScope_Output, 1, kAudioChannelLayoutTag_MPEG_5_1_C) == noErr);
    const int keyRoles[] = {2, 0, 1, 4, 5, 3}, stemRoles[] = {0, 2, 1, 4, 5, 3};
    Source main{{0.5f, 0.25f}}, key;
    for (int role : keyRoles) key.values.push_back(static_cast<float>(role + 1));
    set_source(u, 0, &main);
    set_source(u, 1, &key);
    const AUMIDIOutputCallbackStruct midi{midi_proc, nullptr};
    CHECK(AudioUnitSetProperty(u, kAudioUnitProperty_MIDIOutputCallback, kAudioUnitScope_Global, 0, &midi, sizeof(midi)) == noErr);
    CHECK(AudioUnitInitialize(u) == noErr);
    Float64 latency = 0.0;
    UInt32 size = sizeof(latency);
    CHECK(AudioUnitGetProperty(u, kAudioUnitProperty_Latency, kAudioUnitScope_Global, 0, &latency, &size) == noErr && latency == 8.0 / 48000.0);

    double at = 0.0;
    Audio mainOut, stems;
    auto stemsAre = [&](bool keyed) {
        for (int j = 0; j < 6; ++j) {
            const int r = stemRoles[j];
            CHECK(all(stems[static_cast<size_t>(j)], 0.01f * static_cast<float>(r + 1) + (keyed ? static_cast<float>(r + 1) : 0.0f)));
        }
    };
    // The stand-in's thread_local event list is allocated at its first block on a thread.
    g_count = false;
    CHECK(pull(u, 0, 2, 64, at, mainOut) == noErr);
    g_count = true;
    at += 64;
    const uint32_t blocks = report()->blocks;
    for (const bool stemsFirst : {true, false}) {
        CHECK(MusicDeviceMIDIEvent(u, 0xB0, 1, 64, 5) == noErr);  // echoed to the MIDI output
        if (stemsFirst) CHECK(pull(u, 1, 6, 64, at, stems) == noErr);
        CHECK(pull(u, 0, 2, 64, at, mainOut) == noErr);
        if (!stemsFirst) CHECK(pull(u, 1, 6, 64, at, stems) == noErr);
        CHECK(all(mainOut[0], 0.5f) && all(mainOut[1], 0.25f));
        stemsAre(true);
        at += 64;
    }
    CHECK(report()->blocks == blocks + 2 && g_midi == 2);
    set_source(u, 1, nullptr);
    CHECK(pull(u, 1, 6, 64, at, stems) == noErr);
    stemsAre(false);
    at += 64;
    std::puts("AU buses: a 5.1 input and output reach the right speakers in the host's two orders; one block and one MIDI event per cycle of two pulls");

    // Bypassed: the further output is silent at once; the main one fades to the delayed input.
    set_source(u, 1, &key);
    CHECK(AudioUnitSetParameter(u, 0, kAudioUnitScope_Global, 0, 2.0f, 0) == noErr);
    CHECK(pull(u, 0, 2, kMax, at, mainOut) == noErr && all(mainOut[0], 1.0f));
    at += kMax;
    proof_set_bypass(u, true);
    CHECK(pull(u, 1, 6, kMax, at, stems) == noErr);
    for (const auto& channel : stems) CHECK(all(channel, 0.0f));
    CHECK(pull(u, 0, 2, kMax, at, mainOut) == noErr && mainOut[0][0] > 0.9f && mainOut[0][kMax - 1] == 0.5f);
    at += kMax;
    proof_set_bypass(u, false);
    CHECK(pull(u, 1, 6, kMax, at, stems) == noErr);
    stemsAre(true);
    at += kMax;

    // A main input that fails refuses the cycle for every element, and the next one is whole.
    main.fail = true;
    CHECK(pull(u, 1, 6, 64, at, stems) != noErr);
    CHECK(pull(u, 0, 2, 64, at, mainOut) != noErr);
    main.fail = false;
    at += 64;
    CHECK(pull(u, 1, 6, 64, at, stems) == noErr);
    stemsAre(true);
    finish(u);
    std::puts("AU buses: bypass fades the main output to dry and silences the further one; a failed cycle fails for every element");
}

void plain(AudioComponent component) {
    AudioUnit u = make(component);
    CHECK(count(u, kAudioUnitScope_Input) == 1 && count(u, kAudioUnitScope_Output) == 1);
    CHECK(get_format(u, kAudioUnitScope_Input, 0).mChannelsPerFrame == 2 && get_format(u, kAudioUnitScope_Output, 0).mChannelsPerFrame == 2);
    refuses_count(u, kAudioUnitScope_Output, 2);
    refuses_count(u, kAudioUnitScope_Input, 2);
    CHECK(AudioComponentInstanceDispose(u) == noErr);
    std::puts("AU buses: a plugin without a list is one stereo bus each way");
}
}  // namespace

int main(int argc, char** argv) {
    CHECK(argc == 5);
    {
        // The counter must see an allocation made by another image, or a count of zero proves nothing.
        const uint64_t before = op_alloc_count();
        op_alloc_arm();
        CFDataRef probe = CFDataCreateMutable(nullptr, 4096);
        op_alloc_disarm();
        CFRelease(probe);
        CHECK(op_alloc_count() > before);
    }
    const AudioComponent drums = proof_register_component(argv[1]);
    drum_outs(drums);
    two_keys(proof_register_component(argv[2]), drums);
    surround(proof_register_component(argv[3]));
    plain(proof_register_component(argv[4]));
    std::puts("AU buses proof: PASS");
    return 0;
}
