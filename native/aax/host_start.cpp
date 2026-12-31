// SPDX-License-Identifier: MIT
// How an AAX instance starts: what the engine was prepared with when the first block runs. The
// shell's real data model goes through its real Initialize over a host that gives it a controller
// and an automation delegate, as Pro Tools does: EffectInit first, the chunks after it, and a
// value a chunk asks for comes back later, as an update. The engine is the stand-in ABI
// (proof_stub.cpp, three parameters), which settles its latency and a gain only in a prepare
// (op_stub_settle) and records what each prepare found.
//
// Proved:
//  - EffectInit prepares once; the default chunk, a chunk that changes the bypass alone, and a
//    first packet with nothing new prepare nothing; the session's chunk prepares once more, with
//    its state, values and mode (EffectInit, default chunk, session chunk: 2 prepares);
//  - the first block is then bit for bit that of an engine that had everything from the start, and
//    the bypass delay is the latency of the loaded values from the first sample on;
//  - the same for values that come only with the first packet, for a version 1 chunk, for a
//    previous plug-in's chunk, for an offline render and for a new instance at another rate;
//  - a packet made before the host's updates arrive does not take the chunk's values back;
//  - a parameter moved before the first block, after the first packet, prepares nothing;
//  - from the first block on nothing is prepared: not for a chunk, a value or a reset;
//  - the host hears a latency only when it is another one, and the last one it hears is the engine's, also
//    when it answers only after another of its threads has loaded a chunk;
//  - a second prepare that fails leaves silence, or the dry signal for a bypassed session, and a state
//    that saves; a first one that fails fails Initialize;
//  - a first block that meets the prepare is silent in real time and does not wait; offline it
//    waits and is right, and gives up after a limit;
//  - threads: chunks on two threads, updates and packets on a third and blocks on a fourth, from
//    before the first block on: no prepare meets a block or another prepare.
#include "OpenPluginAAX.h"
#include "OpenPluginAAXState.h"
#include "proof_stub.h"
#include "AAX_CEffectParameters.h"
#include "AAX_CString.h"
#include "AAX_IACFAutomationDelegate.h"
#include "AAX_IACFController.h"
#include "AAX_UIDs.h"
#include <atomic>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <functional>
#include <future>
#include <memory>
#include <mutex>
#include <string>
#include <thread>
#include <utility>
#include <vector>

// Test hook of the stand-in (proof_stub.cpp): the plugin's own chunk.
extern "C" uint32_t op_stub_set_chunk(void* instance, const uint8_t* data, uint32_t length);

using namespace openplugin_aax;

namespace {
#define CHECK(ok) check((ok), #ok, __LINE__)
void check(bool ok, const char* what, int line) {
    if (ok) return;
    std::fprintf(stderr, "AAX start proof failed line %d: %s\n", line, what);
    std::exit(1);
}
constexpr int32_t kFrames = 512;

// The host's side of one instance. It outlives the data model, so nothing is counted.
struct Host final : AAX_IACFController_V3, AAX_IACFAutomationDelegate {
    double rate = 48000.0;
    bool audioSuite = false;   // a host with GetIsAudioSuite, which says yes; else one that has no such call
    bool applyNow = false;     // answer a value request inside the call, not at the next deliver()
    std::vector<int32_t> latencies;  // every SetSignalLatency
    std::function<void()> beforeLatency;  // once, inside the next SetSignalLatency
    std::vector<uint32_t> packet;
    int packets = 0;
    mutable std::mutex lock;
    mutable std::vector<std::pair<std::string, double>> requests;
    AAX_CEffectParameters* parameters = nullptr;

    ACFRESULT ACFMETHODCALLTYPE QueryInterface(const acfIID& iid, void** out) override {
        *out = nullptr;
        if (std::memcmp(&iid, &IID_IAAXControllerV1, sizeof iid) == 0) *out = static_cast<AAX_IACFController*>(this);
        else if (audioSuite && std::memcmp(&iid, &IID_IAAXControllerV3, sizeof iid) == 0) *out = static_cast<AAX_IACFController_V3*>(this);
        else if (std::memcmp(&iid, &IID_IAAXAutomationDelegateV1, sizeof iid) == 0) *out = static_cast<AAX_IACFAutomationDelegate*>(this);
        return *out ? ACF_OK : ACF_E_NOINTERFACE;
    }
    acfUInt32 ACFMETHODCALLTYPE AddRef() override { return 1; }
    acfUInt32 ACFMETHODCALLTYPE Release() override { return 1; }

