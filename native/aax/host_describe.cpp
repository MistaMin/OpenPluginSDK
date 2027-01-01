// SPDX-License-Identifier: MIT
// Proves what the AAX shell describes for ABI 2: one component per stem pair with
// the right fields (MIDI input and output nodes only when the plugin has note
// ports, the transport node, the side-chain field when a layout has a
// sidechain), the stem formats and plug-in IDs, the category from the plugin
// kind, and the library version check. It runs GetEffectDescriptions against a
// recording AAX_ICollection over the stand-in ABI in proof_stub.cpp. It also
// delivers the host's offline notifications to the shell's data model. Not a
// Pro Tools test and not Avid's validator (scripts/aax_validate.sh).
//
//   ctest --test-dir build-shell -R aax_describe_proof --output-on-failure
#include "OpenPluginAAX.h"
#include "proof_stub.h"
#include "host_collection.h"
#include "AAX_CEffectParameters.h"
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <map>
#include <memory>
#include <set>
#include <string>
#include <vector>

static unsigned long g_checks = 0;
static void require(bool ok, const char* message) {
    ++g_checks;
    if (!ok) {
        std::fprintf(stderr, "AAX describe proof failed: %s\n", message);
        std::exit(1);
    }
}

// The proof has no editor; the shell's createGUI is not part of this binary.
namespace openplugin_aax {
AAX_IEffectGUI* AAX_CALLBACK createGUI() { return nullptr; }
}

AAX_Result GetEffectDescriptions(AAX_ICollection* collection);

static OpBus bus(uint32_t kind, std::vector<uint8_t> roles) {
    OpBus b{};
    b.kind = kind;
    b.channels = static_cast<uint32_t>(roles.size());
    std::memset(b.roles, OP_ROLE_NONE, sizeof b.roles);
    for (size_t i = 0; i < roles.size(); ++i) b.roles[i] = roles[i];
    return b;
}
static OpLayout layout(OpBus in, OpBus out, OpBus side = OpBus{}) {
    OpLayout l{};
    l.input = in;
    l.output = out;
    l.sidechain = side;
    std::strcpy(l.name, "proof");
    return l;
}
static void configure(uint32_t kind, uint32_t ports, std::vector<OpLayout> layouts) {
    op_stub_configure(kind, ports, static_cast<uint32_t>(layouts.size()), layouts.data());
}
static const Component* find(const Effect& e, AAX_EStemFormat in, AAX_EStemFormat out) {
    for (const auto& c : e.components)
        if (c->processProps && c->processProps->get(AAX_eProperty_InputStemFormat) == in && c->processProps->get(AAX_eProperty_OutputStemFormat) == out) return c.get();
    return nullptr;
}
// Every component has the fields the callback reads.
static void basics(const Effect& e, const OpShellInfo& info) {
    require(e.createParameters && e.createGUI && e.names.size() == 1 && e.names[0] == info.name, "data model, GUI and name");
    for (const auto& c : e.components) {
        require(c->hasProc && c->audioIn.size() == 1 && c->audioIn[0] == openplugin_aax::inputField, "audio in field");
        require(c->audioOut.size() == 1 && c->audioOut[0] == openplugin_aax::outputField, "audio out field");
        require(c->length.size() == 1 && c->length[0] == openplugin_aax::framesField, "buffer length field");
        require(c->dataIn.size() == 1 && c->dataIn[0].first == openplugin_aax::controlsField &&
                c->dataIn[0].second == openplugin_aax::packetBytes(info.param_count), "controls port sized by the parameter count");
        require(c->priv.size() == 1 && c->priv[0].first == openplugin_aax::stateField, "private state pointer");
        const MidiNode* transport = c->node(AAX_eMIDINodeType_Transport);
        require(transport && transport->field == openplugin_aax::transportField, "every component reads the transport");
        require(c->node(AAX_eMIDINodeType_Global) == nullptr, "no global MIDI node");
        require(c->processProps->get(AAX_eProperty_CanBypass) == 1 && c->processProps->get(AAX_eProperty_ManufacturerID) == static_cast<int>(info.manufacturer_id), "properties");
    }
    require(e.properties && e.properties->has(AAX_eProperty_UsesTransport) && e.properties->get(AAX_eProperty_UsesTransport) == 1, "the effect says it uses the transport");
}

