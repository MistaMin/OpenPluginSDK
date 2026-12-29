// SPDX-License-Identifier: MIT
// Thin VST3 adapter. The plugin is the Rust op_shell_* ABI. This file does not
// contain DSP. With OP_HAS_EDITOR the controller hosts the plugin's op_editor_* view;
// without it a host shows its generic controls.
#include "op_shell.h"
#include "op_shell_calls.h"
#if OP_HAS_EDITOR
// The host's parameter menu and track reach the editor (op_editor.h).
#ifndef OP_EDITOR_MENU
#define OP_EDITOR_MENU 1
#endif
#include "op_editor.h"
#include "public.sdk/source/common/pluginview.h"
#include "pluginterfaces/vst/ivstmessage.h"
#endif
#include "public.sdk/source/main/pluginfactory.h"
#include "public.sdk/source/vst/vstaudioeffect.h"
#include "public.sdk/source/vst/vsteditcontroller.h"
#include "public.sdk/source/vst/vstparameters.h"
#include "pluginterfaces/base/ustring.h"
#include "pluginterfaces/vst/ivstparameterchanges.h"
#include "pluginterfaces/vst/ivstchannelcontextinfo.h"
#include "pluginterfaces/vst/ivstcontextmenu.h"
#include "pluginterfaces/vst/ivstevents.h"
#include "pluginterfaces/vst/ivstmessage.h"
#include "pluginterfaces/vst/ivstmidicontrollers.h"
#include "pluginterfaces/vst/ivstnoteexpression.h"
#include "pluginterfaces/vst/ivstphysicalui.h"
#include "pluginterfaces/vst/ivstprocesscontext.h"
#include "pluginterfaces/vst/ivstunits.h"
#include "pluginterfaces/vst/vstspeaker.h"
#include "base/source/fstreamer.h"
#include "base/source/timer.h"
#include "changes_timer.h"
#include "pluginterfaces/base/ibstream.h"
#include <algorithm>
#include <atomic>
#include <chrono>
#include <condition_variable>
#include <cmath>
#include <cstdio>
#include <cctype>
#include <cstring>
#include <memory>
#include <mutex>
#include <string>
#include <thread>
#include <vector>

#include "../ara/ara_glue.h"

#include <type_traits>
using namespace Steinberg;
using namespace Steinberg::Vst;