    AAX_Result GetSampleRate(AAX_CSampleRate* out) const override { *out = static_cast<AAX_CSampleRate>(rate); return AAX_SUCCESS; }
    AAX_Result GetInputStemFormat(AAX_EStemFormat* out) const override { *out = AAX_eStemFormat_Stereo; return AAX_SUCCESS; }
    AAX_Result GetOutputStemFormat(AAX_EStemFormat* out) const override { *out = AAX_eStemFormat_Stereo; return AAX_SUCCESS; }
    AAX_Result SetSignalLatency(int32_t samples) override {
        std::function<void()> call;
        {
            std::lock_guard<std::mutex> hold(lock);
            call.swap(beforeLatency);
        }
        if (call) call();
        std::lock_guard<std::mutex> hold(lock);
        latencies.push_back(samples);
        return AAX_SUCCESS;
    }
    AAX_Result GetSignalLatency(int32_t* out) const override {
        std::lock_guard<std::mutex> hold(lock);
        *out = latencies.empty() ? 0 : latencies.back();
        return AAX_SUCCESS;
    }
    AAX_Result PostPacket(AAX_CFieldIndex field, const void* data, uint32_t size) override {
        CHECK(field == controlsField && size % 4 == 0);
        std::lock_guard<std::mutex> hold(lock);
        packet.resize(size / 4);
        std::memcpy(packet.data(), data, size);
        ++packets;
        return AAX_SUCCESS;
    }
    AAX_Result GetEffectID(AAX_IString*) const override { return AAX_ERROR_UNIMPLEMENTED; }
    AAX_Result GetCycleCount(AAX_EProperty, AAX_CPropertyValue*) const override { return AAX_ERROR_UNIMPLEMENTED; }
    AAX_Result GetTODLocation(AAX_CTimeOfDay*) const override { return AAX_ERROR_UNIMPLEMENTED; }
    AAX_Result SetCycleCount(AAX_EProperty*, AAX_CPropertyValue*, int32_t) override { return AAX_ERROR_UNIMPLEMENTED; }
    AAX_Result GetCurrentMeterValue(AAX_CTypeID, float*) const override { return AAX_ERROR_UNIMPLEMENTED; }
    AAX_Result GetMeterPeakValue(AAX_CTypeID, float*) const override { return AAX_ERROR_UNIMPLEMENTED; }
    AAX_Result ClearMeterPeakValue(AAX_CTypeID) const override { return AAX_ERROR_UNIMPLEMENTED; }
    AAX_Result GetMeterClipped(AAX_CTypeID, AAX_CBoolean*) const override { return AAX_ERROR_UNIMPLEMENTED; }
    AAX_Result ClearMeterClipped(AAX_CTypeID) const override { return AAX_ERROR_UNIMPLEMENTED; }
    AAX_Result GetMeterCount(uint32_t*) const override { return AAX_ERROR_UNIMPLEMENTED; }
    AAX_Result GetNextMIDIPacket(AAX_CFieldIndex*, AAX_CMidiPacket*) override { return AAX_ERROR_UNIMPLEMENTED; }
    AAX_Result SendNotification(AAX_CTypeID, const void*, uint32_t) override { return AAX_ERROR_UNIMPLEMENTED; }
    AAX_Result GetHybridSignalLatency(int32_t*) const override { return AAX_ERROR_UNIMPLEMENTED; }
    AAX_Result GetCurrentAutomationTimestamp(AAX_CTransportCounter*) const override { return AAX_ERROR_UNIMPLEMENTED; }
    AAX_Result GetHostName(AAX_IString*) const override { return AAX_ERROR_UNIMPLEMENTED; }
    AAX_Result GetPlugInTargetPlatform(AAX_CTargetPlatform*) const override { return AAX_ERROR_UNIMPLEMENTED; }
    AAX_Result GetIsAudioSuite(AAX_CBoolean* out) const override { *out = true; return AAX_SUCCESS; }