#ifdef OP_AAX_AUDIOSUITE
constexpr bool kAudioSuite = true;
#else
constexpr bool kAudioSuite = false;
#endif
// An AudioSuite ID on every component of an effect that has a use for it, each different from every
// other ID of the effect; none at all without OP_AAX_AUDIOSUITE.
static void audioSuite(const Effect& e, bool offered) {
    std::set<int> ids;
    for (const auto& c : e.components) {
        require(c->processProps->has(AAX_eProperty_PlugInID_AudioSuite) == (offered && kAudioSuite), "an AudioSuite ID where it is due, and only there");
        ids.insert(c->processProps->get(AAX_eProperty_PlugInID_Native));
        if (!offered || !kAudioSuite) continue;
        const int id = c->processProps->get(AAX_eProperty_PlugInID_AudioSuite);
        ids.insert(id);
        for (int i = 0; i < 4; ++i) require(((id >> (8 * i)) & 0xFF) >= 'a' && ((id >> (8 * i)) & 0xFF) <= 'z', "an AudioSuite ID is four letters");
    }
    require(ids.size() == e.components.size() * (offered && kAudioSuite ? 2 : 1), "every ID differs");
}

static void describeOne(const char* what, AAX_Result want, Collection& c) {
    const AAX_Result got = GetEffectDescriptions(&c);
    if (got != want) {
        std::fprintf(stderr, "AAX describe proof failed: %s (result %d, wanted %d)\n", what, static_cast<int>(got), static_cast<int>(want));
        std::exit(1);
    }
    ++g_checks;
}