namespace openplugin_vst {
// The oldest library ABI this shell can run: it calls ABI 13 entry points
// (op_shell_create_unprepared, op_shell_prepare) unconditionally. ABI 14's preset
// entry points are only called when op_shell_abi_version() >= 14, so a library of
// ABI 13 still runs in a shell built for header ABI 14 (with no preset list), and
// any newer library runs as well (docs/SHELL.md, Versioning). The same holds for
// ABI 15's op_shell_set_transport_extras: an older library gets no loop, timecode,
// host time or edit origin.
// The long MIDI calls are ABI 15 too: an older library gets no SysEx.
constexpr uint32_t kShellMinAbi = 13;
constexpr uint32_t kExtrasMinAbi = 15;
// The further buses of a plugin with a bus list (ABI 15) are asked for from this ABI on; an
// older library has none and runs as before.
constexpr uint32_t kBusListMinAbi = 15;
bool load_info(OpShellInfo& info) {
    std::memset(&info, 0, sizeof(info));
    if (op_shell_abi_version() < kShellMinAbi) return false;
    return op_shell_info(&info) && info.abi >= kShellMinAbi && info.param_count > 0;
}

// ---- Channel order at the edge ---------------------------------------------
// The ABI lists channels in the SDK's canonical order (the CLAP surround ids,
// then the SDK-only top side and wide roles 18 to 21). A VST3 SpeakerArrangement
// is a bit set whose channels sit in ascending bit order in the host's buffers.
// Bits 0..17 (L R C Lfe Ls Rs Lc Rc Cs Sl Sr Tc Tfl Tfc Tfr Trl Trc Trr) are
// numbered exactly like the CLAP ids, so the speaker of roles 0..17 is the bit of
// the same number; the top side pair is kSpeakerTsl and kSpeakerTsr (bits 24, 25)
// and the wides kSpeakerLw and kSpeakerRw (bits 59, 60). The host index of a role
// is the number of lower bits set. Mono is kSpeakerM, ambisonics are the ACN
// speakers.
constexpr uint32_t kLegacyLayout = ~0u;  // not an ABI layout: create() channels only
constexpr uint32_t kMaxAmbisonicChannels = 25;  // VST3 names ACN 0..24.

// The VST3 speaker of an SDK role; 0 for a role VST3 cannot name.
constexpr Speaker speaker_of(uint8_t role) {
    if (role <= 17) return static_cast<Speaker>(1) << role;
    switch (role) {
    case 18: return kSpeakerTsl;  // TSL, top side (Dolby top middle)
    case 19: return kSpeakerTsr;  // TSR
    case 20: return kSpeakerLw;   // FLW, front wide
    case 21: return kSpeakerRw;   // FRW
    default: return 0;
    }
}

// The canonical role lists of SpeakerLayout::surround_map (docs/SHELL.md, Canonical
// order) give the SDK's named VST3 arrangements, so a host that offers one of these
// is offered the plugin's layout. 7.1 is k71Music (Ls Rs are the back pair, Sl Sr the
// sides); 5.1.2 is the top side k51_2_TS, not k51_2 (front heights Tfl Tfr); 9.1.6 is
// Dolby's k91_6_W with wides, not k91_6 (Lc Rc).
template <size_t N> constexpr SpeakerArrangement arrangement_of_roles(const uint8_t (&roles)[N]) {
    SpeakerArrangement out = 0;
    for (size_t i = 0; i < N; ++i) out |= speaker_of(roles[i]);
    return out;
}
constexpr uint8_t kRoles51[] = {0, 1, 2, 3, 4, 5};
constexpr uint8_t kRoles71[] = {0, 1, 2, 3, 9, 10, 4, 5};
constexpr uint8_t kRoles714[] = {0, 1, 2, 3, 9, 10, 4, 5, 12, 14, 15, 17};
constexpr uint8_t kRoles512[] = {0, 1, 2, 3, 4, 5, 18, 19};
constexpr uint8_t kRoles514[] = {0, 1, 2, 3, 4, 5, 12, 14, 15, 17};
constexpr uint8_t kRoles712[] = {0, 1, 2, 3, 9, 10, 4, 5, 18, 19};
constexpr uint8_t kRoles916[] = {0, 1, 2, 3, 9, 10, 4, 5, 20, 21, 12, 14, 18, 19, 15, 17};
static_assert(arrangement_of_roles(kRoles51) == SpeakerArr::k51, "5.1");
static_assert(arrangement_of_roles(kRoles71) == SpeakerArr::k71Music, "7.1");
static_assert(arrangement_of_roles(kRoles714) == SpeakerArr::k71_4, "7.1.4");
static_assert(arrangement_of_roles(kRoles512) == SpeakerArr::k51_2_TS, "5.1.2");
static_assert(arrangement_of_roles(kRoles514) == SpeakerArr::k51_4, "5.1.4");
static_assert(arrangement_of_roles(kRoles712) == SpeakerArr::k71_2, "7.1.2");
static_assert(arrangement_of_roles(kRoles916) == SpeakerArr::k91_6_W, "9.1.6");

SpeakerArrangement acn_bit(uint32_t k) { return static_cast<SpeakerArrangement>(1) << (k < 4 ? 20 + k : 34 + k); }

// The arrangement that carries `bus`; false when VST3 cannot name it (discrete
// buses, a repeated or unnamed role, ambisonics beyond 4th order).
bool arrangement_of(const OpBus& bus, SpeakerArrangement& out) {
    out = SpeakerArr::kEmpty;
    switch (bus.kind) {
    case OP_BUS_ABSENT: return bus.channels == 0;
    case OP_BUS_MONO: out = SpeakerArr::kMono; return bus.channels == 1;
    case OP_BUS_STEREO: out = SpeakerArr::kStereo; return bus.channels == 2;
    case OP_BUS_SURROUND: {
        if (bus.channels == 0 || bus.channels > OP_ROLE_SLOTS) return false;
        for (uint32_t i = 0; i < bus.channels; ++i) {
            const SpeakerArrangement bit = speaker_of(bus.roles[i]);
            if (bit == 0 || (out & bit)) return false;
            out |= bit;
        }
        return true;
    }
    case OP_BUS_AMBISONIC:
        if (bus.channels == 0 || bus.channels > kMaxAmbisonicChannels) return false;
        for (uint32_t k = 0; k < bus.channels; ++k) out |= acn_bit(k);
        return true;
    default: return false;
    }
}

// map[i] = the host channel that carries canonical channel i of `bus`.
void channel_map(const OpBus& bus, SpeakerArrangement arrangement, uint8_t* map) {
    for (uint32_t i = 0; i < bus.channels && i < OP_MAX_CHANNELS; ++i) {
        const SpeakerArrangement bit = bus.kind == OP_BUS_SURROUND && i < OP_ROLE_SLOTS ? speaker_of(bus.roles[i]) : 0;
        if (bit != 0) {
            map[i] = static_cast<uint8_t>(SpeakerArr::getChannelCount(arrangement & (bit - 1)));
        } else {
            map[i] = static_cast<uint8_t>(i);
        }
    }
}

// One further bus of the plugin's bus list (ABI 15) as a VST3 aux bus.
struct AuxBus {
    OpAuxBus info{};
    SpeakerArrangement arrangement = 0;
    uint8_t map[OP_MAX_CHANNELS] = {};
};

// One layout of the plugin as VST3 arrangements.
struct LayoutEntry {
    OpLayout layout{};
    SpeakerArrangement input = 0, output = 0, sidechain = 0;
};
struct Entry : LayoutEntry {
    uint32_t index = 0;  // op_shell_set_layout index, or kLegacyLayout
};

// The VST3 category string. The library's own category for an effect; an
// instrument is "Instrument|Synth" unless the plugin named its own
// "Instrument|..." sub-category; a note effect is an "Fx".
std::string category_for(const char* library, uint32_t kind) {
    const std::string name = library ? library : "";
    const bool instrument = name.rfind("Instrument|", 0) == 0;
    if (kind == OP_KIND_INSTRUMENT) return instrument ? name : "Instrument|Synth";
    if (name.rfind("Fx", 0) == 0) return name;
    return "Fx";
}

// ---- MIDI input through IMidiMapping ---------------------------------------
// The standard way in VST3 3.x to receive MIDI controllers, pitch bend and
// channel pressure is IMidiMapping: the controller maps (channel, controller
// number) to a hidden parameter and the host sends that parameter's changes
// in IParameterChanges, with sample offsets. The processor turns each point
// back into a MIDI message. Controller numbers 0..127 are CCs, kAfterTouch
// (128) channel pressure, kPitchBend (129) pitch bend. A plugin with a note
// input gets 16 x 130 hidden parameters from kMidiParamBase. Legacy
// kLegacyMIDICCOutEvent events on the event input are accepted too.
constexpr ParamID kMidiParamBase = 0x4D494400;  // "MID", clear of 0..n-1 and kBypassId
constexpr uint32_t kMidiControllers = 130;
constexpr uint32_t kMidiParamCount = 16 * kMidiControllers;
// The host bypass parameter. Its ID is far outside 0..n-1 so the plugin's own
// parameter IDs are the ABI indices, unshifted (or its pinned IDs, which the
// library keeps clear of this one).
constexpr ParamID kBypassId = 0x42595053;

// ---- Parameter IDs (ABI 8) ---------------------------------------------------
// The ParamID the host stores for each plugin parameter, and the way back. A
// plugin without pins has its ABI indices as IDs, as before pins existed; a
// pinned one (op_shell_param_host_id) keeps its IDs through any reordering of
// its table. Everything inside the shell and the ABI addresses a parameter by
// its index; only the edge to the host uses the ID.
class ParamIds {
public:
    void load(uint32_t count) {
        ids_.assign(count, 0);
        sorted_.clear();
        identity_ = true;
        bool usable = true;
        for (uint32_t i = 0; i < count; ++i) {
            const uint32_t id = op_shell_param_host_id(OP_HOST_VST3, i);
            ids_[i] = id;
            if (id != i) identity_ = false;
            // The library has checked its pins; a library that answers an ID the
            // shell keeps for itself, or none, gets the indices instead.
            if (id > 0x7FFFFFFFu || id == kBypassId || (id >= kMidiParamBase && id - kMidiParamBase < kMidiParamCount)) usable = false;
        }
        if (!identity_ && usable) {
            sorted_.reserve(count);
            for (uint32_t i = 0; i < count; ++i) sorted_.push_back({ids_[i], i});
            std::sort(sorted_.begin(), sorted_.end());
            for (size_t i = 1; i < sorted_.size(); ++i) usable = usable && sorted_[i].first != sorted_[i - 1].first;
        }
        if (!identity_ && !usable) {
            for (uint32_t i = 0; i < count; ++i) ids_[i] = i;
            sorted_.clear();
            identity_ = true;
        }
    }
    bool identity() const { return identity_; }
    ParamID id(uint32_t index) const { return ids_[index]; }
    // The ABI index of the parameter the host calls `id`, or -1. Audio thread: no allocation.
    int32 index(ParamID id) const {
        if (identity_) return id < ids_.size() ? static_cast<int32>(id) : -1;
        const auto at = std::lower_bound(sorted_.begin(), sorted_.end(), std::pair<ParamID, uint32_t>{id, 0});
        return at != sorted_.end() && at->first == id ? static_cast<int32>(at->second) : -1;
    }

private:
    std::vector<ParamID> ids_;
    std::vector<std::pair<ParamID, uint32_t>> sorted_;
    bool identity_ = true;
};

// ---- Factory presets (ABI 14) -> IUnitInfo program lists ---------------------
// One program list on the root unit when op_shell_preset_count() > 0, and one
// program-change parameter appended after every existing parameter (plugin
// parameters, bypass and MIDI controller parameters never move or renumber).
constexpr uint32_t kPresetsMinAbi = 14;
constexpr ParamID kProgramParamBase = 0x5052474D;  // 'PRGM', clear of kBypassId and kMidiParamBase

ParamID program_param_id(const ParamIds& ids) {
    for (ParamID id = kProgramParamBase; id <= 0x7FFFFFFFu; ++id) {
        const bool midi = id >= kMidiParamBase && id - kMidiParamBase < kMidiParamCount;
        if (id != kBypassId && !midi && ids.index(id) < 0) return id;
    }
    return kProgramParamBase;
}

int32 program_index_of(ParamValue normalized, uint32_t count) {
    if (!std::isfinite(normalized) || count == 0 || normalized < 0.0 || normalized > 1.0) return -1;
    if (count <= 1) return 0;
    return static_cast<int32>(std::lround(normalized * static_cast<double>(count - 1)));
}

// ---- The head of the component state -------------------------------------------
// Version 1 (a plugin without pinned parameter IDs writes it, as always):
//   int32 1, int32 count, count normalized doubles in table order, int32 bypass.
// A shell without pins reads a version 1 head with fewer values than it has
// parameters (an older build, whose table ended earlier): the first `count`
// parameters take them and the rest keep their defaults. More values than
// parameters is another plugin's state, or a newer one's, and is refused.
// Version 2 (written when the parameter IDs are pinned):
//   int32 2, int32 count, count pairs of (int32 ParamID, double normalized), int32 bypass.
// The plugin-state trailer follows either. A pinned shell reads both: in a
// version 1 head a value's position is its ParamID, which is what it was in
// the build that wrote it; a value for an ID the plugin no longer has is
// dropped, and a parameter the head does not name keeps its default. Returns
// false, changing nothing, for a head it cannot read. `values` arrives holding
// the defaults.
constexpr int32 kMaxStateParams = 1 << 20;
inline bool read_state_head(IBStreamer& reader, const ParamIds& ids, std::vector<double>& values, bool clampRange) {
    int32 version = 0;
    int32 count = 0;
    if (!reader.readInt32(version) || !reader.readInt32(count)) return false;
    const auto usable = [clampRange](double value) { return std::isfinite(value) && (!clampRange || (value >= 0.0 && value <= 1.0)); };
    if (ids.identity()) {
        if (version != 1 || count < 1 || count > static_cast<int32>(values.size())) return false;
        for (int32 i = 0; i < count; ++i) {
            if (!reader.readDouble(values[static_cast<size_t>(i)]) || !usable(values[static_cast<size_t>(i)])) return false;
        }
        return true;
    }
    if ((version != 1 && version != 2) || count < 0 || count > kMaxStateParams) return false;
    if (version == 1 && count > static_cast<int32>(values.size())) return false;
    for (int32 i = 0; i < count; ++i) {
        int32 id = i;
        double value = 0.0;
        if (version == 2 && !reader.readInt32(id)) return false;
        if (!reader.readDouble(value) || !usable(value)) return false;
        const int32 index = ids.index(static_cast<ParamID>(id));
        // A version 1 head names only parameters the old build had; one of them missing is another plugin's state.
        if (index < 0 && version == 1) return false;
        if (index >= 0) values[static_cast<size_t>(index)] = value;
    }
    return true;
}

FUID fuid_from(const uint8_t bytes[16]) {
    TUID cid{};
    std::memcpy(cid, bytes, 16);
    return FUID::fromTUID(cid);
}

// ---- Parameter text -----------------------------------------------------------
// The host asks the controller for the text of a value (getParamStringByValue)
// and for the value of a typed text (getParamValueByString). The plugin owns
// both texts (op_shell_param_format / op_shell_param_parse, main thread); the
// controller only converts between UTF-8, VST3's UTF-16 and normalized values.

// UTF-8 to UTF-16, at most `capacity - 1` units plus a NUL. A text cut by the
// capacity never ends inside a surrogate pair. Malformed bytes become U+FFFD.
void utf8_to_utf16(const char* text, size_t length, TChar* out, size_t capacity) {
    if (capacity == 0) return;
    size_t count = 0;
    size_t i = 0;
    while (i < length) {
        const uint8_t lead = static_cast<uint8_t>(text[i]);
        uint32_t cp = 0xFFFD;
        size_t extra = 0;
        if (lead < 0x80) cp = lead;
        else if (lead >= 0xC2 && lead < 0xE0) { cp = lead & 0x1F; extra = 1; }
        else if (lead >= 0xE0 && lead < 0xF0) { cp = lead & 0x0F; extra = 2; }
        else if (lead >= 0xF0 && lead < 0xF5) { cp = lead & 0x07; extra = 3; }
        size_t used = 1;
        if (extra) {
            bool good = i + extra < length;  // all continuation bytes present
            for (size_t k = 1; k <= extra && good; ++k) {
                const uint8_t next = static_cast<uint8_t>(text[i + k]);
                if ((next & 0xC0) != 0x80) good = false;
                else cp = (cp << 6) | (next & 0x3F);
            }
            const bool overlong = (extra == 2 && cp < 0x800) || (extra == 3 && cp < 0x10000);
            if (good && !overlong && cp <= 0x10FFFF && !(cp >= 0xD800 && cp < 0xE000)) used = extra + 1;
            else cp = 0xFFFD;
        }
        const size_t need = cp > 0xFFFF ? 2 : 1;
        if (count + need + 1 > capacity) break;
        if (cp > 0xFFFF) {
            cp -= 0x10000;
            out[count++] = static_cast<TChar>(0xD800 + (cp >> 10));
            out[count++] = static_cast<TChar>(0xDC00 + (cp & 0x3FF));
        } else {
            out[count++] = static_cast<TChar>(cp);
        }
        i += used;
    }
    out[count] = 0;
}

// UTF-16 to UTF-8; unpaired surrogates become U+FFFD.
std::string utf16_to_utf8(const TChar* text) {
    std::string out;
    for (size_t i = 0; text && text[i];) {
        uint32_t cp = static_cast<uint16_t>(text[i++]);
        if (cp >= 0xD800 && cp < 0xDC00 && static_cast<uint16_t>(text[i]) >= 0xDC00 && static_cast<uint16_t>(text[i]) < 0xE000) {
            cp = 0x10000 + ((cp - 0xD800) << 10) + (static_cast<uint16_t>(text[i++]) - 0xDC00);
        } else if (cp >= 0xD800 && cp < 0xE000) {
            cp = 0xFFFD;
        }
        if (cp < 0x80) {
            out += static_cast<char>(cp);
        } else if (cp < 0x800) {
            out += static_cast<char>(0xC0 | (cp >> 6));
            out += static_cast<char>(0x80 | (cp & 0x3F));
        } else if (cp < 0x10000) {
            out += static_cast<char>(0xE0 | (cp >> 12));
            out += static_cast<char>(0x80 | ((cp >> 6) & 0x3F));
            out += static_cast<char>(0x80 | (cp & 0x3F));
        } else {
            out += static_cast<char>(0xF0 | (cp >> 18));
            out += static_cast<char>(0x80 | ((cp >> 12) & 0x3F));
            out += static_cast<char>(0x80 | ((cp >> 6) & 0x3F));
            out += static_cast<char>(0x80 | (cp & 0x3F));
        }
    }
    return out;
}

// ---- Per-note expression (ABI 7) -> VST3 note expression ---------------------
// The library lists the expressions the plugin reacts to (op_shell_expressions)
// with their range in the SDK's units (op_shell_expression_info). Volume to
// brightness are the VST3 predefined types of the same numbers (kVolumeTypeID 0
// .. kBrightnessTypeID 5, ivstnoteexpression.h); pressure has no predefined type
// and is the custom type kCustomStart. Every range is linear, and the predefined
// VST3 mappings are the same lines: volume plain = 20 log(4 norm) dB is a gain of
// 4 norm over 0..4, tuning plain = 240 (norm - 0.5) semitones over -120..120, the
// others norm itself. So normalized = (value - min) / (max - min) for all.
constexpr NoteExpressionTypeID kPressureTypeID = NoteExpressionTypeIDs::kCustomStart;

struct ShellExpressions {
    uint32_t mask = 0;
    uint32_t count = 0;
    uint32_t order[OP_EXPRESSION_COUNT] = {};  // OP_EXPRESSION_* ids, listed order
    OpExpressionInfo info[OP_EXPRESSION_COUNT] = {};
    void load() {
        mask = 0;
        count = 0;
        const uint32_t listed = op_shell_expressions();
        for (uint32_t id = 0; id < OP_EXPRESSION_COUNT; ++id) {
            if (!(listed & (1u << id)) || !op_shell_expression_info(id, &info[id]) || !(info[id].max > info[id].min)) continue;
            mask |= 1u << id;
            order[count++] = id;
        }
    }
    bool has(uint32_t id) const { return id < OP_EXPRESSION_COUNT && (mask & (1u << id)); }
    static NoteExpressionTypeID typeOf(uint32_t id) { return id == OP_EXPRESSION_PRESSURE ? kPressureTypeID : static_cast<NoteExpressionTypeID>(id); }
    // The OP_EXPRESSION_* id of a VST3 type the plugin lists.
    bool idOf(NoteExpressionTypeID type, uint32_t& id) const {
        if (type == kPressureTypeID) id = OP_EXPRESSION_PRESSURE;
        else if (type < OP_EXPRESSION_PRESSURE) id = static_cast<uint32_t>(type);
        else return false;
        return has(id);
    }
    double plain(uint32_t id, double normalized) const {
        const OpExpressionInfo& i = info[id];
        return i.min + std::clamp(normalized, 0.0, 1.0) * (i.max - i.min);
    }
    double normalized(uint32_t id, double plain) const {
        const OpExpressionInfo& i = info[id];
        return std::clamp((plain - i.min) / (i.max - i.min), 0.0, 1.0);
    }
};

// ---- Parameter groups (ABI 5) -> IUnitInfo -----------------------------------
// One VST3 unit per group path. units[0] is the root (kRootUnitId, named
// "Root"); then one unit for every path and every parent of a path, parents
// first, numbered from 1 in the order their first parameter is declared. A
// unit's name is the last name of its path, its parent the unit of the rest.
// A parameter sits in the unit of its own path, a top-level one in the root.
// No units at all when no parameter has a group.
struct ShellUnit {
    UnitID id;
    UnitID parent;
    std::string name;
    std::string path;
};
struct ShellUnits {
    std::vector<ShellUnit> units;
    std::vector<UnitID> unitOf;  // by parameter index
};
ShellUnits shell_units(uint32_t count) {
    ShellUnits out;
    out.unitOf.assign(count, kRootUnitId);
    for (uint32_t i = 0; i < count; ++i) {
        const std::string path = op_shell_calls::param_group(i);
        if (path.empty()) continue;
        if (out.units.empty()) out.units.push_back({kRootUnitId, kNoParentUnitId, "Root", ""});
        UnitID parent = kRootUnitId;
        size_t start = 0;
        for (;;) {
            const size_t slash = path.find('/', start);
            const std::string prefix = slash == std::string::npos ? path : path.substr(0, slash);
            UnitID id = -1;
            for (const ShellUnit& unit : out.units)
                if (unit.id != kRootUnitId && unit.path == prefix) id = unit.id;
            if (id < 0) {
                id = static_cast<UnitID>(out.units.size());
                const std::string name = slash == std::string::npos ? path.substr(start) : path.substr(start, slash - start);
                out.units.push_back({id, parent, name, prefix});
            }
            parent = id;
            if (slash == std::string::npos) break;
            start = slash + 1;
        }
        out.unitOf[i] = parent;
    }
    return out;
}

// "6.0 dB" with unit "dB" is "6.0"; text without that unit at its end is unchanged.
static std::string strip_unit(const std::string& text, const char* unit) {
    if (!unit || !*unit) return text;
    const std::string u(unit);
    if (text.size() <= u.size() || text.compare(text.size() - u.size(), u.size(), u) != 0) return text;
    std::string rest = text.substr(0, text.size() - u.size());
    while (!rest.empty() && rest.back() == ' ') rest.pop_back();
    return rest.empty() ? text : rest;
}

// Preset names and the normalized value each parameter takes for each preset.
// A preset whose value count the library refuses (apply_preset answers 0) has
// valid[p] == 0 and can never be selected. Never called from the audio thread.
struct ShellPresetData {
    uint32_t count = 0;
    std::vector<std::string> names;
    std::vector<uint8_t> valid;
    std::vector<double> norms;  // count * paramCount, row-major per preset
};

ShellPresetData build_shell_presets(uint32_t paramCount) {
    ShellPresetData out;
    if (paramCount == 0) return out;
    const uint32_t count = op_shell_preset_count();
    if (count == 0) return out;
    out.count = count;
    out.names.resize(count);
    out.valid.assign(count, 0);
    out.norms.assign(static_cast<size_t>(count) * paramCount, 0.0);
    for (uint32_t p = 0; p < count; ++p) {
        std::string name = op_shell_calls::text([p](char* buf, size_t cap) { return op_shell_preset_name(p, buf, cap); });
        if (name.empty()) name = "Preset " + std::to_string(p + 1);
        out.names[p] = std::move(name);
    }
    void* scratch = nullptr;
    for (double rate : {48000.0, 44100.0, 96000.0, 1000.0}) {
        scratch = op_shell_create(rate, 512, 2);
        if (scratch) break;
    }
    if (!scratch) return out;
    for (uint32_t p = 0; p < count; ++p) {
        if (!op_shell_apply_preset(scratch, p)) continue;
        out.valid[p] = 1;
        for (uint32_t i = 0; i < paramCount; ++i) {
            out.norms[static_cast<size_t>(p) * paramCount + i] = std::clamp<double>(op_shell_get_normalized(scratch, i), 0.0, 1.0);
        }
    }
    op_shell_destroy(scratch);
    return out;
}

// Built once per loaded library from one scratch engine and shared by every
// processor and controller. The ABI 14 gate stays outside the static: an older
// library (or one reporting ABI < 14) must get an empty table and no preset calls.
const ShellPresetData& load_shell_presets(uint32_t paramCount) {
    static const ShellPresetData empty{};
    if (op_shell_abi_version() < kPresetsMinAbi || paramCount == 0) return empty;
    static const ShellPresetData table = build_shell_presets(paramCount);
    return table;
}

const ShellPresetData& presets_for_library() {
    OpShellInfo info{};
    if (!load_info(info)) return load_shell_presets(0);
    return load_shell_presets(info.param_count);
}

// The program-change parameter: a string list of the factory preset names, one
// step per program, in the root unit, flagged kIsProgramChange. Independent of
// op_shell_to_plain (it is not a plugin parameter). Never throws on bad input.
class ProgramParameter final : public Parameter {
public:
    ProgramParameter(ParamID tag, const ShellPresetData& presets)
        : Parameter(STR16("Program"), tag, nullptr, 0.0, presets.count > 0 ? static_cast<int32>(presets.count - 1) : 0,
                    ParameterInfo::kCanAutomate | ParameterInfo::kIsList | ParameterInfo::kIsProgramChange, kRootUnitId),
          count_(presets.count), presets_(presets) {
        std::memset(info.units, 0, sizeof(info.units));
        std::memset(info.shortTitle, 0, sizeof(info.shortTitle));
        info.unitId = kRootUnitId;
    }
    ParamValue indexToNormalized(int32 index) const {
        if (count_ <= 1 || index <= 0) return 0.0;
        return static_cast<double>(index) / static_cast<double>(count_ - 1);
    }
    ParamValue toPlain(ParamValue normalized) const SMTG_OVERRIDE {
        const int32 index = program_index_of(normalized, count_);
        return index < 0 ? 0.0 : static_cast<ParamValue>(index);
    }
    ParamValue toNormalized(ParamValue plain) const SMTG_OVERRIDE {
        if (!std::isfinite(plain) || count_ <= 1) return 0.0;
        return indexToNormalized(static_cast<int32>(std::lround(std::clamp(plain, 0.0, static_cast<double>(count_ - 1)))));
    }
    void toString(ParamValue normalized, String128 string) const SMTG_OVERRIDE {
        if (!string) return;
        if (count_ == 0 || presets_.names.empty()) { string[0] = 0; return; }
        const int32 found = program_index_of(normalized, count_);
        const uint32_t index = static_cast<uint32_t>(found < 0 ? 0 : found);
        const std::string& name = presets_.names[std::min<size_t>(index, presets_.names.size() - 1)];
        utf8_to_utf16(name.data(), name.size(), string, 128);
    }
    bool fromString(const TChar* string, ParamValue& normalized) const SMTG_OVERRIDE {
        if (!string || count_ == 0) return false;
        const std::string text = utf16_to_utf8(string);
        for (uint32_t i = 0; i < count_; ++i) {
            if (presets_.names[i] == text) {
                normalized = indexToNormalized(static_cast<int32>(i));
                return true;
            }
        }
        return false;
    }
    OBJ_METHODS(ProgramParameter, Parameter)
private:
    uint32_t count_;
    const ShellPresetData& presets_;
};

class ShellParameter final : public Parameter {
public:
    // `tag` is the ID the host stores, `index` the parameter's place in the ABI.
    // `engine` is the controller's pointer to the processor's engine (null until
    // announced, or when the halves are in different processes): the text and
    // the unit come from that engine's table (ABI 9), so a rename shows.
    ShellParameter(const TChar* title, const TChar* units, ParamID tag, uint32_t index, ParamValue normalized, int32 stepCount, int32 flags,
                   void* const* engine)
        : Parameter(title, tag, units, normalized, stepCount, flags), index_(index), engine_(engine) {}
    // The name and unit of the engine's table, after OP_CHANGE_PARAM_INFO. UI thread.
    void rename(const OpParamDesc& desc) {
        utf8_to_utf16(desc.name, strnlen(desc.name, sizeof(desc.name)), info.title, 128);
        utf8_to_utf16(desc.name, strnlen(desc.name, sizeof(desc.name)), info.shortTitle, 128);
        utf8_to_utf16(desc.unit, strnlen(desc.unit, sizeof(desc.unit)), info.units, 128);
    }
    ParamValue toPlain(ParamValue normalized) const SMTG_OVERRIDE { return op_shell_to_plain(index_, normalized); }
    ParamValue toNormalized(ParamValue plain) const SMTG_OVERRIDE { return op_shell_to_normalized(index_, plain); }
    // The plugin's own text for the plain value ("6.0 dB"), not the
    // normalized number the SDK prints.
    // VST3 hosts print the parameter's units after this string, so a trailing
    // unit the plugin's text already carries is dropped ("6.0 dB" -> "6.0").
    void toString(ParamValue normalized, String128 string) const SMTG_OVERRIDE {
        std::string text = op_shell_calls::instance_param_text(*engine_, index_, toPlain(normalized));
        OpParamDesc desc{};
        if (op_shell_instance_param(*engine_, index_, &desc)) text = strip_unit(text, desc.unit);
        utf8_to_utf16(text.data(), text.size(), string, 128);
    }
    bool fromString(const TChar* string, ParamValue& normalized) const SMTG_OVERRIDE {
        const std::string text = utf16_to_utf8(string);
        double plain = 0.0;
        if (!op_shell_instance_param_parse(*engine_, index_, text.c_str(), &plain) || !std::isfinite(plain)) return false;
        const double value = toNormalized(plain);
        if (!std::isfinite(value)) return false;
        normalized = std::min(1.0, std::max(0.0, value));
        return true;
    }
    OBJ_METHODS(ShellParameter, Parameter)
private:
    uint32_t index_;
    void* const* engine_;
};

// Bypass reads "Off" and "On" instead of 0.0000 and 1.0000.
class BypassParameter final : public Parameter {
public:
    explicit BypassParameter(ParamID tag)
        : Parameter(STR16("Bypass"), tag, nullptr, 0.0, 1, ParameterInfo::kCanAutomate | ParameterInfo::kIsBypass) {}
    void toString(ParamValue normalized, String128 string) const SMTG_OVERRIDE {
        const char* text = normalized >= 0.5 ? "On" : "Off";
        utf8_to_utf16(text, std::strlen(text), string, 128);
    }
    bool fromString(const TChar* string, ParamValue& normalized) const SMTG_OVERRIDE {
        std::string text = utf16_to_utf8(string);
        for (auto& c : text) c = static_cast<char>(std::tolower(static_cast<unsigned char>(c)));
        while (!text.empty() && std::isspace(static_cast<unsigned char>(text.back()))) text.pop_back();
        size_t start = 0;
        while (start < text.size() && std::isspace(static_cast<unsigned char>(text[start]))) ++start;
        text.erase(0, start);
        if (text == "on" || text == "1" || text == "yes" || text == "true") { normalized = 1.0; return true; }
        if (text == "off" || text == "0" || text == "no" || text == "false") { normalized = 0.0; return true; }
        return false;
    }
    OBJ_METHODS(BypassParameter, Parameter)
};

// Length of the switch between processed and bypassed audio.
constexpr double kBypassFadeSeconds = 0.010;

// Processor to controller: the engine the controller's editor shows and whose
// parameter table it reads (ABI 9). Attribute "engine" (int, the pointer).
constexpr const char* kEngineMessage = "openplugin.engine";
// Processor to controller (ABI 6): the plugin's latency or parameter info
// changed. Attribute "flags" (int, OP_CHANGE_*), and optionally "preset" (int,
// preset index chosen through a processor parameter queue, or -1 for none).
// Sent from the processor's main-thread timer; the controller answers with
// restartComponent.
constexpr const char* kChangesMessage = "openplugin.changes";
// Controller to processor: the host's track (name, colour, kind), from
// IInfoListener::setChannelContextInfos. Attributes: "name" (TChar string,
// absent for none), "rgba" (int, 0xRRGGBBAA), "flags" (int, OP_TRACK_*).
constexpr const char* kTrackMessage = "openplugin.track";
// A value the controller was given (by the host or the editor), sent to the processor.
// The processor takes it only while no audio runs: then nothing else would bring it
// there, and a project saved now must hold it (a host that bypasses an effect stops
// calling process, but still edits its parameters). While audio runs, the host's
// parameter changes bring every value, sample-accurate.
constexpr const char* kEditMessage = "openplugin.edit";
// How long without a block before the processor counts as idle. Longer than any
// host block (a 32768-sample block at 96 kHz is 341 ms).
constexpr int64_t kIdleMs = 500;
inline int64_t steady_ms() {
    return std::chrono::duration_cast<std::chrono::milliseconds>(std::chrono::steady_clock::now().time_since_epoch()).count();
}

// Controller to processor: a state the old plugin saved for the controller (ABI 10,
// op_shell_load_foreign_state). Attributes: "kind" (int, OP_FOREIGN_*), "data" (binary).
constexpr const char* kForeignMessage = "openplugin.foreign";
// Controller to processor: every parameter's value, from a controller state that was just loaded.
// Attribute "values" (binary): count + 1 little-endian doubles, normalized, the last the bypass.
constexpr const char* kValuesMessage = "openplugin.values";
// The controller's own state: int32 magic, int32 version 1, int32 count, count doubles, the bypass double.
// When factory presets exist and the current program is above 0, one optional record follows:
// int32 kControllerProgramTag, int32 kControllerProgramVersion, int32 program index. Component state never changes.
constexpr int32 kControllerMagic = 0x5343504F;  // bytes 'O','P','C','S'
constexpr int32 kControllerVersion = 1;
constexpr int32 kControllerProgramTag = 0x4F505250;  // 'OPRP'
constexpr int32 kControllerProgramVersion = 1;
// The most a foreign state may be. A larger stream is not offered to the plugin.
constexpr uint32_t kMaxForeignState = 16u << 20;

// The whole stream, from its start. False for an unreadable or oversized one.
inline bool read_all(IBStream* stream, std::vector<uint8_t>& out) {
    out.clear();
    if (!stream || stream->seek(0, IBStream::kIBSeekSet, nullptr) != kResultOk) return false;
    uint8_t chunk[4096];
    for (;;) {
        int32 got = 0;
        if (stream->read(chunk, static_cast<int32>(sizeof(chunk)), &got) != kResultOk || got < 0) return false;
        if (got == 0) break;
        if (out.size() + static_cast<size_t>(got) > kMaxForeignState) return false;
        out.insert(out.end(), chunk, chunk + got);
    }
    return stream->seek(0, IBStream::kIBSeekSet, nullptr) == kResultOk;
}

// What the host last said about the track, as op_shell_set_track_info takes it.
struct TrackState {
    bool valid = false;
    std::string name;  // UTF-8; empty for none
    uint32_t rgba = 0;
    uint32_t flags = 0;
    const char* nameOrNull() const { return name.empty() ? nullptr : name.c_str(); }
    bool operator==(const TrackState& o) const { return valid == o.valid && name == o.name && rgba == o.rgba && flags == o.flags; }
};

// Component state. The head is unchanged since version 1: int32 version (1),
// int32 parameter count, one double per parameter, then an int32 bypass flag
// (absent in states written before bypass). After the flag a state may carry
// the plugin's whole state from op_shell_save_state as one trailer:
//   uint32 kStateTrailerTag, int32 trailer version (1), uint32 length, bytes.
// The trailer is last, so a shell that predates it reads the head and stops.
// A state without a trailer is a version 1 state and loads as before. A
// trailer with another tag or version, a length of 0 or above kMaxStateBlob,
// fewer bytes than its length, or bytes after it, is refused.
constexpr uint32 kStateTrailerTag = 0x4F505342;  // 'OPSB'
constexpr int32 kStateTrailerVersion = 1;
constexpr uint32 kMaxStateBlob = 1u << 30;

// The whole state of `instance` (op_shell_calls::save_blob), refused above kMaxStateBlob.
bool save_blob(void* instance, std::vector<uint8_t>& out) {
    return op_shell_calls::save_blob(instance, out) && out.size() <= kMaxStateBlob;
}

// ---- telling the host about changes (ABI 6) -----------------------------------
// The change timer (ChangesTimer) is in changes_timer.h.
using openplugin_vst3::ChangesTimer;

class Processor final : public AudioEffect
#if OP_HAS_ARA
    , public ARA::IPlugInEntryPoint, public ARA::IPlugInEntryPoint2
#endif
{
public:
#if OP_HAS_ARA
    // ARA: the host binds this instance to its document (ara_glue.h).
    DEFINE_INTERFACES
        DEF_INTERFACE(ARA::IPlugInEntryPoint)
        DEF_INTERFACE(ARA::IPlugInEntryPoint2)
    END_DEFINE_INTERFACES(AudioEffect)
    const ARA::ARAFactory* PLUGIN_API getFactory() SMTG_OVERRIDE { return openplugin_ara::factory(); }
    // ARA 1 binding: not offered (ARA 2 hosts call the call below).
    const ARA::ARAPlugInExtensionInstance* PLUGIN_API bindToDocumentController(ARA::ARADocumentControllerRef) SMTG_OVERRIDE { return nullptr; }
    const ARA::ARAPlugInExtensionInstance* PLUGIN_API bindToDocumentControllerWithRoles(ARA::ARADocumentControllerRef ref, ARA::ARAPlugInInstanceRoleFlags known, ARA::ARAPlugInInstanceRoleFlags assigned) SMTG_OVERRIDE {
        if (reentered()) return nullptr;
        std::lock_guard<std::recursive_mutex> life(life_);
        // A late binding (a host that activates first): blocks read the binding and its buffers,
        // so the engine leaves while they change and comes back once they are in place.
        const bool running = live_.load(std::memory_order_seq_cst) != nullptr;
        if (running) withdraw();
        const ARA::ARAPlugInExtensionInstance* bound = ara_.bindToARA(ref, known, assigned);
        // ABI 11: the plugin learns its binding. An engine made before it (a host that
        // activates first) gets the link now; every later engine at setActive.
        if (bound && engine_ && ara_.link()) op_shell_set_ara_link(engine_, ara_.link());
        if (running) {
            prepareAra();
            live_.store(engine_, std::memory_order_seq_cst);
        }
        return bound;
    }
#endif
    // The reference count is the processor's own, so that the change timer, which holds no
    // reference, can turn its registration into one safely (`tryRetain`, changes_timer.h): a count
    // that reached zero never counts up again, so no tick revives a processor whose last release
    // has decided to destroy it.
    uint32 PLUGIN_API addRef() SMTG_OVERRIDE { return static_cast<uint32>(refs_.fetch_add(1, std::memory_order_relaxed) + 1); }
    uint32 PLUGIN_API release() SMTG_OVERRIDE {
        const int32 left = refs_.fetch_sub(1, std::memory_order_acq_rel) - 1;
        if (left == 0) delete this;
        return static_cast<uint32>(left);
    }
    bool tryRetain() noexcept {
        int32 n = refs_.load(std::memory_order_relaxed);
        while (n > 0)
            if (refs_.compare_exchange_weak(n, n + 1, std::memory_order_acq_rel, std::memory_order_relaxed)) return true;
        return false;
    }
    Processor() : presets_(presets_for_library()) {
        OpShellInfo info{};
        if (!load_info(info)) return;
        setControllerClass(fuid_from(info.controller_cid));
        count_ = info.param_count;
        ids_.load(count_);
        programParamId_ = program_param_id(ids_);
        values_ = std::make_unique<std::atomic<double>[]>(count_);
        defaults_.assign(count_, 0.0);
        for (uint32_t i = 0; i < count_; ++i) {
            OpParamDesc desc{};
            if (op_shell_param(i, &desc)) defaults_[i] = desc.default_normalized;
            values_[i].store(defaults_[i]);
        }
        loadLayouts();
        loadAux();
        const uint32_t ports = op_shell_note_ports();
        noteIn_ = (ports & OP_NOTE_PORT_INPUT) != 0;
        noteOut_ = (ports & OP_NOTE_PORT_OUTPUT) != 0;
        // Long MIDI (ABI 15) only with a library that has it; an older one gets no SysEx.
        longMidi_ = op_shell_abi_version() >= 15;
        expressions_.load();
    }
    ~Processor() override {
        std::lock_guard<std::recursive_mutex> life(life_);
        stopPolling();
        if (attached_.exchange(false)) ChangesTimer<Processor>::shared().detach();
        withdraw();
        retire();
        dropScratch();
        bury(true);
        op_shell_session_data_free(sessionData_);
    }
    static FUnknown* create(void*) { return static_cast<IAudioProcessor*>(new Processor); }

    tresult PLUGIN_API initialize(FUnknown* context) SMTG_OVERRIDE {
        if (count_ == 0 || listRefused_) return kResultFalse;
        main_ = std::this_thread::get_id();
        tresult result = AudioEffect::initialize(context);
        if (result != kResultOk) return result;
        // Everything buildTransport reads: a host may leave out what is not asked for.
        processContextRequirements.needTransportState().needTempo().needTimeSignature().needProjectTimeMusic().needBarPositionMusic().needCycleMusic().needFrameRate().needSystemTime();
        // Buses follow the plugin's layouts: a main input and output when any
        // layout has one, an aux input for the sidechain (inactive until the
        // host activates it, the VST3 convention), an event bus per note port.
        if (hasIn_) addAudioInput(STR16("Input"), firstArrangement(&LayoutEntry::input));
        if (hasSide_) addAudioInput(STR16("Sidechain"), firstArrangement(&LayoutEntry::sidechain), kAux, 0);
        if (hasOut_) addAudioOutput(STR16("Output"), firstArrangement(&LayoutEntry::output));
        // The further buses of a bus list, after the main ones: aux buses, inactive until
        // the host activates them, as the single sidechain is.
        String128 auxName{};
        for (const AuxBus& bus : auxIn_) addAudioInput(nameOf(bus, auxName), bus.arrangement, kAux, 0);
        for (const AuxBus& bus : auxOut_) addAudioOutput(nameOf(bus, auxName), bus.arrangement, kAux, 0);
        if (noteIn_) addEventInput(STR16("MIDI In"), 16);
        if (noteOut_) addEventOutput(STR16("MIDI Out"), 16);
        select(0);
        // The change timer runs while processors are initialized; made here, on the main thread.
        if (!attached_.exchange(true)) ChangesTimer<Processor>::shared().attach();
        return kResultOk;
    }
    // The registration goes before the count, so on the main thread the last terminate finds nothing
    // left and the change timer stops then.
    tresult PLUGIN_API terminate() SMTG_OVERRIDE {
        stopPolling();
        if (attached_.exchange(false)) ChangesTimer<Processor>::shared().detach();
        return AudioEffect::terminate();
    }
    // Accepts an arrangement set when it equals the buses of one of the
    // plugin's layouts (op_shell_layout*); that layout is then selected for the
    // next activation. A host that offers something else gets false and reads
    // the current arrangement back through getBusArrangement.
    tresult PLUGIN_API setBusArrangements(SpeakerArrangement* inputs, int32 inputCount, SpeakerArrangement* outputs, int32 outputCount) SMTG_OVERRIDE {
        // The bypass buffers are sized for the layout the engine was made with.
        if (reentered()) return kResultFalse;
        std::lock_guard<std::recursive_mutex> life(life_);
        if (engine_) return kResultFalse;
        const int32 mainIn = hasIn_ ? 1 : 0;
        const int32 fullIn = mainIn + (hasSide_ ? 1 : 0);
        const int32 fullOut = hasOut_ ? 1 : 0;
        if (inputCount < 0 || outputCount < 0 || (inputCount && !inputs) || (outputCount && !outputs)) return kInvalidArgument;
        if (hasList_) {
            // The listed buses and no others: the host names the main buses alone, or every
            // bus of a side, and each further bus keeps the arrangement the plugin listed.
            const int32 listIn = mainIn + static_cast<int32>(auxIn_.size());
            const int32 listOut = fullOut + static_cast<int32>(auxOut_.size());
            if ((inputCount != listIn && inputCount != mainIn) || (outputCount != listOut && outputCount != fullOut)) return kResultFalse;
            for (int32 i = mainIn; i < inputCount; ++i)
                if (inputs[i] != auxIn_[static_cast<size_t>(i - mainIn)].arrangement) return kResultFalse;
            for (int32 i = fullOut; i < outputCount; ++i)
                if (outputs[i] != auxOut_[static_cast<size_t>(i - fullOut)].arrangement) return kResultFalse;
            const SpeakerArrangement wantIn = hasIn_ ? inputs[0] : SpeakerArr::kEmpty;
            const SpeakerArrangement wantOut = hasOut_ ? outputs[0] : SpeakerArr::kEmpty;
            for (size_t i = 0; i < layouts_.size(); ++i) {
                if (layouts_[i].input != wantIn || layouts_[i].output != wantOut) continue;
                select(i);
                return AudioEffect::setBusArrangements(inputs, inputCount, outputs, outputCount);
            }
            return kResultFalse;
        }
        if ((inputCount != fullIn && inputCount != mainIn) || outputCount != fullOut) return kResultFalse;
        SpeakerArrangement in = SpeakerArr::kEmpty, out = SpeakerArr::kEmpty, side = SpeakerArr::kEmpty;
        if (hasIn_) in = inputs[0];
        if (hasSide_) {
            if (inputCount == fullIn) side = inputs[mainIn];
            else getBusArrangement(kInput, mainIn, side);
        }
        if (hasOut_) out = outputs[0];
        // A host that names no aux bus leaves the sidechain to the plugin: the
        // layout that keeps the current aux arrangement, else the first with
        // these main buses.
        const bool sideGiven = !hasSide_ || inputCount == fullIn;
        for (size_t i = 0; i < layouts_.size() && !sideGiven; ++i) {
            if (layouts_[i].input == in && layouts_[i].output == out && layouts_[i].sidechain == side) {
                select(i);
                return AudioEffect::setBusArrangements(inputs, inputCount, outputs, outputCount);
            }
        }
        for (size_t i = 0; i < layouts_.size(); ++i) {
            const LayoutEntry& entry = layouts_[i];
            if (entry.input != in || entry.output != out || (sideGiven && entry.sidechain != side)) continue;
            select(i);
            return AudioEffect::setBusArrangements(inputs, inputCount, outputs, outputCount);
        }
        return kResultFalse;
    }
    // 64-bit samples only for a plugin that processes them itself (ABI 15, Plugin::supports_f64).
    // Not in an ARA build: the ARA renderer reads float.
    static bool wideOk() {
#if OP_HAS_ARA
        return false;
#else
        return op_shell_abi_version() >= 15 && op_shell_supports_f64() != 0;
#endif
    }
    tresult PLUGIN_API canProcessSampleSize(int32 size) SMTG_OVERRIDE { return size == kSample32 || (size == kSample64 && wideOk()) ? kResultTrue : kResultFalse; }
    tresult PLUGIN_API setupProcessing(ProcessSetup& setup) SMTG_OVERRIDE {
        if (reentered()) return kResultFalse;
        std::lock_guard<std::recursive_mutex> life(life_);
        if (canProcessSampleSize(setup.symbolicSampleSize) != kResultTrue || setup.maxSamplesPerBlock < 1 || setup.maxSamplesPerBlock > 65536) return kInvalidArgument;
        if (!std::isfinite(setup.sampleRate) || setup.sampleRate < 8000.0 || setup.sampleRate > 768000.0) return kInvalidArgument;
        return AudioEffect::setupProcessing(setup);
    }
    // A host may call this from two threads at once, and while a block runs on a third (REAPER
    // does both when it sets up a hidden ARA instance): one call at a time (`life_`); the old
    // engine leaves (`withdraw`) before its state is kept or anything a block shares changes;
    // the controller hears of the change, and engines out of use are destroyed, on the main
    // thread only (`flushMain`), never on a host's audio thread.
    tresult PLUGIN_API setActive(TBool active) SMTG_OVERRIDE {
        // From inside a block of this instance (a host callback during process): refused, since
        // the tear-down would wait for that very block.
        if (reentered()) return kResultFalse;
        tresult result = kResultOk;
        {
            std::lock_guard<std::recursive_mutex> life(life_);
            if (!active) {
                withdraw();
                keepChunk();
                retire();
                announce_.store(true);
                // The poll stays until the controller has been told: by flushMain, now on the main
                // thread, else on a tick there, also when the notice cannot be sent at once. Then
                // it ends itself (pollChanges).
                startPolling();
                result = AudioEffect::setActive(active);
            } else {
                result = activate();
            }
        }
        flushMain();
        return result;
    }
    // Under `life_`. The new engine is made while the old one may still run a block; then the old
    // one leaves and its block drains, its state is kept, and only then does anything a block
    // shares change (offline_, bypass and ARA buffers), before the new one is published. The new
    // one is prepared last, once it has that state, the values held here and the host's mode
    // (ABI 13): a plugin settles in `prepare` what it must not change while audio runs, and
    // REAPER makes an engine for each offline render.
    tresult activate() {
        if (processSetup.maxSamplesPerBlock < 1) return kResultFalse;
        // The engine setState made to check a blob already holds that blob; it is
        // this engine when it was made for the same rate, block size and layout.
        const EngineSetup setup = engineSetup();
        void* next = scratch_;
        const bool adopted = next && scratchSetup_ == setup;
        scratch_ = nullptr;
        if (next && !adopted) retire(next);
        if (!adopted) next = makeEngine(setup);
        if (!next) return kResultFalse;
        withdraw();
        keepChunk();
        retire();
        engine_ = next;
        // The plugin's state set while inactive, or kept from the engine that
        // just went away, goes into the new engine, then the values held here.
        // The prepare applies them, so the latency the host reads next (after a
        // kLatencyChanged restart, too) is the latency of these values. It carries
        // the session data held now, which the plugin may have set since it was kept.
        if (!adopted && !pendingBlob_.empty()) {
            const std::vector<uint8_t> kept = withSessionData(pendingBlob_);
            op_shell_load_state(engine_, kept.data(), static_cast<uint32_t>(kept.size()));
        }
        pushValues(engine_);
        offline_ = processSetup.processMode == kOffline;
        if (offline_) op_shell_set_offline(engine_, 1);
        if (!op_shell_prepare(engine_)) {
            retire();
            return kResultFalse;
        }
        pendingBlob_.clear();
        op_shell_reset(engine_);
        prepareBypass();
        applyTrack();
        startPolling();
#if OP_HAS_ARA
        // ABI 11: the new engine's plugin gets the instance's ARA link (Plugin::set_ara).
        if (ara_.link()) op_shell_set_ara_link(engine_, ara_.link());
        prepareAra();
#endif
        // Blocks may use the new engine from here on.
        live_.store(engine_, std::memory_order_seq_cst);
        announce_.store(true);
        return AudioEffect::setActive(true);
    }
#if OP_HAS_ARA
    // A playback renderer plays the host's regions into the input; its buffers are made here (the
    // largest block VST3 allows), never on the audio thread and never while a block runs.
    void prepareAra() {
        if (auto* renderer = ara_.getPlaybackRenderer<openplugin_ara::Renderer>(); renderer && inCh_ > 0) {
            renderer->enable(processSetup.sampleRate, static_cast<int>(inCh_));
            araBuf_.assign(static_cast<size_t>(inCh_) * kAraFrames, 0.0f);
            araPtrs_.resize(inCh_);
            for (uint32_t c = 0; c < inCh_; ++c) araPtrs_[c] = araBuf_.data() + static_cast<size_t>(c) * kAraFrames;
        }
    }
#endif
    // The controller's message with the host's track. Message thread. Kept for
    // an engine made later, and given to the one that exists now.
    tresult PLUGIN_API notify(IMessage* message) SMTG_OVERRIDE {
        // Every lifecycle call refuses from inside a block of this instance: another thread may hold
        // the lock and wait for that block.
        if (reentered()) return kResultFalse;
        std::lock_guard<std::recursive_mutex> life(life_);
        if (message && message->getMessageID() && std::strcmp(message->getMessageID(), kValuesMessage) == 0) {
            // The controller's values (a session was loaded). A host that does not process a
            // bypassed plug-in never carries parameter changes to the processor, so the processor's
            // own values can be old; the controller's state is the one that is current.
            IAttributeList* attributes = message->getAttributes();
            const void* data = nullptr;
            uint32 size = 0;
            if (!attributes || attributes->getBinary("values", data, size) != kResultOk || !data || size % 8 != 0) return kInvalidArgument;
            const uint32_t n = size / 8;
            if (n < 2 || n - 1 > count_) return kInvalidArgument;
            std::vector<double> loaded(n);
            std::memcpy(loaded.data(), data, size);
            for (double v : loaded) if (!std::isfinite(v) || v < 0.0 || v > 1.0) return kInvalidArgument;
            for (uint32_t i = 0; i + 1 < n; ++i) values_[i].store(loaded[i]);
            bypass_.store(loaded[n - 1] >= 0.5);
            int64 program = 0;
            if (attributes->getInt("program", program) == kResultOk) {
                const bool validProgram = presets_.count > 0 && program >= 0 && program < static_cast<int64>(presets_.count);
                currentProgram_.store(validProgram ? static_cast<int32>(program) : (presets_.count > 0 ? 0 : -1), std::memory_order_relaxed);
            }
            generation_.fetch_add(1, std::memory_order_release);
            if (engine_) pushValues(engine_);
            return kResultOk;
        }
        if (message && message->getMessageID() && std::strcmp(message->getMessageID(), kForeignMessage) == 0) {
            IAttributeList* attributes = message->getAttributes();
            int64 kind = 0;
            const void* data = nullptr;
            uint32 size = 0;
            if (!attributes || attributes->getInt("kind", kind) != kResultOk || attributes->getBinary("data", data, size) != kResultOk || !data || size == 0 || size > kMaxForeignState || kind < 1 || kind > 4)
                return kInvalidArgument;
            const std::vector<uint8_t> bytes(static_cast<const uint8_t*>(data), static_cast<const uint8_t*>(data) + size);
            std::vector<double> loaded(defaults_);
            if (!loadForeign(static_cast<uint32_t>(kind), bytes, &loaded)) return kResultFalse;
            for (uint32_t i = 0; i < count_; ++i) values_[i].store(loaded[i]);
            setProgramZeroCurrent();
            generation_.fetch_add(1, std::memory_order_release);
            if (engine_) pushValues(engine_);
            return kResultOk;
        }
        if (message && message->getMessageID() && std::strcmp(message->getMessageID(), kTrackMessage) == 0) {
            IAttributeList* attributes = message->getAttributes();
            if (!attributes) return kInvalidArgument;
            TrackState next;
            TChar name[256] = {};
            if (attributes->getString("name", name, sizeof(name)) == kResultOk) next.name = utf16_to_utf8(name);
            int64 rgba = 0, flags = 0;
            if (attributes->getInt("rgba", rgba) == kResultOk) next.rgba = static_cast<uint32_t>(rgba);
            if (attributes->getInt("flags", flags) == kResultOk) next.flags = static_cast<uint32_t>(flags);
            next.valid = true;
            track_ = next;
            applyTrack();
            return kResultOk;
        }
        if (message && message->getMessageID() && std::strcmp(message->getMessageID(), kEditMessage) == 0) {
            IAttributeList* attributes = message->getAttributes();
            int64 id = 0;
            double value = 0.0;
            if (!attributes || attributes->getInt("id", id) != kResultOk || attributes->getFloat("value", value) != kResultOk || !std::isfinite(value))
                return kInvalidArgument;
            if (!idle()) return kResultOk;
            if (presets_.count > 0 && static_cast<ParamID>(id) == programParamId_) {
                const int32 program = program_index_of(value, presets_.count);
                if (program < 0 || program >= static_cast<int32>(presets_.count) || !presets_.valid[static_cast<size_t>(program)]) return kResultOk;
                if (program == currentProgram_.load(std::memory_order_relaxed)) return kResultOk;
                const double* row = presets_.norms.data() + static_cast<size_t>(program) * count_;
                for (uint32_t i = 0; i < count_; ++i) values_[i].store(row[i]);
                currentProgram_.store(program, std::memory_order_relaxed);
                generation_.fetch_add(1, std::memory_order_release);
                return kResultOk;
            }
            value = std::clamp(value, 0.0, 1.0);
            if (static_cast<ParamID>(id) == kBypassId) {
                bypass_.store(value >= 0.5);
            } else if (const int32 index = ids_.index(static_cast<ParamID>(id)); index >= 0) {
                values_[index].store(value);
            } else {
                return kResultOk;
            }
            // The next block gives the engine every value again.
            generation_.fetch_add(1, std::memory_order_release);
            return kResultOk;
        }
        return AudioEffect::notify(message);
    }
    // No audio runs: processing is off, or no block came for kIdleMs.
    bool idle() const {
        return !processing_.load(std::memory_order_acquire) || steady_ms() - lastBlockMs_.load(std::memory_order_relaxed) > kIdleMs;
    }
    // Any thread. The reset of a fresh start is left to the audio thread, which does it
    // before the stream's first block (process). Done here, on a host's main thread, it
    // could land while the host's render thread already runs: the block in flight would
    // pass through dry and the engine would lose its state mid-render. A host that starts
    // its blocks before this call has already begun the stream, so nothing is reset then.
    tresult PLUGIN_API setProcessing(TBool active) SMTG_OVERRIDE {
        // No block of this stream yet: edits land until the first one (a host that loads a
        // project and does not render would lose them otherwise).
        lastBlockMs_.store(0, std::memory_order_relaxed);
        processing_.store(active != 0, std::memory_order_release);
        if (!active) {
            stream_.store(kStreamStopped, std::memory_order_release);
        } else {
            uint32_t stopped = kStreamStopped;
            stream_.compare_exchange_strong(stopped, kStreamResetWanted, std::memory_order_acq_rel);
        }
        return kResultOk;
    }
    uint32 PLUGIN_API getLatencySamples() SMTG_OVERRIDE {
        // From inside a block: the engine that block was admitted with, which cannot go while it
        // runs (the slot may already be empty for a withdrawal waiting on that block). No lock.
        if (reentered()) {
            void* const engine = running_.load(std::memory_order_relaxed);
            return engine ? op_shell_latency(engine) : 0;
        }
        std::lock_guard<std::recursive_mutex> life(life_);
        return engine_ ? op_shell_latency(engine_) : 0;
    }
#if OP_HAS_TAIL
    uint32 PLUGIN_API getTailSamples() SMTG_OVERRIDE {
        std::unique_lock<std::recursive_mutex> life(life_, std::defer_lock);
        if (!reentered()) life.lock();
        void* const engine = reentered() ? running_.load(std::memory_order_relaxed) : engine_;
        if (!engine) return kNoTail;
        const double samples = op_shell_tail_seconds(engine) * processSetup.sampleRate;
        if (!(samples < 4.0e9)) return kInfiniteTail;
        return samples > 0.0 ? static_cast<uint32>(samples) : kNoTail;
    }
#endif
    // Loads the head and, if present, the plugin-state trailer (see above). It
    // changes nothing unless everything is accepted: op_shell_load_state
    // validates before it applies, and the parameter values and bypass change
    // only after that.
    tresult PLUGIN_API setState(IBStream* stream) SMTG_OVERRIDE {
        if (reentered()) return kResultFalse;
        std::lock_guard<std::recursive_mutex> life(life_);
        if (!stream || count_ == 0) return kResultFalse;
        // A state the old plugin wrote goes to the plugin first (ABI 10): only a plugin that
        // reads that kind is asked, and it refuses what it does not recognise, so a state this
        // shell wrote falls through to the head below.
        if (foreignKinds_ & (1u << (OP_FOREIGN_VST3_COMPONENT - 1))) {
            std::vector<uint8_t> raw;
            std::vector<double> loaded(defaults_);
            if (read_all(stream, raw) && loadForeign(OP_FOREIGN_VST3_COMPONENT, raw, &loaded)) {
                for (uint32_t i = 0; i < count_; ++i) values_[i].store(loaded[i]);
                setProgramZeroCurrent();
                generation_.fetch_add(1, std::memory_order_release);
                if (engine_) pushValues(engine_);
                return kResultOk;
            }
        }
        IBStreamer reader(stream, kLittleEndian);
        std::vector<double> loaded(defaults_);
        if (!read_state_head(reader, ids_, loaded, true)) return kResultFalse;
        // Bypass follows the parameters. A state written before bypass existed
        // ends here, which means not bypassed.
        int32 bypass = 0;
        bool hasTrailer = false;
        std::vector<uint8_t> blob;
        if (reader.readInt32(bypass)) {
            if (!readTrailer(stream, hasTrailer, blob)) return kResultFalse;
        } else {
            bypass = 0;
        }
        if (hasTrailer) {
            if (engine_) {
                if (!op_shell_load_state(engine_, blob.data(), static_cast<uint32_t>(blob.size()))) return kResultFalse;
            } else {
                // No engine to load into: the blob goes into a scratch engine,
                // which the next setActive adopts, and is kept for a save.
                if (!checkBlob(blob)) return kResultFalse;
                pendingBlob_ = std::move(blob);
            }
        }
        for (uint32_t i = 0; i < count_; ++i) values_[i].store(loaded[i]);
        bypass_.store(bypass != 0);
        setProgramZeroCurrent();
        generation_.fetch_add(1, std::memory_order_release);
        if (hasTrailer && engine_) pushValues(engine_);
        return kResultOk;
    }
    tresult PLUGIN_API getState(IBStream* stream) SMTG_OVERRIDE {
        if (reentered()) return kResultFalse;
        std::lock_guard<std::recursive_mutex> life(life_);
        if (!stream || count_ == 0) return kResultFalse;
        // The plugin's state first, so a failure writes nothing. The engine
        // gets the values held here before it is saved, so head and blob agree.
        std::vector<uint8_t> blob;
        if (engine_) {
            pushValues(engine_);
            if (!save_blob(engine_, blob)) return kResultFalse;
        } else {
            blob = withSessionData(pendingBlob_);
        }
        IBStreamer writer(stream, kLittleEndian);
        // Pinned parameter IDs: each value is written under its ID (version 2).
        const bool keyed = !ids_.identity();
        if (!writer.writeInt32(keyed ? 2 : 1) || !writer.writeInt32(static_cast<int32>(count_))) return kResultFalse;
        for (uint32_t i = 0; i < count_; ++i) {
            if (keyed && !writer.writeInt32(static_cast<int32>(ids_.id(i)))) return kResultFalse;
            if (!writer.writeDouble(values_[i].load())) return kResultFalse;
        }
        if (!writer.writeInt32(bypass_.load() ? 1 : 0)) return kResultFalse;
        if (blob.empty()) return kResultOk;
        if (!writer.writeInt32(static_cast<int32>(kStateTrailerTag)) || !writer.writeInt32(kStateTrailerVersion) || !writer.writeInt32(static_cast<int32>(blob.size()))) return kResultFalse;
        int32 written = 0;
        if (stream->write(blob.data(), static_cast<int32>(blob.size()), &written) != kResultOk || written != static_cast<int32>(blob.size())) return kResultFalse;
        return kResultOk;
    }
    // One host block through op_shell_process_events. Parameter points,
    // notes and mapped MIDI are one sample-offset event list; the engine cuts
    // the block at each offset, so changes are sample-accurate. The bypass
    // switch cuts the block here instead, because the crossfade is the shell's.
    // A block longer than the prepared size, or with more than OP_MAX_EVENTS
    // events, is passed to the engine in consecutive chunks.
    // A block counts itself in while it runs and says which thread runs it. A tear-down takes the
    // engine out of `live_` first and then waits until `inside_` is 0; with sequentially
    // consistent operations on both sides, a block either sees no engine or is waited for. The
    // audio thread never waits.
    struct Admission {
        Processor& p;
        void* engine;
        explicit Admission(Processor& processor) : p(processor) {
            p.inside_.fetch_add(1, std::memory_order_seq_cst);
            p.thread_.store(std::this_thread::get_id(), std::memory_order_relaxed);
            engine = p.live_.load(std::memory_order_seq_cst);
            p.running_.store(engine, std::memory_order_relaxed);
        }
        ~Admission() {
            p.running_.store(nullptr, std::memory_order_relaxed);
            p.thread_.store(std::thread::id(), std::memory_order_relaxed);
            p.inside_.fetch_sub(1, std::memory_order_seq_cst);
        }
    };
    tresult PLUGIN_API process(ProcessData& data) SMTG_OVERRIDE {
        Admission admitted(*this);
        if (admitted.engine) return run(data, admitted.engine);
        return data.numSamples == 0 ? holdFlush(data) : kResultFalse;
    }
    // A flush (no samples) with no engine, while inactive or between two engines: the last point
    // of each parameter is kept, so the next engine starts from it (the next block pushes every
    // value again). Touches nothing a block or an activation shares but the atomic values.
    tresult holdFlush(ProcessData& data) {
        IParameterChanges* changes = data.inputParameterChanges;
        if (!changes) return kResultOk;
        bool kept = false;
        for (int32 q = 0, n = changes->getParameterCount(); q < n; ++q) {
            IParamValueQueue* queue = changes->getParameterData(q);
            const int32 points = queue ? queue->getPointCount() : 0;
            int32 offset = 0;
            ParamValue value = 0.0;
            if (points <= 0 || queue->getPoint(points - 1, offset, value) != kResultOk || !std::isfinite(value)) continue;
            if (presets_.count > 0 && queue->getParameterId() == programParamId_) {
                const int32 program = program_index_of(value, presets_.count);
                if (program < 0 || program >= static_cast<int32>(presets_.count) || !presets_.valid[static_cast<size_t>(program)]) continue;
                if (program == currentProgram_.load(std::memory_order_relaxed)) continue;
                const double* row = presets_.norms.data() + static_cast<size_t>(program) * count_;
                for (uint32_t i = 0; i < count_; ++i) values_[i].store(row[i]);
                currentProgram_.store(program, std::memory_order_relaxed);
                lastProgram_.store(program, std::memory_order_relaxed);
                presetSeq_.fetch_add(1, std::memory_order_release);
                kept = true;
                continue;
            }
            value = std::clamp(value, 0.0, 1.0);
            if (queue->getParameterId() == kBypassId) {
                bypass_.store(value >= 0.5);
            } else if (const int32 index = ids_.index(queue->getParameterId()); index >= 0) {
                values_[index].store(value);
            } else {
                continue;
            }
            kept = true;
        }
        if (kept) generation_.fetch_add(1, std::memory_order_release);
        return kResultOk;
    }
    tresult run(ProcessData& data, void* const engine) {
        lastBlockMs_.store(steady_ms(), std::memory_order_relaxed);
        const int32 numSamples = std::max<int32>(data.numSamples, 0);
        collect(data, numSamples);
        if (data.numSamples == 0) {
            applyHeld(0, 0, engine);
            noteProgramSeen();
            return kResultOk;
        }
        // The width of the activation (prepareBypass): a block of the other width is refused.
        if (data.symbolicSampleSize != (wide_ ? kSample64 : kSample32) || data.numSamples < 0) return kResultFalse;
        // Start from the values held at the end of the previous block, then
        // record the values this block's points leave behind. The engine already
        // holds a value unless the main thread wrote the values or the engine
        // (generation_), or the previous block carried a point for it, which the
        // engine may not have applied (a block during a state call is skipped).
        // Before the reset below, so a plugin that smooths its parameters starts on them.
        const uint32_t generation = generation_.load(std::memory_order_acquire);
        const bool all = generation != pushed_;
        for (uint32_t i = 0; i < count_; ++i) {
            if (!all && !repush_[i]) continue;
            if (!op_shell_set_normalized(engine, i, static_cast<float>(values_[i].load()))) return kResultFalse;
            repush_[i] = 0;
        }
        pushed_ = generation;
        // The first block of a stream that setProcessing(true) started: reset here, on the
        // audio thread, before any of it runs (see setProcessing).
        uint32_t startedProgs = 0;  // the programs at the first sample, given before the reset
        if (stream_.exchange(kStreamRunning, std::memory_order_acq_rel) == kStreamResetWanted) {
            // The points at the first sample are where the stream starts: the engine and the bypass
            // take them before the reset (a plug-in that smooths a value starts on it, not on the old one).
            // In the order the chunk loop gives them at sample 0: the program, then the parameters and bypass.
            uint32_t t0 = 0, p0 = 0, b0 = 0;
            while (t0 < nTagged_ && tagged_[t0].ev.offset == 0) ++t0;
            while (p0 < nProg_ && progPoints_[p0].offset == 0) ++p0;
            while (b0 < nBypass_ && bypassPoints_[b0].offset == 0) ++b0;
            applyHeld(0, 0, engine, 0, p0, 0);
            applyHeld(0, 0, engine, t0, 0, b0);
            startedProgs = p0;
            op_shell_reset(engine);
            clearBypassLine();
            // A fresh start has nothing to fade from.
            mix_ = bypass_.load() ? 1.0f : 0.0f;
        }
        // The buses of the selected layout, in the host's channel order.
        AudioBusBuffers* hostIn = nullptr;
        AudioBusBuffers* hostOut = nullptr;
        AudioBusBuffers* hostSide = nullptr;
        if (inCh_ > 0 && data.numInputs >= 1 && data.inputs && data.inputs[0].numChannels > 0) {
            hostIn = &data.inputs[0];
            if (hostIn->numChannels < static_cast<int32>(inCh_) || !hostIn->channelBuffers32) return refuseBlock(data);
        }
        if (outCh_ > 0) {
            if (data.numOutputs < 1 || !data.outputs) return kResultFalse;
            hostOut = &data.outputs[0];
            // Also a main output the host switched off (0 channels) while further outputs are on.
            if (hostOut->numChannels < static_cast<int32>(outCh_) || !hostOut->channelBuffers32) return refuseBlock(data);
        }
        const int32 sideBus = hasIn_ ? 1 : 0;
        if (sideCh_ > 0 && hasSide_ && data.numInputs > sideBus && data.inputs && data.inputs[sideBus].numChannels >= static_cast<int32>(sideCh_) &&
            data.inputs[sideBus].channelBuffers32)
            hostSide = &data.inputs[sideBus];

#if OP_HAS_ARA
        // Bound as an ARA playback renderer: the input is the host's playback regions at the
        // song position, read from the document's copies of the audio sources.
        AudioBusBuffers araIn{};
        if (auto* renderer = ara_.getPlaybackRenderer<openplugin_ara::Renderer>(); renderer && !araPtrs_.empty() && data.numSamples <= kAraFrames) {
            const ProcessContext* ctx = data.processContext;
            const bool playing = ctx && (ctx->state & ProcessContext::kPlaying) != 0;
            renderer->render(araPtrs_.data(), ctx ? ctx->projectTimeSamples : 0, data.numSamples, playing);
            araIn.numChannels = static_cast<int32>(inCh_);
            araIn.channelBuffers32 = araPtrs_.data();
            hostIn = &araIn;
        }
#endif
#if OP_HAS_ARA
        // A host may split the roles over two instances (a hidden playback renderer per clip and
        // the editor instance on the track, whose parameters the user edits and automates). The
        // plugin's settings are its parameters, so processing stays with the editor instance:
        // a renderer-only instance plays the clips unprocessed, latency-aligned like the bypass,
        // and the track insert processes them. An instance with every role does both.
        const bool araThrough = openplugin_ara::renderer_only(ara_);
#else
        const bool araThrough = false;
#endif
        const bool offline = data.processMode == kOffline;
        if (offline != offline_) {
            op_shell_set_offline(engine, offline ? 1 : 0);
            offline_ = offline;
        }
        // Record the values this block leaves behind: tagged_ and progPoints_ are
        // each sorted by (offset, order); a later point of a parameter wins, and a
        // program point writes every parameter at its place in that order. The
        // engine gets each point at its sample offset in the loop below.
        uint32_t ti = 0, pi = 0;
        while (ti < nTagged_ || pi < nProg_) {
            if (pi < nProg_ && (ti >= nTagged_ || progPoints_[pi].offset < static_cast<int32>(tagged_[ti].ev.offset) ||
                                (progPoints_[pi].offset == static_cast<int32>(tagged_[ti].ev.offset) && progPoints_[pi].order < tagged_[ti].order))) {
                const uint32_t program = progPoints_[pi++].program;
                if (program < presets_.count) {
                    const double* row = presets_.norms.data() + static_cast<size_t>(program) * count_;
                    for (uint32_t p = 0; p < count_; ++p) {
                        values_[p].store(row[p]);
                        repush_[p] = 1;
                    }
                    programSeen_ = static_cast<int32>(program);
                }
            } else {
                const OpEvent& ev = tagged_[ti++].ev;
                if (ev.kind == OP_EVENT_PARAM_NORMALIZED) {
                    values_[ev.index].store(ev.value);
                    repush_[ev.index] = 1;
                }
            }
        }
        const bool haveTransport = data.processContext != nullptr;
        if (haveTransport) buildTransport(*data.processContext);

        // Chunks of at most the block size of the activation: the engine and the dry
        // buffers were made for it. A host may enlarge maxSamplesPerBlock while active
        // (setupProcessing); that size applies from the next activation.
        const int32 limit = activeBlock_ > 0 ? activeBlock_ : data.numSamples;
        int32 start = 0;
        uint32_t next = 0;
        uint32_t nextBypass = 0;
        uint32_t nextProg = startedProgs;  // the programs before the reset are not given again
        while (start < data.numSamples) {
            while (nextBypass < nBypass_ && bypassPoints_[nextBypass].offset <= start) bypass_.store(bypassPoints_[nextBypass++].on);
            // Program points at or before this chunk's first sample go to the
            // engine plane first; its parameter events follow in the block call.
            while (nextProg < nProg_ && progPoints_[nextProg].offset <= start) {
                const uint32_t program = progPoints_[nextProg++].program;
                if (program < presets_.count) {
                    const double* row = presets_.norms.data() + static_cast<size_t>(program) * count_;
                    for (uint32_t i = 0; i < count_; ++i) op_shell_set_normalized(engine, i, static_cast<float>(row[i]));
                }
            }
            int32 end = std::min(data.numSamples, start + limit);
            if (nextBypass < nBypass_) end = std::min(end, bypassPoints_[nextBypass].offset);
            if (nextProg < nProg_) end = std::min(end, progPoints_[nextProg].offset);
            uint32_t count = 0;
            while (next + count < nTagged_ && count < OP_MAX_EVENTS && static_cast<int32>(tagged_[next + count].ev.offset) < end) ++count;
            if (count == OP_MAX_EVENTS && next + count < nTagged_ && static_cast<int32>(tagged_[next + count].ev.offset) < end) {
                // Too many events for one call: end the chunk where the first
                // one left over starts (at least one sample on).
                end = std::max(static_cast<int32>(tagged_[next + count].ev.offset), start + 1);
                while (count > 0 && static_cast<int32>(tagged_[next + count - 1].ev.offset) >= end) --count;
            }
            uint32_t nChunk = 0;
            for (uint32_t k = 0; k < count; ++k) {
                const OpEvent& src = tagged_[next + k].ev;
                chunk_[nChunk] = src;
                if (src.kind == OP_EVENT_MIDI_LONG) {
                    // `index` is the event's place in the host's list: the bytes go to the
                    // library now, for this chunk, and the event carries the handle. A
                    // message the library refuses (over the cap, no room) is left out whole.
                    Event e{};
                    if (!data.inputEvents || data.inputEvents->getEvent(static_cast<int32>(src.index), e) != kResultOk) continue;
                    const uint32_t handle = op_shell_midi_long_in(engine, e.data.bytes, e.data.size);
                    if (handle == OP_MIDI_LONG_REFUSED) continue;
                    chunk_[nChunk].index = handle;
                }
                const int32 at = static_cast<int32>(src.offset);
                chunk_[nChunk].offset = at > start ? static_cast<uint32_t>(at - start) : 0;
                ++nChunk;
            }
            const uint32_t frames = static_cast<uint32_t>(end - start);
            if (hostIn && !wide_)
                for (uint32_t i = 0; i < inCh_; ++i) inPtr_[i] = offsetChannel(hostIn->channelBuffers32[inMap_[i]], start);
            if (hostOut && !wide_)
                for (uint32_t i = 0; i < outCh_; ++i) outPtr_[i] = offsetChannel(hostOut->channelBuffers32[outMap_[i]], start);
            if (hostSide && !wide_)
                for (uint32_t i = 0; i < sideCh_; ++i) sidePtr_[i] = offsetChannel(hostSide->channelBuffers32[sideMap_[i]], start);
            // The further buses: a bus the host left out or switched off is null channels
            // (silent input, output not written).
            if (hasList_) {
                size_t at = 0;
                for (size_t b = 0; b < auxIn_.size(); ++b) {
                    const AudioBusBuffers* bus = hostBus(data.inputs, data.numInputs, (hasIn_ ? 1 : 0) + static_cast<int32>(b), auxIn_[b]);
                    for (uint32_t c = 0; c < auxIn_[b].info.bus.channels; ++c)
                        auxInPtr_[at++] = bus ? offsetChannel(bus->channelBuffers32[auxIn_[b].map[c]], start) : nullptr;
                }
                at = 0;
                for (size_t b = 0; b < auxOut_.size(); ++b) {
                    const AudioBusBuffers* bus = hostBus(data.outputs, data.numOutputs, (hasOut_ ? 1 : 0) + static_cast<int32>(b), auxOut_[b]);
                    for (uint32_t c = 0; c < auxOut_[b].info.bus.channels; ++c)
                        auxOutPtr_[at++] = bus ? offsetChannel(bus->channelBuffers32[auxOut_[b].map[c]], start) : nullptr;
                }
            }
            OpProcess args{};
            args.struct_size = sizeof(OpProcess);
            args.frames = frames;
            args.inputs = hostIn ? inPtr_ : nullptr;
            args.input_channels = hostIn ? inCh_ : 0;
            args.output_channels = hostOut ? outCh_ : 0;
            args.outputs = hostOut ? outPtr_ : nullptr;
            args.sidechain = hostSide ? sidePtr_ : nullptr;
            args.sidechain_channels = hostSide ? sideCh_ : 0;
            args.event_count = nChunk;
            args.events = nChunk ? chunk_ : nullptr;
            args.transport = haveTransport ? &transport_ : nullptr;
            // Every chunk of the block gets the block's extras, as it gets the block's transport.
            if (haveTransport && extrasAbi_) op_shell_set_transport_extras(engine, &extras_);
            const float target = (bypass_.load() || araThrough) ? 1.0f : 0.0f;
            // The delayed dry signal is taken before the engine runs, because the
            // host may have given the same buffer for input and output.
            if (wide_) {
                // The same block on doubles (ABI 15): pointers, dry delay and crossfade all in double.
                if (hostIn)
                    for (uint32_t i = 0; i < inCh_; ++i) inPtr64_[i] = offsetChannel(hostIn->channelBuffers64[inMap_[i]], start);
                if (hostOut)
                    for (uint32_t i = 0; i < outCh_; ++i) outPtr64_[i] = offsetChannel(hostOut->channelBuffers64[outMap_[i]], start);
                if (hostSide)
                    for (uint32_t i = 0; i < sideCh_; ++i) sidePtr64_[i] = offsetChannel(hostSide->channelBuffers64[sideMap_[i]], start);
                OpProcess64 wide{};
                wide.struct_size = sizeof(OpProcess64);
                wide.frames = frames;
                wide.inputs = hostIn ? inPtr64_ : nullptr;
                wide.input_channels = args.input_channels;
                wide.output_channels = args.output_channels;
                wide.outputs = hostOut ? outPtr64_ : nullptr;
                wide.sidechain = hostSide ? sidePtr64_ : nullptr;
                wide.sidechain_channels = args.sidechain_channels;
                wide.event_count = args.event_count;
                wide.events = args.events;
                wide.transport = args.transport;
                if (hostOut) captureDry<double>(hostIn, start, frames);
                if (!op_shell_process_events_f64(engine, &wide)) return kResultFalse;
                if (hostOut) applyBypass<double>(*hostOut, start, frames, target);
            } else {
                if (hostOut) captureDry<float>(hostIn, start, frames);
                if (hasList_) {
                    OpAux aux{};
                    aux.struct_size = sizeof(OpAux);
                    aux.input_channels = static_cast<uint32_t>(auxInPtr_.size());
                    aux.inputs = auxInPtr_.data();
                    aux.output_channels = static_cast<uint32_t>(auxOutPtr_.size());
                    aux.outputs = auxOutPtr_.data();
                    if (!op_shell_process_aux(engine, &args, &aux)) return refuseBlock(data);
                    // Bypassed (or an ARA pass-through): the main output fades to the dry
                    // signal; the further outputs have no dry signal and are silent at once.
                    if (target != 0.0f)
                        for (float* out : auxOutPtr_)
                            if (out) std::memset(out, 0, frames * sizeof(float));
                } else if (!op_shell_process_events(engine, &args)) {
                    return kResultFalse;
                }
                if (hostOut) applyBypass<float>(*hostOut, start, frames, target);
            }
            emitMidi(data.outputEvents, start, engine);
            next += count;
            start = end;
        }
        // Points at the very end of the block hold for the next one.
        applyHeld(next, nextProg, engine);
        // A program chosen through an input queue also goes out on the output
        // parameter queues (hosts that mirror automation from output queues).
        if (programSeen_ >= 0 && data.outputParameterChanges) {
            for (uint32_t i = 0; i < count_; ++i) {
                int32 index = 0;
                IParamValueQueue* queue = data.outputParameterChanges->addParameterData(ids_.id(i), index);
                if (queue) queue->addPoint(0, values_[i].load(), index);
            }
        }
        noteProgramSeen();
        if (hostOut) hostOut->silenceFlags = 0;
        for (size_t b = 0; b < auxOut_.size(); ++b) {
            const int32 index = (hasOut_ ? 1 : 0) + static_cast<int32>(b);
            if (hostBus(data.outputs, data.numOutputs, index, auxOut_[b])) data.outputs[index].silenceFlags = 0;
        }
        return kResultOk;
    }

private:
    // Reads the trailer that follows the bypass flag. `present` stays false when
    // the stream ends right there; a partial, foreign, empty, oversized or
    // extended trailer is an error.
    static bool readTrailer(IBStream* stream, bool& present, std::vector<uint8_t>& blob) {
        present = false;
        IBStreamer reader(stream, kLittleEndian);
        uint32_t tagBytes = 0;
        int32 got = 0;
        if (stream->read(&tagBytes, 4, &got) != kResultOk || got == 0) return true;
        if (got != 4) return false;
#if BYTEORDER == kBigEndian
        tagBytes = SWAP_32(tagBytes);
#endif
        int32 version = 0;
        int32 length = 0;
        if (tagBytes != kStateTrailerTag || !reader.readInt32(version) || version != kStateTrailerVersion || !reader.readInt32(length)) return false;
        if (length < 1 || static_cast<uint32_t>(length) > kMaxStateBlob) return false;
        // Read in pieces so a corrupt length cannot make a huge allocation
        // before the stream has run out.
        constexpr int32 kPiece = 1 << 16;
        blob.clear();
        int32 remaining = length;
        while (remaining > 0) {
            const int32 want = std::min(remaining, kPiece);
            const size_t at = blob.size();
            blob.resize(at + static_cast<size_t>(want));
            int32 read = 0;
            if (stream->read(blob.data() + at, want, &read) != kResultOk || read != want) return false;
            remaining -= want;
        }
        uint8_t extra = 0;
        int32 more = 0;
        if (stream->read(&extra, 1, &more) == kResultOk && more != 0) return false;
        present = true;
        return true;
    }
    // What an engine is made for. A host that has not set the processing up
    // yet gets 48 kHz and 512 frames.
    struct EngineSetup {
        double rate = 0.0;
        uint32_t block = 0, channels = 0, layout = 0;
        bool operator==(const EngineSetup& o) const { return rate == o.rate && block == o.block && channels == o.channels && layout == o.layout; }
    };
    EngineSetup engineSetup() const {
        return {processSetup.sampleRate >= 8000.0 ? processSetup.sampleRate : 48000.0,
                processSetup.maxSamplesPerBlock >= 1 ? static_cast<uint32_t>(processSetup.maxSamplesPerBlock) : 512u, channels_, layoutIndex_};
    }
    // A new engine on the selected layout, not prepared (`activate` does that), or null.
    void* makeEngine(const EngineSetup& setup) {
        void* engine = op_shell_create_unprepared(setup.rate, setup.block, setup.channels);
        if (engine && setup.layout != kLegacyLayout && !op_shell_set_layout(engine, setup.layout)) {
            op_shell_destroy(engine);
            engine = nullptr;
        }
        // Every engine of the instance shares its session data (ABI 12), before its first block.
        if (engine) op_shell_session_data_attach(engine, sessionData_);
        return engine;
    }
    // The state kept from the last engine (or loaded), carrying the session data held now: what
    // getState writes while there is no engine. Unchanged when there is nothing to carry it in.
    std::vector<uint8_t> withSessionData(const std::vector<uint8_t>& kept) const {
        if (kept.empty()) return kept;
        uint32_t needed = 0;
        const auto length = static_cast<uint32_t>(kept.size());
        if (op_shell_session_data_compose(sessionData_, kept.data(), length, nullptr, 0, &needed) != OP_STATE_TOO_SMALL) return kept;
        std::vector<uint8_t> out(needed);
        if (op_shell_session_data_compose(sessionData_, kept.data(), length, out.data(), needed, &needed) != OP_STATE_OK) return kept;
        out.resize(needed);
        return out;
    }
    // Offers a state the old plugin saved to the plugin (ABI 10). With an engine the plugin
    // loads it there; without one a scratch engine takes it, as checkBlob does, and the plugin's
    // state after it is kept in pendingBlob_ for the engine setActive makes. `normalized`, when
    // given, receives every parameter's value after a success. All or nothing.
    bool loadForeign(uint32_t kind, const std::vector<uint8_t>& bytes, std::vector<double>* normalized) {
        if (bytes.empty() || !(foreignKinds_ & (1u << (kind - 1)))) return false;
        void* target = engine_;
        if (!target) {
            const EngineSetup setup = engineSetup();
            if (scratch_ && !(scratchSetup_ == setup)) dropScratch();
            if (!scratch_) {
                scratch_ = makeEngine(setup);
                scratchSetup_ = setup;
                if (scratch_ && !pendingBlob_.empty()) {
                    const std::vector<uint8_t> kept = withSessionData(pendingBlob_);
                    op_shell_load_state(scratch_, kept.data(), static_cast<uint32_t>(kept.size()));
                }
            }
            target = scratch_;
            if (!target) return false;
        }
        if (op_shell_load_foreign_state(target, kind, bytes.data(), static_cast<uint32_t>(bytes.size())) == 0) return false;
        if (normalized) {
            normalized->resize(count_);
            for (uint32_t i = 0; i < count_; ++i) (*normalized)[i] = static_cast<double>(op_shell_get_normalized(target, i));
        }
        if (!engine_ && !save_blob(scratch_, pendingBlob_)) pendingBlob_.clear();
        return true;
    }
    const uint32_t foreignKinds_ = op_shell_foreign_kinds();
    // Checks a blob without an engine by loading it into a scratch engine made as
    // setActive would make it. An accepted blob stays there for setActive to
    // adopt, so a session that restores before it activates builds each engine
    // once. A refused blob takes the scratch engine with it.
    bool checkBlob(const std::vector<uint8_t>& blob) {
        const EngineSetup setup = engineSetup();
        if (scratch_ && !(scratchSetup_ == setup)) dropScratch();
        if (!scratch_) scratch_ = makeEngine(setup);
        scratchSetup_ = setup;
        if (scratch_ && op_shell_load_state(scratch_, blob.data(), static_cast<uint32_t>(blob.size())) != 0) return true;
        dropScratch();
        return false;
    }
    void dropScratch() {
        if (scratch_) retire(scratch_);
        scratch_ = nullptr;
    }
    // Holds pendingBlob_ whenever it exists; only while there is no engine.
    void* scratch_ = nullptr;
    EngineSetup scratchSetup_;
    // Hands the engine the parameter values held here. Main thread: the audio
    // thread then pushes them all once more, since it may have been between its
    // own push and its points when this ran.
    void pushValues(void* instance) {
        for (uint32_t i = 0; i < count_; ++i) op_shell_set_normalized(instance, i, static_cast<float>(values_[i].load()));
        generation_.fetch_add(1, std::memory_order_release);
    }
    // Program 0 counts as current after a state load (none when the plug-in has no presets).
    void setProgramZeroCurrent() { currentProgram_.store(presets_.count > 0 ? 0 : -1, std::memory_order_relaxed); }
    // Before the engine goes away, keep the plugin's state for the next one, and the news that
    // it changed for the next poll.
    void keepChunk() {
        if (!engine_) return;
        if (!save_blob(engine_, pendingBlob_)) pendingBlob_.clear();
        keptChange_ |= op_shell_take_changes(engine_) & OP_CHANGE_STATE;
    }
    std::vector<uint8_t> pendingBlob_;
    uint32_t keptChange_ = 0;  // OP_CHANGE_STATE of an engine that is gone, not told yet (`life_`)
    // The instance's session data (ABI 12): made here, attached to every engine (makeEngine).
    void* const sessionData_ = op_shell_session_data_new();
    // ---- layouts -----------------------------------------------------------
    void loadLayouts() {
        const uint32_t n = std::min<uint32_t>(op_shell_layout_count(), 64);
        for (uint32_t i = 0; i < n; ++i) {
            Entry entry;
            if (!op_shell_layout(i, &entry.layout)) continue;
            entry.index = i;
            if (arrangement_of(entry.layout.input, entry.input) && arrangement_of(entry.layout.output, entry.output) &&
                arrangement_of(entry.layout.sidechain, entry.sidechain))
                layouts_.push_back(entry);
        }
        // Shells before ABI 2 took mono or stereo for any plugin. A plugin that
        // only declares the default stereo layout keeps accepting mono (an
        // engine bus of one channel); a plugin whose layouts VST3 cannot name
        // is stereo and mono as well.
        const bool plainStereo = n == 1 && layouts_.size() == 1 && layouts_[0].input == SpeakerArr::kStereo &&
                                 layouts_[0].output == SpeakerArr::kStereo && layouts_[0].sidechain == SpeakerArr::kEmpty;
        if (layouts_.empty()) {
            layouts_.push_back(legacyEntry(2));
            layouts_.push_back(legacyEntry(1));
        } else if (plainStereo) {
            layouts_.push_back(legacyEntry(1));
        }
        for (const Entry& entry : layouts_) {
            hasIn_ = hasIn_ || entry.input != SpeakerArr::kEmpty;
            hasOut_ = hasOut_ || entry.output != SpeakerArr::kEmpty;
            hasSide_ = hasSide_ || entry.sidechain != SpeakerArr::kEmpty;
        }
    }
    // The plugin's bus list (ABI 15). A bus VST3 cannot name (a discrete bus, ambisonics
    // beyond 4th order) cannot be left out, because the list is the same for every layout:
    // the component then refuses to initialize.
    void loadAux() {
        if (op_shell_abi_version() < kBusListMinAbi || !op_shell_has_bus_list()) return;
        hasList_ = true;
        for (uint32_t input = 0; input < 2; ++input) {
            std::vector<AuxBus>& buses = input ? auxIn_ : auxOut_;
            const uint32_t n = op_shell_aux_bus_count(input);
            size_t channels = 0;
            for (uint32_t i = 0; i < n; ++i) {
                AuxBus bus;
                if (!op_shell_aux_bus(input, i, &bus.info) || bus.info.bus.channels == 0 || !arrangement_of(bus.info.bus, bus.arrangement)) {
                    listRefused_ = true;
                    return;
                }
                channel_map(bus.info.bus, bus.arrangement, bus.map);
                channels += bus.info.bus.channels;
                buses.push_back(bus);
            }
            if (input) auxInPtr_.assign(channels, nullptr);
            else auxOutPtr_.assign(channels, nullptr);
        }
    }
    static const TChar* nameOf(const AuxBus& bus, String128 name) {
        utf8_to_utf16(bus.info.name, strnlen(bus.info.name, sizeof(bus.info.name)), name, 128);
        return name;
    }
    // A block the shell does not render never leaves old data on a further output: every
    // one the host gave is silent, and says so.
    tresult refuseBlock(ProcessData& data) const {
        for (size_t b = 0; b < auxOut_.size(); ++b) {
            const int32 index = (hasOut_ ? 1 : 0) + static_cast<int32>(b);
            AudioBusBuffers* bus = hostBus(data.outputs, data.numOutputs, index, auxOut_[b]);
            if (!bus) continue;
            for (int32 c = 0; c < bus->numChannels; ++c)
                if (bus->channelBuffers32[c]) std::memset(bus->channelBuffers32[c], 0, static_cast<size_t>(data.numSamples) * sizeof(float));
            bus->silenceFlags = bus->numChannels >= 64 ? ~0ull : (1ull << bus->numChannels) - 1;
        }
        return kResultFalse;
    }
    // Host bus `index` when the host gave it with every channel of `bus`; else nullptr.
    static AudioBusBuffers* hostBus(AudioBusBuffers* buses, int32 count, int32 index, const AuxBus& bus) {
        if (!buses || index >= count) return nullptr;
        AudioBusBuffers& host = buses[index];
        return host.numChannels >= static_cast<int32>(bus.info.bus.channels) && host.channelBuffers32 ? &host : nullptr;
    }
    static Entry legacyEntry(uint32_t channels) {
        Entry entry;
        entry.index = kLegacyLayout;
        OpBus bus{};
        bus.kind = channels == 1 ? OP_BUS_MONO : OP_BUS_STEREO;
        bus.channels = channels;
        std::memset(bus.roles, OP_ROLE_NONE, sizeof(bus.roles));
        if (channels == 2) {
            bus.roles[0] = 0;
            bus.roles[1] = 1;
        }
        entry.layout.input = entry.layout.output = bus;
        entry.layout.sidechain.kind = OP_BUS_ABSENT;
        entry.input = entry.output = channels == 1 ? SpeakerArr::kMono : SpeakerArr::kStereo;
        entry.sidechain = SpeakerArr::kEmpty;
        return entry;
    }
    SpeakerArrangement firstArrangement(SpeakerArrangement LayoutEntry::*bus) const {
        for (const Entry& entry : layouts_)
            if (entry.*bus != SpeakerArr::kEmpty) return entry.*bus;
        return SpeakerArr::kStereo;
    }
    // Makes layouts_[i] the layout of the next activation and builds the
    // canonical-to-host channel tables for its three buses.
    void select(size_t i) {
        if (i >= layouts_.size()) return;
        const Entry& entry = layouts_[i];
        layoutIndex_ = entry.index;
        channels_ = entry.index == kLegacyLayout && entry.layout.input.channels == 1 ? 1u : 2u;
        inCh_ = entry.layout.input.channels;
        outCh_ = entry.layout.output.channels;
        sideCh_ = entry.layout.sidechain.channels;
        channel_map(entry.layout.input, entry.input, inMap_);
        channel_map(entry.layout.output, entry.output, outMap_);
        channel_map(entry.layout.sidechain, entry.sidechain, sideMap_);
    }

    // ---- events ------------------------------------------------------------
    bool relevant(ParamID id) const {
        return ids_.index(id) >= 0 || id == kBypassId || (presets_.count > 0 && id == programParamId_) ||
               (noteIn_ && id >= kMidiParamBase && id < kMidiParamBase + kMidiParamCount);
    }
    static uint8_t to_midi7(double normalized) {
        return static_cast<uint8_t>(std::lround(std::clamp(normalized, 0.0, 1.0) * 127.0));
    }
    // A VST3 note id as the ABI carries it: int32 bits, -1 for none.
    static uint32_t noteId(int32 id) { return static_cast<uint32_t>(id < 0 ? -1 : id); }
    static uint8_t velocity7(float velocity) {
        return static_cast<uint8_t>(std::clamp<long>(std::lround(velocity * 127.0f), 0, 127));
    }
    void addEvent(const OpEvent& ev) {
        if (nTagged_ < tagged_.size()) tagged_[nTagged_++] = Tagged{ev, order_++};
    }
    void addMidi(int32 at, uint8_t status, uint8_t d1, uint8_t d2) {
        OpEvent ev{};
        ev.offset = static_cast<uint32_t>(at);
        ev.kind = OP_EVENT_MIDI;
        ev.midi[0] = status;
        ev.midi[1] = d1;
        ev.midi[2] = d2;
        addEvent(ev);
    }
    // One point of a parameter queue: a plugin parameter (normalized event at
    // its offset), the bypass switch (kept apart: it cuts the block), or a
    // mapped MIDI controller (a MIDI message).
    void addPoint(ParamID id, int32 at, double value, int32 numSamples) {
        if (presets_.count > 0 && id == programParamId_) {
            if (!std::isfinite(value) || value < 0.0 || value > 1.0) return;
            const int32 program = program_index_of(value, presets_.count);
            if (program < 0 || program >= static_cast<int32>(presets_.count) || !presets_.valid[static_cast<size_t>(program)]) return;
            if (program == collectProgram_) return;
            if (nProg_ < progPoints_.size()) {
                progPoints_[nProg_++] = ProgramPoint{std::clamp(at, 0, std::max(numSamples, 0)), order_++, static_cast<uint32_t>(program)};
                collectProgram_ = program;
            }
            return;
        }
        if (id == kBypassId) {
            if (nBypass_ < bypassPoints_.size())
                bypassPoints_[nBypass_++] = BypassPoint{std::clamp(at, 0, numSamples), order_++, value >= 0.5};
            return;
        }
        if (const int32 index = ids_.index(id); index >= 0) {
            OpEvent ev{};
            ev.offset = static_cast<uint32_t>(std::clamp(at, 0, numSamples));
            ev.kind = OP_EVENT_PARAM_NORMALIZED;
            ev.index = static_cast<uint32_t>(index);
            ev.value = static_cast<float>(std::clamp(value, 0.0, 1.0));
            addEvent(ev);
            return;
        }
        if (numSamples < 1) return;
        const int32 when = std::clamp(at, 0, numSamples - 1);
        const uint32_t slot = id - kMidiParamBase;
        const uint8_t channel = static_cast<uint8_t>(slot / kMidiControllers);
        const uint32_t controller = slot % kMidiControllers;
        if (controller < 128) {
            addMidi(when, static_cast<uint8_t>(0xB0 | channel), static_cast<uint8_t>(controller), to_midi7(value));
        } else if (controller == kAfterTouch) {
            addMidi(when, static_cast<uint8_t>(0xD0 | channel), to_midi7(value), 0);
        } else {
            const long bend = std::lround(std::clamp(value, 0.0, 1.0) * 16383.0);
            addMidi(when, static_cast<uint8_t>(0xE0 | channel), static_cast<uint8_t>(bend & 0x7F), static_cast<uint8_t>(bend >> 7));
        }
    }
    // Gathers the points of every queue, ordered by (offset, arrival). Offsets
    // are clamped into the block. If the queues carry more points than fit,
    // each queue keeps an even share of its own points (first, last and evenly
    // spaced between), so the final value of every parameter is always kept
    // and the ramp shape is approximated. Hosts send one queue per parameter,
    // so that does not occur in practice.
    void collectParams(IParameterChanges* queues, int32 numSamples) {
        if (!queues || tagged_.empty()) return;
        const uint32_t capacity = paramCapacity_;
        const int32 queueCount = queues->getParameterCount();
        uint64_t total = 0;
        uint32_t used = 0;
        for (int32 q = 0; q < queueCount; ++q) {
            IParamValueQueue* queue = queues->getParameterData(q);
            if (!queue || !relevant(queue->getParameterId())) continue;
            const int32 points = queue->getPointCount();
            if (points < 1) continue;
            total += static_cast<uint64_t>(points);
            ++used;
        }
        if (used == 0) return;
        const bool thin = total > capacity;
        const uint32_t share = thin ? std::max<uint32_t>(capacity / used, 1) : 0;
        uint32_t taken = 0;
        for (int32 q = 0; q < queueCount && taken < capacity; ++q) {
            IParamValueQueue* queue = queues->getParameterData(q);
            if (!queue) continue;
            const ParamID id = queue->getParameterId();
            if (!relevant(id)) continue;
            const int32 points = queue->getPointCount();
            if (points < 1) continue;
            const uint32_t keep = thin ? std::min<uint32_t>(share, static_cast<uint32_t>(points)) : static_cast<uint32_t>(points);
            for (uint32_t k = 0; k < keep && taken < capacity; ++k) {
                int32 index = static_cast<int32>(k);
                if (keep < static_cast<uint32_t>(points))
                    index = keep == 1 ? points - 1 : static_cast<int32>(static_cast<uint64_t>(k) * static_cast<uint64_t>(points - 1) / (keep - 1));
                int32 at = 0;
                ParamValue value = 0.0;
                if (queue->getPoint(index, at, value) != kResultTrue || !std::isfinite(value)) continue;
                addPoint(id, at, value, numSamples);
                ++taken;
            }
        }
    }
    // Notes (with the host's note id, ABI 7), note expression values for the
    // types the plugin lists, polyphonic pressure and legacy MIDI controller
    // events of the input event list. Note-on with velocity 0 is a note-off.
    // NoteOnEvent::tuning (cents at note-on) is not carried.
    void collectNotes(IEventList* events, int32 numSamples) {
        if (!noteIn_ || !events || numSamples < 1) return;
        const int32 count = events->getEventCount();
        uint32_t taken = 0;
        for (int32 i = 0; i < count && taken < kNoteCapacity; ++i) {
            Event e{};
            if (events->getEvent(i, e) != kResultOk) continue;
            const int32 at = std::clamp(e.sampleOffset, 0, numSamples - 1);
            const uint32_t before = nTagged_;
            OpEvent ev{};
            ev.offset = static_cast<uint32_t>(at);
            switch (e.type) {
            case Event::kNoteOnEvent:
                if (e.noteOn.pitch < 0 || e.noteOn.pitch > 127) break;
                ev.channel = static_cast<uint8_t>(std::clamp<int>(e.noteOn.channel, 0, 15));
                ev.note = static_cast<uint8_t>(e.noteOn.pitch);
                ev.index = noteId(e.noteOn.noteId);
                if (e.noteOn.velocity > 0.0f) {
                    ev.kind = OP_EVENT_NOTE_ON_ID;
                    ev.velocity = std::max<uint8_t>(velocity7(e.noteOn.velocity), 1);
                } else {
                    ev.kind = OP_EVENT_NOTE_OFF_ID;
                }
                addEvent(ev);
                break;
            case Event::kNoteOffEvent:
                if (e.noteOff.pitch < 0 || e.noteOff.pitch > 127) break;
                ev.kind = OP_EVENT_NOTE_OFF_ID;
                ev.channel = static_cast<uint8_t>(std::clamp<int>(e.noteOff.channel, 0, 15));
                ev.note = static_cast<uint8_t>(e.noteOff.pitch);
                ev.velocity = velocity7(e.noteOff.velocity);
                ev.index = noteId(e.noteOff.noteId);
                addEvent(ev);
                break;
            case Event::kNoteExpressionValueEvent: {
                // Addressed by the note id alone; an expression the plugin does
                // not list, or a value that is not a number, is dropped here.
                uint32_t id = 0;
                const NoteExpressionValueEvent& x = e.noteExpressionValue;
                if (!expressions_.idOf(x.typeId, id) || !std::isfinite(x.value) || x.noteId < 0) break;
                ev.kind = OP_EVENT_NOTE_EXPRESSION;
                ev.index = static_cast<uint32_t>(x.noteId);
                ev.midi[0] = static_cast<uint8_t>(id);
                ev.channel = OP_NOTE_ANY;
                ev.note = OP_NOTE_ANY;
                ev.value = static_cast<float>(expressions_.plain(id, x.value));
                addEvent(ev);
                break;
            }
            case Event::kPolyPressureEvent:
                if (e.polyPressure.pitch < 0 || e.polyPressure.pitch > 127) break;
                addMidi(at, static_cast<uint8_t>(0xA0 | std::clamp<int>(e.polyPressure.channel, 0, 15)), static_cast<uint8_t>(e.polyPressure.pitch),
                        velocity7(e.polyPressure.pressure));
                break;
            case Event::kLegacyMIDICCOutEvent: {
                const uint8_t ch = static_cast<uint8_t>(std::clamp<int>(e.midiCCOut.channel, 0, 15));
                const uint8_t v1 = static_cast<uint8_t>(e.midiCCOut.value & 0x7F);
                const uint8_t v2 = static_cast<uint8_t>(e.midiCCOut.value2 & 0x7F);
                const uint8_t number = e.midiCCOut.controlNumber;
                if (number < 128) addMidi(at, static_cast<uint8_t>(0xB0 | ch), number, v1);
                else if (number == kAfterTouch) addMidi(at, static_cast<uint8_t>(0xD0 | ch), v1, 0);
                else if (number == kPitchBend) addMidi(at, static_cast<uint8_t>(0xE0 | ch), v1, v2);
                else if (number == kCtrlProgramChange) addMidi(at, static_cast<uint8_t>(0xC0 | ch), v1, 0);
                else if (number == kCtrlPolyPressure) addMidi(at, static_cast<uint8_t>(0xA0 | ch), v1, v2);
                break;
            }
            case Event::kDataEvent:
                // A SysEx: placed here by its index in the host's list, handed to the
                // library with the chunk it falls in (process).
                if (e.data.type != DataEvent::kMidiSysEx || !longMidi_) break;
                ev.kind = OP_EVENT_MIDI_LONG;
                ev.index = static_cast<uint32_t>(i);
                addEvent(ev);
                break;
            default: break;
            }
            taken += nTagged_ - before;
        }
    }
    void collect(ProcessData& data, int32 numSamples) {
        nTagged_ = 0;
        nBypass_ = 0;
        nProg_ = 0;
        order_ = 0;
        longUsed_ = 0;
        programSeen_ = -1;
        collectProgram_ = currentProgram_.load(std::memory_order_relaxed);
        collectParams(data.inputParameterChanges, numSamples);
        collectNotes(data.inputEvents, numSamples);
        auto before = [](const Tagged& a, const Tagged& b) { return a.ev.offset != b.ev.offset ? a.ev.offset < b.ev.offset : a.order < b.order; };
        if (!std::is_sorted(tagged_.begin(), tagged_.begin() + nTagged_, before)) std::sort(tagged_.begin(), tagged_.begin() + nTagged_, before);
        auto bypassBefore = [](const BypassPoint& a, const BypassPoint& b) { return a.offset != b.offset ? a.offset < b.offset : a.order < b.order; };
        if (!std::is_sorted(bypassPoints_.begin(), bypassPoints_.begin() + nBypass_, bypassBefore))
            std::sort(bypassPoints_.begin(), bypassPoints_.begin() + nBypass_, bypassBefore);
        auto progBefore = [](const ProgramPoint& a, const ProgramPoint& b) { return a.offset != b.offset ? a.offset < b.offset : a.order < b.order; };
        if (!std::is_sorted(progPoints_.begin(), progPoints_.begin() + nProg_, progBefore))
            std::sort(progPoints_.begin(), progPoints_.begin() + nProg_, progBefore);
    }
    // ProcessContext to the ABI transport. Quarter notes, tempo and signature
    // are passed when the host marks them valid. VST3 has no bar number and
    // no seconds: the bar start is the host's when valid, else the start of
    // the bar that holds the position under the current signature; the bar
    // number counts bars of that length from zero; seconds are samples over
    // the sample rate.
    void buildTransport(const ProcessContext& ctx) {
        OpTransport t{};
        if (ctx.state & ProcessContext::kPlaying) t.flags |= OP_TRANSPORT_PLAYING;
        if (ctx.state & ProcessContext::kRecording) t.flags |= OP_TRANSPORT_RECORDING;
        if ((ctx.state & ProcessContext::kTempoValid) && ctx.tempo > 0.0) {
            t.flags |= OP_TRANSPORT_HAS_TEMPO;
            t.tempo = ctx.tempo;
        }
        double barLength = 0.0;
        if ((ctx.state & ProcessContext::kTimeSigValid) && ctx.timeSigNumerator > 0 && ctx.timeSigDenominator > 0) {
            t.flags |= OP_TRANSPORT_HAS_SIGNATURE;
            t.numerator = static_cast<uint32_t>(ctx.timeSigNumerator);
            t.denominator = static_cast<uint32_t>(ctx.timeSigDenominator);
            barLength = 4.0 * ctx.timeSigNumerator / ctx.timeSigDenominator;
        }
        t.sample_pos = ctx.projectTimeSamples;
        const double rate = ctx.sampleRate > 0.0 ? ctx.sampleRate : processSetup.sampleRate;
        if (rate > 0.0) {
            t.flags |= OP_TRANSPORT_HAS_SECONDS;
            t.seconds = static_cast<double>(ctx.projectTimeSamples) / rate;
        }
        if ((ctx.state & ProcessContext::kProjectTimeMusicValid) && std::isfinite(ctx.projectTimeMusic)) {
            t.flags |= OP_TRANSPORT_HAS_BEATS;
            t.quarter_notes = ctx.projectTimeMusic;
            if ((ctx.state & ProcessContext::kBarPositionValid) && std::isfinite(ctx.barPositionMusic)) t.bar_start = ctx.barPositionMusic;
            else if (barLength > 0.0) t.bar_start = std::floor(ctx.projectTimeMusic / barLength) * barLength;
            if (barLength > 0.0) t.bar_number = static_cast<int64_t>(std::floor(t.bar_start / barLength + 1e-6));
        }
        transport_ = t;
        // What OpTransport has no room for (ABI 15). The loop only while the host cycles.
        OpTransportExtras x{};
        x.struct_size = sizeof(OpTransportExtras);
        const uint32 cycling = ProcessContext::kCycleValid | ProcessContext::kCycleActive;
        if ((ctx.state & cycling) == cycling) {
            x.flags |= OP_EXTRA_LOOP;
            x.loop_start = ctx.cycleStartMusic;
            x.loop_end = ctx.cycleEndMusic;
        }
        if ((ctx.state & ProcessContext::kSmpteValid) && ctx.frameRate.framesPerSecond > 0) {
            x.flags |= OP_EXTRA_TIMECODE | OP_EXTRA_EDIT_ORIGIN;
            x.timecode_base = ctx.frameRate.framesPerSecond;
            const bool pullDown = (ctx.frameRate.flags & FrameRate::kPullDownRate) != 0;
            if (pullDown) x.timecode_flags |= OP_TIMECODE_PULL_DOWN;
            if (ctx.frameRate.flags & FrameRate::kDropRate) x.timecode_flags |= OP_TIMECODE_DROP;
            // The SMPTE offset is in 1/80 frames of the real rate (29.97, not 30).
            const double fps = pullDown ? x.timecode_base * 1000.0 / 1001.0 : static_cast<double>(x.timecode_base);
            x.edit_origin = ctx.smpteOffsetSubframes / 80.0 / fps;
        }
        if ((ctx.state & ProcessContext::kSystemTimeValid) && ctx.systemTime >= 0) {
            x.flags |= OP_EXTRA_HOST_TIME;
            x.host_time_ns = static_cast<uint64_t>(ctx.systemTime);
        }
        extras_ = x;
    }
    // MIDI the plugin wrote in the chunk just processed, as VST3 events on the
    // output bus: notes as note on and off, polyphonic pressure as its event,
    // everything else as legacy MIDI CC events (the VST3 form of raw MIDI).
    void emitMidi(IEventList* out, int32 chunkStart, void* const engine) {
        if (!noteOut_) return;
        const uint32_t count = op_shell_midi_out(engine, midi_, OP_MAX_MIDI_OUT);
        if (!out) return;
        // The chunk's SysEx, in time order with its three-byte messages; at one sample
        // those come first. The host keeps the pointer, not the bytes, and the library's
        // own copy ends with the next chunk: they are copied to longOut_, which lasts
        // until the next process call. One process call sends at most
        // OP_MIDI_LONG_BLOCK_BYTES; a message past that is dropped whole.
        uint32_t next = 0;
        const auto emitLong = [&](uint32_t until) {
            for (; longMidi_; ++next) {
                uint32_t offset = 0, size = 0;
                const uint8_t* bytes = op_shell_midi_long_out(engine, next, &offset, &size);
                if (!bytes || offset >= until) break;
                if (size > longOut_.size() - longUsed_) continue;
                std::memcpy(longOut_.data() + longUsed_, bytes, size);
                Event e{};
                e.busIndex = 0;
                e.sampleOffset = chunkStart + static_cast<int32>(offset);
                e.type = Event::kDataEvent;
                e.data.type = DataEvent::kMidiSysEx;
                e.data.size = size;
                e.data.bytes = longOut_.data() + longUsed_;
                longUsed_ += size;
                out->addEvent(e);
            }
        };
        for (uint32_t i = 0; i < count; ++i) {
            const OpMidiEvent& m = midi_[i];
            emitLong(m.offset);
            const uint8_t status = m.data[0];
            const uint8_t channel = status & 0x0F;
            Event e{};
            e.busIndex = 0;
            e.sampleOffset = chunkStart + static_cast<int32>(m.offset);
            e.ppqPosition = 0;
            e.flags = 0;
            switch (status & 0xF0) {
            case 0x90:
                if (m.data[2] != 0) {
                    e.type = Event::kNoteOnEvent;
                    e.noteOn.channel = channel;
                    e.noteOn.pitch = m.data[1];
                    e.noteOn.tuning = 0.0f;
                    e.noteOn.velocity = m.data[2] / 127.0f;
                    e.noteOn.length = 0;
                    e.noteOn.noteId = -1;
                    break;
                }
                [[fallthrough]];
            case 0x80:
                e.type = Event::kNoteOffEvent;
                e.noteOff.channel = channel;
                e.noteOff.pitch = m.data[1];
                e.noteOff.velocity = (status & 0xF0) == 0x80 ? m.data[2] / 127.0f : 0.0f;
                e.noteOff.noteId = -1;
                e.noteOff.tuning = 0.0f;
                break;
            case 0xA0:
                e.type = Event::kPolyPressureEvent;
                e.polyPressure.channel = channel;
                e.polyPressure.pitch = m.data[1];
                e.polyPressure.pressure = m.data[2] / 127.0f;
                e.polyPressure.noteId = -1;
                break;
            case 0xB0: legacy(e, m.data[1], channel, m.data[2], 0); break;
            case 0xC0: legacy(e, kCtrlProgramChange, channel, m.data[1], 0); break;
            case 0xD0: legacy(e, kAfterTouch, channel, m.data[1], 0); break;
            case 0xE0: legacy(e, kPitchBend, channel, m.data[1], m.data[2]); break;
            default: continue;
            }
            out->addEvent(e);
        }
        emitLong(UINT32_MAX);
    }
    static void legacy(Event& e, uint8_t number, uint8_t channel, uint8_t v1, uint8_t v2) {
        e.type = Event::kLegacyMIDICCOutEvent;
        e.midiCCOut.controlNumber = number;
        e.midiCCOut.channel = static_cast<int8>(channel);
        e.midiCCOut.value = static_cast<int8>(v1);
        e.midiCCOut.value2 = static_cast<int8>(v2);
    }
    // Held parameter and program points (a 0-sample flush, points at a block's end, or the points
    // at a stream's first sample): applied in (offset, order) sequence into values_ and, when given,
    // the engine. The ends (default: all) bound the points taken.
    void applyHeld(uint32_t from, uint32_t fromProg, void* const engine, uint32_t endTagged = ~0u, uint32_t endProg = ~0u, uint32_t endBypass = ~0u) {
        endTagged = std::min(endTagged, nTagged_);
        endProg = std::min(endProg, nProg_);
        endBypass = std::min(endBypass, nBypass_);
        uint32_t ti = from, pi = fromProg;
        while (ti < endTagged || pi < endProg) {
            if (pi < endProg && (ti >= endTagged || progPoints_[pi].offset < static_cast<int32>(tagged_[ti].ev.offset) ||
                                (progPoints_[pi].offset == static_cast<int32>(tagged_[ti].ev.offset) && progPoints_[pi].order < tagged_[ti].order))) {
                const uint32_t program = progPoints_[pi++].program;
                if (program < presets_.count) {
                    const double* row = presets_.norms.data() + static_cast<size_t>(program) * count_;
                    for (uint32_t i = 0; i < count_; ++i) {
                        values_[i].store(row[i]);
                        if (engine) op_shell_set_normalized(engine, i, static_cast<float>(row[i]));
                    }
                    programSeen_ = static_cast<int32>(program);
                }
            } else {
                const OpEvent& ev = tagged_[ti++].ev;
                if (ev.kind == OP_EVENT_PARAM_NORMALIZED) {
                    values_[ev.index].store(ev.value);
                    if (engine) op_shell_set_normalized(engine, ev.index, ev.value);
                }
            }
        }
        if (endBypass > 0) bypass_.store(bypassPoints_[endBypass - 1].on);
    }
    // Audio thread, after applying a block's events: records that a program from an
    // input queue was applied, for the main-thread timer to tell the controller.
    void noteProgramSeen() {
        if (programSeen_ < 0) return;
        currentProgram_.store(programSeen_, std::memory_order_relaxed);
        lastProgram_.store(programSeen_, std::memory_order_relaxed);
        presetSeq_.fetch_add(1, std::memory_order_release);
        programSeen_ = -1;
    }

    // ---- bypass ------------------------------------------------------------
    // Pushes the input through a delay of the reported latency into dry_, so a
    // bypassed signal stays aligned with what the host compensates for. The
    // line always runs, so switching never starts from stale audio. Host
    // channel h of the output is bypassed to host channel h of the input;
    // outputs without an input are silent when bypassed.
    // A channel pointer moved to `offset` within the block; null stays null, so a channel
    // the host leaves out (an unconnected sidechain, for example) is never read or written.
    template <typename T>
    static T* offsetChannel(T* channel, int32 offset) { return channel ? channel + offset : nullptr; }
    // The host's channel array, the dry buffers and the delay lines of sample type T (float, or
    // double for a kSample64 activation).
    template <typename T> static T** hostChannels(const AudioBusBuffers& bus) {
        if constexpr (std::is_same_v<T, double>) return bus.channelBuffers64;
        else return bus.channelBuffers32;
    }
    template <typename T> std::vector<std::vector<T>>& dryOf() {
        if constexpr (std::is_same_v<T, double>) return dry64_;
        else return dry_;
    }
    template <typename T> std::vector<std::vector<T>>& lineOf() {
        if constexpr (std::is_same_v<T, double>) return line64_;
        else return line_;
    }
    template <typename T> void captureDry(const AudioBusBuffers* input, int32 offset, uint32_t frames) {
        for (uint32_t h = 0; h < outCh_; ++h) {
            T* dry = dryOf<T>()[h].data();
            if (!input || h >= inCh_) {
                std::memset(dry, 0, frames * sizeof(T));
                continue;
            }
            // A host may pass null for a channel it does not use: it reads as silence.
            const T* in = offsetChannel(hostChannels<T>(*input)[h], offset);
            if (delay_ == 0) {
                if (in) std::memcpy(dry, in, frames * sizeof(T));
                else std::memset(dry, 0, frames * sizeof(T));
                continue;
            }
            T* line = lineOf<T>()[h].data();
            size_t pos = linePos_;
            for (uint32_t i = 0; i < frames; ++i) {
                dry[i] = line[pos];
                line[pos] = in ? in[i] : T(0);
                if (++pos == delay_) pos = 0;
            }
        }
        if (delay_ != 0) linePos_ = (linePos_ + frames) % delay_;
    }
    // Crossfades the engine output towards the dry signal (or back). Fully
    // bypassed output is the dry signal exactly.
    template <typename T> void applyBypass(AudioBusBuffers& output, int32 offset, uint32_t frames, float target) {
        T** channels = hostChannels<T>(output);
        auto& dry = dryOf<T>();
        if (mix_ == target) {
            if (target == 0.0f) return;
            for (uint32_t h = 0; h < outCh_; ++h)
                if (T* out = offsetChannel(channels[h], offset)) std::memcpy(out, dry[h].data(), frames * sizeof(T));
            return;
        }
        float mix = mix_;
        for (uint32_t i = 0; i < frames; ++i) {
            if (mix < target) mix = std::min(target, mix + mixStep_);
            else if (mix > target) mix = std::max(target, mix - mixStep_);
            for (uint32_t h = 0; h < outCh_; ++h) {
                if (!channels[h]) continue;
                T& sample = channels[h][offset + i];
                sample = mix >= 1.0f ? dry[h][i] : sample + (dry[h][i] - sample) * mix;
            }
        }
        mix_ = mix;
    }
    // Allocates everything process needs; process never allocates.
    void prepareBypass() {
        delay_ = engine_ ? op_shell_latency(engine_) : 0;
        const size_t block = static_cast<size_t>(std::max(processSetup.maxSamplesPerBlock, 1));
        activeBlock_ = static_cast<int32>(block);
        paramCapacity_ = static_cast<uint32_t>(std::max<size_t>(kMinChangeCapacity, static_cast<size_t>(count_) + 1));
        tagged_.assign(paramCapacity_ + kNoteCapacity, Tagged{});
        longOut_.assign(OP_MIDI_LONG_BLOCK_BYTES, 0);
        repush_.assign(count_, 0);
        bypassPoints_.assign(paramCapacity_, BypassPoint{0, 0, false});
        progPoints_.assign(paramCapacity_, ProgramPoint{0, 0, 0});
        // One width per activation: the buffers of the other width are empty.
        wide_ = processSetup.symbolicSampleSize == kSample64 && wideOk();
        dry_.assign(outCh_, std::vector<float>(wide_ ? 0 : block, 0.0f));
        line_.assign(outCh_, std::vector<float>());
        dry64_.assign(outCh_, std::vector<double>(wide_ ? block : 0, 0.0));
        line64_.assign(outCh_, std::vector<double>());
        for (uint32_t h = 0; h < outCh_ && h < inCh_; ++h) (wide_ ? line64_[h].assign(delay_, 0.0) : line_[h].assign(delay_, 0.0f));
        linePos_ = 0;
        mixStep_ = static_cast<float>(1.0 / std::max(1.0, kBypassFadeSeconds * processSetup.sampleRate));
        mix_ = bypass_.load() ? 1.0f : 0.0f;
    }
    void clearBypassLine() {
        for (auto& line : line_) std::fill(line.begin(), line.end(), 0.0f);
        for (auto& line : line64_) std::fill(line.begin(), line.end(), 0.0);
        linePos_ = 0;
    }
public:
    // A tick of the shared timer (ChangesTimer), main thread: what the engine
    // says changed goes to the controller, which owns the host's
    // IComponentHandler and calls restartComponent. Never on the audio thread.
    // The change timer, on the main thread. The controller's news first (`flushMain`); the message
    // goes out with no lock held and is the last thing that touches this processor: the restart it
    // may lead to can deactivate or release it.
    void pollChanges() {
        flushMain();
        uint32_t flags = 0;
        int64 preset = -1;
        std::vector<double> presetValues;
        {
            std::unique_lock<std::recursive_mutex> life(life_, std::try_to_lock);
            if (!life.owns_lock()) return;  // a lifecycle call runs: the next tick
            // Engines a flush could not bury after its notice (the lock was taken) go now.
            bury(false);
            if (engine_) {
                flags = op_shell_take_changes(engine_) & (OP_CHANGE_LATENCY | OP_CHANGE_PARAM_INFO | OP_CHANGE_STATE);
                if (op_shell_session_data_take_changed(sessionData_)) flags |= OP_CHANGE_STATE;
            }
            flags |= std::exchange(keptChange_, 0u);
            const uint32_t seq = presetSeq_.load(std::memory_order_acquire);
            if (seq != presetSeqSeen_) {
                presetSeqSeen_ = seq;
                preset = static_cast<int64>(lastProgram_.load(std::memory_order_acquire));
            }
            if (!engine_ && flags == 0 && preset < 0) {
                // Inactive, and the controller told (flushMain): nothing left to poll for.
                if (!announce_.load()) stopPolling();
                return;
            }
            if (preset >= 0) {
                presetValues.resize(count_);
                for (uint32_t i = 0; i < count_; ++i) presetValues[i] = values_[i].load();
            }
        }
        if (flags == 0 && preset < 0) return;
        if (IPtr<IMessage> message = owned(allocateMessage())) {
            message->setMessageID(kChangesMessage);
            message->getAttributes()->setInt("flags", static_cast<int64>(flags));
            message->getAttributes()->setInt("preset", preset);
            if (!presetValues.empty()) message->getAttributes()->setBinary("values", presetValues.data(), static_cast<uint32>(presetValues.size() * 8));
            sendMessage(message);
        }
    }

private:
    void startPolling() { ChangesTimer<Processor>::shared().add(this); }
    void stopPolling() { ChangesTimer<Processor>::shared().remove(this); }
    // Tells the controller which engine an open editor should show and whose
    // parameter table it reads (ABI 9). The pointer only means something in this
    // process; the editor and the library check it is live before they use it.
    // False only when the host gave no message for it (to try again later); with no peer or no
    // host application there is nobody to tell, or no way to, and nothing to try again.
    bool announce(void* engine) {
        FUnknownPtr<IHostApplication> host(hostContext);
        if (!getPeer() || !host) return true;
        IPtr<IMessage> message = owned(allocateMessage());
        if (!message) return false;
        message->setMessageID(kEngineMessage);
        message->getAttributes()->setInt("engine", static_cast<int64>(reinterpret_cast<intptr_t>(engine)));
        sendMessage(message);
        return true;
    }
    // Gives the host's track to the engine, if there is one and the host has told.
    void applyTrack() {
        if (engine_ && track_.valid) op_shell_set_track_info(engine_, track_.nameOrNull(), track_.rgba, track_.flags);
    }
    // Whether this thread is inside one of this instance's blocks (a host callback during process).
    bool reentered() const { return thread_.load(std::memory_order_relaxed) == std::this_thread::get_id(); }
    // No block may pick the engine up from now on, and the one in flight has finished when this
    // returns. Never called from inside a block (`reentered`); waits for that block only.
    void withdraw() {
        live_.store(nullptr, std::memory_order_seq_cst);
        while (inside_.load(std::memory_order_seq_cst) != 0) std::this_thread::yield();
    }
    // The engine, withdrawn, goes out of use.
    void retire() {
        if (engine_) retire(engine_);
        engine_ = nullptr;
    }
    // Every engine out of use passes here (the current one, scratch ones): it waits for the main
    // thread (`flushMain`), and at most kRetired wait: an older one is destroyed here and now
    // (freeing it joins its threads), so a host that never runs the main loop keeps no more alive.
    // A pinned engine is never the one destroyed.
    void retire(void* engine) {
        retired_.push_back(engine);
        while (retired_.size() > kRetired) {
            const auto oldest = std::find_if(retired_.begin(), retired_.end(), [this](void* e) { return !pinned(e); });
            if (oldest == retired_.end()) break;
            op_shell_destroy(*oldest);
            retired_.erase(oldest);
        }
    }
    // Destroys every engine out of use but the pinned ones: on the main thread after the
    // controller was told (flushMain); every one in the destructor (`always`, on whatever thread
    // releases the instance).
    void bury(bool always) {
        if (!always && std::this_thread::get_id() != main_) return;
        const auto doomed = std::stable_partition(retired_.begin(), retired_.end(), [&](void* e) { return !always && pinned(e); });
        for (auto it = doomed; it != retired_.end(); ++it) op_shell_destroy(*it);
        retired_.erase(doomed, retired_.end());
    }
    // The engine the controller was last told of, and the one a notice names while it is out: the
    // controller holds that address until a later notice, so the engine stays (no other engine
    // can be made at that address meanwhile).
    bool pinned(void* engine) const {
        void* const telling = telling_.load();  // first: flushMain sets told_ before it clears telling_
        return engine && (engine == telling || engine == told_.load());
    }
    // Main thread: the controller (and an open editor) hears of the engine it should show, then
    // engines out of use are destroyed. The message goes out with no lock held; the processor holds
    // a reference to itself meanwhile (scoped), so a host that releases it from that callback
    // destroys it when this returns. The engine named is pinned while the notice is out and after
    // it, until a later notice. A notice the host gave no message for stays due (`announce_`): the
    // poll, registered while one is due, tries again on its next tick. Not re-entered from inside
    // its own notice (a host that activates from there): that notice waits for the next tick, so
    // one engine at a time is the one out.
    void flushMain() {
        if (std::this_thread::get_id() != main_ || noticing_) return;
        void* engine = nullptr;
        {
            std::unique_lock<std::recursive_mutex> life(life_, std::try_to_lock);
            if (!life.owns_lock() || !announce_.load()) return;
            announce_.store(false);
            engine = engine_;
            telling_.store(engine);
        }
        IPtr<Processor> keep(this);
        noticing_ = true;
        const bool told = announce(engine);
        noticing_ = false;
        if (told) told_.store(engine);
        else announce_.store(true);
        telling_.store(nullptr);
        std::unique_lock<std::recursive_mutex> life(life_, std::try_to_lock);
        if (life.owns_lock()) bury(false);
    }
    static constexpr size_t kRetired = 4;
    void* engine_ = nullptr;
    // One lifecycle call at a time (setActive, state, notify, binding, polling), whatever the
    // threads a host uses; the engine that blocks may use; the blocks using it now; engines out
    // of use, waiting for the main thread (`bury`); the thread of `initialize`.
    std::recursive_mutex life_;
    std::atomic<void*> live_{nullptr};
    std::atomic<int> inside_{0};
    std::atomic<std::thread::id> thread_{};
    // The engine the block in flight was admitted with (for its re-entrant queries).
    std::atomic<void*> running_{nullptr};
    std::vector<void*> retired_;
    std::thread::id main_;
    // The controller has not heard of the current engine yet (`flushMain`).
    std::atomic<bool> announce_{false};
    // The engine the controller was last told of, and the one a notice is out for (`pinned`); a
    // notice is out (main thread only).
    std::atomic<void*> told_{nullptr}, telling_{nullptr};
    bool noticing_ = false;
    // Counted by the change timer (initialize to terminate).
    std::atomic<bool> attached_{false};
    std::atomic<int32> refs_{1};
    TrackState track_;
    uint32_t count_ = 0;
    ParamIds ids_;
    uint32_t programParamId_ = 0;
    const ShellPresetData& presets_;
    std::atomic<uint32_t> presetSeq_{0};
    std::atomic<int32> lastProgram_{-1};
    // The program last applied or loaded; -1 on a new instance until one is chosen.
    std::atomic<int32> currentProgram_{-1};
    uint32_t presetSeqSeen_ = 0;
    // The normalized default of each parameter: what a state that does not name it leaves.
    std::vector<double> defaults_;
    uint32_t channels_ = 2;  // engine bus width given to op_shell_create (the legacy path)
    std::unique_ptr<std::atomic<double>[]> values_;
    std::atomic<bool> bypass_{false};
    // Moves when the main thread writes values_ or the engine's values.
    std::atomic<uint32_t> generation_{1};
    // For idle(): set by every block (audio thread), cleared by setProcessing.
    std::atomic<bool> processing_{false};
    // The stream setProcessing starts and stops: stopped, a reset wanted before the next
    // block (setProcessing(true) with no block since the stop), or running.
    static constexpr uint32_t kStreamStopped = 0, kStreamResetWanted = 1, kStreamRunning = 2;
    std::atomic<uint32_t> stream_{kStreamStopped};
    std::atomic<int64_t> lastBlockMs_{0};

    // Layouts as VST3 arrangements, the buses they imply, and the selection.
    
    std::vector<Entry> layouts_;
    bool hasIn_ = false, hasOut_ = false, hasSide_ = false;
    // ABI 15: the plugin's bus list, and the channel pointers of one block (sized in loadAux).
    bool hasList_ = false, listRefused_ = false;
    std::vector<AuxBus> auxIn_, auxOut_;
    std::vector<const float*> auxInPtr_;
    std::vector<float*> auxOutPtr_;
    bool noteIn_ = false, noteOut_ = false;
    ShellExpressions expressions_;
    uint32_t layoutIndex_ = 0;
    uint32_t inCh_ = 0, outCh_ = 0, sideCh_ = 0;
#if OP_HAS_ARA
    static constexpr int32 kAraFrames = 65536;
    openplugin_ara::Extension ara_;
    std::vector<float> araBuf_;
    std::vector<float*> araPtrs_;
#endif
    uint8_t inMap_[OP_MAX_CHANNELS] = {}, outMap_[OP_MAX_CHANNELS] = {}, sideMap_[OP_MAX_CHANNELS] = {};

    // Everything below is touched only by the audio thread after setActive.
    struct Tagged {
        OpEvent ev;
        uint32_t order;
    };
    struct BypassPoint {
        int32 offset;
        uint32_t order;
        bool on;
    };
    struct ProgramPoint {
        int32 offset;
        uint32_t order;
        uint32_t program;
    };
    // Room for this many parameter points per block; a block never allocates.
    // One point per parameter always fits.
    static constexpr uint32_t kMinChangeCapacity = 4096;
    static constexpr uint32_t kNoteCapacity = OP_MAX_EVENTS;
    std::vector<Tagged> tagged_;
    bool longMidi_ = false;        // the library has the ABI 15 long MIDI calls
    std::vector<uint8_t> longOut_; // the SysEx sent in this process call, for the host to read
    size_t longUsed_ = 0;
    std::vector<BypassPoint> bypassPoints_;
    std::vector<ProgramPoint> progPoints_;
    uint32_t pushed_ = 0;          // the generation_ the engine last got every value of
    std::vector<uint8_t> repush_;  // per parameter: the last block carried a point for it
    uint32_t paramCapacity_ = 0, nTagged_ = 0, nBypass_ = 0, nProg_ = 0, order_ = 0;
    int32 programSeen_ = -1;
    int32 collectProgram_ = -1;
    OpEvent chunk_[OP_MAX_EVENTS] = {};
    OpMidiEvent midi_[OP_MAX_MIDI_OUT] = {};
    OpTransport transport_{};
    OpTransportExtras extras_{};
    const bool extrasAbi_ = op_shell_abi_version() >= kExtrasMinAbi;
    const float* inPtr_[OP_MAX_CHANNELS] = {};
    float* outPtr_[OP_MAX_CHANNELS] = {};
    const float* sidePtr_[OP_MAX_CHANNELS] = {};
    // The same for a kSample64 activation (wide_, set in prepareBypass).
    bool wide_ = false;
    const double* inPtr64_[OP_MAX_CHANNELS] = {};
    double* outPtr64_[OP_MAX_CHANNELS] = {};
    const double* sidePtr64_[OP_MAX_CHANNELS] = {};
    bool offline_ = false;
    // The block size the engine and the dry buffers were made for (prepareBypass).
    int32 activeBlock_ = 0;
    std::vector<std::vector<float>> dry_;
    std::vector<std::vector<float>> line_;
    std::vector<std::vector<double>> dry64_;
    std::vector<std::vector<double>> line64_;
    size_t delay_ = 0;
    size_t linePos_ = 0;
    float mix_ = 0.0f;
    float mixStep_ = 1.0f;
};

class Controller final : public EditController,
                         public IMidiMapping,
                         public ChannelContext::IInfoListener,
                         public IUnitInfo,
                         public INoteExpressionController,
                         public INoteExpressionPhysicalUIMapping {
public:
    static FUnknown* create(void*) { return static_cast<IEditController*>(new Controller); }
    // The units and the note expressions come from the library's static
    // description, so a host may ask for them before initialize.
    Controller() : presets_(presets_for_library()) {
        OpShellInfo info{};
        if (load_info(info)) {
            ids_.load(info.param_count);
            programParamId_ = program_param_id(ids_);
            units_ = shell_units(info.param_count);
            if (presets_.count > 0 && units_.units.empty()) units_.units.push_back({kRootUnitId, kNoParentUnitId, "Root", ""});
            programListName_ = std::string(info.name, strnlen(info.name, sizeof(info.name)));
            if (programListName_.empty()) programListName_ = "Factory Presets";
            if (op_shell_note_ports() & OP_NOTE_PORT_INPUT) expressions_.load();
        }
    }
    // ---- INoteExpressionController (ABI 7): the expressions the plugin lists,
    // the same on every channel of the event bus; offered only when it lists
    // some, so a plugin without them is what it was.
    bool expressionBus(int32 busIndex, int16 channel) const { return busIndex == 0 && channel >= 0 && channel < 16 && expressions_.count > 0; }
    int32 PLUGIN_API getNoteExpressionCount(int32 busIndex, int16 channel) SMTG_OVERRIDE {
        return expressionBus(busIndex, channel) ? static_cast<int32>(expressions_.count) : 0;
    }
    tresult PLUGIN_API getNoteExpressionInfo(int32 busIndex, int16 channel, int32 index, NoteExpressionTypeInfo& out) SMTG_OVERRIDE {
        if (!expressionBus(busIndex, channel) || index < 0 || index >= static_cast<int32>(expressions_.count)) return kInvalidArgument;
        const uint32_t id = expressions_.order[index];
        const OpExpressionInfo& info = expressions_.info[id];
        std::memset(&out, 0, sizeof(out));
        out.typeId = ShellExpressions::typeOf(id);
        utf8_to_utf16(info.name, std::strlen(info.name), out.title, 128);
        utf8_to_utf16(info.short_name, std::strlen(info.short_name), out.shortTitle, 128);
        utf8_to_utf16(info.unit, std::strlen(info.unit), out.units, 128);
        out.unitId = kNoParentUnitId;
        out.valueDesc.minimum = 0.0;
        out.valueDesc.maximum = 1.0;
        out.valueDesc.defaultValue = expressions_.normalized(id, info.default_value);
        out.valueDesc.stepCount = 0;
        out.associatedParameterId = kNoParamId;
        out.flags = (info.flags & OP_EXPRESSION_BIPOLAR) ? NoteExpressionTypeInfo::kIsBipolar : 0;
        return kResultOk;
    }
    tresult PLUGIN_API getNoteExpressionStringByValue(int32 busIndex, int16 channel, NoteExpressionTypeID type, NoteExpressionValue normalized,
                                                      String128 string) SMTG_OVERRIDE {
        uint32_t id = 0;
        if (!string || !expressionBus(busIndex, channel) || !expressions_.idOf(type, id) || !std::isfinite(normalized)) return kInvalidArgument;
        char text[128];
        const size_t length = op_shell_expression_format(id, expressions_.plain(id, normalized), text, sizeof(text));
        utf8_to_utf16(text, std::min(length, sizeof(text) - 1), string, 128);
        return kResultOk;
    }
    tresult PLUGIN_API getNoteExpressionValueByString(int32 busIndex, int16 channel, NoteExpressionTypeID type, const TChar* string,
                                                      NoteExpressionValue& normalized) SMTG_OVERRIDE {
        uint32_t id = 0;
        if (!string || !expressionBus(busIndex, channel) || !expressions_.idOf(type, id)) return kInvalidArgument;
        double value = 0.0;
        if (!op_shell_expression_parse(id, utf16_to_utf8(string).c_str(), &value)) return kResultFalse;
        normalized = expressions_.normalized(id, value);
        return kResultOk;
    }
    // ---- INoteExpressionPhysicalUIMapping: an MPE-style controller's X
    // movement drives tuning, Y movement brightness and pressure pressure,
    // where the plugin lists them.
    tresult PLUGIN_API getPhysicalUIMapping(int32 busIndex, int16 channel, PhysicalUIMapList& list) SMTG_OVERRIDE {
        if (!expressionBus(busIndex, channel) || (list.count > 0 && !list.map)) return kInvalidArgument;
        for (uint32 i = 0; i < list.count; ++i) {
            uint32_t id = OP_EXPRESSION_COUNT;
            switch (list.map[i].physicalUITypeID) {
            case kPUIXMovement: id = OP_EXPRESSION_TUNING; break;
            case kPUIYMovement: id = OP_EXPRESSION_BRIGHTNESS; break;
            case kPUIPressure: id = OP_EXPRESSION_PRESSURE; break;
            default: break;
            }
            list.map[i].noteExpressionTypeID = expressions_.has(id) ? ShellExpressions::typeOf(id) : kInvalidTypeID;
        }
        return kResultOk;
    }
    // ---- IUnitInfo: one unit per group (see shell_units), plus the root unit
    // alone when the plugin has factory presets but no groups; offered only when
    // the plugin has groups or presets, so a plugin with neither is what it was.
    // The factory preset program list (when any) sits on the root unit.
    int32 PLUGIN_API getUnitCount() SMTG_OVERRIDE { return static_cast<int32>(units_.units.size()); }
    tresult PLUGIN_API getUnitInfo(int32 unitIndex, UnitInfo& info) SMTG_OVERRIDE {
        if (unitIndex < 0 || unitIndex >= getUnitCount()) return kInvalidArgument;
        const ShellUnit& unit = units_.units[static_cast<size_t>(unitIndex)];
        info.id = unit.id;
        info.parentUnitId = unit.parent;
        std::memset(info.name, 0, sizeof(info.name));
        utf8_to_utf16(unit.name.data(), unit.name.size(), info.name, 128);
        info.programListId = unit.id == kRootUnitId && presets_.count > 0 ? programListId() : kNoProgramListId;
        return kResultOk;
    }
    int32 PLUGIN_API getProgramListCount() SMTG_OVERRIDE { return presets_.count > 0 ? 1 : 0; }
    tresult PLUGIN_API getProgramListInfo(int32 listIndex, ProgramListInfo& info) SMTG_OVERRIDE {
        if (presets_.count == 0 || listIndex != 0) return kResultFalse;
        info.id = programListId();
        utf8_to_utf16(programListName_.data(), programListName_.size(), info.name, 128);
        info.programCount = static_cast<int32>(presets_.count);
        return kResultOk;
    }
    tresult PLUGIN_API getProgramName(ProgramListID listId, int32 programIndex, String128 name) SMTG_OVERRIDE {
        if (!name || presets_.count == 0 || listId != programListId() || programIndex < 0 || programIndex >= static_cast<int32>(presets_.count)) return kResultFalse;
        const std::string& preset = presets_.names[static_cast<size_t>(programIndex)];
        utf8_to_utf16(preset.data(), preset.size(), name, 128);
        return kResultOk;
    }
    tresult PLUGIN_API getProgramInfo(ProgramListID, int32, Steinberg::Vst::CString, String128) SMTG_OVERRIDE { return kResultFalse; }
    tresult PLUGIN_API hasProgramPitchNames(ProgramListID, int32) SMTG_OVERRIDE { return kResultFalse; }
    tresult PLUGIN_API getProgramPitchName(ProgramListID, int32, int16, String128) SMTG_OVERRIDE { return kResultFalse; }
    UnitID PLUGIN_API getSelectedUnit() SMTG_OVERRIDE { return selectedUnit_; }
    tresult PLUGIN_API selectUnit(UnitID unitId) SMTG_OVERRIDE {
        if (unitId < 0 || unitId >= getUnitCount()) return kResultFalse;
        selectedUnit_ = unitId;
        return kResultTrue;
    }
    tresult PLUGIN_API getUnitByBus(MediaType, BusDirection, int32, int32, UnitID&) SMTG_OVERRIDE { return kResultFalse; }
    tresult PLUGIN_API setUnitProgramData(int32, int32, IBStream*) SMTG_OVERRIDE { return kResultFalse; }
    // The host's channel: name and colour (kind is not part of VST3's channel
    // context, so the flags stay 0). A call lists what the host knows; a key
    // that is absent keeps what was said before. The processor gets it as a
    // message (the plugin object is its engine), the open editor directly. A
    // call that changes nothing goes no further: REAPER repeats the track at
    // the start of every render, and telling the plugin takes it from the
    // audio thread for a moment.
    tresult PLUGIN_API setChannelContextInfos(IAttributeList* list) SMTG_OVERRIDE {
        if (!list) return kInvalidArgument;
        const TrackState before = track_;
        TChar name[256] = {};
        if (list->getString(ChannelContext::kChannelNameKey, name, sizeof(name)) == kResultTrue) track_.name = utf16_to_utf8(name);
        int64 color = 0;
        if (list->getInt(ChannelContext::kChannelColorKey, color) == kResultTrue) {
            // ARGB (ChannelContext::GetAlpha and friends) to 0xRRGGBBAA.
            const uint32_t argb = static_cast<uint32_t>(color);
            track_.rgba = (argb << 8) | (argb >> 24);
            track_.flags |= OP_TRACK_HAS_COLOUR;
        }
        track_.valid = true;
        if (!(track_ == before)) sendTrack();
        return kResultOk;
    }
    // A host may tell the track before it connects the two halves.
    tresult PLUGIN_API connect(IConnectionPoint* other) SMTG_OVERRIDE {
        const tresult result = EditController::connect(other);
        if (result == kResultOk && track_.valid) sendTrack();
        return result;
    }
    // MIDI controllers, channel pressure and pitch bend arrive as hidden
    // parameters (see kMidiParamBase). Only the first event bus maps.
    tresult PLUGIN_API getMidiControllerAssignment(int32 busIndex, int16 channel, CtrlNumber number, ParamID& id) SMTG_OVERRIDE {
        if (!midiIn_ || busIndex != 0 || channel < 0 || channel > 15 || number < 0 || number >= static_cast<CtrlNumber>(kMidiControllers))
            return kResultFalse;
        id = kMidiParamBase + static_cast<ParamID>(channel) * kMidiControllers + static_cast<ParamID>(number);
        return kResultTrue;
    }
    const uint32_t foreignKinds_ = op_shell_foreign_kinds();
    OBJ_METHODS(Controller, EditController)
    DEFINE_INTERFACES
        DEF_INTERFACE(IMidiMapping)
        DEF_INTERFACE(ChannelContext::IInfoListener)
        if (!units_.units.empty()) {
            DEF_INTERFACE(IUnitInfo)
        }
        if (expressions_.count > 0) {
            DEF_INTERFACE(INoteExpressionController)
            DEF_INTERFACE(INoteExpressionPhysicalUIMapping)
        }
    END_DEFINE_INTERFACES(EditController)
    REFCOUNT_METHODS(EditController)
    tresult PLUGIN_API initialize(FUnknown* context) SMTG_OVERRIDE {
        tresult result = EditController::initialize(context);
        if (result != kResultOk) return result;
        OpShellInfo info{};
        if (!load_info(info)) return kResultFalse;
        ids_.load(info.param_count);
        for (uint32_t i = 0; i < info.param_count; ++i) {
            OpParamDesc desc{};
            if (!op_shell_param(i, &desc)) return kResultFalse;
            String128 title{};
            String128 unit{};
            utf8_to_utf16(desc.name, std::strlen(desc.name), title, 128);
            utf8_to_utf16(desc.unit, std::strlen(desc.unit), unit, 128);
            int32 steps = desc.steps > 1 ? static_cast<int32>(desc.steps - 1) : 0;
            int32 flags = (desc.flags & OP_PARAM_AUTOMATABLE) ? ParameterInfo::kCanAutomate : 0;
            auto* parameter = new ShellParameter(title, unit, ids_.id(i), i, desc.default_normalized, steps, flags, &engine_);
            if (i < units_.unitOf.size()) parameter->setUnitID(units_.unitOf[i]);
            parameters.addParameter(parameter);
        }
        count_ = info.param_count;
        parameters.addParameter(new BypassParameter(kBypassId));
        midiIn_ = (op_shell_note_ports() & OP_NOTE_PORT_INPUT) != 0;
        if (midiIn_) {
            for (uint32_t channel = 0; channel < 16; ++channel) {
                for (uint32_t number = 0; number < kMidiControllers; ++number) {
                    char name[40];
                    if (number < 128) std::snprintf(name, sizeof(name), "MIDI Ch %u CC %u", channel + 1, number);
                    else std::snprintf(name, sizeof(name), "MIDI Ch %u %s", channel + 1, number == kAfterTouch ? "Pressure" : "Pitch Bend");
                    String128 title{};
                    UString(title, 128).fromAscii(name);
                    parameters.addParameter(title, nullptr, 0, number == kPitchBend ? 0.5 : 0.0, ParameterInfo::kIsHidden,
                                            kMidiParamBase + channel * kMidiControllers + number);
                }
            }
        }
        // The program-change parameter comes last, so every existing parameter
        // keeps its position, its ParamID and its default.
        if (presets_.count > 0) {
            auto* program = new ProgramParameter(programParamId_, presets_);
            program->setUnitID(kRootUnitId);
            parameters.addParameter(program);
        }
        return kResultOk;
    }
    // The controller's state is every parameter's current value. A host that does not process a
    // bypassed plug-in never carries a change made meanwhile to the processor, so the processor's
    // state can be old; the controller always has the current values, and loading this state
    // applies them here and tells the processor. Only with presets and a current program above 0,
    // the 12-byte program record follows (component state never carries it).
    tresult PLUGIN_API getState(IBStream* state) SMTG_OVERRIDE {
        if (!state || count_ == 0) return kResultFalse;
        IBStreamer writer(state, kLittleEndian);
        if (!writer.writeInt32(kControllerMagic) || !writer.writeInt32(kControllerVersion) || !writer.writeInt32(static_cast<int32>(count_))) return kResultFalse;
        for (uint32_t i = 0; i < count_; ++i) {
            if (!writer.writeDouble(getParamNormalized(ids_.id(i)))) return kResultFalse;
        }
        if (!writer.writeDouble(getParamNormalized(kBypassId))) return kResultFalse;
        if (presets_.count > 0 && currentProgram_ > 0) {
            if (!writer.writeInt32(kControllerProgramTag) || !writer.writeInt32(kControllerProgramVersion) || !writer.writeInt32(currentProgram_)) return kResultFalse;
        }
        return kResultOk;
    }
    // A state this shell wrote is applied here and sent to the processor. Any other state goes to
    // the processor as the old plugin's controller state (ABI 10), which refuses what it does not read.
    tresult PLUGIN_API setState(IBStream* stream) SMTG_OVERRIDE {
        if (!stream || count_ == 0) return kResultFalse;
        std::vector<uint8_t> raw;
        if (!read_all(stream, raw) || raw.empty()) return kResultOk;
        int32 magic = 0;
        std::memcpy(&magic, raw.data(), std::min<size_t>(sizeof magic, raw.size()));
        if (raw.size() >= 12 && magic == kControllerMagic) {
            int32 version = 0, count = 0;
            std::memcpy(&version, raw.data() + 4, 4);
            std::memcpy(&count, raw.data() + 8, 4);
            if (version != kControllerVersion || count < 0 || static_cast<uint32_t>(count) > count_) return kResultFalse;
            const size_t baseSize = 12 + (static_cast<size_t>(count) + 1) * 8;
            int32 program = 0;
            if (raw.size() == baseSize + 12) {
                int32 tag = 0, recordVersion = 0;
                std::memcpy(&tag, raw.data() + baseSize, 4);
                std::memcpy(&recordVersion, raw.data() + baseSize + 4, 4);
                std::memcpy(&program, raw.data() + baseSize + 8, 4);
                if (tag != kControllerProgramTag || recordVersion != kControllerProgramVersion) return kResultFalse;
                if (program < 0 || program >= static_cast<int32>(presets_.count)) program = 0;
            } else if (raw.size() != baseSize) {
                return kResultFalse;
            }
            std::vector<double> loaded(static_cast<size_t>(count) + 1);
            std::memcpy(loaded.data(), raw.data() + 12, loaded.size() * 8);
            for (double v : loaded) if (!std::isfinite(v) || v < 0.0 || v > 1.0) return kResultFalse;
            // Under the loading guard: the processor gets every value at once (kValuesMessage),
            // not one openplugin.edit per value.
            loading_ = true;
            for (int32 i = 0; i < count; ++i) setParamNormalized(ids_.id(static_cast<uint32_t>(i)), loaded[static_cast<size_t>(i)]);
            setParamNormalized(kBypassId, loaded[static_cast<size_t>(count)]);
            if (presets_.count > 0) {
                const auto* param = static_cast<const ProgramParameter*>(parameters.getParameter(programParamId_));
                EditController::setParamNormalized(programParamId_, param ? param->indexToNormalized(program) : 0.0);
            }
            loading_ = false;
            currentProgram_ = presets_.count > 0 ? program : -1;
            if (IPtr<IMessage> message = owned(allocateMessage())) {
                message->setMessageID(kValuesMessage);
                message->getAttributes()->setBinary("values", loaded.data(), static_cast<uint32>(loaded.size() * 8));
                message->getAttributes()->setInt("program", static_cast<int64>(presets_.count > 0 ? program : 0));
                sendMessage(message);
            }
            return kResultOk;
        }
        if (!(foreignKinds_ & (1u << (OP_FOREIGN_VST3_CONTROLLER - 1)))) return kResultOk;
        // A scratch plugin reads it first, as in setComponentState: its values are the controller's,
        // and a state the plugin refuses fails here and changes nothing on either half.
        std::vector<double> foreign(count_);
        bool taken = false;
        if (void* scratch = op_shell_create_unprepared(48000.0, 512, 2)) {
            taken = op_shell_load_foreign_state(scratch, OP_FOREIGN_VST3_CONTROLLER, raw.data(), static_cast<uint32_t>(raw.size())) != 0;
            for (uint32_t i = 0; taken && i < count_; ++i) foreign[i] = static_cast<double>(op_shell_get_normalized(scratch, i));
            op_shell_destroy(scratch);
        }
        if (!taken) return kResultFalse;
        applyValuesOnController(foreign.data(), -1);
        if (IPtr<IMessage> message = owned(allocateMessage())) {
            message->setMessageID(kForeignMessage);
            message->getAttributes()->setInt("kind", OP_FOREIGN_VST3_CONTROLLER);
            message->getAttributes()->setBinary("data", raw.data(), static_cast<uint32>(raw.size()));
            sendMessage(message);
        }
        setProgramZeroCurrent();
        return kResultOk;
    }
    tresult PLUGIN_API setComponentState(IBStream* stream) SMTG_OVERRIDE {
        if (!stream) return kResultFalse;
        // A component state the old plugin wrote: a scratch plugin reads it for its values.
        if (foreignKinds_ & (1u << (OP_FOREIGN_VST3_COMPONENT - 1))) {
            std::vector<uint8_t> raw;
            if (read_all(stream, raw)) {
                std::vector<double> loaded(count_);
                bool ok = false;
                if (void* scratch = op_shell_create_unprepared(48000.0, 512, 2)) {
                    ok = op_shell_load_foreign_state(scratch, OP_FOREIGN_VST3_COMPONENT, raw.data(), static_cast<uint32_t>(raw.size())) != 0;
                    for (uint32_t i = 0; ok && i < count_; ++i) loaded[i] = static_cast<double>(op_shell_get_normalized(scratch, i));
                    op_shell_destroy(scratch);
                }
                if (ok) {
                    // The processor read the same state: nothing to send it back (sendEdit).
                    loading_ = true;
                    for (uint32_t i = 0; i < count_; ++i) setParamNormalized(ids_.id(i), loaded[i]);
                    setProgramZeroCurrent();
                    loading_ = false;
                    return kResultOk;
                }
            }
        }
        IBStreamer reader(stream, kLittleEndian);
        // The same head the processor reads; nothing is set unless all of it reads.
        std::vector<double> loaded(count_);
        for (uint32_t i = 0; i < count_; ++i) {
            OpParamDesc desc{};
            loaded[i] = op_shell_param(i, &desc) ? desc.default_normalized : 0.0;
        }
        if (!read_state_head(reader, ids_, loaded, false)) return kResultFalse;
        // The processor's own state: nothing to send it back (sendEdit).
        loading_ = true;
        for (uint32_t i = 0; i < count_; ++i) setParamNormalized(ids_.id(i), loaded[i]);
        // The plugin-state trailer after the flag belongs to the processor.
        int32 bypass = 0;
        if (!reader.readInt32(bypass)) bypass = 0;
        setParamNormalized(kBypassId, bypass != 0 ? 1.0 : 0.0);
        setProgramZeroCurrent();
        loading_ = false;
        return kResultOk;
    }
    // The processor's messages: what changed (ABI 6) and, with an editor, the engine.
    tresult PLUGIN_API notify(IMessage* message) SMTG_OVERRIDE {
        const char* id = message ? message->getMessageID() : nullptr;
        if (id && std::strcmp(id, kChangesMessage) == 0) {
            int64 flags = 0;
            if (!message->getAttributes() || message->getAttributes()->getInt("flags", flags) != kResultOk) return kInvalidArgument;
            tellHost(static_cast<uint32_t>(flags));
            // Optional: a program chosen through the processor's parameter queue
            // (a message from before it has no "preset" attribute). Applies the
            // processor's exact end-of-block values and shows the chosen program.
            int64 preset = -1;
            if (message->getAttributes()->getInt("preset", preset) == kResultOk && preset >= 0 && preset < static_cast<int64>(presets_.count)) {
                const void* data = nullptr;
                uint32 size = 0;
                const double* values = nullptr;
                std::vector<double> fallback;
                if (message->getAttributes()->getBinary("values", data, size) == kResultOk && data && size == count_ * sizeof(double)) {
                    values = static_cast<const double*>(data);
                } else {
                    fallback.assign(presets_.norms.begin() + static_cast<size_t>(preset) * count_, presets_.norms.begin() + static_cast<size_t>(preset + 1) * count_);
                    values = fallback.data();
                }
                const bool changed = applyValuesOnController(values, static_cast<int32>(preset));
                currentProgram_ = static_cast<int32>(preset);
                if (changed) {
                    if (componentHandler) componentHandler->restartComponent(kParamValuesChanged);
                    setDirty(true);
                }
            }
            return kResultOk;
        }
        if (id && std::strcmp(id, kEngineMessage) == 0) {
            int64 value = 0;
            if (message->getAttributes() && message->getAttributes()->getInt("engine", value) == kResultOk) {
                engine_ = reinterpret_cast<void*>(static_cast<intptr_t>(value));
#if OP_HAS_EDITOR
                if (editor_) op_editor_bind(editor_, engine_);
#endif
            }
            return kResultOk;
        }
        return EditController::notify(message);
    }
    // The plugin's latency or parameter info changed: one restartComponent with
    // every flag it needs. A new latency makes the host deactivate and activate
    // the component and read getLatencySamples; new parameter info makes it
    // read getParameterInfo and the values again. UI thread.
    // New parameter info is read from the engine's table first (ABI 9), so the
    // host's getParameterInfo and getParamStringByValue see the renamed table.
    void tellHost(uint32_t flags) {
        int32 restart = 0;
        if (flags & OP_CHANGE_LATENCY) restart |= kLatencyChanged;
        if (flags & OP_CHANGE_PARAM_INFO) {
            restart |= kParamTitlesChanged | kParamValuesChanged;
            for (uint32_t i = 0; i < count_; ++i) {
                OpParamDesc desc{};
                auto* parameter = static_cast<ShellParameter*>(parameters.getParameter(ids_.id(i)));
                if (parameter && op_shell_instance_param(engine_, i, &desc)) parameter->rename(desc);
            }
        }
        if (restart && componentHandler) componentHandler->restartComponent(restart);
        // Saved state that is not a parameter changed, session data included (IComponentHandler2).
        if (flags & OP_CHANGE_STATE) setDirty(true);
    }
    // A value from the host: the editor shows it, and the processor hears it (kEditMessage).
    // For the program-change parameter: a repeat of the current program does nothing and tells
    // nobody. A new program sets every parameter here, sends an openplugin.edit for the program
    // parameter (the processor applies it only while idle), and tells the host when a value changed.
    tresult PLUGIN_API setParamNormalized(ParamID tag, ParamValue value) SMTG_OVERRIDE {
        if (presets_.count > 0 && tag == programParamId_) {
            if (!std::isfinite(value) || value < 0.0 || value > 1.0) return kInvalidArgument;
            const int32 index = program_index_of(value, presets_.count);
            if (index < 0 || index >= static_cast<int32>(presets_.count) || !presets_.valid[static_cast<size_t>(index)]) return kResultFalse;
            if (index == currentProgram_) return kResultOk;
            const double* row = presets_.norms.data() + static_cast<size_t>(index) * count_;
            const bool changed = applyValuesOnController(row, index);
            currentProgram_ = index;
            EditController::setParamNormalized(programParamId_, value);
            sendEdit(programParamId_, value);
            if (changed) {
                if (componentHandler) componentHandler->restartComponent(kParamValuesChanged);
                setDirty(true);
            }
            return kResultOk;
        }
        const tresult result = EditController::setParamNormalized(tag, value);
#if OP_HAS_EDITOR
        if (const int32 index = ids_.index(tag); editor_ && result == kResultOk && index >= 0) {
            const auto at = static_cast<uint32_t>(index);
            op_editor_set_plain(editor_, at, static_cast<float>(op_shell_to_plain(at, value)));
        }
#endif
        if (result == kResultOk) sendEdit(tag, value);
        return result;
    }
#if OP_HAS_EDITOR
    IPlugView* PLUGIN_API createView(FIDString name) SMTG_OVERRIDE;
    // Called by the view.
    void* openEditor(void* parent, void* frameContext, OpEditorRequestResize request, OpEditorContextMenu menu) {
        closeEditor();
        OpEditorHost host{this, hostBegin, hostPerform, hostEnd};
        editor_ = op_editor_create(&host);
        if (!editor_) return nullptr;
        for (uint32_t i = 0; i < count_; ++i) {
            op_editor_set_plain(editor_, i, static_cast<float>(op_shell_to_plain(i, getParamNormalized(ids_.id(i)))));
        }
        op_editor_bind(editor_, engine_);
        op_editor_set_request_resize(editor_, frameContext, request);
        op_editor_set_context_menu(editor_, frameContext, menu);
        if (track_.valid) op_editor_set_track_info(editor_, track_.nameOrNull(), track_.rgba, track_.flags);
        if (!op_editor_attach(editor_, parent)) {
            closeEditor();
            return nullptr;
        }
        owner_ = frameContext;
        return editor_;
    }
    void* editor() const { return editor_; }
    // The editor asks for the host's context menu on parameter `index`: the
    // host's IComponentHandler3 builds it (automation, MIDI learn) and pops
    // it up at (x, y) in `view`. False when the host has none or cannot show it:
    // the editor then opens its own. REAPER answers kResultFalse for every menu, also
    // when the user chose an item, so the answer alone does not tell the two apart;
    // a menu that was open for a moment was shown. The host may close the editor
    // from the menu's own loop, and then nothing is left to open.
    bool popupHostMenu(IPlugView* view, ParamID index, int32 x, int32 y) {
        if (!componentHandler || !view) return false;
        FUnknownPtr<IComponentHandler3> handler(componentHandler);
        if (!handler) return false;
        if (index >= count_) return false;
        ParamID id = ids_.id(index);
        IContextMenu* menu = handler->createContextMenu(view, &id);
        if (!menu) return false;
        const auto opened = std::chrono::steady_clock::now();
        const tresult shown = menu->popup(x, y);
        menu->release();
        return shown == kResultOk || !editor_ || std::chrono::steady_clock::now() - opened >= std::chrono::milliseconds(200);
    }
    // The editor belongs to the view that opened it last. A host that opens a
    // second view replaces the first view's editor, so the first view must not
    // close, resize or read the second view's editor.
    void* editorOf(const void* view) const { return editor_ && owner_ == view ? editor_ : nullptr; }
    void closeEditorOf(const void* view) {
        if (editor_ && owner_ == view) closeEditor();
    }
    void closeEditor() {
        if (editor_) {
            op_editor_destroy(editor_);
            editor_ = nullptr;
        }
        owner_ = nullptr;
    }

private:
    // The editor names a parameter by its ABI index; the host by its ID.
    static void hostBegin(void* context, uint32_t index) {
        auto* self = static_cast<Controller*>(context);
        if (index < self->count_) self->EditController::beginEdit(self->ids_.id(index));
    }
    static void hostPerform(void* context, uint32_t index, double plain) {
        auto* self = static_cast<Controller*>(context);
        if (index >= self->count_) return;
        const ParamValue normalized = op_shell_to_normalized(index, plain);
        self->EditController::setParamNormalized(self->ids_.id(index), normalized);
        self->EditController::performEdit(self->ids_.id(index), normalized);
        self->sendEdit(self->ids_.id(index), normalized);
    }
    static void hostEnd(void* context, uint32_t index) {
        auto* self = static_cast<Controller*>(context);
        if (index < self->count_) self->EditController::endEdit(self->ids_.id(index));
    }
    void* editor_ = nullptr;
    const void* owner_ = nullptr;
#else
    IPlugView* PLUGIN_API createView(FIDString) SMTG_OVERRIDE { return nullptr; }
#endif

private:
    ProgramListID programListId() const { return static_cast<ProgramListID>(programParamId_); }
    // Program 0 counts as current after a load and shows in the program parameter.
    void setProgramZeroCurrent() {
        currentProgram_ = presets_.count > 0 ? 0 : -1;
        if (presets_.count > 0) {
            const auto* param = static_cast<const ProgramParameter*>(parameters.getParameter(programParamId_));
            EditController::setParamNormalized(programParamId_, param ? param->indexToNormalized(0) : 0.0);
        }
    }
    // Applies normalized parameter values (and, when >= 0, program index `program`)
    // to the controller's parameters and the open editor, under the loading guard
    // so nothing is echoed to the processor one parameter at a time. True when any
    // displayed value changed. Main thread.
    bool applyValuesOnController(const double* values, int32 program) {
        if (!values || count_ == 0) return false;
        bool changed = false;
        loading_ = true;
        for (uint32_t i = 0; i < count_; ++i) {
            if (!std::isfinite(values[i])) continue;
            const double v = std::clamp(values[i], 0.0, 1.0);
            const ParamID id = ids_.id(i);
            if (getParamNormalized(id) != v) changed = true;
            setParamNormalized(id, v);
        }
        if (program >= 0 && presets_.count > 0) {
            const auto* param = static_cast<const ProgramParameter*>(parameters.getParameter(programParamId_));
            const ParamValue programNorm = param ? param->indexToNormalized(program) : 0.0;
            if (getParamNormalized(programParamId_) != programNorm) changed = true;
            EditController::setParamNormalized(programParamId_, programNorm);
        }
        loading_ = false;
        return changed;
    }
    // kEditMessage to the processor. Not while a state is loaded: the processor has it.
    void sendEdit(ParamID id, ParamValue value) {
        if (loading_ || !peerConnection) return;
        if (IPtr<IMessage> message = owned(allocateMessage())) {
            message->setMessageID(kEditMessage);
            IAttributeList* attributes = message->getAttributes();
            attributes->setInt("id", static_cast<int64>(id));
            attributes->setFloat("value", value);
            sendMessage(message);
        }
    }
    // Tell the processor (by message) and the open editor what the host said.
    void sendTrack() {
        if (IPtr<IMessage> message = owned(allocateMessage())) {
            message->setMessageID(kTrackMessage);
            IAttributeList* attributes = message->getAttributes();
            if (!track_.name.empty()) {
                TChar name[256] = {};
                utf8_to_utf16(track_.name.data(), track_.name.size(), name, 256);
                attributes->setString("name", name);
            }
            attributes->setInt("rgba", static_cast<int64>(track_.rgba));
            attributes->setInt("flags", static_cast<int64>(track_.flags));
            sendMessage(message);
        }
#if OP_HAS_EDITOR
        if (editor_) op_editor_set_track_info(editor_, track_.nameOrNull(), track_.rgba, track_.flags);
#endif
    }
    TrackState track_;
    // The processor's engine, from its kEngineMessage; null before, between
    // engines, and when the halves are not in one process.
    void* engine_ = nullptr;
    uint32_t count_ = 0;
    ParamIds ids_;
    bool midiIn_ = false;
    // setComponentState is setting the values it read (sendEdit stays quiet).
    bool loading_ = false;
    ShellUnits units_;
    const ShellPresetData& presets_;
    int32 currentProgram_ = -1;
    ParamID programParamId_ = kProgramParamBase;
    std::string programListName_ = "Factory Presets";
    UnitID selectedUnit_ = kRootUnitId;
    ShellExpressions expressions_;
};

#if OP_HAS_EDITOR
// The NSView host. The controller owns the editor, so a view that outlives its
// window still closes cleanly. Not final, and its helpers are protected: a platform
// file that includes this one may derive its own view and define
// Controller::createView itself (OP_VST3_OWN_EDITOR_VIEW; native/vst3/win/OpenPluginVST3Win.cpp
// adds IPlugViewContentScaleSupport that way).
class EditorView : public CPluginView {
public:
    explicit EditorView(Controller* controller) : controller_(controller) {
        uint32_t width = 0;
        uint32_t height = 0;
        op_editor_size(&width, &height);
        rect = ViewRect(0, 0, static_cast<int32>(width), static_cast<int32>(height));
        if (!op_editor_size_range(&minW_, &minH_, &maxW_, &maxH_, &aspectW_, &aspectH_)) {
            minW_ = maxW_ = width;
            minH_ = maxH_ = height;
        }
    }
    ~EditorView() override {
        if (open_ && controller_) controller_->closeEditorOf(this);
    }
    tresult PLUGIN_API isPlatformTypeSupported(FIDString type) SMTG_OVERRIDE {
        return type && std::strcmp(type, kPlatformTypeNSView) == 0 ? kResultTrue : kResultFalse;
    }
    tresult PLUGIN_API attached(void* parent, FIDString type) SMTG_OVERRIDE {
        if (!parent || isPlatformTypeSupported(type) != kResultTrue || !controller_) return kResultFalse;
        if (!controller_->openEditor(parent, this, requestResize, showHostMenu)) return kResultFalse;
        open_ = true;
        // The editor opens at its own size; bring it to the size the host last set.
        resizeEditor(static_cast<uint32_t>(rect.getWidth()), static_cast<uint32_t>(rect.getHeight()));
        return CPluginView::attached(parent, type);
    }
    tresult PLUGIN_API removed() SMTG_OVERRIDE {
        if (open_ && controller_) controller_->closeEditorOf(this);
        open_ = false;
        return CPluginView::removed();
    }
    tresult PLUGIN_API canResize() SMTG_OVERRIDE { return minW_ == maxW_ && minH_ == maxH_ ? kResultFalse : kResultTrue; }
    tresult PLUGIN_API getSize(ViewRect* size) SMTG_OVERRIDE {
        if (!size) return kInvalidArgument;
        uint32_t width = 0;
        uint32_t height = 0;
        if (void* editor = ownEditor(); editor && op_editor_get_size(editor, &width, &height)) {
            rect = ViewRect(rect.left, rect.top, rect.left + static_cast<int32>(width), rect.top + static_cast<int32>(height));
        }
        *size = rect;
        return kResultOk;
    }
    tresult PLUGIN_API onSize(ViewRect* newSize) SMTG_OVERRIDE {
        if (!newSize) return kInvalidArgument;
        uint32_t width = static_cast<uint32_t>(newSize->getWidth() > 0 ? newSize->getWidth() : 1);
        uint32_t height = static_cast<uint32_t>(newSize->getHeight() > 0 ? newSize->getHeight() : 1);
        adjust(width, height);
        // Without an editor yet, attached() applies this size.
        rect = ViewRect(newSize->left, newSize->top, newSize->left + static_cast<int32>(width), newSize->top + static_cast<int32>(height));
        resizeEditor(width, height);
        return kResultOk;
    }
    tresult PLUGIN_API checkSizeConstraint(ViewRect* size) SMTG_OVERRIDE {
        if (!size) return kInvalidArgument;
        uint32_t width = static_cast<uint32_t>(size->getWidth() > 0 ? size->getWidth() : 1);
        uint32_t height = static_cast<uint32_t>(size->getHeight() > 0 ? size->getHeight() : 1);
        adjust(width, height);
        size->right = size->left + static_cast<int32>(width);
        size->bottom = size->top + static_cast<int32>(height);
        return kResultOk;
    }

protected:
    // This view's editor, or null when it is closed or another view replaced it.
    void* ownEditor() const { return open_ && controller_ ? controller_->editorOf(this) : nullptr; }
    // The editor's own adjustment when it is open. Before that only the
    // bounds are known, so the aspect is not applied until the editor opens.
    void adjust(uint32_t& width, uint32_t& height) const {
        if (void* editor = ownEditor(); editor && op_editor_adjust_size(editor, &width, &height)) return;
        width = width < minW_ ? minW_ : (width > maxW_ ? maxW_ : width);
        height = height < minH_ ? minH_ : (height > maxH_ ? maxH_ : height);
    }
    void resizeEditor(uint32_t width, uint32_t height) {
        if (void* editor = ownEditor()) op_editor_resize(editor, width, height);
    }
    // The editor asks for a size: the frame decides, then the editor takes it.
    static uint32_t requestResize(void* context, uint32_t width, uint32_t height) {
        auto* self = static_cast<EditorView*>(context);
        if (!self->plugFrame) return 0;
        ViewRect asked(self->rect.left, self->rect.top, self->rect.left + static_cast<int32>(width), self->rect.top + static_cast<int32>(height));
        if (self->plugFrame->resizeView(self, &asked) != kResultTrue) return 0;
        self->rect = asked;
        self->resizeEditor(width, height);
        return 1;
    }
    // The editor asks for the host's parameter menu (right-click, Control-click).
    static uint32_t showHostMenu(void* context, uint32_t index, int32_t x, int32_t y) {
        auto* self = static_cast<EditorView*>(context);
        return self->controller_ && self->controller_->popupHostMenu(static_cast<IPlugView*>(self), index, x, y) ? 1 : 0;
    }
    IPtr<Controller> controller_;
    bool open_ = false;
    uint32_t minW_ = 0, minH_ = 0, maxW_ = 0, maxH_ = 0, aspectW_ = 0, aspectH_ = 0;
};

#ifndef OP_VST3_OWN_EDITOR_VIEW
IPlugView* PLUGIN_API Controller::createView(FIDString name) {
    if (!name || std::strcmp(name, ViewType::kEditor) != 0) return nullptr;
    return new EditorView(this);
}
#endif
#endif
}

