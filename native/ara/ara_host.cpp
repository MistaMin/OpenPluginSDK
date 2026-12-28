// SPDX-License-Identifier: MIT
// In-process ARA 2 host for the ARA proofs (shell ABI 11, docs/ARA.md). It loads ARA Example
// (examples/ara) built as a VST3, an Audio Unit or a CLAP bundle and drives an ARA document through
// that format's own ARA binding, as a DAW does:
//  - two audio sources on two region sequences; an instance with every role plays the regions
//    assigned to it, each where it sits, from the plugin's own copy of the source (the plugin
//    analyses each source once and scales it to its Target, so the output tells its analysis);
//  - a second instance with the editor roles gets its regions (assigned, and by sequence) and the
//    host's selection;
//  - a region moved while playing, one removed and one added while inactive: the output follows;
//  - the ARA archive stored whole and in part (one source, no document data), restored into a new
//    document whose source has other audio under the same persistent ID (the plugin plays it with
//    the stored result, so the output proves the restore), restored with the host's ID mapping,
//    and refused when damaged.
// What the plugin knows comes from its op_stub_ara_report; what it plays from its output.
// The host side follows ARA_API/ARAInterface.h and the ARA SDK's MiniHost example (Celemony
// Software GmbH, Apache 2.0). Not a DAW test.
//
//   AraProof vst3|au|clap <bundle>
//   AraProof vst3|au|clap <bundle> smoke
// `smoke` drives the same document through any plugin built with the SDK (regions played, moved,
// removed and added, the archive stored and restored, two documents) without the checks that
// belong to ARA Example: for a plugin of your own, or one written before shell ABI 11.
#define CHECK(cond) do { if (!(cond)) { std::fprintf(stderr, "ARA proof failed line %d: %s\n", __LINE__, #cond); std::exit(1); } } while (0)

#include <CoreFoundation/CoreFoundation.h>
#include <dlfcn.h>

#include <algorithm>
#include <chrono>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <memory>
#include <string>
#include <thread>
#include <vector>

#include "ARA_API/ARAAudioUnit.h"
#include "ARA_API/ARAInterface.h"
#include "ARA_API/ARAVST3.h"
#include "pluginterfaces/base/ipluginbase.h"
#include "pluginterfaces/vst/ivstaudioprocessor.h"
#include "pluginterfaces/vst/ivstcomponent.h"
#include "pluginterfaces/vst/ivstprocesscontext.h"
#include "proof_au.h"

ARA_DISABLE_VST3_WARNINGS_BEGIN
DEF_CLASS_IID(ARA::IMainFactory)
DEF_CLASS_IID(ARA::IPlugInEntryPoint2)
ARA_DISABLE_VST3_WARNINGS_END

namespace {

constexpr double kRate = 48000.0;
constexpr int kBlock = 512;
constexpr ARA::ARAPlugInInstanceRoleFlags kAllRoles = ARA::kARAPlaybackRendererRole | ARA::kARAEditorRendererRole | ARA::kARAEditorViewRole;
const char* gFormat = "";

// ---- one plug-in instance and its binary, per format -------------------------------------------

struct Instance {
    // The rate of the next activate.
    double rate = kRate;
    virtual ~Instance() = default;
    virtual const ARA::ARAPlugInExtensionInstance* bind(ARA::ARADocumentControllerRef controller, ARA::ARAPlugInInstanceRoleFlags assigned) = 0;
    virtual void activate() = 0;
    virtual void deactivate() = 0;
    // One block of `frames` from song sample `position`, the transport playing.
    virtual void render(int64_t position, int frames, float* left, float* right) = 0;
};

struct Format {
    virtual ~Format() = default;
    virtual const ARA::ARAFactory* factory() = 0;
    virtual std::unique_ptr<Instance> make() = 0;
    virtual void* symbol(const char* name) = 0;
};

// VST3: the bundle's factory has the ARA main factory class; the processor is an ARA entry point.
struct Vst3Instance final : Instance {
    Steinberg::Vst::IComponent* component = nullptr;
    Steinberg::Vst::IAudioProcessor* processor = nullptr;
    ARA::IPlugInEntryPoint2* entry = nullptr;
    std::vector<float> silent;

    Vst3Instance(Steinberg::IPluginFactory* factory, const Steinberg::TUID effect) {
        using namespace Steinberg;
        using namespace Steinberg::Vst;
        CHECK(factory->createInstance(effect, IComponent::iid, reinterpret_cast<void**>(&component)) == kResultOk && component);
        CHECK(component->initialize(nullptr) == kResultOk);
        CHECK(component->queryInterface(IAudioProcessor::iid, reinterpret_cast<void**>(&processor)) == kResultOk && processor);
        CHECK(component->queryInterface(ARA::IPlugInEntryPoint2::iid, reinterpret_cast<void**>(&entry)) == kResultOk && entry);
        SpeakerArrangement stereo = SpeakerArr::kStereo;
        CHECK(processor->setBusArrangements(&stereo, 1, &stereo, 1) == kResultOk);
        CHECK(component->activateBus(kAudio, kInput, 0, true) == kResultOk);
        CHECK(component->activateBus(kAudio, kOutput, 0, true) == kResultOk);
    }
    ~Vst3Instance() override {
        entry->release();
        processor->release();
        component->terminate();
        component->release();
    }
    const ARA::ARAPlugInExtensionInstance* bind(ARA::ARADocumentControllerRef controller, ARA::ARAPlugInInstanceRoleFlags assigned) override {
        return entry->bindToDocumentControllerWithRoles(controller, kAllRoles, assigned);
    }
    void activate() override {
        Steinberg::Vst::ProcessSetup setup{Steinberg::Vst::kRealtime, Steinberg::Vst::kSample32, kBlock, rate};
        CHECK(processor->setupProcessing(setup) == Steinberg::kResultOk);
        CHECK(component->setActive(true) == Steinberg::kResultOk);
        CHECK(processor->setProcessing(true) == Steinberg::kResultOk);
    }
    void deactivate() override {
        CHECK(processor->setProcessing(false) == Steinberg::kResultOk);
        CHECK(component->setActive(false) == Steinberg::kResultOk);
    }
    void render(int64_t position, int frames, float* left, float* right) override {
        using namespace Steinberg::Vst;
        silent.assign(static_cast<size_t>(2 * frames), 0.0f);
        float* in[2] = {silent.data(), silent.data() + frames};
        float* out[2] = {left, right};
        AudioBusBuffers input{};
        input.numChannels = 2;
        input.channelBuffers32 = in;
        AudioBusBuffers output{};
        output.numChannels = 2;
        output.channelBuffers32 = out;
        ProcessContext context{};
        context.state = ProcessContext::kPlaying;
        context.sampleRate = rate;
        context.projectTimeSamples = position;
        ProcessData data{};
        data.processMode = kRealtime;
        data.symbolicSampleSize = kSample32;
        data.numSamples = frames;
        data.numInputs = 1;
        data.numOutputs = 1;
        data.inputs = &input;
        data.outputs = &output;
        data.processContext = &context;
        CHECK(processor->process(data) == Steinberg::kResultOk);
    }
};

struct Vst3Format final : Format {
    CFBundleRef bundle = nullptr;
    Steinberg::IPluginFactory* factory_ = nullptr;
    Steinberg::TUID effect{};
    ARA::IMainFactory* main = nullptr;

