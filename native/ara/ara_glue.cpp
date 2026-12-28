// SPDX-License-Identifier: MIT
// ARA 2 for the VST3, Audio Unit and CLAP entries: see ara_glue.h. The region rendering follows the
// ARA SDK examples' test plug-in (Celemony Software GmbH, Apache 2.0).
#if OP_HAS_ARA

#include "ara_glue.h"

#include <algorithm>
#include <cstring>
#include <memory>
#include <new>
#include <string>
#include <thread>

#include "op_shell.h"

#if OP_ARA_VST3
ARA_DISABLE_VST3_WARNINGS_BEGIN
DEF_CLASS_IID(ARA::IMainFactory)
DEF_CLASS_IID(ARA::IPlugInEntryPoint)
DEF_CLASS_IID(ARA::IPlugInEntryPoint2)
IMPLEMENT_FUNKNOWN_METHODS(openplugin_ara::MainFactory, ARA::IMainFactory, ARA::IMainFactory::iid)
ARA_DISABLE_VST3_WARNINGS_END
#endif

namespace openplugin_ara {
namespace {

struct Identity {
    std::string name, vendor, version, url, factoryId, archiveId;
    Identity() {
        OpShellInfo info{};
        std::memset(&info, 0, sizeof(info));
        op_shell_info(&info);
        name = info.name;
        vendor = info.vendor;
        version = info.version;
        const char* page = op_ara_url();
        url = page && *page ? page : "https://www.ara-audio.org";
        factoryId = std::string(info.id) + ".ara.factory";
        archiveId = std::string(info.id) + ".ara.archive.1";
    }
};

const Identity& identity() {
    static const Identity id;
    return id;
}

// Keys for the plugin's library (ABI 11): unique in the process while it runs.
uint64_t nextKey() noexcept {
    static std::atomic<uint64_t> next{1};
    return next.fetch_add(1, std::memory_order_relaxed);
}

// One audio source: its samples, read once when the host enables access.
class Source : public ARA::PlugIn::AudioSource {
public:
    using ARA::PlugIn::AudioSource::AudioSource;
    // A read the host reports as failed leaves nothing behind: no copy, nothing analysed or played,
    // and the model hears the samples are not readable (describe) until a later read succeeds.
    void read() {
        const auto channels = static_cast<size_t>(std::max<ARA::ARAChannelCount>(getChannelCount(), 0));
        const auto frames = static_cast<size_t>(std::max<ARA::ARASampleCount>(getSampleCount(), 0));
        copies_.clear();
        cache_.assign(channels * frames, 0.0f);
        std::vector<void*> ptrs(channels);
        for (size_t c = 0; c < channels; ++c) ptrs[c] = cache_.data() + c * frames;
        bool ok = true;
        if (channels && frames) {
            ARA::PlugIn::HostAudioReader reader(this);
            ok = reader.readAudioSamples(0, static_cast<ARA::ARASampleCount>(frames), ptrs.data());
        }
        if (!ok) {
            drop();
            failed_ = true;
            return;
        }
        frames_ = frames;
        channels_ = channels;
        failed_ = false;
    }
    void drop() {
        copies_.clear();
        cache_.clear();
        cache_.shrink_to_fit();
        frames_ = 0;
        channels_ = 0;
        failed_ = false;
    }
    // The plugin sees each source once per change of its samples.
    void analyze() {
        if (!frames_ || !channels_) return;
        std::vector<const float*> ptrs(channels_);
        for (size_t c = 0; c < channels_; ++c) ptrs[c] = cache_.data() + c * frames_;
        op_ara_analyze(getPersistentID().c_str(), static_cast<uint32_t>(channels_), static_cast<uint64_t>(frames_), getSampleRate(), ptrs.data());
    }
    const float* channel(size_t c) const { return cache_.data() + c * frames_; }
    size_t frames() const { return frames_; }
    size_t channels() const { return channels_; }

