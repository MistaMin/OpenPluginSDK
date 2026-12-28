// SPDX-License-Identifier: MIT
// 64-bit audio through the Audio Unit shell, over latency_shell.cpp built with OP_STUB_F64 (a
// stand-in that takes doubles, scales them by its gain and reports 37 samples of latency).
// The input holds samples that float cannot hold (1 + 2^-40 plus the sample index), so any
// float on the way changes the bits: processed and fully bypassed (the input 37 samples
// earlier). The default format stays Float32, a Float32 initialization of the same unit
// still renders, mixed widths do not initialize, and the SDK example (argv[2], no opt-in)
// refuses a Float64 format.
//
//   ctest --test-dir build-shell -R au_f64_proof --output-on-failure
#include "proof_au.h"

namespace {
constexpr long kLatency = 37;
// Not exact in float: it rounds to 1.0 there.
const double kX = 1.0 + 1.0 / 1099511627776.0;
double inputAt(long t) { return t < 0 ? 0.0 : kX + static_cast<double>(t); }
bool same(double a, double b) { return std::memcmp(&a, &b, sizeof(double)) == 0; }
bool gWide = true;

double sideAt(long t) { return kX * 3.0 + static_cast<double>(t); }
// The sidechain's source (element 1).
OSStatus feedSide(void*, AudioUnitRenderActionFlags*, const AudioTimeStamp* time, UInt32, UInt32 frames, AudioBufferList* data) {
    const long start = static_cast<long>(time->mSampleTime);
    for (UInt32 channel = 0; channel < data->mNumberBuffers; ++channel) {
        if (!data->mBuffers[channel].mData) return kAudio_ParamError;
        auto* samples = static_cast<double*>(data->mBuffers[channel].mData);
        for (UInt32 i = 0; i < frames; ++i) samples[i] = sideAt(start + i);
    }
    return noErr;
}
OSStatus feed(void*, AudioUnitRenderActionFlags*, const AudioTimeStamp* time, UInt32, UInt32 frames, AudioBufferList* data) {
    const long start = static_cast<long>(time->mSampleTime);
    for (UInt32 channel = 0; channel < data->mNumberBuffers; ++channel) {
        if (!data->mBuffers[channel].mData) return kAudio_ParamError;
        if (gWide) {
            auto* samples = static_cast<double*>(data->mBuffers[channel].mData);
            for (UInt32 i = 0; i < frames; ++i) samples[i] = inputAt(start + i);
        } else {
            auto* samples = static_cast<float*>(data->mBuffers[channel].mData);
            for (UInt32 i = 0; i < frames; ++i) samples[i] = 0.25f;
        }
    }
    return noErr;
}
AudioStreamBasicDescription formatOf(bool wide) {
    AudioStreamBasicDescription format{};
    format.mSampleRate = 48000;
    format.mFormatID = kAudioFormatLinearPCM;
    format.mFormatFlags = static_cast<UInt32>(kAudioFormatFlagsNativeFloatPacked) | static_cast<UInt32>(kAudioFormatFlagIsNonInterleaved);
    format.mBytesPerPacket = format.mBytesPerFrame = wide ? sizeof(double) : sizeof(float);
    format.mFramesPerPacket = 1;
    format.mChannelsPerFrame = 2;
    format.mBitsPerChannel = wide ? 64 : 32;
    return format;
}
OSStatus setFormat(AudioUnit unit, AudioUnitScope scope, bool wide) {
    const AudioStreamBasicDescription format = formatOf(wide);
    return AudioUnitSetProperty(unit, kAudioUnitProperty_StreamFormat, scope, 0, &format, sizeof(format));
}
// One stereo render of `frames` frames from sample `start`, into `left` (the right channel must match it).
template <typename T> void render(AudioUnit unit, long start, UInt32 frames, std::vector<T>& left, std::vector<T>* rightOut = nullptr) {
    std::vector<T> right(frames, T(9));
    left.assign(frames, T(9));
    struct { UInt32 count; AudioBuffer buffer[2]; } list{2, {{1, frames * static_cast<UInt32>(sizeof(T)), left.data()}, {1, frames * static_cast<UInt32>(sizeof(T)), right.data()}}};
    AudioTimeStamp stamp{};
    stamp.mFlags = kAudioTimeStampSampleTimeValid;
    stamp.mSampleTime = static_cast<Float64>(start);
    AudioUnitRenderActionFlags flags = 0;
    CHECK(AudioUnitRender(unit, &flags, &stamp, 0, frames, reinterpret_cast<AudioBufferList*>(&list)) == noErr);
    // The unit may hand back its own buffers.
    if (list.buffer[0].mData != left.data()) std::memcpy(left.data(), list.buffer[0].mData, frames * sizeof(T));
    if (rightOut) rightOut->assign(static_cast<T*>(list.buffer[1].mData), static_cast<T*>(list.buffer[1].mData) + frames);
    else CHECK(std::memcmp(left.data(), list.buffer[1].mData, frames * sizeof(T)) == 0);
}
}