    explicit Vst3Format(const char* path) {
        CFURLRef url = CFURLCreateFromFileSystemRepresentation(nullptr, reinterpret_cast<const UInt8*>(path), static_cast<CFIndex>(std::strlen(path)), true);
        CHECK(url);
        bundle = CFBundleCreate(nullptr, url);
        CFRelease(url);
        CHECK(bundle && CFBundleLoadExecutable(bundle));
        auto entry = reinterpret_cast<bool (*)(CFBundleRef)>(CFBundleGetFunctionPointerForName(bundle, CFSTR("bundleEntry")));
        auto get = reinterpret_cast<Steinberg::IPluginFactory* (*)()>(CFBundleGetFunctionPointerForName(bundle, CFSTR("GetPluginFactory")));
        CHECK(entry && get && entry(bundle));
        factory_ = get();
        CHECK(factory_);
        bool haveEffect = false;
        for (Steinberg::int32 i = 0; i < factory_->countClasses(); ++i) {
            Steinberg::PClassInfo info{};
            CHECK(factory_->getClassInfo(i, &info) == Steinberg::kResultOk);
            if (std::strcmp(info.category, kVstAudioEffectClass) == 0) {
                std::memcpy(effect, info.cid, sizeof(effect));
                haveEffect = true;
            } else if (std::strcmp(info.category, kARAMainFactoryClass) == 0) {
                CHECK(factory_->createInstance(info.cid, ARA::IMainFactory::iid, reinterpret_cast<void**>(&main)) == Steinberg::kResultOk && main);
            }
        }
        CHECK(haveEffect && main);
    }
    const ARA::ARAFactory* factory() override { return main->getFactory(); }
    std::unique_ptr<Instance> make() override { return std::make_unique<Vst3Instance>(factory_, effect); }
    void* symbol(const char* name) override {
        CFStringRef key = CFStringCreateWithCString(nullptr, name, kCFStringEncodingUTF8);
        void* found = CFBundleGetFunctionPointerForName(bundle, key);
        CFRelease(key);
        return found;
    }
};

// Audio Unit: the factory and the binding are properties with ARA's magic number; the host's
// transport comes from its host callbacks.
struct AuInstance final : Instance {
    AudioUnit unit = nullptr;
    int64_t position = 0;

    static OSStatus transport(void* self, Boolean* playing, Boolean* recording, Boolean* changed, Float64* sample, Boolean* cycling, Float64* cycleStart, Float64* cycleEnd) {
        if (playing) *playing = true;
        if (recording) *recording = false;
        if (changed) *changed = false;
        if (sample) *sample = static_cast<Float64>(static_cast<AuInstance*>(self)->position);
        if (cycling) *cycling = false;
        if (cycleStart) *cycleStart = 0;
        if (cycleEnd) *cycleEnd = 0;
        return noErr;
    }

    explicit AuInstance(AudioComponent component) {
        unit = proof_make_unit(component, 2, 4096);
        HostCallbackInfo host{};
        host.hostUserData = this;
        host.transportStateProc2 = &AuInstance::transport;
        CHECK(AudioUnitSetProperty(unit, kAudioUnitProperty_HostCallbacks, kAudioUnitScope_Global, 0, &host, sizeof(host)) == noErr);
    }
    ~AuInstance() override { AudioComponentInstanceDispose(unit); }
    const ARA::ARAPlugInExtensionInstance* bind(ARA::ARADocumentControllerRef controller, ARA::ARAPlugInInstanceRoleFlags assigned) override {
        ARA::ARAAudioUnitPlugInExtensionBinding binding{};
        binding.inOutMagicNumber = ARA::kARAAudioUnitMagic;
        binding.inDocumentControllerRef = controller;
        binding.knownRoles = kAllRoles;
        binding.assignedRoles = assigned;
        UInt32 size = sizeof(binding);
        CHECK(AudioUnitGetProperty(unit, ARA::kAudioUnitProperty_ARAPlugInExtensionBindingWithRoles, kAudioUnitScope_Global, 0, &binding, &size) == noErr);
        return binding.outPlugInExtension;
    }
    void activate() override {
        for (AudioUnitScope scope : {kAudioUnitScope_Input, kAudioUnitScope_Output}) CHECK(AudioUnitSetProperty(unit, kAudioUnitProperty_SampleRate, scope, 0, &rate, sizeof(rate)) == noErr);
        CHECK(AudioUnitInitialize(unit) == noErr);
    }
    void deactivate() override { CHECK(AudioUnitUninitialize(unit) == noErr); }
    void render(int64_t at, int frames, float* left, float* right) override {
        position = at;
        ProofBuffers buffers(2, static_cast<UInt32>(frames));
        CHECK(proof_render(unit, buffers, static_cast<UInt32>(frames), static_cast<double>(at)) == noErr);
        std::memcpy(left, buffers.data[0].data(), sizeof(float) * static_cast<size_t>(frames));
        std::memcpy(right, buffers.data[1].data(), sizeof(float) * static_cast<size_t>(frames));
    }
};

struct AuFormat final : Format {
    AudioComponent component = nullptr;
    explicit AuFormat(const char* path) { component = proof_register_component(path); }
    const ARA::ARAFactory* factory() override {
        AudioUnit unit = nullptr;
        CHECK(AudioComponentInstanceNew(component, &unit) == noErr && unit);
        ARA::ARAAudioUnitFactory property{ARA::kARAAudioUnitMagic, nullptr};
        UInt32 size = sizeof(property);
        CHECK(AudioUnitGetProperty(unit, ARA::kAudioUnitProperty_ARAFactory, kAudioUnitScope_Global, 0, &property, &size) == noErr);
        AudioComponentInstanceDispose(unit);
        return property.outFactory;
    }
    std::unique_ptr<Instance> make() override { return std::make_unique<AuInstance>(component); }
    void* symbol(const char* name) override { return proof_bundle_symbol(name); }
};

// CLAP: the few structs of the CLAP 1.x ABI this host uses (clap/entry.h, plugin.h, process.h,
// events.h, audio-buffer.h, host.h), and ARA's CLAP extension (ARA_API/ARACLAP.h).
namespace clap {
struct Version { uint32_t major, minor, revision; };
struct Descriptor;
struct Host {
    Version clap_version;
    void* host_data;
    const char *name, *vendor, *url, *version;
    const void* (*get_extension)(const Host*, const char*);
    void (*request_restart)(const Host*);
    void (*request_process)(const Host*);
    void (*request_callback)(const Host*);
};
struct EventHeader { uint32_t size, time; uint16_t space_id, type; uint32_t flags; };
struct Transport {
    EventHeader header;
    uint32_t flags;
    int64_t song_pos_beats, song_pos_seconds;
    double tempo, tempo_inc;
    int64_t loop_start_beats, loop_end_beats, loop_start_seconds, loop_end_seconds, bar_start;
    int32_t bar_number;
    uint16_t tsig_num, tsig_denom;
};
struct AudioBuffer { float** data32; double** data64; uint32_t channel_count, latency; uint64_t constant_mask; };
struct InputEvents { void* ctx; uint32_t (*size)(const InputEvents*); const EventHeader* (*get)(const InputEvents*, uint32_t); };
struct OutputEvents { void* ctx; bool (*try_push)(const OutputEvents*, const EventHeader*); };
struct Process {
    int64_t steady_time;
    uint32_t frames_count;
    const Transport* transport;
    const AudioBuffer* audio_inputs;
    AudioBuffer* audio_outputs;
    uint32_t audio_inputs_count, audio_outputs_count;
    const InputEvents* in_events;
    const OutputEvents* out_events;
};
struct Plugin {
    const Descriptor* desc;
    void* plugin_data;
    bool (*init)(const Plugin*);
    void (*destroy)(const Plugin*);
    bool (*activate)(const Plugin*, double, uint32_t, uint32_t);
    void (*deactivate)(const Plugin*);
    bool (*start_processing)(const Plugin*);
    void (*stop_processing)(const Plugin*);
    void (*reset)(const Plugin*);
    int32_t (*process)(const Plugin*, const Process*);
    const void* (*get_extension)(const Plugin*, const char*);
    void (*on_main_thread)(const Plugin*);
};
struct PluginFactory {
    uint32_t (*get_plugin_count)(const PluginFactory*);
    const Descriptor* (*get_plugin_descriptor)(const PluginFactory*, uint32_t);
    const Plugin* (*create_plugin)(const PluginFactory*, const Host*, const char*);
};
struct Entry {
    Version clap_version;
    bool (*init)(const char*);
    void (*deinit)();
    const void* (*get_factory)(const char*);
};
struct AraFactory {
    uint32_t (*get_factory_count)(const AraFactory*);
    const ARA::ARAFactory* (*get_ara_factory)(const AraFactory*, uint32_t);
    const char* (*get_plugin_id)(const AraFactory*, uint32_t);
};
struct AraPluginExtension {
    const ARA::ARAFactory* (*get_factory)(const Plugin*);
    const ARA::ARAPlugInExtensionInstance* (*bind_to_document_controller)(const Plugin*, ARA::ARADocumentControllerRef, ARA::ARAPlugInInstanceRoleFlags, ARA::ARAPlugInInstanceRoleFlags);
};
constexpr uint32_t kTransportHasSeconds = 1 << 2;
constexpr uint32_t kTransportPlaying = 1 << 4;
}  // namespace clap

const void* clapNoExtension(const clap::Host*, const char*) { return nullptr; }
void clapNothing(const clap::Host*) {}
uint32_t clapNoEvents(const clap::InputEvents*) { return 0; }
const clap::EventHeader* clapNoEvent(const clap::InputEvents*, uint32_t) { return nullptr; }
bool clapDropEvent(const clap::OutputEvents*, const clap::EventHeader*) { return true; }
const clap::Host gClapHost{{1, 2, 0}, nullptr, "ARA proof", "OpenPluginSDK", "", "1", &clapNoExtension, &clapNothing, &clapNothing, &clapNothing};

struct ClapInstance final : Instance {
    const clap::Plugin* plugin = nullptr;
    const clap::AraPluginExtension* ara = nullptr;
    int64_t steady = 0;
    std::vector<float> silent;