    // The source at a renderer's rate, for a renderer at another rate than the source's: every
    // channel resampled by the plugin's library (op_shell_ara_resample). The copies change on the
    // ARA model thread only and with the renderers' gate closed (Controller::prepare, read, drop),
    // where they are freed too; a renderer only reads one.
    struct Copy {
        double from = 0.0, rate = 0.0;
        size_t frames = 0;
        std::vector<float> data;
        const float* channel(size_t c) const { return data.data() + c * frames; }
    };
    const Copy* copy(double rate) const noexcept {
        for (const Copy& c : copies_)
            if (c.rate == rate && c.from == getSampleRate()) return &c;
        return nullptr;
    }
    // A copy no renderer plays any more (or of a rate the source no longer has)?
    bool hasStale(const std::vector<double>& wanted) const noexcept {
        for (const Copy& c : copies_)
            if (c.from != getSampleRate() || std::find(wanted.begin(), wanted.end(), c.rate) == wanted.end()) return true;
        return false;
    }
    // Gate closed.
    void dropStale(const std::vector<double>& wanted) noexcept {
        copies_.erase(std::remove_if(copies_.begin(), copies_.end(), [&](const Copy& c) { return c.from != getSampleRate() || std::find(wanted.begin(), wanted.end(), c.rate) == wanted.end(); }), copies_.end());
    }
    // Gate open or closed: reads the source's own copy only. False when the library refuses the
    // rates (or is from before ABI 15) or there is no memory: the source then plays as silence.
    bool resample(double rate, Copy& out) const noexcept {
        const double from = getSampleRate();
        const uint64_t frames = frames_ && channels_ ? op_shell_ara_resample(nullptr, frames_, from, rate, nullptr, 0) : 0;
        if (!frames || frames > SIZE_MAX / sizeof(float) / channels_) return false;
        try {
            out.data.assign(static_cast<size_t>(frames) * channels_, 0.0f);
        } catch (...) {
            return false;
        }
        out.from = from;
        out.rate = rate;
        out.frames = static_cast<size_t>(frames);
        for (size_t c = 0; c < channels_; ++c)
            if (op_shell_ara_resample(channel(c), frames_, from, rate, out.data.data() + c * out.frames, frames) != frames) return false;
        return true;
    }
    // Gate closed. False without memory for the list.
    bool keep(Copy&& copy) noexcept {
        try {
            copies_.push_back(std::move(copy));
        } catch (...) {
            return false;
        }
        return true;
    }