int main(int argc, char** argv) {
    CHECK(argc == 3);
    CHECK(static_cast<double>(static_cast<float>(kX)) != kX);
    AudioComponent component = proof_register_component(argv[1]);
    AudioUnit unit = nullptr;
    CHECK(AudioComponentInstanceNew(component, &unit) == noErr && unit);
    // Opting in does not change the default format.
    AudioStreamBasicDescription initial{};
    UInt32 size = sizeof(initial);
    CHECK(AudioUnitGetProperty(unit, kAudioUnitProperty_StreamFormat, kAudioUnitScope_Output, 0, &initial, &size) == noErr);
    CHECK(initial.mBitsPerChannel == 32);
    UInt32 maxFrames = 1024;
    CHECK(AudioUnitSetProperty(unit, kAudioUnitProperty_MaximumFramesPerSlice, kAudioUnitScope_Global, 0, &maxFrames, sizeof(maxFrames)) == noErr);
    AURenderCallbackStruct callback{feed, nullptr};
    CHECK(AudioUnitSetProperty(unit, kAudioUnitProperty_SetRenderCallback, kAudioUnitScope_Input, 0, &callback, sizeof(callback)) == noErr);

    // Float32 in, Float64 out: both formats are valid, the unit does not initialize.
    CHECK(setFormat(unit, kAudioUnitScope_Input, false) == noErr);
    CHECK(setFormat(unit, kAudioUnitScope_Output, true) == noErr);
    CHECK(AudioUnitInitialize(unit) != noErr);

    CHECK(setFormat(unit, kAudioUnitScope_Input, true) == noErr);
    CHECK(AudioUnitInitialize(unit) == noErr);
    std::vector<double> out;
    long start = 0;
    // Gain 1: the sample comes back unchanged.
    CHECK(AudioUnitSetParameter(unit, 0, kAudioUnitScope_Global, 0, 1.0f, 0) == noErr);
    for (UInt32 frames : {512u, 61u, 1024u}) {
        render(unit, start, frames, out);
        for (UInt32 i = 0; i < frames; ++i) CHECK(same(out[i], inputAt(start + i)));
        start += frames;
    }
    // Gain 2: processed in double.
    CHECK(AudioUnitSetParameter(unit, 0, kAudioUnitScope_Global, 0, 2.0f, 0) == noErr);
    render(unit, start, 512, out);
    for (UInt32 i = 0; i < 512; ++i) CHECK(same(out[i], inputAt(start + i) * 2.0));
    start += 512;
    // Bypass: a 10 ms fade (480 samples) between the two signals, then the input 37 samples earlier, exactly.
    proof_set_bypass(unit, true);
    render(unit, start, 512, out);
    for (long i = 0; i < 512; ++i) {
        const double wet = inputAt(start + i) * 2.0, dry = inputAt(start + i - kLatency);
        CHECK(out[i] >= dry && out[i] <= wet);
        if (i >= 480) CHECK(same(out[i], dry));
    }
    start += 512;
    for (UInt32 frames : {511u, 33u, 1024u}) {
        render(unit, start, frames, out);
        for (UInt32 i = 0; i < frames; ++i) CHECK(same(out[i], inputAt(start + static_cast<long>(i) - kLatency)));
        start += frames;
    }
    proof_set_bypass(unit, false);
    render(unit, start, 512, out);
    for (long i = 480; i < 512; ++i) CHECK(same(out[i], inputAt(start + i) * 2.0));
    start += 512;

    // The same unit initialized for Float32: float renders, through op_shell_process_events.
    CHECK(AudioUnitUninitialize(unit) == noErr);
    CHECK(setFormat(unit, kAudioUnitScope_Input, false) == noErr);
    CHECK(setFormat(unit, kAudioUnitScope_Output, false) == noErr);
    CHECK(AudioUnitInitialize(unit) == noErr);
    gWide = false;
    std::vector<float> out32;
    render(unit, 0, 512, out32);
    for (float sample : out32) CHECK(sample == 0.5f);
    // Back to Float64, bypassed: the delay starts empty, with no audio of an earlier initialization.
    CHECK(AudioUnitUninitialize(unit) == noErr);
    CHECK(setFormat(unit, kAudioUnitScope_Input, true) == noErr);
    CHECK(setFormat(unit, kAudioUnitScope_Output, true) == noErr);
    CHECK(AudioUnitInitialize(unit) == noErr);
    gWide = true;
    proof_set_bypass(unit, true);
    render(unit, 0, 512, out);
    render(unit, 512, 512, out);
    for (long i = 0; i < 512; ++i) CHECK(same(out[i], inputAt(512 + i - kLatency)));
    // The sidechain (input element 1, mono, Float64): its doubles reach the plugin, which copies
    // them to the right output.
    proof_set_bypass(unit, false);
    CHECK(AudioUnitUninitialize(unit) == noErr);
    AudioStreamBasicDescription sideFormat = formatOf(true);
    sideFormat.mChannelsPerFrame = 1;
    CHECK(AudioUnitSetProperty(unit, kAudioUnitProperty_StreamFormat, kAudioUnitScope_Input, 1, &sideFormat, sizeof(sideFormat)) == noErr);
    AURenderCallbackStruct sideCallback{feedSide, nullptr};
    CHECK(AudioUnitSetProperty(unit, kAudioUnitProperty_SetRenderCallback, kAudioUnitScope_Input, 1, &sideCallback, sizeof(sideCallback)) == noErr);
    CHECK(AudioUnitInitialize(unit) == noErr);
    std::vector<double> right;
    for (long from : {0L, 1024L}) {
        render(unit, from, 1024, out, &right);
        for (long i = 0; i < 1024; ++i) {
            CHECK(same(out[i], inputAt(from + i) * 2.0));
            CHECK(same(right[i], sideAt(from + i)));
        }
    }
    CHECK(AudioUnitUninitialize(unit) == noErr);
    CHECK(AudioComponentInstanceDispose(unit) == noErr);

    // The SDK example did not opt in: Float64 is not a valid format, Float32 still is.
    AudioComponent example = proof_register_component(argv[2]);
    AudioUnit narrow = nullptr;
    CHECK(AudioComponentInstanceNew(example, &narrow) == noErr && narrow);
    CHECK(setFormat(narrow, kAudioUnitScope_Output, true) == kAudioUnitErr_FormatNotSupported);
    CHECK(setFormat(narrow, kAudioUnitScope_Input, true) == kAudioUnitErr_FormatNotSupported);
    CHECK(setFormat(narrow, kAudioUnitScope_Output, false) == noErr);
    CHECK(AudioComponentInstanceDispose(narrow) == noErr);
    std::puts("AU f64 proof: Float64 streams accepted for a plugin that opted in; 1 + 2^-40 comes back bit-equal processed, bypassed (delayed by the latency) and on the sidechain; Float32 still renders; mixed widths do not initialize; the example refuses Float64: PASS");
    return 0;
}