    ClapInstance(const clap::PluginFactory* factory, const char* id) {
        plugin = factory->create_plugin(factory, &gClapHost, id);
        CHECK(plugin && plugin->init(plugin));
        ara = static_cast<const clap::AraPluginExtension*>(plugin->get_extension(plugin, "org.ara-audio.ara.pluginextension/2"));
        CHECK(ara && ara->bind_to_document_controller);
    }
    ~ClapInstance() override { plugin->destroy(plugin); }
    const ARA::ARAPlugInExtensionInstance* bind(ARA::ARADocumentControllerRef controller, ARA::ARAPlugInInstanceRoleFlags assigned) override {
        return ara->bind_to_document_controller(plugin, controller, kAllRoles, assigned);
    }
    void activate() override {
        CHECK(plugin->activate(plugin, rate, 1, kBlock));
        CHECK(plugin->start_processing(plugin));
    }
    void deactivate() override {
        plugin->stop_processing(plugin);
        plugin->deactivate(plugin);
    }
    void render(int64_t position, int frames, float* left, float* right) override {
        silent.assign(static_cast<size_t>(2 * frames), 0.0f);
        float* in[2] = {silent.data(), silent.data() + frames};
        float* out[2] = {left, right};
        clap::AudioBuffer input{in, nullptr, 2, 0, 0};
        clap::AudioBuffer output{out, nullptr, 2, 0, 0};
        clap::Transport transport{};
        transport.header.size = sizeof(transport);
        transport.header.type = 9;  // CLAP_EVENT_TRANSPORT
        transport.flags = clap::kTransportPlaying | clap::kTransportHasSeconds;
        transport.song_pos_seconds = std::llround(static_cast<double>(position) / rate * static_cast<double>(int64_t{1} << 31));
        const clap::InputEvents events{nullptr, &clapNoEvents, &clapNoEvent};
        const clap::OutputEvents sink{nullptr, &clapDropEvent};
        clap::Process process{steady, static_cast<uint32_t>(frames), &transport, &input, &output, 1, 1, &events, &sink};
        steady += frames;
        CHECK(plugin->process(plugin, &process) == 1);  // CLAP_PROCESS_CONTINUE
    }
};

struct ClapFormat final : Format {
    void* handle = nullptr;
    const clap::Entry* entry = nullptr;
    const clap::PluginFactory* factory_ = nullptr;
    const clap::AraFactory* ara = nullptr;

    explicit ClapFormat(const char* bundle) {
        std::string path(bundle);
        while (!path.empty() && path.back() == '/') path.pop_back();
        std::string name = path.substr(path.find_last_of('/') + 1);
        name = name.substr(0, name.rfind(".clap"));
        handle = dlopen((path + "/Contents/MacOS/" + name).c_str(), RTLD_NOW | RTLD_LOCAL);
        CHECK(handle);
        entry = static_cast<const clap::Entry*>(dlsym(handle, "clap_entry"));
        CHECK(entry && entry->init(path.c_str()));
        factory_ = static_cast<const clap::PluginFactory*>(entry->get_factory("clap.plugin-factory"));
        ara = static_cast<const clap::AraFactory*>(entry->get_factory("org.ara-audio.ara.factory/2"));
        CHECK(factory_ && ara && ara->get_factory_count(ara) == 1);
    }
    ~ClapFormat() override { entry->deinit(); }
    const ARA::ARAFactory* factory() override { return ara->get_ara_factory(ara, 0); }
    std::unique_ptr<Instance> make() override { return std::make_unique<ClapInstance>(factory_, ara->get_plugin_id(ara, 0)); }
    void* symbol(const char* name) override { return dlsym(handle, name); }
};

// ---- the host's side of ARA -----------------------------------------------------------------------

struct Source {
    std::string id;
    std::vector<float> samples;  // every channel the same
    bool failing = false;        // every read of it fails
    ARA::ARAAudioSourceRef ref = nullptr;
    ARA::ARAAudioModificationRef modification = nullptr;
};

struct Reader {
    const Source* source;
    bool wide;
};

struct Archive {
    std::vector<uint8_t> bytes;
    const char* id = nullptr;
};

int gDocumentDataChanged = 0;

ARA::ARAAudioReaderHostRef ARA_CALL createReader(ARA::ARAAudioAccessControllerHostRef, ARA::ARAAudioSourceHostRef source, ARA::ARABool wide) {
    return reinterpret_cast<ARA::ARAAudioReaderHostRef>(new Reader{reinterpret_cast<const Source*>(source), wide != ARA::kARAFalse});
}
ARA::ARABool ARA_CALL readSamples(ARA::ARAAudioAccessControllerHostRef, ARA::ARAAudioReaderHostRef readerRef, ARA::ARASamplePosition position, ARA::ARASampleCount count, void* const buffers[]) {
    const auto* reader = reinterpret_cast<const Reader*>(readerRef);
    if (reader->source->failing) return ARA::kARAFalse;
    const auto& samples = reader->source->samples;
    for (ARA::ARASampleCount i = 0; i < count; ++i) {
        const ARA::ARASamplePosition at = position + i;
        const float x = at >= 0 && at < static_cast<ARA::ARASamplePosition>(samples.size()) ? samples[static_cast<size_t>(at)] : 0.0f;
        if (reader->wide) static_cast<double*>(buffers[0])[i] = x;
        else static_cast<float*>(buffers[0])[i] = x;
    }
    return ARA::kARATrue;
}
void ARA_CALL destroyReader(ARA::ARAAudioAccessControllerHostRef, ARA::ARAAudioReaderHostRef reader) { delete reinterpret_cast<Reader*>(reader); }
const ARA::ARAAudioAccessControllerInterface gAudioAccess{sizeof(ARA::ARAAudioAccessControllerInterface), &createReader, &readSamples, &destroyReader};

ARA::ARASize ARA_CALL archiveSize(ARA::ARAArchivingControllerHostRef, ARA::ARAArchiveReaderHostRef reader) { return reinterpret_cast<const Archive*>(reader)->bytes.size(); }
ARA::ARABool ARA_CALL readArchive(ARA::ARAArchivingControllerHostRef, ARA::ARAArchiveReaderHostRef reader, ARA::ARASize position, ARA::ARASize length, ARA::ARAByte buffer[]) {
    const auto& bytes = reinterpret_cast<const Archive*>(reader)->bytes;
    if (position > bytes.size() || length > bytes.size() - position) return ARA::kARAFalse;
    if (length) std::memcpy(buffer, bytes.data() + position, length);
    return ARA::kARATrue;
}
ARA::ARABool ARA_CALL writeArchive(ARA::ARAArchivingControllerHostRef, ARA::ARAArchiveWriterHostRef writer, ARA::ARASize position, ARA::ARASize length, const ARA::ARAByte buffer[]) {
    auto& bytes = reinterpret_cast<Archive*>(writer)->bytes;
    if (bytes.size() < position + length) bytes.resize(position + length);
    if (length) std::memcpy(bytes.data() + position, buffer, length);
    return ARA::kARATrue;
}
void ARA_CALL archivingProgress(ARA::ARAArchivingControllerHostRef, float) {}
ARA::ARAPersistentID ARA_CALL archiveId(ARA::ARAArchivingControllerHostRef, ARA::ARAArchiveReaderHostRef reader) { return reinterpret_cast<const Archive*>(reader)->id; }
const ARA::ARAArchivingControllerInterface gArchiving{sizeof(ARA::ARAArchivingControllerInterface), &archiveSize, &readArchive, &writeArchive, &archivingProgress, &archivingProgress, &archiveId};

void ARA_CALL analysisProgress(ARA::ARAModelUpdateControllerHostRef, ARA::ARAAudioSourceHostRef, ARA::ARAAnalysisProgressState, float) {}
void ARA_CALL sourceContentChanged(ARA::ARAModelUpdateControllerHostRef, ARA::ARAAudioSourceHostRef, const ARA::ARAContentTimeRange*, ARA::ARAContentUpdateFlags) {}
void ARA_CALL modificationContentChanged(ARA::ARAModelUpdateControllerHostRef, ARA::ARAAudioModificationHostRef, const ARA::ARAContentTimeRange*, ARA::ARAContentUpdateFlags) {}
void ARA_CALL regionContentChanged(ARA::ARAModelUpdateControllerHostRef, ARA::ARAPlaybackRegionHostRef, const ARA::ARAContentTimeRange*, ARA::ARAContentUpdateFlags) {}
void ARA_CALL documentDataChanged(ARA::ARAModelUpdateControllerHostRef) { ++gDocumentDataChanged; }
const ARA::ARAModelUpdateControllerInterface gModelUpdates{sizeof(ARA::ARAModelUpdateControllerInterface), &analysisProgress, &sourceContentChanged, &modificationContentChanged, &regionContentChanged, &documentDataChanged};

// One ARA document the host keeps: a musical context and two region sequences (lanes).
struct Document {
    const ARA::ARADocumentControllerInterface* dc = nullptr;
    ARA::ARADocumentControllerRef ref = nullptr;
    ARA::ARAMusicalContextRef context = nullptr;
    ARA::ARARegionSequenceRef lanes[2] = {};
    std::vector<std::unique_ptr<Source>> sources;
    std::vector<ARA::ARAPlaybackRegionRef> regions;