    uint64_t key() const noexcept { return key_; }
    // Told to the library (didAddAudioSourceToDocument): the property hooks that run while
    // the host creates the source come before it and are not news.
    bool announced = false;
    // The source as the library hears it. The strings are the source's own, valid during the call.
    OpAraSource describe() const noexcept {
        OpAraSource s{};
        s.struct_size = sizeof(s);
        s.flags = (isSampleAccessEnabled() && !failed_ ? OP_ARA_SOURCE_READABLE : 0u) | (isDeactivatedForUndoHistory() ? OP_ARA_SOURCE_DEACTIVATED : 0u);
        s.key = key_;
        s.persistent_id = getPersistentID().c_str();
        s.name = getName();
        s.sample_rate = getSampleRate();
        s.sample_count = getSampleCount();
        s.channels = static_cast<uint32_t>(std::max<ARA::ARAChannelCount>(getChannelCount(), 0));
        return s;
    }

private:
    std::vector<float> cache_;
    std::vector<Copy> copies_;
    size_t frames_ = 0, channels_ = 0;
    bool failed_ = false;
    const uint64_t key_ = nextKey();
};

class Sequence : public ARA::PlugIn::RegionSequence {
public:
    using ARA::PlugIn::RegionSequence::RegionSequence;
    uint64_t key() const noexcept { return key_; }

private:
    const uint64_t key_ = nextKey();
};

class Region : public ARA::PlugIn::PlaybackRegion {
public:
    using ARA::PlugIn::PlaybackRegion::PlaybackRegion;
    uint64_t key() const noexcept { return key_; }
    // As Source::announced (didAddPlaybackRegionToAudioModification).
    bool announced = false;
    OpAraRegion describe() const noexcept {
        OpAraRegion r{};
        r.struct_size = sizeof(r);
        r.flags = (isTimestretchEnabled() ? OP_ARA_REGION_TIME_STRETCH : 0u) | (isTimeStretchReflectingTempo() ? OP_ARA_REGION_STRETCH_FOLLOWS_TEMPO : 0u) |
                  (hasContentBasedFadeAtHead() ? OP_ARA_REGION_FADE_AT_HEAD : 0u) | (hasContentBasedFadeAtTail() ? OP_ARA_REGION_FADE_AT_TAIL : 0u);
        r.key = key_;
        r.source = getAudioModification()->getAudioSource<const Source>()->key();
        const auto* sequence = getRegionSequence<const Sequence>();
        r.sequence = sequence ? sequence->key() : 0;
        r.start_in_song = getStartInPlaybackTime();
        r.duration_in_song = getDurationInPlaybackTime();
        r.start_in_source = getStartInAudioModificationTime();
        r.duration_in_source = getDurationInAudioModificationTime();
        r.name = getName();
        return r;
    }

private:
    const uint64_t key_ = nextKey();
};

// Tells an instance's link the regions (and, for the editor renderer, sequences) of a role.
void assign(uint64_t link, uint32_t role, const std::vector<ARA::PlugIn::PlaybackRegion*>& regions, const std::vector<ARA::PlugIn::RegionSequence*>* sequences) noexcept {
    if (!link) return;
    std::vector<uint64_t> r;
    std::vector<uint64_t> s;
    r.reserve(regions.size());
    for (const auto* region : regions) r.push_back(static_cast<const Region*>(region)->key());
    if (sequences) {
        for (const auto* sequence : *sequences) s.push_back(static_cast<const Sequence*>(sequence)->key());
    }
    op_ara_link_assign(link, role, r.data(), r.size(), s.data(), s.size());
}

// The editor renderer: the regions and sequences the host assigns go to the instance's link.
class Editor : public ARA::PlugIn::EditorRenderer {
public:
    using ARA::PlugIn::EditorRenderer::EditorRenderer;
    void setLink(uint64_t link) noexcept {
        link_ = link;
        tell();
    }

protected:
    void didAddPlaybackRegion(ARA::PlugIn::PlaybackRegion*) noexcept override { tell(); }
    void didRemovePlaybackRegion(ARA::PlugIn::PlaybackRegion*) noexcept override { tell(); }
    void didAddRegionSequence(ARA::PlugIn::RegionSequence*) noexcept override { tell(); }
    void didRemoveRegionSequence(ARA::PlugIn::RegionSequence*) noexcept override { tell(); }

private:
    void tell() noexcept { assign(link_, OP_ARA_ROLE_EDITOR, getPlaybackRegions(), &getRegionSequences()); }
    uint64_t link_ = 0;
};

// The editor view: the host tells it which regions (or region sequences) the user selected;
// their clips go to the plugin (op_ara_select), so its editor works on what is selected, and the
// selection's regions go to the instance's link.
class View : public ARA::PlugIn::EditorView {
public:
    // ARA forwards selections only to an open editor. The plugin's editor reads the selection
    // whenever it shows, so the view counts as open from the start.
    explicit View(ARA::PlugIn::DocumentController* controller) noexcept : ARA::PlugIn::EditorView(controller) { setEditorOpen(true); }
    void setLink(uint64_t link) noexcept { link_ = link; }
    // The view's regions are ARA's effective selection (the explicit regions, else the regions of
    // the selected lanes inside the time range), worked out again from the host's last selection
    // whenever the document may have changed (Controller::didEndEditing): a region added to a
    // selected lane joins it.
    void refresh() noexcept {
        if (link_) assign(link_, OP_ARA_ROLE_VIEW, getViewSelection().getEffectivePlaybackRegions(), nullptr);
    }

protected:
    void doNotifySelection(const ARA::PlugIn::ViewSelection* selection) noexcept override {
        std::vector<std::string> ids;
        auto add = [&ids](const ARA::PlugIn::PlaybackRegion* region) {
            const std::string& id = region->getAudioModification()->getAudioSource()->getPersistentID();
            if (std::find(ids.begin(), ids.end(), id) == ids.end()) ids.push_back(id);
        };
        if (selection) {
            for (const auto* region : selection->getPlaybackRegions()) add(region);
            for (const auto* sequence : selection->getRegionSequences())
                for (const auto* region : sequence->getPlaybackRegions()) add(region);
        }
        std::vector<const char*> ptrs;
        for (const auto& id : ids) ptrs.push_back(id.c_str());
        op_ara_select(ptrs.data(), static_cast<uint32_t>(ptrs.size()));
        if (link_) assign(link_, OP_ARA_ROLE_VIEW, selection ? selection->getEffectivePlaybackRegions() : std::vector<ARA::PlugIn::PlaybackRegion*>{}, nullptr);
    }

private:
    uint64_t link_ = 0;
};

class Controller : public ARA::PlugIn::DocumentController {
public:
    Controller(const ARA::PlugIn::PlugInEntry* entry, const ARA::ARADocumentControllerHostInstance* instance) noexcept
        : ARA::PlugIn::DocumentController(entry, instance), thread_(std::this_thread::get_id()) {
        OpAraHost host{};
        host.struct_size = sizeof(host);
        host.context = this;
        host.read = &Controller::readSamples;
        host.data_changed = &Controller::dataChanged;
        op_ara_document(key_, OP_ARA_DOCUMENT_OPEN, &host);
    }
    uint64_t key() const noexcept { return key_; }