bool InitModule() { return true; }
// The change timer stops with the module, so no tick comes into unloaded code (it is made at the
// first initialize and stops on the main thread once nothing is left; this covers a last
// terminate or release off the main thread with no tick since).
bool DeinitModule() {
    openplugin_vst3::ChangesTimer<openplugin_vst::Processor>::shared().shutdown();
    return true;
}

extern "C" SMTG_EXPORT_SYMBOL IPluginFactory* GetPluginFactory() {
    if (!gPluginFactory) {
        OpShellInfo info{};
        if (!openplugin_vst::load_info(info)) return nullptr;
        PFactoryInfo factoryInfo(info.vendor, "", "", PFactoryInfo::kNoFlags);
        gPluginFactory = new CPluginFactory(factoryInfo);
        TUID processor{};
        TUID controller{};
        std::memcpy(processor, info.processor_cid, 16);
        std::memcpy(controller, info.controller_cid, 16);
        const std::string category = openplugin_vst::category_for(info.category, op_shell_kind());
        PClassInfo2 processorClass(processor, PClassInfo::kManyInstances, kVstAudioEffectClass, info.name, kDistributable, category.c_str(), info.vendor, info.version, kVstVersionString);
        PClassInfo2 controllerClass(controller, PClassInfo::kManyInstances, kVstComponentControllerClass, info.name, 0, "", info.vendor, info.version, kVstVersionString);
        gPluginFactory->registerClass(&processorClass, openplugin_vst::Processor::create);
        gPluginFactory->registerClass(&controllerClass, openplugin_vst::Controller::create);
#if OP_HAS_ARA
        TUID araCid{};
        openplugin_ara::main_factory_cid(info.processor_cid, reinterpret_cast<uint8_t*>(araCid));
        PClassInfo2 araClass(araCid, PClassInfo::kManyInstances, kARAMainFactoryClass, info.name, 0, "", info.vendor, info.version, kVstVersionString);
        gPluginFactory->registerClass(&araClass, openplugin_ara::MainFactory::create);
#endif
    } else {
        gPluginFactory->addRef();
    }
    return gPluginFactory;
}