    AAX_Result RegisterParameter(AAX_CParamID) override { return AAX_SUCCESS; }
    AAX_Result UnregisterParameter(AAX_CParamID) override { return AAX_SUCCESS; }
    AAX_Result PostSetValueRequest(AAX_CParamID id, double value) const override {
        if (applyNow) return parameters->UpdateParameterNormalizedValue(id, value, AAX_eUpdateSource_Unspecified);
        std::lock_guard<std::mutex> hold(lock);
        requests.emplace_back(id, value);
        return AAX_SUCCESS;
    }
    AAX_Result PostCurrentValue(AAX_CParamID, double) const override { return AAX_SUCCESS; }
    AAX_Result PostTouchRequest(AAX_CParamID) override { return AAX_SUCCESS; }
    AAX_Result PostReleaseRequest(AAX_CParamID) override { return AAX_SUCCESS; }
    AAX_Result GetTouchState(AAX_CParamID, AAX_CBoolean* touched) override { *touched = false; return AAX_SUCCESS; }
};

// One plug-in chunk in memory of the host's.
struct Chunk {
    std::vector<uint64_t> memory;
    AAX_SPlugInChunk* get() { return reinterpret_cast<AAX_SPlugInChunk*>(memory.data()); }
    explicit Chunk(size_t bytes) : memory((sizeof(AAX_SPlugInChunk) + bytes) / 8 + 2) {
        get()->fSize = static_cast<int32_t>(bytes);
        get()->fChunkID = state::kChunkId;
    }
};

float input(uint32_t channel, size_t n) { return static_cast<float>((n * 37 + channel * 11) % 101) / 101.f - 0.4f; }

struct Instance {
    Host host;
    std::unique_ptr<AAX_CEffectParameters> params{createParameters()};
    ProcessState* state = nullptr;
    size_t position = 0;