    // Renderers read the sources only while no edit is under way: the host edits the
    // document on the main thread, renderers run on the audio thread.
    // A render counts itself in, then reads the gate; an edit closes the gate, then reads the count.
    // Sequentially consistent on both sides, so one of them always sees the other: a render either
    // finds the gate closed or is waited for (with acquire and release alone, on separate atomics,
    // both could miss each other on a weakly ordered machine).
    bool rendererEnter() noexcept {
        if (!open_.load(std::memory_order_relaxed)) return false;
        inside_.fetch_add(1, std::memory_order_seq_cst);
        if (!open_.load(std::memory_order_seq_cst)) {
            inside_.fetch_sub(1, std::memory_order_seq_cst);
            return false;
        }
        return true;
    }
    void rendererLeave() noexcept { inside_.fetch_sub(1, std::memory_order_seq_cst); }

    // Makes, for each source a playback renderer plays at another rate than the source's, the copy
    // at that rate, and frees the copies nothing plays any more. On the ARA model thread only (a
    // call from another thread does nothing: the next call here catches up), and not while the
    // gate is closed (inside an edit: didEndEditing does it, with the gate open again). The gate
    // is closed only to swap a copy in or out, not while one is computed, so what plays goes on.
    void prepare() noexcept {
        if (std::this_thread::get_id() != thread_ || !getDocument() || !open_.load(std::memory_order_seq_cst)) return;
        std::vector<double> wanted;
        try {
            for (auto* source : getDocument()->getAudioSources<Source>()) {
                wanted.clear();
                for (const auto* renderer : getPlaybackRenderers<Renderer>()) {
                    const double rate = renderer->rate();
                    if (!(rate > 0.0) || rate == source->getSampleRate() || std::find(wanted.begin(), wanted.end(), rate) != wanted.end()) continue;
                    for (const auto* region : renderer->getPlaybackRegions()) {
                        if (region->getAudioModification()->getAudioSource() != source) continue;
                        wanted.push_back(rate);
                        break;
                    }
                }
                if (source->hasStale(wanted)) {
                    close();
                    source->dropStale(wanted);
                    open();
                }
                if (!source->isSampleAccessEnabled() || !source->frames()) continue;
                for (double rate : wanted) {
                    if (source->copy(rate)) continue;
                    Source::Copy made;
                    if (!source->resample(rate, made)) continue;
                    close();
                    source->keep(std::move(made));
                    open();
                }
            }
        } catch (...) {
            // No memory for the list of rates: the copies stay as they are.
        }
    }

protected:
    void close() noexcept {
        open_.store(false, std::memory_order_seq_cst);
        while (inside_.load(std::memory_order_seq_cst) > 0) std::this_thread::yield();
    }
    void open() noexcept { open_.store(true, std::memory_order_seq_cst); }