int main() {
    using namespace openplugin_aax;
    OpShellInfo info{};
    require(op_shell_info(&info), "info");
    const OpLayout stereo = layout(bus(OP_BUS_STEREO, {0, 1}), bus(OP_BUS_STEREO, {0, 1}));
    const OpBus mono = bus(OP_BUS_MONO, {OP_ROLE_NONE});
    const OpBus six = bus(OP_BUS_SURROUND, {0, 1, 2, 3, 4, 5});

    {   // An effect that declares stereo only (the default): stereo, and the ABI 1 mono as before.
        configure(OP_KIND_EFFECT, 0, {stereo});
        Collection c;
        describeOne("default effect", AAX_SUCCESS, c);
        require(c.added.size() == 1 && c.ids[0] == info.id, "one effect with the plugin id");
        const Effect& e = *c.added[0];
        basics(e, info);
        require(e.components.size() == 2, "stereo and mono");
        require(e.categories == AAX_EPlugInCategory_Effect, "an effect with an unknown category is a plain effect");
        const Component* st = find(e, AAX_eStemFormat_Stereo, AAX_eStemFormat_Stereo);
        const Component* mo = find(e, AAX_eStemFormat_Mono, AAX_eStemFormat_Mono);
        require(st && mo, "both stems");
        require(st->processProps->get(AAX_eProperty_PlugInID_Native) == static_cast<int>(info.plugin_id_stereo) && mo->processProps->get(AAX_eProperty_PlugInID_Native) == static_cast<int>(info.plugin_id_mono), "the stereo and mono IDs");
        for (const auto& comp : e.components) {
            require(comp->node(AAX_eMIDINodeType_LocalInput) == nullptr && comp->node(AAX_eMIDINodeType_LocalOutput) == nullptr, "no MIDI nodes without note ports");
            require(comp->sideChain.empty(), "no sidechain");
        }
        require(!e.properties->has(AAX_eProperty_Constraint_MultiMonoSupport), "an audio effect stays multi-mono capable");
        audioSuite(e, true);
        // Written out: an ID is permanent once a plugin is released.
        if (kAudioSuite)
            require(static_cast<uint32_t>(st->processProps->get(AAX_eProperty_PlugInID_AudioSuite)) == 'wbzl' &&
                    static_cast<uint32_t>(mo->processProps->get(AAX_eProperty_PlugInID_AudioSuite)) == 'vuqs', "the AudioSuite IDs never change");
        // The mono AudioSuite ID is taken by a Native one: that one stays, the AudioSuite ID moves on.
        OpShellInfo clash = info;
        clash.plugin_id_stereo = 'vuqs';
        const std::vector<Config> moved = buildConfigs(clash);
        require(moved.size() == 2 && moved[0].pluginId == 'vuqs' && moved[1].pluginId == info.plugin_id_mono, "Native IDs stay");
        require(moved[1].audioSuiteId == 'vuqt' && moved[0].audioSuiteId != moved[1].audioSuiteId, "the AudioSuite ID is the next free one");
    }
    {   // An effect that notes play: not for AudioSuite, which has no MIDI.
        configure(OP_KIND_EFFECT, OP_NOTE_PORT_INPUT, {stereo});
        Collection c;
        describeOne("effect with notes in", AAX_SUCCESS, c);
        audioSuite(*c.added[0], false);
        // Nor is an instrument that no note plays, a test tone say.
        configure(OP_KIND_INSTRUMENT, 0, {layout(OpBus{}, bus(OP_BUS_STEREO, {0, 1}))});
        Collection tone;
        describeOne("instrument without notes in", AAX_SUCCESS, tone);
        audioSuite(*tone.added[0], false);
    }
    {   // Categories from the plugin's category string, for effects only.
        op_stub_set_category("Fx|EQ");
        configure(OP_KIND_EFFECT, 0, {stereo});
        Collection c;
        describeOne("eq", AAX_SUCCESS, c);
        require(c.added[0]->categories == AAX_ePlugInCategory_EQ, "EQ");
        op_stub_set_category("Dynamics|EQ");
        Collection d;
        describeOne("dynamics", AAX_SUCCESS, d);
        require(d.added[0]->categories == (AAX_ePlugInCategory_EQ | AAX_ePlugInCategory_Dynamics), "both");
        op_stub_set_category("Fx");
    }
    {   // An instrument: notes in and out, stereo in/out stems, software generator category.
        op_stub_set_category("Instrument|Synth");
        configure(OP_KIND_INSTRUMENT, OP_NOTE_PORT_INPUT | OP_NOTE_PORT_OUTPUT, {layout(OpBus{}, bus(OP_BUS_STEREO, {0, 1}))});
        Collection c;
        describeOne("instrument", AAX_SUCCESS, c);
        const Effect& e = *c.added[0];
        basics(e, info);
        require(e.categories == AAX_ePlugInCategory_SWGenerators, "software generator");
        require(e.components.size() == 1 && find(e, AAX_eStemFormat_Stereo, AAX_eStemFormat_Stereo), "stereo only");
        const Component& comp = *e.components[0];
        const MidiNode* in = comp.node(AAX_eMIDINodeType_LocalInput);
        const MidiNode* out = comp.node(AAX_eMIDINodeType_LocalOutput);
        require(in && in->field == midiInField && in->mask == 0xFFFF, "local MIDI input, all channels");
        require(out && out->field == midiOutField && out->mask == 0xFFFF, "local MIDI output");
        require(in->name != out->name, "the nodes have different names");
        audioSuite(e, false);
        require(e.properties->has(AAX_eProperty_Constraint_MultiMonoSupport) && e.properties->get(AAX_eProperty_Constraint_MultiMonoSupport) == 0, "a MIDI instrument is not multi-mono");
        // Only an input port: no output node.
        configure(OP_KIND_INSTRUMENT, OP_NOTE_PORT_INPUT, {layout(OpBus{}, bus(OP_BUS_STEREO, {0, 1}))});
        Collection d;
        describeOne("instrument, notes in", AAX_SUCCESS, d);
        require(d.added[0]->components[0]->node(AAX_eMIDINodeType_LocalInput) && !d.added[0]->components[0]->node(AAX_eMIDINodeType_LocalOutput), "input node only");
        op_stub_set_category("Fx");
    }
    {   // A note effect: MIDI effect category, audio passes through, so mono and stereo stems.
        configure(OP_KIND_NOTE_EFFECT, OP_NOTE_PORT_INPUT | OP_NOTE_PORT_OUTPUT, {layout(OpBus{}, OpBus{})});
        Collection c;
        describeOne("note effect", AAX_SUCCESS, c);
        const Effect& e = *c.added[0];
        basics(e, info);
        require(e.categories == AAX_EPlugInCategory_MIDIEffect, "MIDI effect");
        require(e.components.size() == 2 && find(e, AAX_eStemFormat_Mono, AAX_eStemFormat_Mono) && find(e, AAX_eStemFormat_Stereo, AAX_eStemFormat_Stereo), "mono and stereo");
        require(e.components[0]->node(AAX_eMIDINodeType_LocalInput) && e.components[0]->node(AAX_eMIDINodeType_LocalOutput), "MIDI in and out");
        audioSuite(e, false);
    }
    {   // Stereo with a sidechain and 5.1, 7.1, 7.1.4.
        const OpBus b71 = bus(OP_BUS_SURROUND, {0, 1, 2, 3, 9, 10, 4, 5});
        const OpBus b714 = bus(OP_BUS_SURROUND, {0, 1, 2, 3, 9, 10, 4, 5, 12, 14, 15, 17});
        configure(OP_KIND_EFFECT, 0, {layout(stereo.input, stereo.output, mono), layout(six, six), layout(b71, b71), layout(b714, b714)});
        Collection c;
        describeOne("surround", AAX_SUCCESS, c);
        const Effect& e = *c.added[0];
        basics(e, info);
        require(e.components.size() == 5, "stereo, 5.1, 7.1, 7.1.4 and the ABI 1 mono");
        const Component* st = find(e, AAX_eStemFormat_Stereo, AAX_eStemFormat_Stereo);
        require(st && st->sideChain.size() == 1 && st->sideChain[0] == sideChainField && st->processProps->has(AAX_eProperty_SupportsSideChainInput), "the stereo component has the side-chain field");
        const Component* f1 = find(e, AAX_eStemFormat_5_1, AAX_eStemFormat_5_1);
        const Component* s71 = find(e, AAX_eStemFormat_7_1_DTS, AAX_eStemFormat_7_1_DTS);
        const Component* s714 = find(e, AAX_eStemFormat_7_1_4, AAX_eStemFormat_7_1_4);
        require(f1 && s71 && s714, "5.1, 7.1 and 7.1.4 stems");
        require(f1->sideChain.empty() && s714->sideChain.empty(), "no sidechain where the layout has none");
        std::map<int, int> ids;
        for (const auto& comp : e.components) ids[comp->processProps->get(AAX_eProperty_PlugInID_Native)]++;
        require(ids.size() == 5, "five different plug-in IDs");
        audioSuite(e, true);
        require(find(e, AAX_eStemFormat_Mono, AAX_eStemFormat_Mono)->sideChain.empty(), "the ABI 1 mono has none");
        // The IDs are the same on a second scan, as the host caches them.
        Collection d;
        describeOne("surround again", AAX_SUCCESS, d);
        for (size_t i = 0; i < e.components.size(); ++i)
            for (const auto id : {AAX_eProperty_PlugInID_Native, AAX_eProperty_PlugInID_AudioSuite})
                if (e.components[i]->processProps->has(id)) require(d.added[0]->components[i]->processProps->get(id) == e.components[i]->processProps->get(id), "stable IDs");
    }
    {   // The Atmos beds: 5.1.2, 7.1.2 and 9.1.6 are described, a bus of unmapped roles is not.
        const OpBus b512 = bus(OP_BUS_SURROUND, {0, 1, 2, 3, 4, 5, 18, 19});
        const OpBus b712 = bus(OP_BUS_SURROUND, {0, 1, 2, 3, 9, 10, 4, 5, 18, 19});
        const OpBus b916 = bus(OP_BUS_SURROUND, {0, 1, 2, 3, 9, 10, 4, 5, 20, 21, 12, 14, 18, 19, 15, 17});
        const OpBus odd = bus(OP_BUS_SURROUND, {0, 1, 2, 3, 4, 5, 6, 7});
        configure(OP_KIND_EFFECT, 0, {layout(b512, b512), layout(b712, b712), layout(b916, b916), layout(odd, odd)});
        Collection c;
        describeOne("atmos", AAX_SUCCESS, c);
        const Effect& e = *c.added[0];
        require(find(e, AAX_eStemFormat_5_1_2, AAX_eStemFormat_5_1_2) && find(e, AAX_eStemFormat_7_1_2, AAX_eStemFormat_7_1_2) &&
                find(e, AAX_eStemFormat_9_1_6, AAX_eStemFormat_9_1_6), "5.1.2, 7.1.2 and 9.1.6 stems");
        require(e.components.size() == 3, "the bus with unmapped roles is not offered");
    }
    {   // A plugin none of whose layouts has an AAX stem is not described.
        configure(OP_KIND_EFFECT, 0, {layout(bus(OP_BUS_DISCRETE, {OP_ROLE_NONE, OP_ROLE_NONE, OP_ROLE_NONE, OP_ROLE_NONE}), bus(OP_BUS_DISCRETE, {OP_ROLE_NONE, OP_ROLE_NONE, OP_ROLE_NONE, OP_ROLE_NONE}))});
        Collection c;
        describeOne("no stems", AAX_ERROR_INVALID_ARGUMENT, c);
        require(c.added.empty(), "nothing added");
    }
    {   // The library must be at least as new as the shell.
        configure(OP_KIND_EFFECT, 0, {stereo});
        op_stub_set_abi(OP_SHELL_ABI - 1);
        Collection old;
        describeOne("older library", AAX_ERROR_INVALID_ARGUMENT, old);
        require(old.added.empty(), "an older library describes nothing");
        op_stub_set_abi(OP_SHELL_ABI + 1);
        Collection newer;
        describeOne("newer library", AAX_SUCCESS, newer);
        require(newer.added.size() == 1, "a newer library is described");
        op_stub_set_abi(OP_SHELL_ABI);
    }
    {   // A bus list with a further bus of no width cannot be described: refused, not run without the bus.
        configure(OP_KIND_EFFECT, 0, {stereo});
        op_stub_set_aux_buses(1);
        Collection listed;
        describeOne("a further bus", AAX_ERROR_INVALID_ARGUMENT, listed);
        require(listed.added.empty(), "a plugin with a further bus describes nothing");
        op_stub_set_aux_buses(0);
        Collection plain;
        describeOne("no further bus", AAX_SUCCESS, plain);
        require(plain.added.size() == 1, "without the bus it is described again");
    }
    {   // Offline: the host's bounce notifications reach the engine through the data model.
        configure(OP_KIND_EFFECT, 0, {stereo});
        std::unique_ptr<AAX_CEffectParameters> parameters(createParameters());
        require(proofInit(parameters.get(), 48000.0, 2), "data model without a controller");
        void* engine = proofEngine(parameters.get());
        require(engine != nullptr, "engine");
        StubSeen seen;
        op_stub_seen(engine, &seen);
        require(seen.offline == 0, "not offline");
        require(proofNotify(parameters.get(), AAX_eNotificationEvent_EnteringOfflineMode), "entering");
        op_stub_seen(engine, &seen);
        require(seen.offline == 1, "offline reaches the plugin");
        require(proofNotify(parameters.get(), AAX_eNotificationEvent_ExitingOfflineMode), "exiting");
        op_stub_seen(engine, &seen);
        require(seen.offline == 0, "and back");
        require(proofNotify(parameters.get(), AAX_eNotificationEvent_SessionBeingOpened), "an unrelated notification is accepted");
        // Told before the engine exists: the engine starts offline.
        std::unique_ptr<AAX_CEffectParameters> early(createParameters());
        require(proofNotify(early.get(), AAX_eNotificationEvent_EnteringOfflineMode) && proofEngine(early.get()) == nullptr, "notification before init");
        require(proofInit(early.get(), 48000.0, 2), "init");
        op_stub_seen(proofEngine(early.get()), &seen);
        require(seen.offline == 1, "an engine built while the host is offline starts offline");
    }
    std::printf("AAX describe proof: %lu checks. Components per stem pair, MIDI input and output nodes only with note ports, transport node and UsesTransport, side-chain field, stems 5.1 / 7.1 / 7.1.4, category from the kind, IDs distinct and stable, AudioSuite IDs %s, library version check >=, offline notifications. Not Pro Tools or Avid's validator: PASS\n", g_checks, kAudioSuite ? "for audio effects only" : "absent");
    return 0;
}