    // As Pro Tools: Initialize, then the algorithm's private data. `offline`: a bounce has begun.
    explicit Instance(double rate = 48000.0, bool offline = false, bool audioSuite = false) {
        host.rate = rate;
        host.audioSuite = audioSuite;
        host.parameters = params.get();
        if (offline) mode(true);
        CHECK(params->Initialize(static_cast<AAX_IACFController*>(&host)) == AAX_SUCCESS);
        host.packet.resize(packetBytes(3) / 4);
        CHECK(params->ResetFieldData(controlsField, host.packet.data(), static_cast<uint32_t>(host.packet.size() * 4)) == AAX_SUCCESS);
        reset();
    }
    ~Instance() { params->Uninitialize(); }
    void reset() { CHECK(params->ResetFieldData(stateField, &state, sizeof state) == AAX_SUCCESS && state); }
    void mode(bool offline) {
        CHECK(params->NotificationReceived(offline ? AAX_eNotificationEvent_EnteringOfflineMode : AAX_eNotificationEvent_ExitingOfflineMode, nullptr, 0) == AAX_SUCCESS);
    }
    void preview(int32_t what) { CHECK(params->NotificationReceived(AAX_eNotificationEvent_ASPreviewState, &what, sizeof what) == AAX_SUCCESS); }
    StubSeen seen() const {
        StubSeen s;
        op_stub_seen(state->engine, &s);
        return s;
    }
    void turn(const char* id, double value) { CHECK(params->UpdateParameterNormalizedValue(id, value, AAX_eUpdateSource_Unspecified) == AAX_SUCCESS); }
    // The host's thread for parameters: the values asked for, a hair off as after a round trip, then the packet.
    void deliver() {
        std::vector<std::pair<std::string, double>> due;
        {
            std::lock_guard<std::mutex> hold(host.lock);
            due.swap(host.requests);
        }
        for (const auto& [id, value] : due) turn(id.c_str(), id == cDefaultMasterBypassID ? value : value + 1e-7);
        coefficients();
    }
    void coefficients() { CHECK(params->GenerateCoefficients() == AAX_SUCCESS); }
    AAX_Result load(Chunk& chunk) { return params->SetChunk(chunk.get()->fChunkID, chunk.get()); }
    Chunk save() {
        uint32_t size = 0;
        CHECK(params->GetChunkSize(state::kChunkId, &size) == AAX_SUCCESS);
        Chunk chunk(size);
        CHECK(params->GetChunk(state::kChunkId, chunk.get()) == AAX_SUCCESS);
        return chunk;
    }
    // One block through the real callback; both channels, one after the other.
    std::vector<float> block() {
        std::vector<float> in(2 * kFrames), out(2 * kFrames, 9.f);
        for (uint32_t c = 0; c < 2; ++c)
            for (int32_t i = 0; i < kFrames; ++i) in[c * kFrames + i] = input(c, position + static_cast<size_t>(i));
        position += kFrames;
        float* inputs[2] = {in.data(), in.data() + kFrames};
        float* outputs[2] = {out.data(), out.data() + kFrames};
        std::vector<uint32_t> words;
        {
            std::lock_guard<std::mutex> hold(host.lock);
            words = host.packet;
        }
        Context context{inputs, outputs, &kFrames, reinterpret_cast<const Packet*>(words.data()), &state};
        Context* contexts[] = {&context};
        process(contexts, contexts + 1);
        return out;
    }
};

// A chunk of another instance: p0, the plugin's own chunk (one byte), the bypass.
Chunk session(double value, uint8_t own, bool bypass = false) {
    Instance donor;
    donor.turn("p0", value);
    if (bypass) donor.turn(cDefaultMasterBypassID, 1.0);
    if (own) CHECK(op_stub_set_chunk(donor.state->engine, &own, 1));
    return donor.save();
}
// The first block of an engine that had it all from the start, without the shell.
std::vector<float> reference(float value, uint8_t own) {
    void* engine = op_shell_create_unprepared(48000.0, kFrames, 2);
    CHECK(op_shell_set_layout(engine, 0) && op_shell_set_plain(engine, 0, value));
    if (own) CHECK(op_stub_set_chunk(engine, &own, 1));
    CHECK(op_shell_prepare(engine));
    op_shell_reset(engine);
    std::vector<float> in(2 * kFrames), out(2 * kFrames);
    for (uint32_t c = 0; c < 2; ++c)
        for (int32_t i = 0; i < kFrames; ++i) in[c * kFrames + i] = input(c, static_cast<size_t>(i));
    const float* inputs[2] = {in.data(), in.data() + kFrames};
    float* outputs[2] = {out.data(), out.data() + kFrames};
    OpProcess args{};
    args.struct_size = sizeof args;
    args.frames = kFrames;
    args.input_channels = args.output_channels = 2;
    args.inputs = inputs;
    args.outputs = outputs;
    CHECK(op_shell_process_events(engine, &args));
    op_shell_destroy(engine);
    return out;
}
bool silent(const std::vector<float>& block) {
    for (float v : block)
        if (v != 0.f) return false;
    return true;
}
// Is it the input from sample 0 on, `latency` samples late?
bool delayed(const std::vector<float>& block, uint32_t latency) {
    for (uint32_t c = 0; c < 2; ++c)
        for (size_t i = 0; i < kFrames; ++i)
            if (block[c * kFrames + i] != (i >= latency ? input(c, i - latency) : 0.f)) return false;
    return true;
}
void prepared(const Instance& instance, const char* what, uint32_t count, float value, uint32_t own = 0, uint32_t offline = 0) {
    const StubSeen s = instance.seen();
    std::printf("AAX start: %s: %u prepare(s), the last with value %.3f, chunk %u, %s\n", what, s.prepares, static_cast<double>(s.preparedValue),
                s.preparedChunk, s.preparedOffline ? "offline" : "real time");
    std::fflush(stdout);
    CHECK(s.prepares == count);
    CHECK(s.preparedValue == value);
    CHECK(s.preparedChunk == own && s.preparedOffline == offline);
    CHECK(count < 2 || s.resetSince);  // the plugin starts at its values, not on the way to them
}
void untilPreparing() { while (op_stub_preparing() == 0) std::this_thread::yield(); }
}