    void willBeginEditing() noexcept override {
        close();
        op_ara_document(key_, OP_ARA_EDIT_BEGIN, nullptr);
    }
    void didEndEditing() noexcept override {
        open();
        prepare();
        // Before the edit's end is told: a listener that acts on it reads the views' regions as
        // they are now.
        for (auto* view : getEditorViews<View>()) view->refresh();
        op_ara_document(key_, OP_ARA_EDIT_END, nullptr);
    }
    void willDestroyDocument(ARA::PlugIn::Document*) noexcept override { op_ara_document(key_, OP_ARA_DOCUMENT_CLOSE, nullptr); }

    // The plugin's own data (ABI 11): the library writes and reads it in the SDK's container.
    bool doRestoreObjectsFromArchive(ARA::PlugIn::HostArchiveReader* reader, const ARA::PlugIn::RestoreObjectsFilter* filter) noexcept override {
        const ARA::ARASize size = reader->getArchiveSize();
        if (size > static_cast<ARA::ARASize>(OP_ARA_MAX_ARCHIVE)) return false;
        std::vector<uint8_t> bytes;
        try {
            bytes.resize(size);
        } catch (...) {
            return false;
        }
        if (size && !reader->readBytesFromArchive(0, size, bytes.data())) return false;
        const uint32_t flags = filter->shouldRestoreDocumentData() ? OP_ARA_ARCHIVE_DOCUMENT : 0u;
        return op_ara_archive_restore(key_, flags, bytes.data(), bytes.size(), &Controller::mapSource, const_cast<ARA::PlugIn::RestoreObjectsFilter*>(filter)) == 1;
    }
    bool doStoreObjectsToArchive(ARA::PlugIn::HostArchiveWriter* writer, const ARA::PlugIn::StoreObjectsFilter* filter) noexcept override {
        std::vector<uint64_t> keys;
        for (const auto* source : filter->getAudioSourcesToStore<Source>()) keys.push_back(source->key());
        const uint32_t flags = filter->shouldStoreDocumentData() ? OP_ARA_ARCHIVE_DOCUMENT : 0u;
        return op_ara_archive_store(key_, flags, keys.data(), keys.size(), &Controller::writeArchive, writer) == 1;
    }

    // Tempo, bars and key do not change what the plugin does.
    void doUpdateMusicalContextContent(ARA::PlugIn::MusicalContext*, const ARA::ARAContentTimeRange*, ARA::ContentUpdateScopes) noexcept override {}

    ARA::PlugIn::AudioSource* doCreateAudioSource(ARA::PlugIn::Document* document, ARA::ARAAudioSourceHostRef hostRef) noexcept override {
        return new Source(document, hostRef);
    }
    ARA::PlugIn::RegionSequence* doCreateRegionSequence(ARA::PlugIn::Document* document, ARA::ARARegionSequenceHostRef hostRef) noexcept override {
        return new Sequence(document, hostRef);
    }
    ARA::PlugIn::PlaybackRegion* doCreatePlaybackRegion(ARA::PlugIn::AudioModification* modification, ARA::ARAPlaybackRegionHostRef hostRef) noexcept override {
        return new Region(modification, hostRef);
    }

