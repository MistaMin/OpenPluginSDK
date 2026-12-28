// SPDX-License-Identifier: MIT
// ARA 2 for the CLAP entry (crates/openplugin-targets/src/clap.rs), as a small library the CLAP
// bundle carries (Contents/Resources/libOpenPluginARA.dylib) and loads at run time. The CLAP entry
// is Rust built by cargo with no C++; this library holds ara_glue.cpp and the ARA Library behind
// a C interface. What ara_glue.cpp asks the plugin (op_shell_info, op_ara_analyze, op_ara_url, and
// the ABI 11 calls op_ara_document .. op_ara_archive_restore) comes from the callbacks the CLAP
// entry passes in op_ara_clap_init.
#if OP_HAS_ARA

#include <cstddef>
#include <cstring>
#include <new>
#include <string>
#include <vector>

#include "ara_glue.h"
#include "op_shell.h"

#define OP_ARA_EXPORT extern "C" __attribute__((visibility("default")))

namespace {
struct Callbacks {
    std::string name, vendor, version, id, url;
    void (*analyze)(const char*, uint32_t, uint64_t, double, const float* const*) = nullptr;
    void (*select)(const char* const*, uint32_t) = nullptr;
    // ABI 11, from the third version of OpAraClapInit; all or none.
    void (*document)(uint64_t, uint32_t, const OpAraHost*) = nullptr;
    void (*source)(uint64_t, uint32_t, const OpAraSource*) = nullptr;
    void (*region)(uint64_t, uint32_t, const OpAraRegion*) = nullptr;
    uint64_t (*link_new)(void) = nullptr;
    void (*link_free)(uint64_t) = nullptr;
    void (*link_bind)(uint64_t, uint64_t, uint32_t, uint32_t) = nullptr;
    void (*link_assign)(uint64_t, uint32_t, const uint64_t*, size_t, const uint64_t*, size_t) = nullptr;
    uint32_t (*archive_store)(uint64_t, uint32_t, const uint64_t*, size_t, OpAraWrite, void*) = nullptr;
    uint32_t (*archive_restore)(uint64_t, uint32_t, const uint8_t*, size_t, OpAraMap, void*) = nullptr;
    // ABI 15, from the fourth version; without it a source at another rate stays silent.
    uint64_t (*resample)(const float*, uint64_t, double, double, float*, uint64_t) = nullptr;
};
Callbacks& callbacks() {
    static Callbacks c;
    return c;
}

// One CLAP instance: its ARA binding and the buffers a renderer plays the regions into.
struct Ext {
    openplugin_ara::Extension ext;
};
}  // namespace

// What ara_glue.cpp calls, answered from the callbacks.
extern "C" uint32_t op_shell_info(OpShellInfo* out) {
    if (!out) return 0;
    std::memset(out, 0, sizeof(*out));
    const Callbacks& c = callbacks();
    std::strncpy(out->name, c.name.c_str(), sizeof(out->name) - 1);
    std::strncpy(out->vendor, c.vendor.c_str(), sizeof(out->vendor) - 1);
    std::strncpy(out->version, c.version.c_str(), sizeof(out->version) - 1);
    std::strncpy(out->id, c.id.c_str(), sizeof(out->id) - 1);
    return 1;
}
extern "C" void op_ara_analyze(const char* id, uint32_t channels, uint64_t frames, double rate, const float* const* data) {
    if (callbacks().analyze) callbacks().analyze(id, channels, frames, rate, data);
}
extern "C" const char* op_ara_url(void) { return callbacks().url.c_str(); }
extern "C" void op_ara_select(const char* const* ids, uint32_t count) {
    if (callbacks().select) callbacks().select(ids, count);
}
// ABI 11. Without the callbacks (a CLAP entry from before ABI 11) the glue behaves as it did:
// no links, and an archive with nothing in it.
extern "C" void op_ara_document(uint64_t document, uint32_t what, const OpAraHost* host) {
    if (callbacks().document) callbacks().document(document, what, host);
}
extern "C" void op_ara_source(uint64_t document, uint32_t what, const OpAraSource* source) {
    if (callbacks().source) callbacks().source(document, what, source);
}
extern "C" void op_ara_region(uint64_t document, uint32_t what, const OpAraRegion* region) {
    if (callbacks().region) callbacks().region(document, what, region);
}
extern "C" uint64_t op_ara_link_new(void) { return callbacks().link_new ? callbacks().link_new() : 0; }
extern "C" void op_ara_link_free(uint64_t link) {
    if (callbacks().link_free) callbacks().link_free(link);
}
extern "C" void op_ara_link_bind(uint64_t link, uint64_t document, uint32_t known, uint32_t assigned) {
    if (callbacks().link_bind) callbacks().link_bind(link, document, known, assigned);
}
extern "C" void op_ara_link_assign(uint64_t link, uint32_t role, const uint64_t* regions, size_t region_count, const uint64_t* sequences, size_t sequence_count) {
    if (callbacks().link_assign) callbacks().link_assign(link, role, regions, region_count, sequences, sequence_count);
}
extern "C" uint32_t op_ara_archive_store(uint64_t document, uint32_t flags, const uint64_t* sources, size_t count, OpAraWrite write, void* context) {
    return callbacks().archive_store ? callbacks().archive_store(document, flags, sources, count, write, context) : 1;
}
extern "C" uint32_t op_ara_archive_restore(uint64_t document, uint32_t flags, const uint8_t* data, size_t size, OpAraMap map, void* context) {
    return callbacks().archive_restore ? callbacks().archive_restore(document, flags, data, size, map, context) : 1;
}
extern "C" uint64_t op_shell_ara_resample(const float* input, uint64_t frames, double from, double to, float* out, uint64_t capacity) {
    return callbacks().resample ? callbacks().resample(input, frames, from, to, out, capacity) : 0;
}