    Document(const ARA::ARAFactory* factory, const char* name) {
        static const ARA::ARADocumentControllerHostInstance host{
            sizeof(ARA::ARADocumentControllerHostInstance),
            nullptr, &gAudioAccess,
            nullptr, &gArchiving,
            nullptr, nullptr,
            nullptr, &gModelUpdates,
            nullptr, nullptr};
        ARA::ARADocumentProperties properties{sizeof(ARA::ARADocumentProperties), name};
        const ARA::ARADocumentControllerInstance* instance = factory->createDocumentControllerWithDocument(&host, &properties);
        CHECK(instance && instance->documentControllerInterface);
        dc = instance->documentControllerInterface;
        ref = instance->documentControllerRef;
        begin();
        ARA::ARAMusicalContextProperties contextProperties{sizeof(ARA::ARAMusicalContextProperties), nullptr, 0, nullptr};
        context = dc->createMusicalContext(ref, nullptr, &contextProperties);
        const char* names[2] = {"Lane 1", "Lane 2"};
        for (int i = 0; i < 2; ++i) {
            ARA::ARARegionSequenceProperties lane{sizeof(ARA::ARARegionSequenceProperties), names[i], i, context, nullptr};
            lanes[i] = dc->createRegionSequence(ref, nullptr, &lane);
        }
        end();
    }
    ~Document() {
        begin();
        for (auto region : regions) dc->destroyPlaybackRegion(ref, region);
        for (auto& source : sources) {
            dc->destroyAudioModification(ref, source->modification);
            dc->destroyAudioSource(ref, source->ref);
        }
        for (auto lane : lanes) dc->destroyRegionSequence(ref, lane);
        dc->destroyMusicalContext(ref, context);
        end();
        dc->destroyDocumentController(ref);
    }
    void begin() { dc->beginEditing(ref); }
    void end() { dc->endEditing(ref); }
    // Inside an edit.
    Source* add(const char* id, std::vector<float> samples, double rate = kRate, int channels = 1) {
        auto source = std::make_unique<Source>();
        source->id = id;
        source->samples = std::move(samples);
        ARA::ARAAudioSourceProperties properties{};
        properties.structSize = sizeof(properties);
        properties.name = id;
        properties.persistentID = id;
        properties.sampleCount = static_cast<ARA::ARASampleCount>(source->samples.size());
        properties.sampleRate = rate;
        properties.channelCount = channels;
        properties.merits64BitSamples = ARA::kARAFalse;
        source->ref = dc->createAudioSource(ref, reinterpret_cast<ARA::ARAAudioSourceHostRef>(source.get()), &properties);
        const std::string modificationId = source->id + "-edit";
        ARA::ARAAudioModificationProperties modification{sizeof(ARA::ARAAudioModificationProperties), nullptr, modificationId.c_str()};
        source->modification = dc->createAudioModification(ref, source->ref, nullptr, &modification);
        CHECK(source->ref && source->modification);
        sources.push_back(std::move(source));
        return sources.back().get();
    }
    static ARA::ARAPlaybackRegionProperties placed(ARA::ARARegionSequenceRef lane, double song, double from, double length, const char* name) {
        ARA::ARAPlaybackRegionProperties properties{};
        properties.structSize = sizeof(properties);
        properties.transformationFlags = ARA::kARAPlaybackTransformationNoChanges;
        properties.startInModificationTime = from;
        properties.durationInModificationTime = length;
        properties.startInPlaybackTime = song;
        properties.durationInPlaybackTime = length;
        properties.regionSequenceRef = lane;
        properties.name = name;
        return properties;
    }
    // Inside an edit.
    ARA::ARAPlaybackRegionRef region(Source* source, int lane, double song, double from, double length, const char* name) {
        const auto properties = placed(lanes[lane], song, from, length, name);
        ARA::ARAPlaybackRegionRef region = dc->createPlaybackRegion(ref, source->modification, nullptr, &properties);
        CHECK(region);
        regions.push_back(region);
        return region;
    }
    void move(ARA::ARAPlaybackRegionRef region, int lane, double song, double from, double length, const char* name) {
        const auto properties = placed(lanes[lane], song, from, length, name);
        dc->updatePlaybackRegionProperties(ref, region, &properties);
    }
    void destroy(ARA::ARAPlaybackRegionRef region) {
        dc->destroyPlaybackRegion(ref, region);
        regions.erase(std::find(regions.begin(), regions.end(), region));
    }
    void enable(Source* source) { dc->enableAudioSourceSamplesAccess(ref, source->ref, ARA::kARATrue); }
    Archive store(const ARA::ARAStoreObjectsFilter* filter) {
        Archive archive;
        CHECK(dc->storeObjectsToArchive(ref, reinterpret_cast<ARA::ARAArchiveWriterHostRef>(&archive), filter) == ARA::kARATrue);
        return archive;
    }
    // Inside an edit.
    bool restore(Archive& archive, const ARA::ARARestoreObjectsFilter* filter) {
        return dc->restoreObjectsFromArchive(ref, reinterpret_cast<ARA::ARAArchiveReaderHostRef>(&archive), filter) != ARA::kARAFalse;
    }
};

// ---- what the plugin must play, and what it says it knows ---------------------------------------

std::vector<float> sine(float amplitude, double hz, size_t frames, double rate = kRate) {
    std::vector<float> samples(frames);
    for (size_t i = 0; i < frames; ++i) samples[i] = static_cast<float>(amplitude * std::sin(2.0 * M_PI * hz * static_cast<double>(i) / rate));
    return samples;
}

float peakOf(const std::vector<float>& samples) {
    float peak = 0.0f;
    for (float x : samples) peak = std::max(peak, std::fabs(x));
    return peak;
}

int64_t sampleAt(double seconds) { return static_cast<int64_t>(std::floor(seconds * kRate + 0.5)); }

struct Play {
    const Source* source;
    double song, from, length;
    float peak;
};

constexpr int64_t kSongFrames = 3 * 48000;

std::vector<float> expected(const std::vector<Play>& plays) {
    const float target = std::pow(10.0f, -6.0f / 20.0f);
    std::vector<float> out(kSongFrames, 0.0f);
    for (const auto& play : plays) {
        const int64_t s0 = sampleAt(play.song), s1 = sampleAt(play.song + play.length), f0 = sampleAt(play.from);
        const float gain = target / play.peak;
        for (int64_t t = std::max<int64_t>(s0, 0); t < std::min(s1, kSongFrames); ++t) {
            const int64_t i = t - s0 + f0;
            if (i >= 0 && i < static_cast<int64_t>(play.source->samples.size())) out[static_cast<size_t>(t)] += play.source->samples[static_cast<size_t>(i)] * gain;
        }
    }
    return out;
}

// Plays the song through `instance` until its output is `want` on both channels (the plugin hands
// its audio thread new tables through a worker), or ten seconds.
// Song samples before `looseEnd` may differ by `loose` (a resampled source against the ideal one).
void expectPlayback(Instance& instance, const std::vector<float>& want, const char* what, double loose = 1e-6, int64_t looseEnd = 0) {
    std::vector<float> left(kBlock), right(kBlock);
    const auto start = std::chrono::steady_clock::now();
    double worst = 0.0;
    bool good = false;
    for (;;) {
        worst = 0.0;
        good = true;
        const auto song = static_cast<int64_t>(want.size());
        for (int64_t at = 0; at < song; at += kBlock) {
            const int frames = static_cast<int>(std::min<int64_t>(kBlock, song - at));
            instance.render(at, frames, left.data(), right.data());
            for (int i = 0; i < frames; ++i) {
                const double off = std::max(std::fabs(static_cast<double>(left[static_cast<size_t>(i)]) - want[static_cast<size_t>(at + i)]),
                                            std::fabs(static_cast<double>(right[static_cast<size_t>(i)]) - want[static_cast<size_t>(at + i)]));
                worst = std::max(worst, off);
                if (!(off < (at + i < looseEnd ? loose : 1e-6))) good = false;
            }
        }
        if (good) break;
        if (std::chrono::steady_clock::now() - start > std::chrono::seconds(10)) {
            std::fprintf(stderr, "ARA %s %s: the output is off by %.3g\n", gFormat, what, worst);
            std::exit(1);
        }
        std::this_thread::sleep_for(std::chrono::milliseconds(5));
    }
    std::printf("ARA %s %s: plays every region where it sits (largest difference %.3g)\n", gFormat, what, worst);
}

std::string report(Format& format) {
    auto fn = reinterpret_cast<size_t (*)(char*, size_t)>(format.symbol("op_stub_ara_report"));
    CHECK(fn);
    std::string text(fn(nullptr, 0) + 1, '\0');
    text.resize(fn(text.data(), text.size()));
    return text;
}

void expectReport(Format& format, const std::string& line) {
    const std::string text = report(format);
    if (text.find(line) == std::string::npos) {
        std::fprintf(stderr, "ARA %s: the plugin does not report \"%s\"; it reports:\n%s", gFormat, line.c_str(), text.c_str());
        std::exit(1);
    }
    std::printf("ARA %s report: %s\n", gFormat, line.c_str());
}

// The archive's container (docs/ARA.md): "OPAR", version, section count.
uint32_t sections(const Archive& archive) {
    CHECK(archive.bytes.size() >= 16 && std::memcmp(archive.bytes.data(), "OPAR", 4) == 0);
    uint32_t version = 0, count = 0;
    std::memcpy(&version, archive.bytes.data() + 4, 4);
    std::memcpy(&count, archive.bytes.data() + 8, 4);
    CHECK(version == 1);
    return count;
}

bool holds(const Archive& archive, const char* text) {
    return std::search(archive.bytes.begin(), archive.bytes.end(), text, text + std::strlen(text)) != archive.bytes.end();
}

// ---- the scenario -------------------------------------------------------------------------------

// A source at another sample rate than the instance (1.7): a renderer-only instance passes the
// shell's own playback through unprocessed, so its output is what the shell made of each source.
// A 1 kHz sine recorded at 44.1 kHz must come out as the 1 kHz sine at 48 kHz, where its region
// sits; a source at 48 kHz, in the same song, sample for sample as the host gave it.
void rates(Format& format, const ARA::ARAFactory* factory) {
    constexpr double kOther = 44100.0;
    const auto slow = sine(0.5f, 1000.0, 44100, kOther);
    const auto same = sine(0.25f, 660.0, 48000);
    auto doc = std::make_unique<Document>(factory, "Rates");
    doc->begin();
    Source* sourceSlow = doc->add("take-441", slow, kOther);
    Source* sourceSame = doc->add("take-48", same);
    // 0.2501 s is a whole sample at neither rate.
    ARA::ARAPlaybackRegionRef r1 = doc->region(sourceSlow, 0, 0.5, 0.2501, 0.5, "T1");
    ARA::ARAPlaybackRegionRef r2 = doc->region(sourceSame, 1, 2.0, 0.5, 0.25, "T2");
    doc->end();
    doc->enable(sourceSlow);
    doc->enable(sourceSame);

    std::vector<float> want(kSongFrames, 0.0f);
    const int64_t s0 = sampleAt(0.5), s1 = sampleAt(0.5 + 0.5), f0 = sampleAt(0.2501);
    for (int64_t t = s0; t < s1; ++t) want[static_cast<size_t>(t)] = static_cast<float>(0.5 * std::sin(2.0 * M_PI * 1000.0 * static_cast<double>(t - s0 + f0) / kRate));
    const int64_t u0 = sampleAt(2.0), u1 = sampleAt(2.25), g0 = sampleAt(0.5);
    for (int64_t t = u0; t < u1; ++t) want[static_cast<size_t>(t)] = same[static_cast<size_t>(t - u0 + g0)];

    // The region is assigned before the rate is known (activate), as CLAP binds.
    auto early = format.make();
    const ARA::ARAPlugInExtensionInstance* bound = early->bind(doc->ref, ARA::kARAPlaybackRendererRole);
    CHECK(bound && bound->playbackRendererInterface && !bound->editorRendererInterface && !bound->editorViewInterface);
    bound->playbackRendererInterface->addPlaybackRegion(bound->playbackRendererRef, r1);
    bound->playbackRendererInterface->addPlaybackRegion(bound->playbackRendererRef, r2);
    early->activate();
    expectPlayback(*early, want, "44.1 kHz source in a 48 kHz instance", 2e-5, u0);
    early->deactivate();
    early.reset();

    // And after it: an active renderer is given the region.
    auto late = format.make();
    bound = late->bind(doc->ref, ARA::kARAPlaybackRendererRole);
    CHECK(bound && bound->playbackRendererInterface);
    late->activate();
    bound->playbackRendererInterface->addPlaybackRegion(bound->playbackRendererRef, r1);
    bound->playbackRendererInterface->addPlaybackRegion(bound->playbackRendererRef, r2);
    expectPlayback(*late, want, "44.1 kHz source assigned to an active instance", 2e-5, u0);

    // The host changes the samples: the copy at 48 kHz follows (2 kHz now, not the old 1 kHz).
    sourceSlow->samples = sine(0.5f, 2000.0, 44100, kOther);
    doc->dc->updateAudioSourceContent(doc->ref, sourceSlow->ref, nullptr, ARA::kARAContentUpdateEverythingChanged);
    for (int64_t t = s0; t < s1; ++t) want[static_cast<size_t>(t)] = static_cast<float>(0.5 * std::sin(2.0 * M_PI * 2000.0 * static_cast<double>(t - s0 + f0) / kRate));
    expectPlayback(*late, want, "44.1 kHz source with new samples", 2e-5, u0);
    late->deactivate();
    late.reset();
    doc.reset();

    // One 44.1 kHz source, one region (0.5 s into the song, from 0.25 s, 0.5 s long), and the
    // instance's rate changed with the source enabled: each rate hears the 1 kHz at that rate, so
    // no copy made for another rate is played; at 44.1 kHz the source itself.
    auto tone = [](double rate, double hz) {
        const auto at = [rate](double seconds) { return static_cast<int64_t>(std::floor(seconds * rate + 0.5)); };
        std::vector<float> w(static_cast<size_t>(at(1.5)), 0.0f);
        for (int64_t t = at(0.5); t < at(1.0); ++t) w[static_cast<size_t>(t)] = static_cast<float>(0.5 * std::sin(2.0 * M_PI * hz * static_cast<double>(t - at(0.5) + at(0.25)) / rate));
        return w;
    };
    auto give = [](Instance& instance, Document& d, ARA::ARAPlaybackRegionRef region) {
        const ARA::ARAPlugInExtensionInstance* b = instance.bind(d.ref, ARA::kARAPlaybackRendererRole);
        CHECK(b && b->playbackRendererInterface);
        b->playbackRendererInterface->addPlaybackRegion(b->playbackRendererRef, region);
    };
    const int64_t all = int64_t{1} << 40;
    {
        Document d(factory, "Rate changes");
        d.begin();
        Source* s = d.add("take-441", slow, kOther);
        ARA::ARAPlaybackRegionRef r = d.region(s, 0, 0.5, 0.25, 0.5, "T3");
        d.end();
        d.enable(s);
        auto x = format.make();
        give(*x, d, r);
        for (double rate : {48000.0, 96000.0, 48000.0, 44100.0, 48000.0}) {
            x->rate = rate;
            x->activate();
            expectPlayback(*x, tone(rate, 1000.0), rate == 96000.0 ? "44.1 kHz source at 96 kHz" : rate == 44100.0 ? "44.1 kHz source at its own rate" : "44.1 kHz source at 48 kHz again", rate == kOther ? 1e-6 : 2e-5, all);
            x->deactivate();
        }
        // Two instances at two rates on the one source, each its own copy; then one alone.
        auto y = format.make();
        give(*y, d, r);
        y->rate = 96000.0;
        x->activate();
        y->activate();
        expectPlayback(*x, tone(48000.0, 1000.0), "two instances, the one at 48 kHz", 2e-5, all);
        expectPlayback(*y, tone(96000.0, 1000.0), "two instances, the one at 96 kHz", 2e-5, all);
        expectPlayback(*x, tone(48000.0, 1000.0), "two instances, the one at 48 kHz again", 2e-5, all);
        y->deactivate();
        y.reset();
        expectPlayback(*x, tone(48000.0, 1000.0), "the instance at 48 kHz alone", 2e-5, all);
        x->deactivate();
    }
    // A source without channels is silent (not a division by nothing), at the instance's rate
    // and at another.
    for (double rate : {kRate, kOther}) {
        Document d(factory, "No channels");
        d.begin();
        Source* s = d.add("take-0", same, rate, 0);
        ARA::ARAPlaybackRegionRef r = d.region(s, 0, 0.5, 0.25, 0.5, "T4");
        d.end();
        d.enable(s);
        auto x = format.make();
        give(*x, d, r);
        x->activate();
        expectPlayback(*x, std::vector<float>(72000, 0.0f), rate == kRate ? "source without channels" : "source without channels at another rate");
        x->deactivate();
    }
    // The end of an edit that changed a long 44.1 kHz source: while its copy is made, an instance
    // on another source goes on playing, and the long one plays nothing or its new samples.
    {
        Document d(factory, "Edit end");
        d.begin();
        Source* near = d.add("take-near", std::vector<float>(4 * 48000, 0.25f));
        Source* far = d.add("take-far", std::vector<float>(120 * 44100, 0.3f), kOther);
        ARA::ARAPlaybackRegionRef rn = d.region(near, 0, 0.0, 0.0, 4.0, "T5");
        // From 1 s in: the step at the source's start rings, as any band-limited step does.
        ARA::ARAPlaybackRegionRef rf = d.region(far, 1, 0.0, 1.0, 100.0, "T6");
        d.end();
        d.enable(near);
        d.enable(far);
        auto x = format.make(), y = format.make();
        give(*x, d, rn);
        give(*y, d, rf);
        x->activate();
        y->activate();
        expectPlayback(*x, std::vector<float>(48000, 0.25f), "the near source");
        expectPlayback(*y, std::vector<float>(48000, 0.3f), "the far source", 1e-4, all);
        std::atomic<bool> stop{false}, edited{false}, ending{false};
        std::atomic<int> heard{0}, blocks{0}, wrong{0};
        std::thread audio([&] {
            std::vector<float> l(kBlock), r(kBlock);
            // An Audio Unit renders a time stamp once: the position moves on, inside both regions.
            for (int64_t at = 48000; !stop.load(); at = at < 96000 ? at + kBlock : 48000) {
                const bool wasEdited = edited.load(), wasEnding = ending.load();
                x->render(at, kBlock, l.data(), r.data());
                if (wasEnding && ending.load()) (l[kBlock - 1] != 0.0f ? heard : blocks).fetch_add(1);
                y->render(at, kBlock, l.data(), r.data());
                // The passthrough fades in over the first blocks, so only the last sample counts.
                if (wasEdited && l[kBlock - 1] != 0.0f && std::fabs(l[kBlock - 1] - 0.1f) > 1e-4f) wrong.fetch_add(1);
                std::this_thread::sleep_for(std::chrono::microseconds(200));
            }
        });
        d.begin();
        far->samples.assign(far->samples.size(), 0.1f);
        d.dc->updateAudioSourceContent(d.ref, far->ref, nullptr, ARA::kARAContentUpdateEverythingChanged);
        edited.store(true);
        ending.store(true);
        d.end();
        ending.store(false);
        stop.store(true);
        audio.join();
        // Held off only while a copy is put in: nine blocks in ten at the least are heard.
        if (heard.load() < 9 * blocks.load() || heard.load() == 0 || wrong.load() != 0) {
            std::fprintf(stderr, "ARA %s edit end: the near source was heard in %d blocks and silent in %d while the copy was made, the far one played %d wrong blocks\n", gFormat, heard.load(), blocks.load(), wrong.load());
            std::exit(1);
        }
        std::printf("ARA %s edit end: the near source played on (%d blocks, %d silent) while the far one was resampled\n", gFormat, heard.load(), blocks.load());
        expectPlayback(*y, std::vector<float>(48000, 0.1f), "the far source with new samples", 1e-4, all);
        x->deactivate();
        y->deactivate();
    }
}

void run(Format& format) {
    const ARA::ARAFactory* factory = format.factory();
    CHECK(factory && factory->documentArchiveID);
    const ARA::ARAAPIGeneration generation = std::min<ARA::ARAAPIGeneration>(factory->highestSupportedApiGeneration, ARA::kARAAPIGeneration_2_3_Final);
    CHECK(generation >= factory->lowestSupportedApiGeneration && generation >= ARA::kARAAPIGeneration_2_0_Final);
    const ARA::ARAInterfaceConfiguration configuration{sizeof(ARA::ARAInterfaceConfiguration), generation, nullptr};
    factory->initializeARAWithConfiguration(&configuration);

    const auto a = sine(0.5f, 440.0, 48000);
    const auto b = sine(0.25f, 660.0, 48000);
    const float peakA = peakOf(a), peakB = peakOf(b);
    auto doc = std::make_unique<Document>(factory, "Song");
    doc->begin();
    Source* sourceA = doc->add("take-a", a);
    Source* sourceB = doc->add("take-b", b);
    ARA::ARAPlaybackRegionRef r1 = doc->region(sourceA, 0, 0.5, 0.25, 0.5, "R1");
    ARA::ARAPlaybackRegionRef r2 = doc->region(sourceB, 1, 2.0, 0.5, 0.25, "R2");
    ARA::ARAPlaybackRegionRef r3 = doc->region(sourceA, 1, 1.25, 0.0, 0.25, "R3");
    doc->end();
    doc->enable(sourceA);
    doc->enable(sourceB);

    // The player: every role; R1 and R2 to render. It analyses both sources once and plays them.
    auto player = format.make();
    const ARA::ARAPlugInExtensionInstance* playing = player->bind(doc->ref, kAllRoles);
    CHECK(playing && playing->playbackRendererInterface && playing->editorRendererInterface && playing->editorViewInterface);
    playing->playbackRendererInterface->addPlaybackRegion(playing->playbackRendererRef, r1);
    playing->playbackRendererInterface->addPlaybackRegion(playing->playbackRendererRef, r2);
    player->activate();
    expectPlayback(*player, expected({{sourceA, 0.5, 0.25, 0.5, peakA}, {sourceB, 2.0, 0.5, 0.25, peakB}}), "first song");
    expectReport(format, "link roles=PEV playback=R1,R2 editor=- view=- document=2");
    expectReport(format, "measured=2 clips=2");
    doc->dc->notifyModelUpdates(doc->ref);
    CHECK(gDocumentDataChanged > 0);
    std::printf("ARA %s: the host heard notifyDocumentDataChanged %d time(s)\n", gFormat, gDocumentDataChanged);

    // The editor: editor renderer (R1 by region, lane 2 by sequence) and view (the selection, R3).
    auto editor = format.make();
    const ARA::ARAPlugInExtensionInstance* editing = editor->bind(doc->ref, ARA::kARAEditorRendererRole | ARA::kARAEditorViewRole);
    CHECK(editing && !editing->playbackRendererInterface && editing->editorRendererInterface && editing->editorViewInterface);
    editing->editorRendererInterface->addPlaybackRegion(editing->editorRendererRef, r1);
    editing->editorRendererInterface->addRegionSequence(editing->editorRendererRef, doc->lanes[1]);
    const ARA::ARAViewSelection selection{sizeof(ARA::ARAViewSelection), 1, &r3, 0, nullptr, nullptr};
    editing->editorViewInterface->notifySelection(editing->editorViewRef, &selection);
    editor->activate();
    expectReport(format, "link roles=-EV playback=- editor=R1,R2,R3 view=R3 document=2");
    expectReport(format, "measured=2 clips=2");
    // The selection a lane: the view's regions are the lane's (ARA's effective selection).
    ARA::ARARegionSequenceRef lane = doc->lanes[1];
    const ARA::ARAViewSelection byLane{sizeof(ARA::ARAViewSelection), 0, nullptr, 1, &lane, nullptr};
    editing->editorViewInterface->notifySelection(editing->editorViewRef, &byLane);
    expectReport(format, "link roles=-EV playback=- editor=R1,R2,R3 view=R2,R3 document=2");

    // A region moved while playing.
    doc->begin();
    doc->move(r1, 0, 1.0, 0.25, 0.5, "R1");
    doc->end();
    expectPlayback(*player, expected({{sourceA, 1.0, 0.25, 0.5, peakA}, {sourceB, 2.0, 0.5, 0.25, peakB}}), "R1 moved");

    // One region removed and one added while the player is inactive, as ARA asks.
    player->deactivate();
    playing->playbackRendererInterface->removePlaybackRegion(playing->playbackRendererRef, r2);
    doc->begin();
    doc->destroy(r2);
    ARA::ARAPlaybackRegionRef r4 = doc->region(sourceB, 1, 2.5, 0.0, 0.25, "R4");
    doc->end();
    playing->playbackRendererInterface->addPlaybackRegion(playing->playbackRendererRef, r4);
    player->activate();
    expectPlayback(*player, expected({{sourceA, 1.0, 0.25, 0.5, peakA}, {sourceB, 2.5, 0.0, 0.25, peakB}}), "R2 removed, R4 added");
    expectReport(format, "link roles=PEV playback=R1,R4 editor=- view=- document=2");
    // R4 went onto the selected lane with no new selection: it joins the view, as the editor's lane.
    expectReport(format, "link roles=-EV playback=- editor=R1,R3,R4 view=R3,R4 document=2");

    // The archive: whole, and in part (take-a alone, no document data).
    Archive whole = doc->store(nullptr);
    CHECK(sections(whole) == 3 && holds(whole, "take-a") && holds(whole, "take-b"));
    const ARA::ARAStoreObjectsFilter onlyA{sizeof(ARA::ARAStoreObjectsFilter), ARA::kARAFalse, 1, &sourceA->ref, 0, nullptr};
    Archive partial = doc->store(&onlyA);
    CHECK(sections(partial) == 1 && holds(partial, "take-a") && !holds(partial, "take-b"));
    whole.id = partial.id = factory->documentArchiveID;
    std::printf("ARA %s archive: %zu bytes whole (document and two sources), %zu for take-a alone\n", gFormat, whole.bytes.size(), partial.bytes.size());

    player->deactivate();
    editor->deactivate();
    player.reset();
    editor.reset();
    if (report(format).find("link ") != std::string::npos) {
        std::fprintf(stderr, "ARA %s: links outlive their instances:\n%s", gFormat, report(format).c_str());
        std::exit(1);
    }
    doc.reset();

    // The session again: take-a now holds other (quieter) audio under the same persistent ID. The
    // archive is restored while the host builds the document, so the plugin takes the stored peak
    // of take-a and measures nothing; its output shows which peak it used.
    auto quieter = a;
    for (auto& x : quieter) x *= 0.5f;
    auto again = std::make_unique<Document>(factory, "Song again");
    again->begin();
    Source* sourceA2 = again->add("take-a", quieter);
    Source* sourceB2 = again->add("take-b", b);
    ARA::ARAPlaybackRegionRef s1 = again->region(sourceA2, 0, 0.0, 0.0, 0.5, "S1");
    ARA::ARAPlaybackRegionRef s2 = again->region(sourceB2, 1, 1.0, 0.0, 0.5, "S2");
    CHECK(again->restore(whole, nullptr));
    again->end();
    again->enable(sourceA2);
    again->enable(sourceB2);
    // A damaged archive is refused whole and changes nothing; an empty one holds nothing.
    Archive damaged = whole;
    damaged.bytes[damaged.bytes.size() / 2] ^= 0x5A;
    Archive empty;
    empty.id = factory->documentArchiveID;
    again->begin();
    CHECK(!again->restore(damaged, nullptr));
    CHECK(again->restore(empty, nullptr));
    again->end();
    std::printf("ARA %s archive: restored into a new document; a damaged one refused, an empty one accepted\n", gFormat);

    auto reopened = format.make();
    const ARA::ARAPlugInExtensionInstance* replaying = reopened->bind(again->ref, kAllRoles);
    CHECK(replaying && replaying->playbackRendererInterface);
    replaying->playbackRendererInterface->addPlaybackRegion(replaying->playbackRendererRef, s1);
    replaying->playbackRendererInterface->addPlaybackRegion(replaying->playbackRendererRef, s2);
    reopened->activate();
    expectPlayback(*reopened, expected({{sourceA2, 0.0, 0.0, 0.5, peakA}, {sourceB2, 1.0, 0.0, 0.5, peakB}}), "after the restore, with the stored peaks");
    expectReport(format, "link roles=PEV playback=S1,S2 editor=- view=- document=2");
    expectReport(format, "measured=2 ");

    // The host restores take-a's part onto take-b (a clip imported under another ID), without the
    // document data: take-b now plays with take-a's stored peak, the document data is unchanged.
    ARA::ARAPersistentID archived[1] = {"take-a"};
    ARA::ARAPersistentID current[1] = {"take-b"};
    const ARA::ARARestoreObjectsFilter mapping{sizeof(ARA::ARARestoreObjectsFilter), ARA::kARAFalse, 1, archived, current, 0, nullptr, nullptr};
    again->begin();
    CHECK(again->restore(partial, &mapping));
    again->end();
    expectPlayback(*reopened, expected({{sourceA2, 0.0, 0.0, 0.5, peakA}, {sourceB2, 1.0, 0.0, 0.5, peakA}}), "after a mapped partial restore");
    expectReport(format, "link roles=PEV playback=S1,S2 editor=- view=- document=2");

    // A source whose reads fail: the plugin hears it is not readable and measures nothing (no
    // result of silence stored); once the host updates its content and the read succeeds, it is.
    again->begin();
    Source* sourceC = again->add("take-c", sine(0.4f, 330.0, 48000));
    again->end();
    sourceC->failing = true;
    again->enable(sourceC);
    expectReport(format, "measured=2 ");
    expectReport(format, "link roles=PEV playback=S1,S2 editor=- view=- document=2");
    sourceC->failing = false;
    again->begin();
    again->dc->updateAudioSourceContent(again->ref, sourceC->ref, nullptr, ARA::kARAContentUpdateEverythingChanged);
    again->end();
    expectReport(format, "measured=3 ");
    expectReport(format, "link roles=PEV playback=S1,S2 editor=- view=- document=3");

    reopened->deactivate();
    reopened.reset();
    again.reset();
    rates(format, factory);
    factory->uninitializeARA();
}

// Any plugin: the document's steps, every block finite, something played where the regions sit.
void smoke(Format& format) {
    const ARA::ARAFactory* factory = format.factory();
    CHECK(factory && factory->documentArchiveID);
    const ARA::ARAAPIGeneration generation = std::min<ARA::ARAAPIGeneration>(factory->highestSupportedApiGeneration, ARA::kARAAPIGeneration_2_3_Final);
    CHECK(generation >= factory->lowestSupportedApiGeneration && generation >= ARA::kARAAPIGeneration_2_0_Final);
    const ARA::ARAInterfaceConfiguration configuration{sizeof(ARA::ARAInterfaceConfiguration), generation, nullptr};
    factory->initializeARAWithConfiguration(&configuration);
    auto doc = std::make_unique<Document>(factory, "Smoke");
    doc->begin();
    Source* a = doc->add("take-a", sine(0.5f, 440.0, 48000));
    Source* b = doc->add("take-b", sine(0.25f, 660.0, 48000));
    ARA::ARAPlaybackRegionRef r1 = doc->region(a, 0, 0.5, 0.25, 0.5, "R1");
    ARA::ARAPlaybackRegionRef r2 = doc->region(b, 1, 2.0, 0.5, 0.25, "R2");
    doc->end();
    doc->enable(a);
    doc->enable(b);
    auto instance = format.make();
    const ARA::ARAPlugInExtensionInstance* bound = instance->bind(doc->ref, kAllRoles);
    CHECK(bound && bound->playbackRendererInterface);
    bound->playbackRendererInterface->addPlaybackRegion(bound->playbackRendererRef, r1);
    bound->playbackRendererInterface->addPlaybackRegion(bound->playbackRendererRef, r2);
    instance->activate();
    // Plays the song, every sample finite; the loudest sample inside [from, to) seconds.
    auto play = [&](double from, double to) {
        std::vector<float> left(kBlock), right(kBlock);
        float loudest = 0.0f;
        for (int64_t at = 0; at < kSongFrames; at += kBlock) {
            const int frames = static_cast<int>(std::min<int64_t>(kBlock, kSongFrames - at));
            instance->render(at, frames, left.data(), right.data());
            for (int i = 0; i < frames; ++i) {
                CHECK(std::isfinite(left[static_cast<size_t>(i)]) && std::isfinite(right[static_cast<size_t>(i)]));
                const int64_t t = at + i;
                if (t >= sampleAt(from) && t < sampleAt(to)) loudest = std::max(loudest, std::fabs(left[static_cast<size_t>(i)]));
            }
        }
        return loudest;
    };
    for (int pass = 0; pass < 4 && play(0.5, 1.0) == 0.0f; ++pass) {}
    CHECK(play(0.5, 1.0) > 0.0f);
    doc->begin();
    doc->move(r1, 0, 1.0, 0.25, 0.5, "R1");
    doc->end();
    CHECK(play(1.0, 1.5) > 0.0f);
    instance->deactivate();
    bound->playbackRendererInterface->removePlaybackRegion(bound->playbackRendererRef, r2);
    doc->begin();
    doc->destroy(r2);
    ARA::ARAPlaybackRegionRef r4 = doc->region(b, 1, 2.5, 0.0, 0.25, "R4");
    doc->end();
    bound->playbackRendererInterface->addPlaybackRegion(bound->playbackRendererRef, r4);
    instance->activate();
    CHECK(play(2.5, 2.75) > 0.0f);
    std::printf("ARA %s smoke: regions played where they sit, moved, removed and added\n", gFormat);
    Archive archive = doc->store(nullptr);
    archive.id = factory->documentArchiveID;
    instance->deactivate();
    instance.reset();
    doc.reset();
    auto again = std::make_unique<Document>(factory, "Smoke again");
    again->begin();
    again->add("take-a", sine(0.5f, 440.0, 48000));
    CHECK(again->restore(archive, nullptr));
    again->end();
    std::printf("ARA %s smoke: archive of %zu bytes stored and restored into a new document\n", gFormat, archive.bytes.size());
    again.reset();
    factory->uninitializeARA();
}

}  // namespace

int main(int argc, char** argv) {
    CHECK(argc == 3 || (argc == 4 && std::strcmp(argv[3], "smoke") == 0));
    gFormat = argv[1];
    std::unique_ptr<Format> format;
    if (std::strcmp(argv[1], "vst3") == 0) format = std::make_unique<Vst3Format>(argv[2]);
    else if (std::strcmp(argv[1], "au") == 0) format = std::make_unique<AuFormat>(argv[2]);
    else if (std::strcmp(argv[1], "clap") == 0) format = std::make_unique<ClapFormat>(argv[2]);
    CHECK(format);
    if (argc == 4) {
        smoke(*format);
        std::printf("ARA %s smoke passed\n", gFormat);
        return 0;
    }
    run(*format);
    std::printf("ARA %s proof passed\n", gFormat);
    return 0;
}