    void didAddAudioSourceToDocument(ARA::PlugIn::Document*, ARA::PlugIn::AudioSource* audioSource) noexcept override {
        auto* source = static_cast<Source*>(audioSource);
        source->announced = true;
        tell(source, OP_ARA_SET);
    }
    void didUpdateAudioSourceProperties(ARA::PlugIn::AudioSource* audioSource) noexcept override {
        auto* source = static_cast<Source*>(audioSource);
        if (source->announced) tell(source, OP_ARA_SET);
    }
    void didDeactivateAudioSourceForUndoHistory(ARA::PlugIn::AudioSource* audioSource, bool) noexcept override {
        tell(static_cast<Source*>(audioSource), OP_ARA_SET);
    }
    void willRemoveAudioSourceFromDocument(ARA::PlugIn::Document*, ARA::PlugIn::AudioSource* audioSource) noexcept override {
        tell(static_cast<Source*>(audioSource), OP_ARA_REMOVE);
    }
    void willEnableAudioSourceSamplesAccess(ARA::PlugIn::AudioSource*, bool) noexcept override {
        if (!isHostEditingDocument()) close();
    }
    void didEnableAudioSourceSamplesAccess(ARA::PlugIn::AudioSource* audioSource, bool enable) noexcept override {
        auto* source = static_cast<Source*>(audioSource);
        if (enable) {
            source->read();
            source->analyze();
        } else {
            source->drop();
        }
        if (!isHostEditingDocument()) open();
        prepare();
        tell(source, OP_ARA_SAMPLES);
    }
    void doUpdateAudioSourceContent(ARA::PlugIn::AudioSource* audioSource, const ARA::ARAContentTimeRange*, ARA::ContentUpdateScopes scopes) noexcept override {
        auto* source = static_cast<Source*>(audioSource);
        if (!scopes.affectSamples() || !source->isSampleAccessEnabled()) return;
        const bool editing = isHostEditingDocument();
        if (!editing) close();
        source->read();
        source->analyze();
        if (!editing) open();
        prepare();
        tell(source, OP_ARA_SAMPLES);
    }

    void didAddPlaybackRegionToAudioModification(ARA::PlugIn::AudioModification*, ARA::PlugIn::PlaybackRegion* playbackRegion) noexcept override {
        auto* region = static_cast<Region*>(playbackRegion);
        region->announced = true;
        tell(region, OP_ARA_SET);
    }
    void didUpdatePlaybackRegionProperties(ARA::PlugIn::PlaybackRegion* playbackRegion) noexcept override {
        auto* region = static_cast<Region*>(playbackRegion);
        if (region->announced) tell(region, OP_ARA_SET);
    }
    void willRemovePlaybackRegionFromAudioModification(ARA::PlugIn::AudioModification*, ARA::PlugIn::PlaybackRegion* playbackRegion) noexcept override {
        tell(static_cast<Region*>(playbackRegion), OP_ARA_REMOVE);
    }

    ARA::PlugIn::PlaybackRenderer* doCreatePlaybackRenderer() noexcept override { return new Renderer(this); }
    ARA::PlugIn::EditorRenderer* doCreateEditorRenderer() noexcept override { return new Editor(this); }
    ARA::PlugIn::EditorView* doCreateEditorView() noexcept override { return new View(this); }

private:
    void tell(const Source* source, uint32_t what) noexcept {
        const OpAraSource described = source->describe();
        op_ara_source(key_, what, &described);
    }
    void tell(const Region* region, uint32_t what) noexcept {
        const OpAraRegion described = region->describe();
        op_ara_region(key_, what, &described);
    }