struct OpAraClapInit {
    uint32_t struct_size;
    const char* name;
    const char* vendor;
    const char* version;
    const char* id;
    const char* url;
    void (*analyze)(const char*, uint32_t, uint64_t, double, const float* const*);
    // Since the second version of this struct (struct_size tells): the selection, or NULL.
    void (*select)(const char* const*, uint32_t);
    // Since the third version (shell ABI 11): the library's ARA calls (op_shell.h), or NULL.
    void (*document)(uint64_t, uint32_t, const OpAraHost*);
    void (*source)(uint64_t, uint32_t, const OpAraSource*);
    void (*region)(uint64_t, uint32_t, const OpAraRegion*);
    uint64_t (*link_new)(void);
    void (*link_free)(uint64_t);
    void (*link_bind)(uint64_t, uint64_t, uint32_t, uint32_t);
    void (*link_assign)(uint64_t, uint32_t, const uint64_t*, size_t, const uint64_t*, size_t);
    uint32_t (*archive_store)(uint64_t, uint32_t, const uint64_t*, size_t, OpAraWrite, void*);
    uint32_t (*archive_restore)(uint64_t, uint32_t, const uint8_t*, size_t, OpAraMap, void*);
    // Since the fourth version (shell ABI 15): op_shell_ara_resample, or NULL.
    uint64_t (*resample)(const float*, uint64_t, double, double, float*, uint64_t);
};

// Called once by the CLAP entry before anything else.
OP_ARA_EXPORT int op_ara_clap_init(const OpAraClapInit* init) {
    constexpr size_t kFirst = offsetof(OpAraClapInit, select);
    constexpr size_t kSecond = offsetof(OpAraClapInit, document);
    if (!init || init->struct_size < kFirst || !init->name || !init->id) return 0;
    Callbacks& c = callbacks();
    c.name = init->name;
    c.vendor = init->vendor ? init->vendor : "";
    c.version = init->version ? init->version : "";
    c.id = init->id;
    c.url = init->url ? init->url : "";
    c.analyze = init->analyze;
    c.select = init->struct_size >= kSecond ? init->select : nullptr;
    const bool third = init->struct_size >= offsetof(OpAraClapInit, resample) && init->document && init->source && init->region && init->link_new &&
                       init->link_free && init->link_bind && init->link_assign && init->archive_store && init->archive_restore;
    if (third) {
        c.document = init->document;
        c.source = init->source;
        c.region = init->region;
        c.link_new = init->link_new;
        c.link_free = init->link_free;
        c.link_bind = init->link_bind;
        c.link_assign = init->link_assign;
        c.archive_store = init->archive_store;
        c.archive_restore = init->archive_restore;
    }
    c.resample = init->struct_size >= sizeof(OpAraClapInit) ? init->resample : nullptr;
    return 1;
}

OP_ARA_EXPORT const void* op_ara_clap_factory(void) { return openplugin_ara::factory(); }

OP_ARA_EXPORT void* op_ara_clap_ext_new(void) { return new (std::nothrow) Ext(); }

OP_ARA_EXPORT void op_ara_clap_ext_delete(void* ext) { delete static_cast<Ext*>(ext); }

OP_ARA_EXPORT const void* op_ara_clap_bind(void* ext, void* documentController, uint32_t knownRoles, uint32_t assignedRoles) {
    if (!ext) return nullptr;
    return static_cast<Ext*>(ext)->ext.bindToARA(static_cast<ARA::ARADocumentControllerRef>(documentController), knownRoles, assignedRoles);
}

// ABI 11: the instance's link after op_ara_clap_bind, 0 when there is none. The CLAP entry hands
// it to the plugin (Plugin::set_ara).
OP_ARA_EXPORT uint64_t op_ara_clap_link(void* ext) { return ext ? static_cast<Ext*>(ext)->ext.link() : 0; }

// At activation: 1 if the instance is a playback renderer (its input comes from the regions).
OP_ARA_EXPORT int op_ara_clap_enable(void* ext, double sampleRate, int channels) {
    if (!ext) return 0;
    auto* renderer = static_cast<Ext*>(ext)->ext.getPlaybackRenderer<openplugin_ara::Renderer>();
    if (!renderer) return 0;
    renderer->enable(sampleRate, channels);
    return 1;
}

// Audio thread: 0 not a renderer (process the host input); 1 the regions were rendered into `out`,
// process them; 2 rendered, and this instance only renders (play them unprocessed).
OP_ARA_EXPORT int op_ara_clap_render(void* ext, float* const* out, int64_t position, int64_t frames, int playing) {
    if (!ext) return 0;
    auto& e = static_cast<Ext*>(ext)->ext;
    auto* renderer = e.getPlaybackRenderer<openplugin_ara::Renderer>();
    if (!renderer) return 0;
    renderer->render(out, position, frames, playing != 0);
    return openplugin_ara::renderer_only(e) ? 2 : 1;
}

#endif