int main() {
    op_stub_settle(1);
    Chunk loaded = session(0.8, 3);
    CHECK(reference(0.8f, 3) != reference(0.5f, 0));

    // 1. The session's chunk after EffectInit, with the default chunk before it. The host's updates come later.
    {
        Instance a;
        CHECK(a.host.latencies == std::vector<int32_t>({100}));
        Chunk factory = a.save();
        CHECK(a.load(factory) == AAX_SUCCESS);
        prepared(a, "EffectInit and the default chunk", 1, 0.5f);
        CHECK(a.load(loaded) == AAX_SUCCESS);
        prepared(a, "the session's chunk", 2, 0.8f, 3);
        CHECK(a.host.latencies == std::vector<int32_t>({100, 160}));
        CHECK(a.state->latency == 160 && op_shell_latency_now(a.state->engine) == 160);
        a.deliver();
        prepared(a, "the first packet with the same values", 2, 0.8f, 3);
        a.reset();
        CHECK(a.load(loaded) == AAX_SUCCESS);
        CHECK(a.load(factory) == AAX_SUCCESS && a.load(loaded) == AAX_SUCCESS);
        prepared(a, "the same chunk again, then another and back", 4, 0.8f, 3);
        CHECK(a.host.latencies == std::vector<int32_t>({100, 160, 100, 160}));
    }
    {
        Instance a;
        a.host.applyNow = true;
        CHECK(a.load(loaded) == AAX_SUCCESS);
        a.coefficients();
        CHECK(a.block() == reference(0.8f, 3));
        prepared(a, "the first block of the session", 2, 0.8f, 3);

        // From the first block on nothing is prepared.
        Chunk other = session(0.3, 9);
        CHECK(a.load(other) == AAX_SUCCESS);
        a.coefficients();
        a.block();
        a.reset();
        a.turn("p0", 0.6);
        a.coefficients();
        a.block();
        CHECK(op_shell_get_plain(a.state->engine, 0) == 0.6f && a.host.latencies.size() == 2);
        prepared(a, "a chunk, a value and a reset after it", 2, 0.8f, 3);
    }

    // 2. A packet made before the host's updates arrive holds the old values. They stay out of the engine.
    {
        Instance a;
        CHECK(a.load(loaded) == AAX_SUCCESS);
        a.coefficients();
        prepared(a, "a packet from before the updates", 2, 0.8f, 3);
        a.deliver();
        CHECK(op_shell_get_plain(a.state->engine, 0) == 0.8f);
        a.block();
        prepared(a, "the updates and the first block", 2, 0.8f, 3);
    }

    // 3. Values that come only with the packet, and a parameter moved before the first block.
    {
        Instance a;
        a.turn("p0", 0.3);
        prepared(a, "a value before the first packet", 1, 0.5f);
        a.coefficients();
        prepared(a, "the first packet", 2, 0.3f);
        CHECK(a.host.latencies == std::vector<int32_t>({100, 60}));
        Instance moved;
        CHECK(a.block() == reference(0.3f, 0));
        moved.coefficients();
        for (int i = 1; i <= 20; ++i) {
            moved.turn("p0", 0.04 * i);
            moved.coefficients();
        }
        prepared(moved, "a parameter moved with no audio running", 1, 0.5f);
        moved.block();
        CHECK(op_shell_get_plain(moved.state->engine, 0) == 0.8f);
        prepared(moved, "its first block", 1, 0.5f);

        // A chunk that asks for the value the parameter was moved to still counts.
        Instance back;
        back.coefficients();
        back.turn("p0", 0.8);
        back.coefficients();
        Chunk same = session(0.8, 0);
        CHECK(back.load(same) == AAX_SUCCESS);
        prepared(back, "a chunk with the moved value", 2, 0.8f);
    }

    // 4. The bypass: a chunk with nothing else prepares nothing, and the delay is that of the loaded values.
    {
        Instance a;
        a.host.applyNow = true;
        Chunk on = session(0.5, 0, true);
        CHECK(a.load(on) == AAX_SUCCESS);
        a.coefficients();
        prepared(a, "a chunk with only the bypass", 1, 0.5f);
        CHECK(delayed(a.block(), 100));
        Instance b;
        b.host.applyNow = true;
        Chunk both = session(0.8, 3, true);
        CHECK(b.load(both) == AAX_SUCCESS);
        b.coefficients();
        CHECK(delayed(b.block(), 160));
        prepared(b, "a bypassed session", 2, 0.8f, 3);
    }

    // 5. A new state with the same latency: the host hears nothing.
    {
        Instance a;
        Chunk own = session(0.5, 7);
        CHECK(a.load(own) == AAX_SUCCESS);
        prepared(a, "a chunk with another state of the plugin", 2, 0.5f, 7);
        CHECK(a.host.latencies == std::vector<int32_t>({100}));
    }

    // 6. A version 1 chunk (values alone) and a previous plug-in's chunk.
    {
        state::Values values{};
        values.count = 3;
        for (uint32_t i = 0; i < 3; ++i) {
            OpParamDesc desc{};
            CHECK(op_shell_param(i, &desc));
            values.plain[i] = static_cast<float>(desc.default_plain);
        }
        values.plain[0] = 0.8f;
        Chunk old(state::encodedSizeV1());
        old.get()->fVersion = 1;
        CHECK(state::encodeV1(values, reinterpret_cast<uint8_t*>(old.get()->fData), state::encodedSizeV1()));
        Instance a;
        a.host.applyNow = true;
        CHECK(a.load(old) == AAX_SUCCESS);
        prepared(a, "a version 1 chunk", 2, 0.8f);
        a.coefficients();
        CHECK(a.block() == reference(0.8f, 0));

        op_stub_set_foreign_kinds(1u << (OP_FOREIGN_AAX_CHUNK - 1));
        Chunk foreign(4);
        foreign.get()->fChunkID = 'abcd';
        const float value = 0.7f;
        std::memcpy(foreign.get()->fData, &value, 4);
        Instance b;
        b.host.applyNow = true;
        CHECK(b.load(foreign) == AAX_SUCCESS);
        prepared(b, "a previous plug-in's chunk", 2, 0.7f);
        b.coefficients();
        CHECK(b.block() == reference(0.7f, 0));
        op_stub_set_foreign_kinds(0);
    }

    // 7. Offline, told before EffectInit and after it, and a new instance at another rate.
    {
        Instance a(48000.0, true);
        prepared(a, "offline before EffectInit", 1, 0.5f, 0, 1);
        a.host.applyNow = true;
        CHECK(a.load(loaded) == AAX_SUCCESS);
        a.coefficients();
        CHECK(a.block() == reference(0.8f, 3));
        prepared(a, "the session offline", 2, 0.8f, 3, 1);
        Instance b;
        b.mode(true);
        b.coefficients();
        prepared(b, "offline before the first packet", 2, 0.5f, 0, 1);
        Instance c(96000.0);
        c.host.applyNow = true;
        CHECK(c.load(loaded) == AAX_SUCCESS);
        c.coefficients();
        CHECK(c.block() == reference(0.8f, 3) && c.seen().rate == 96000.0);
        prepared(c, "a new instance at 96 kHz", 2, 0.8f, 3);
        c.preview(AAX_ePreviewState_Stop);
        CHECK(c.seen().offline == 0);

        // AudioSuite: offline without being told, but for the preview, which plays in real time.
        Instance d(48000.0, false, true);
        prepared(d, "an AudioSuite instance", 1, 0.5f, 0, 1);
        d.mode(true);
        d.mode(false);
        CHECK(d.seen().offline == 1);
        d.preview(AAX_ePreviewState_Start);
        CHECK(d.seen().offline == 0);
        d.preview(AAX_ePreviewState_Stop);
        CHECK(d.seen().offline == 1);
        CHECK(d.params->NotificationReceived(AAX_eNotificationEvent_ASPreviewState, nullptr, 0) != AAX_SUCCESS && d.seen().offline == 1);
    }

    // 8. A prepare that fails.
    {
        Instance a;
        a.host.applyNow = true;
        op_stub_fail_prepare(1);
        CHECK(a.load(loaded) == AAX_SUCCESS);
        op_stub_fail_prepare(0);
        a.coefficients();
        a.reset();
        CHECK(silent(a.block()) && silent(a.block()));
        Chunk kept = a.save();
        Instance next;
        next.host.applyNow = true;
        CHECK(next.load(kept) == AAX_SUCCESS);
        prepared(next, "the state saved after a failed prepare", 2, 0.8f, 3);
        // Bypassed from the start, it passes the input on, as late as the latency the host was told.
        Instance b;
        b.host.applyNow = true;
        Chunk bypassed = session(0.8, 3, true);
        op_stub_fail_prepare(1);
        CHECK(b.load(bypassed) == AAX_SUCCESS);
        op_stub_fail_prepare(0);
        b.coefficients();
        CHECK(delayed(b.block(), 100) && b.host.latencies == std::vector<int32_t>({100}));

        Host host;
        std::unique_ptr<AAX_CEffectParameters> params(createParameters());
        op_stub_fail_prepare(1);
        CHECK(params->Initialize(static_cast<AAX_IACFController*>(&host)) != AAX_SUCCESS);
        op_stub_fail_prepare(0);
        CHECK(host.latencies.empty() && proofEngine(params.get()) == nullptr);
        params->Uninitialize();
    }

    // 9. The first block meets the prepare.
    for (const bool offline : {false, true}) {
        Instance a(48000.0, offline);
        a.host.applyNow = true;
        op_stub_hold_prepare(1);
        std::thread loader([&] {
            CHECK(a.load(loaded) == AAX_SUCCESS);
            a.coefficients();
        });
        untilPreparing();
        if (!offline) {
            const auto from = std::chrono::steady_clock::now();
            CHECK(silent(a.block()));
            // It did not wait: a wait would have lasted the whole limit of 2 seconds.
            CHECK(std::chrono::steady_clock::now() - from < std::chrono::seconds(1));
            CHECK(op_stub_preparing() == 1);
            a.position = 0;
            op_stub_hold_prepare(0);
            loader.join();
            CHECK(a.block() == reference(0.8f, 3));
        } else {
            std::vector<float> first;
            std::atomic<bool> done{false};
            std::thread render([&] {
                first = a.block();
                done = true;
            });
            std::this_thread::sleep_for(std::chrono::milliseconds(50));
            CHECK(!done);
            op_stub_hold_prepare(0);
            render.join();
            loader.join();
            CHECK(!silent(first));
            CHECK(op_shell_get_plain(a.state->engine, 0) == 0.8f || op_shell_get_plain(a.state->engine, 0) == 0.5f);
        }
        prepared(a, offline ? "a first block that waited offline" : "a first block during the prepare", 2, 0.8f, 3, offline);
        CHECK(op_stub_overlaps() == 0);
    }
    {
        Instance a(48000.0, true);
        op_stub_hold_prepare(1);
        std::thread loader([&] { CHECK(a.load(loaded) == AAX_SUCCESS); });
        untilPreparing();
        const auto from = std::chrono::steady_clock::now();
        CHECK(silent(a.block()));
        CHECK(std::chrono::steady_clock::now() - from >= std::chrono::seconds(1));
        op_stub_hold_prepare(0);
        loader.join();
        std::printf("AAX start: offline a block gives up on a prepare that does not end\n");
    }

    // 10. The host answers a latency only after another of its threads has loaded a chunk, as when both
    // need one lock of the host's. The answers cross: the older latency arrives last.
    {
        Instance a;
        Chunk other = session(0.3, 9);
        a.host.beforeLatency = [&] {
            auto loading = std::async(std::launch::async, [&] { return a.load(other); });
            CHECK(loading.wait_for(std::chrono::seconds(10)) == std::future_status::ready);
            CHECK(loading.get() == AAX_SUCCESS);
        };
        CHECK(a.load(loaded) == AAX_SUCCESS);
        CHECK(a.host.latencies == std::vector<int32_t>({100, 60, 160, 60}));
        std::printf("AAX start: a chunk on another thread while the host is told a latency\n");
    }

    // 11. Chunks on two threads, updates and packets on a third, blocks on a fourth.
    uint32_t again = 0;
    for (int round = 0; round < 100; ++round) {
        Instance a(48000.0, round % 2 != 0);
        Chunk one = session(0.8, 3), two = session(0.3, 9);
        std::atomic<bool> go{false}, stop{false};
        const auto wait = [&] { while (!go) std::this_thread::yield(); };
        std::thread render([&] {
            wait();
            for (int i = 0; i < round % 10; ++i) std::this_thread::sleep_for(std::chrono::microseconds(20));
            while (!stop) a.block();
        });
        std::thread second([&] {
            wait();
            for (int i = 0; i < 10; ++i) CHECK(a.load(two) == AAX_SUCCESS);
        });
        std::thread updates([&] {
            wait();
            while (!stop) a.deliver();
        });
        go = true;
        for (int i = 0; i < 10; ++i) CHECK(a.load(one) == AAX_SUCCESS);
        second.join();
        stop = true;
        updates.join();
        render.join();
        CHECK(a.load(one) == AAX_SUCCESS);
        a.deliver();
        a.block();
        again += a.seen().prepares - 1;
        CHECK(std::abs(op_shell_get_plain(a.state->engine, 0) - 0.8f) < 1e-6f);
        CHECK(op_stub_overlaps() == 0);
        // The host's last word is the latency the engine has.
        CHECK(a.host.latencies.back() == static_cast<int32_t>(op_shell_latency_now(a.state->engine)));
    }
    CHECK(again > 0);
    std::printf("AAX start: four threads, 100 instances, %u more prepares: none met a block or another prepare\n", again);
    std::printf("AAX start proof passed\n");
    return 0;
}