    // OpAraHost.read: from the copy made when the host enabled access. Only on the thread that
    // made the controller (the ARA model thread), where the copy changes.
    static uint32_t readSamples(void* context, uint64_t key, int64_t start, int64_t frames, uint32_t channels, float* const* out) {
        auto* self = static_cast<Controller*>(context);
        if (std::this_thread::get_id() != self->thread_ || !self->getDocument() || !out || start < 0 || frames < 0) return 0;
        for (const Source* source : self->getDocument()->getAudioSources<Source>()) {
            if (source->key() != key) continue;
            const auto first = static_cast<uint64_t>(start);
            const auto count = static_cast<uint64_t>(frames);
            if (!source->isSampleAccessEnabled() || channels > source->channels() || first > source->frames() || count > source->frames() - first) return 0;
            for (uint32_t c = 0; c < channels; ++c) {
                if (!out[c]) return 0;
                if (count) std::memcpy(out[c], source->channel(c) + first, sizeof(float) * static_cast<size_t>(count));
            }
            return 1;
        }
        return 0;
    }
    static void dataChanged(void* context) { static_cast<Controller*>(context)->notifyDocumentDataChanged(); }
    static uint64_t mapSource(void* context, const char* archivedId) {
        const auto* filter = static_cast<const ARA::PlugIn::RestoreObjectsFilter*>(context);
        const auto* source = archivedId ? filter->getAudioSourceToRestoreStateWithID<const Source>(archivedId) : nullptr;
        return source ? source->key() : 0;
    }
    static uint32_t writeArchive(void* context, const uint8_t* data, size_t size) {
        return static_cast<ARA::PlugIn::HostArchiveWriter*>(context)->writeBytesToArchive(0, size, data) ? 1u : 0u;
    }

    std::atomic<bool> open_{true};
    std::atomic<int> inside_{0};
    const std::thread::id thread_;
    const uint64_t key_ = nextKey();
};

class Config : public ARA::PlugIn::FactoryConfig {
public:
    ARA::ARAAPIGeneration getHighestSupportedApiGeneration() const noexcept override { return ARA::kARAAPIGeneration_2_3_Final; }
    const char* getFactoryID() const noexcept override { return identity().factoryId.c_str(); }
    const char* getPlugInName() const noexcept override { return identity().name.c_str(); }
    const char* getManufacturerName() const noexcept override { return identity().vendor.c_str(); }
    const char* getInformationURL() const noexcept override { return identity().url.c_str(); }
    const char* getVersion() const noexcept override { return identity().version.c_str(); }
    const char* getDocumentArchiveID() const noexcept override { return identity().archiveId.c_str(); }
};

}  // namespace

const ARA::ARAFactory* factory() noexcept {
    return ARA::PlugIn::PlugInEntry::getPlugInEntry<Config, Controller>()->getFactory();
}

#if OP_ARA_VST3
void main_factory_cid(const uint8_t processor[16], uint8_t out[16]) noexcept {
    std::memcpy(out, processor, 16);
    out[15] = static_cast<uint8_t>(~out[15]);
    out[14] = static_cast<uint8_t>(out[14] ^ 0xA5);
}
#endif

Extension::~Extension() noexcept {
    if (link_) op_ara_link_free(link_);
}

// The roles the library made for this binding are the instance's (ARA's rule on known and
// assigned roles), so they are passed as assigned with every role known.
void Extension::didBindToARA() noexcept {
    link_ = op_ara_link_new();
    if (!link_) return;
    const uint32_t roles = (getPlaybackRenderer() ? OP_ARA_ROLE_PLAYBACK : 0u) | (getEditorRenderer() ? OP_ARA_ROLE_EDITOR : 0u) | (getEditorView() ? OP_ARA_ROLE_VIEW : 0u);
    op_ara_link_bind(link_, getDocumentController<Controller>()->key(), OP_ARA_ROLE_PLAYBACK | OP_ARA_ROLE_EDITOR | OP_ARA_ROLE_VIEW, roles);
    if (auto* renderer = getPlaybackRenderer<Renderer>()) renderer->setLink(link_);
    if (auto* editor = getEditorRenderer<Editor>()) editor->setLink(link_);
    if (auto* view = getEditorView<View>()) view->setLink(link_);
}

void Renderer::setLink(uint64_t link) noexcept {
    link_ = link;
    tell();
}
void Renderer::didAddPlaybackRegion(ARA::PlugIn::PlaybackRegion*) noexcept { tell(); }
void Renderer::didRemovePlaybackRegion(ARA::PlugIn::PlaybackRegion*) noexcept { tell(); }
void Renderer::tell() noexcept {
    getDocumentController<Controller>()->prepare();
    assign(link_, OP_ARA_ROLE_PLAYBACK, getPlaybackRegions(), nullptr);
}

// The shells call this where they activate: the main thread in most hosts, and then the copies
// for the new rate are made here. From another thread they are made at the host's next call on
// the ARA model thread that reaches Controller::prepare, and until then those sources are silent.
void Renderer::enable(double sampleRate, int channels) noexcept {
    rate_.store(sampleRate, std::memory_order_relaxed);
    channels_ = channels;
    getDocumentController<Controller>()->prepare();
}

void Renderer::render(float* const* out, int64_t position, int64_t frames, bool playing) noexcept {
    for (int c = 0; c < channels_; ++c) std::memset(out[c], 0, sizeof(float) * static_cast<size_t>(frames));
    if (!playing || channels_ <= 0) return;
    auto* controller = getDocumentController<Controller>();
    if (!controller->rendererEnter()) return;
    const int64_t end = position + frames;
    const double rate = rate_.load(std::memory_order_relaxed);
    for (const auto& region : getPlaybackRegions()) {
        const auto* source = region->getAudioModification()->getAudioSource<const Source>();
        if (!source->isSampleAccessEnabled() || !source->frames()) continue;
        // A source at this rate plays from its own samples; any other from its copy at this rate
        // (silence while there is none), the region's place in it worked out at this rate.
        const Source::Copy* copy = source->getSampleRate() == rate ? nullptr : source->copy(rate);
        if (!copy && source->getSampleRate() != rate) continue;
        const int64_t regionStart = region->getStartInPlaybackSamples(rate);
        const int64_t regionEnd = region->getEndInPlaybackSamples(rate);
        if (end <= regionStart || regionEnd <= position) continue;
        const int64_t sourceStart = copy ? ARA::samplePositionAtTime(region->getStartInAudioModificationTime(), rate) : region->getStartInAudioModificationSamples();
        const int64_t sourceEnd = copy ? ARA::samplePositionAtTime(region->getEndInAudioModificationTime(), rate) : region->getEndInAudioModificationSamples();
        const int64_t sourceFrames = static_cast<int64_t>(copy ? copy->frames : source->frames());
        const int64_t offset = sourceStart - regionStart;
        const int64_t sourceFirst = std::max<int64_t>(0, sourceStart);
        const int64_t sourceLast = std::min<int64_t>(sourceFrames, sourceEnd);
        const int64_t from = std::max({regionStart, position, sourceFirst - offset});
        const int64_t to = std::min({regionEnd, end, sourceLast - offset});
        if (to <= from) continue;
        const size_t inChannels = source->channels();
        if (!inChannels) continue;
        for (int64_t song = from; song < to; ++song) {
            const auto i = static_cast<size_t>(song - position);
            const auto s = static_cast<size_t>(song + offset);
            if (inChannels == static_cast<size_t>(channels_)) {
                for (size_t c = 0; c < inChannels; ++c) out[c][i] += (copy ? copy->channel(c) : source->channel(c))[s];
            } else {
                float mono = 0.0f;
                for (size_t c = 0; c < inChannels; ++c) mono += (copy ? copy->channel(c) : source->channel(c))[s];
                mono /= static_cast<float>(inChannels);
                for (int c = 0; c < channels_; ++c) out[c][i] += mono;
            }
        }
    }
    controller->rendererLeave();
}

}  // namespace openplugin_ara

#endif
