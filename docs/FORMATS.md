# Supported Plugin Formats

## Summary

CLAP is the format bridge that instantiates a plugin and runs `Plugin::process`. It applies parameter events at their sample offset through the shared parameter plane. LV2 uses the same plane. Ports 0 and 1 are inputs. Ports 2 and 3 are outputs. Every parameter is a control input from port 4 on, in descriptor order. After the parameters come `freewheel` (always), an `atom:Sequence` note input, an `atom:Sequence` MIDI output and the sidechain inputs, each only when the plugin has them (see [LV2 ports](#lv2-ports)). `lv2::write_bundle` writes `manifest.ttl` and the plugin's `.ttl` from the parameter table. The loadable VST3, AU, and AAX shells are `native/vst3`, `native/au`, and `native/aax`. A plugin exports them with `export_shell!`. The adapters write `ParamPlane` and call `process` on the audio thread. The contract, the build, and the in-process proof are in [SHELL.md](SHELL.md).

A Rust host uses `openplugin-host`. `HostSession::new` returns an error for a sample rate out of range or one the plugin refuses. The session hands out each parameter's `&ParamInfo` (`param_info`), writes `store_param`, and calls `process_stereo`, `process_planar`, or `process_interleaved`. Those calls copy through scratch, so the same slices may be the input and the output. Presets come from `Plugin::preset_values`, which is plain descriptor-order values and does not touch the live DSP object. `save_bytes` / `load_bytes` are an OPCH session: the OPST parameter plane plus the plugin's own chunk. A bare OPST plane still loads. `set_offline` is applied on the next process, which forces momentary parameters back to their defaults. Planar renders accept up to 64 channels, which covers 7.1.4 and seventh-order ambisonics. Build the session with Cargo. One `HostSession` is one plugin.

OpenPluginSDK's target crates line up with the five formats:

| Format | Operating Systems | Primary Host Environments | Implementation Strategy |
|---|---|---|---|
| **CLAP** | Windows, macOS, Linux | Bitwig Studio, Reaper, FL Studio | C ABI (`clap_plugin`, `clap_plugin_entry`), sample-accurate params, `clap.gui` on macOS with `editor =`. Host bypass (`PARAM_IS_BYPASS` to `Plugin::set_host_bypass`, latency-aligned with `SoftBypass`, kept over state save and load) is proven through the exported `clap_plugin` in `tests/clap_bypass.rs`. CI runs `clap-validator` 0.4.1 on the `examples/editor` bundle. Loaded, automated, rendered, saved and reopened in REAPER 7.80 ([HOST_TESTS.md](HOST_TESTS.md)) |
| **LV2** | Windows, macOS, Linux | Ardour, Reaper, Carla | `lv2_descriptor`, stereo audio, one control port per parameter, MIDI and `time:Position` atoms, sidechain, `freeWheeling`, instruments, the plugin's chunk through `state:interface`, `ui:CocoaUI` (macOS) and `ui:X11UI` (Linux, driven by `ui:idleInterface`) with `editor =`, `export_lv2!` |
| **VST3** | macOS in this release | In-process factory and editor proofs. A DAW load is not claimed | `native/vst3` over `op_shell_*`. Processor and controller. Parameter changes and the host bypass parameter (`kIsBypass`) are sample-accurate: the block is rendered in segments between change points. Bypass has latency-aligned dry output. Component state is the parameter values and bypass flag (unchanged since version 1) plus the plugin's whole state (`Plugin::save_state`) as a trailer; a corrupt trailer is refused and changes nothing, and older version 1 states still load. Editor view with `-DOP_EDITOR=ON`, resizable within the editor's range (`canResize`, `checkSizeConstraint`, `onSize`, `IPlugFrame::resizeView`), proved by `vst3_editor_proof` |
| **AU (v2)** | macOS | In-process component proof. A Logic load is not claimed | `native/au`, `AUEffectBase`, plain parameters. Bypass delays the dry signal by the reported latency and crossfades over 10 ms. The plugin's whole state (parameters and its own chunk, `op_shell_save_state`) rides in `kAudioUnitProperty_ClassInfo` under `OpenPluginState`, proved by `au_state_proof` over a stand-in plugin with a chunk; a refused blob refuses the dictionary and changes nothing, an old preset without the key loads as before. Cocoa view with `-DOP_EDITOR=ON`, proved in process by `au_editor_proof` (view, re-initialize, a click seen as begin/value/end gestures, teardown with the unit first). The view follows its frame within the editor's range, and an editor request resizes the container; proved in the same test |
| **AAX** | macOS | In-process process callback and ACF exports. A Pro Tools load is not claimed | `native/aax` linked to an external AAX SDK. Native mono and stereo. Editor view with `-DOP_EDITOR=ON`; the editor reports its size and asks the host for a new one through `AAX_IViewContainer::SetViewSize`. Not exercised without Pro Tools |
| **Standalone**| Windows, macOS, Linux | The editor in a window of its own, the audio on the default output device, the first MIDI input | The plugin's own binary calls `openplugin_standalone::run` ([BUILD.md](BUILD.md)). No audio input, no device chooser |

## Telling the host about changes

A plugin's latency or parameter info (names, units, value text) can change at run time. The plugin keeps the `HostNotifier` it is given (`Plugin::set_host_notifier`, once, on the main thread) and calls `latency_changed` or `param_info_changed` from any thread, `process` included (one atomic `fetch_or`, no allocation, no lock). Every entry also compares `Plugin::latency` after each block, so a latency that moves inside `process` reaches the host without a call. Each change is told once, on the thread the format asks for:

| Format | Latency | Parameter info |
|---|---|---|
| CLAP | `request_restart` (thread-safe) once, from the block that saw it or the main thread; the next `activate` calls `clap_host_latency.changed`, the only place CLAP allows it, and `latency.get` returns the new value. That `activate` does not call `prepare` when a block saw the change and the rate, block size and layout are the same: the plugin plays with the new latency already. A change during an offline render (`render.set`) is asked for by the first block after it, because a host may restart the plugin while the render goes on; that block compares with the latency the host was told and with the one it last read. A change while deactivated waits for `activate` | `request_callback` from the audio thread, then `clap_host_params.rescan(VALUES \| TEXT \| INFO)` in `on_main_thread`. A host without `request_callback` is told at the next main-thread call (activate, deactivate, a state load, track info) |
| LV2 | the `latency` output port, written after every `run` (also in `activate` and `connect_port`) | none (LV2 has no call for it) |
| VST3, AU, AAX | `restartComponent(kLatencyChanged)`, `kAudioUnitProperty_Latency`, `SetSignalLatency`, through `op_shell_take_changes` (shell ABI 6, [SHELL.md](SHELL.md#telling-the-host-about-changes-abi-6)) | `kParamTitlesChanged \| kParamValuesChanged`, `kAudioUnitProperty_ParameterList` and `ParameterInfo`, `AAX_eNotificationEvent_ParameterNameChanged` |

Parameter info comes from `Plugin::info`: a plugin that renames its parameters returns another `&'static PluginInfo` with the same parameters (ids, ranges, flags, order) and calls `param_info_changed`. CLAP reads the new names and text at once; the VST3, Audio Unit and AAX shells read the instance's table through shell ABI 9 ([SHELL.md](SHELL.md#the-instances-table-and-its-largest-latency-abi-9)). Proofs: `tests/clap_changes.rs` and `tests/clap_changes_no_alloc.rs` (a fake CLAP host that counts every call and checks the thread), `tests/clap_latency_render.rs` (a fake CLAP host whose audio goes on during the restart), `tests/lv2_latency.rs` (the port through the exported descriptor, no allocation), the ffi tests and the shell proofs listed in SHELL.md, all with the test plugin of `crates/openplugin-targets/tests/common/shift.rs`, whose latency follows a parameter or jumps after a number of blocks.

## Host menu and track

Two host integrations that work from the editor and the host's own services, per format (details in [EDITOR.md](EDITOR.md#the-hosts-parameter-menu-and-the-track)):

| Format | Parameter context menu (right-click on a control) | Track name and colour |
|---|---|---|
| CLAP | `clap.context-menu` host `popup` for the parameter; the plugin side offers no items | `clap.track-info`, read at init and on `changed`; name, colour, return, bus and master flags |
| VST3 | `IComponentHandler3::createContextMenu` then `IContextMenu::popup`, through `op_editor_set_context_menu` | `IInfoListener::setChannelContextInfos`: name and colour (no kind), through `op_shell_set_track_info` (ABI 4) |
| Audio Unit | The SDK's own menu: Reset to default, Copy value, Paste value, Type value | `kAudioUnitProperty_ContextName`: the name only (the format has no colour or kind), through `op_shell_set_track_info` |
| AAX | The SDK's own menu | `AAX_eNotificationEvent_TrackNameChanged`: the name only (the format has no colour or kind), through `op_shell_set_track_info` |
| LV2 | The SDK's own menu | Not delivered: no published LV2 extension carries a track's name or colour |

Where the host shows no menu (or declines), the SDK shows its own in every format. The CLAP entry also no longer offers layouts CLAP cannot name: `audio-ports-config` skips any layout whose buses use a role without a `CLAP_SURROUND_*` id (5.1.2, 7.1.2 and 9.1.6, `SpeakerLayout::clap_expressible`), and the `surround` channel map is `SpeakerLayout::clap_map`. Config ids stay the layout's index, so the ids a host sees can skip numbers.

## Parameter groups

`ParamInfo::with_group("Filter/Envelope")` puts a parameter in a group; each format shows it its own way (details and the proofs in [SHELL.md](SHELL.md#parameter-groups-abi-5)):

| Format | Group |
|---|---|
| CLAP | `clap_param_info.module`, the path itself |
| LV2 | `pg:Group` per path, nested with `pg:subGroupOf`; `pg:group` on the control port |
| VST3 | `IUnitInfo` units nested by path; `ParameterInfo::unitId` |
| Audio Unit | a clump per path (`kAudioUnitParameterFlag_HasClump`), named by the whole path |
| AAX | the page table only (`-DOP_AAX_PAGES=ON`): a group keeps to one control surface page where it fits |

A plugin without groups is described as it was before groups existed.

## Validators in CI

Real host sessions (REAPER and OpenGrid9, scripted) and their results are in [HOST_TESTS.md](HOST_TESTS.md).

- **CLAP.** `clap-validator` 0.4.1 on the `examples/editor` bundle.
- **LV2.** The `lv2-validate` job installs `lv2` and `lilv` with Homebrew, assembles `example_editor.lv2` from the `examples/editor` dylib and the files `lv2_ttl` writes, runs `lv2_validate` on `manifest.ttl` and `libexample_editor.ttl`, then renders a stereo sine through `lv2apply` with `Gain` at 6 dB and checks that the peak doubled.
- **VST3 and AU.** The `shell-validators` job runs pluginval 1.0.4 at strictness 10 on the VST3 bundle and the installed Audio Unit, and `auval -v aufx ExGn OpGd` (also `-strict`) on the Audio Unit. See `docs/SHELL.md`.
- **AAX.** Not validated in CI: the Avid SDK and AAX Validator are not redistributable.

## Sample rates

Every format bridge accepts a finite sample rate from **1 000 Hz to 768 000 Hz** inclusive. The bounds live in `openplugin_core::MIN_SAMPLE_RATE` and `openplugin_core::MAX_SAMPLE_RATE`; `openplugin_core::sample_rate_supported` is the shared predicate.

- **CLAP.** `clap_plugin::activate` returns false outside the range, or when the plugin's own `Plugin::accepts_sample_rate` refuses the rate.
- **LV2.** `instantiate` returns null outside the range. The exception is `0.0`, which an LV2 host passes when it does not know the rate yet; the instance then prepares at 48 kHz. An accepted rate is prepared as given.
- **VST3, AU and AAX.** The native adapters call `op_shell_create` (VST3: `op_shell_create_unprepared`), which returns null for an out-of-range rate or a rate the plugin refuses.
- **Rust hosts.** `HostSession::prepare` returns false outside the range. `HostSession::new` cannot fail, so it uses 48 kHz for an invalid rate.
- **Plugins.** `Plugin::accepts_sample_rate` defaults to the range and a plugin may narrow it. A plugin cannot widen it: the format bridge checks the range first.

**Why 1 kHz.** `clap-validator`'s `process-varying-sample-rates` test activates and processes at 1 234.5678 Hz, and its fuzzer draws rates from 1 000 Hz. The old 8 kHz floor made that test fail. 1 kHz is also the floor the SDK's DSP assumes: biquads, dynamics and meters clamp their coefficients to 1 kHz, and below that filter coefficients no longer describe audio.

**Why 768 kHz.** It is 16 x 48 kHz, the top rate `clap-validator` tries, and above every PCM host rate. A wider upper bound would admit only rates no host uses.

Some `openplugin-dsp` helpers that are designed around studio rates (K-weighting loudness, gain compensation, block meters, bypass and delta smoothing) keep an internal 8 kHz floor. Between 1 kHz and 8 kHz they are approximate. The format contract above promises activation and finite processing there, not calibrated DSP.

## CLAP state beside the audio thread

`clap.state` `save` and `load` are main-thread calls (`clap/ext/state.h`: "[main-thread]"), and `process` is an audio-thread call (`clap/plugin.h`: "[audio-thread & active_state & processing_state]"). Nothing in the headers stops a host from calling one while the other runs, so the adapter does not assume it. These header quotes are from memory of CLAP 1.2; the `clap-sys` crate in the build strips the comments, so they are not re-checked against the text here. The adapter does not use `request_callback`: it runs `on_main_thread` on the same thread as `save` and `load`, so it could not move either call off the main thread, and `load` must finish before it returns because the host reads the result.

- **What is saved.** For a plugin with a chunk, the OPCH session the shells save (`openplugin_core::encode_session`): the parameter values, then the chunk, so a chunk need not hold the parameters. For a plugin without one, a bare OPST parameter snapshot, as always. `load` reads both, and also what the CLAP entry wrote for a plugin with a chunk up to 1.0.0-beta: the raw chunk (given to `Plugin::load_state` as it is, after which the plane is read back from the plugin).
- **Plugin with its own state** (`openplugin_core::has_state_chunk`, asked once at creation: `state_is_parameters_only` is `false` and `save_state` returns a chunk). `save` and `load` take the plugin object between blocks, through the gate the shells use (`openplugin_core::PluginGate`). The state call takes the plugin in a gap between blocks (in real time early in one: it waits up to 50 ms for that moment), or announces itself after 50 ms without one, and gives up after 250 ms (`false`, nothing changed). A block that meets it spins at most 20 us from its first sight of the call (about 40 us in all with the soft bit's turn); offline (`clap.render` set to offline) it waits for the call instead, at most 2 s from that sight and at most 20 us and 2 s from its start (the cap); at either end it makes one final attempt at a free plugin and passes dry if the plugin is still held, or if that attempt loses its compare-exchange to a call's soft bit. `clap.render`'s `set` changes the plugin (`Plugin::set_offline`, the momentary controls) through the same gate, between blocks, and returns `false` if no gap came within 250 ms, or while a state call of the instance is in progress (a host calling it from inside a state callback). A block that is skipped all the same (in real time, a chunk saved for longer than the spin) is passed through: parameter events still reach the parameter plane, notes, MIDI, note expressions and modulation wait (at most 256) and are delivered in their order at the start of the next block, the input passes through unchanged (silence for output channels with no input), and the plugin object is not touched. The audio thread never locks or allocates; it waits only as said, and offline. `ClapAdapter::dry_blocks` counts the skipped blocks. After a load the session's parameter values are pushed to the plugin on the next block.
- **Plugin whose state is only its parameters** (it says so, or `save_state` returned `None` at creation). `save` reads the plane and `load` writes the plane. Neither touches the plugin object, and neither costs the audio thread a block. `load` checks the whole session (layout, count, finite values) before it writes the first slot, then writes the slots inside a version-counted window. The audio thread copies the plane into a private snapshot at the start of each chunk, and if a load was writing, it keeps the previous values for that chunk and applies the loaded set whole at the next one. No block sees half a load.
- **All or nothing.** `load` returns `false` and changes nothing for an empty, truncated, wrong-layout or non-finite session. For a chunk, `Plugin::load_state` returning `false` must leave the plugin unchanged (the adapter only writes the parameters after it returns `true`).
- A plugin whose `save_state` returned `None` at creation but starts returning a chunk later has that chunk ignored; a plugin that ever saves a chunk returns `Some` from a new instance.
- `tests/clap_state_concurrency.rs` runs `process` on a second thread during hundreds of saves and loads. It checks that no saved state and no block is torn, that the audio thread allocates nothing, that a plugin without a chunk (declared or not) never loses a block and never has `save_state` or `load_state` called by a state call, that a plugin chunk round-trips with the parameters beside it, that the notes of a block skipped by a save reach the next block, and that the two older forms of CLAP state still load.

## Session data

A plugin's session data (`openplugin_core::session_data`, [SHELL.md](SHELL.md#session-data-abi-12)) travels wherever the format keeps the plugin's state. This first version saves it for parameters-only plugins; a plugin with its own chunk gets the handle, and its data stays in memory.

| Format | Carried in | The host is told it changed by |
|---|---|---|
| VST3 | the component state's trailer: the OPCH session, the record in its chunk field | `IComponentHandler2::setDirty(true)`, through the controller |
| Audio Unit | the `OpenPluginState` key of `kAudioUnitProperty_ClassInfo` | a `kAudioUnitProperty_ClassInfo` notice |
| AAX | the plugin's chunk (payload version 2) | nothing: AAX has no call for it; the host reads the data at its next save |
| CLAP | the `clap.state` stream: the OPCH session with the record, in place of the bare snapshot; without data the bare snapshot, as before | `clap_host_state.mark_dirty`, from the main-thread callback the entry asks for (`request_callback`) |
| LV2 | the property `urn:openplugin:state#session` (`atom:Chunk`, POD, portable), beside the control ports; nothing without data | nothing: LV2 has no call for it |
| No format | an application that runs a plugin itself makes a `SessionData` and hands it over with `set_session_data`; with no session, the data lives in memory | |

- Presets, duplicates, undo. A host saves the whole state for its presets, for a duplicated track and, where it keeps plugin states in its undo history, for an undo point, as it does for the session. So a preset the host saves (a .vstpreset, an .aupreset, a Pro Tools .tfx, a CLAP or LV2 host preset) carries the data of its moment, loading it hands the plugin that data (`SessionData::on_load`), and a duplicated track starts with the same data. A preset is not a session: a plugin treats the data as a reference it checks (a folder may be gone, a key may not match), never as the truth. The SDK's own presets (`PresetBank`) never touch it. Leaving the data out of the presets a host saves, where the format says that one is being saved (CLAP's state context, VST3's stream attributes), is possible later; this version does not.
- Older states and builds. A state saved before session data, or without any, loads with empty data. A session saved with data loads in an older build of the same plugin with its parameters and without the data: in VST3, the Audio Unit and AAX the record is in the field those builds skip, in CLAP the same for a build on SDK 1e22b11 (16 November 2026) or later (an earlier CLAP build reads only the bare snapshot and refuses the state, parameters included), and an older LV2 build asks only for the keys it knows. The other way round, a plugin that has a chunk in a later build still opens its parameters-only sessions: a chunk field that holds a record is not its chunk; the parameters load and the record goes to the SDK's copy, for the plugin to take into its own state.
- Damaged data. A record with another magic or version, a length that is not what follows, or more than 64 KiB is dropped: the data is empty, and the parameters load. Nothing allocates beyond the input's real size.
- A load is not a change: it tells the host nothing.
- Tests: `tests/clap_session_data.rs` (round trip without a call of the plugin's state methods, one `mark_dirty` per change on the main thread, nothing after the instance is gone, the bare snapshot without data, old and damaged records), `tests/clap_state_concurrency.rs` (saves and loads with changing data beside the audio thread: no block lost, nothing allocated on the audio thread), `tests/lv2_state.rs` (its own key, missing, damaged or mistyped values, a plugin with a chunk stores none yet), and the native proofs in [SHELL.md](SHELL.md#session-data-abi-12).

## AAX

The adapter links an AAX SDK that stays outside this repository. The SDK is not copied into the tree. The built bundle is not an MIT-only artifact. The build copies the SDK license into the bundle resources. Nothing in the build signs the bundle or copies it into a plug-in folder.

- One native mono variant and one native stereo variant. There is no AAX DSP description.
- Each plug-in parameter is an `AAX_CParameter`. Plain values travel in one packet of a header and one float per parameter, posted by the shell; the shell takes up to 4096 parameters (the AAX SDK sets no limit). A parameter id must be shorter than 32 characters. Log parameters use `AAX_CLogTaperDelegate`.
- Master bypass outputs the input delayed by the reported latency, crossfaded over 10 ms on switching. There is no tail report: AAX has no mechanism for one (see [SHELL.md](SHELL.md)).
- Without `-DOP_EDITOR=ON` the view is an empty rectangle. With it, the view hosts the plugin's editor ([EDITOR.md](EDITOR.md)).
- Manufacturer, product, and plug-in IDs are a hash of the plugin id, documented in [SHELL.md](SHELL.md). Set fixed codes with `Plugin::aax_ids` before a release. A page table (`-DOP_AAX_PAGES=ON`) needs them. A parameter's AAX id is its string id, or `ParamInfo::with_aax_id` (see Identity below).
- State is one versioned chunk (payload version 2) holding every parameter value, the master bypass and the plugin's own state from `op_shell_save_state`, so `Plugin::save_state` reaches the session. Version 1 chunks, with parameters and bypass only, still load. A malformed or wrong-length chunk, a damaged blob, or a blob the plugin refuses is rejected and changes nothing. See [SHELL.md](SHELL.md).
- `aax_process_proof` calls the process callback. `aax_state_proof` saves and loads the chunk on the example, and `aax_state_blob_proof` does so for a plugin that owns a chunk. `aax_alloc_proof` and `aax_alloc_latency_proof` check that the callback does not allocate, with bypass. `aax_bypass_proof` checks the delayed, crossfaded bypass against a latency stub, and `aax_params_proof` checks 200 parameters through the packet, the process callback and the chunk. `aax_bundle_proof` checks the seven ACF exports and `ACFGetSDKVersion`. None is a Pro Tools session, and none runs in CI because the Avid SDK is not redistributable.

## Identity

What a host stores to find a plugin and its parameters again, and where each comes from. Every one can be pinned ([PORTING.md](PORTING.md#identity-pinning)); without a pin it is derived, exactly as before pins existed.

| Format | Plugin | Parameter |
|---|---|---|
| CLAP | the descriptor id: `Plugin::clap_id`, else `PluginInfo::id` | `clap_param_info.id`: `ParamInfo::with_clap_id` (or `with_host_id`), else the position in the table |
| VST3 | processor and controller class ids: `Plugin::vst3_ids`, else derived from `PluginInfo::id` | `ParamID`: `with_vst3_id` (or `with_host_id`), else the position. The shell's own bypass is `0x42595053` |
| Audio Unit | type from the plugin's kind (or `OP_AU_TYPE`); subtype and manufacturer: `Plugin::au_ids`, else the build's options | `AudioUnitParameterID`: `with_au_id` (or `with_host_id`), else the position |
| AAX | manufacturer, product, plug-in ids: `Plugin::aax_ids`, else development ids derived from the vendor and `PluginInfo::id` | the parameter id string: `with_aax_id`, else `ParamInfo::id` |
| LV2 | the URI: `Plugin::lv2_uri`, else `PluginInfo::id` | the port symbol, from `ParamInfo::id`, and the port index (four audio ports, then the parameters in table order) |

In the CLAP entry every event (`CLAP_EVENT_PARAM_VALUE`, `PARAM_MOD`, the gestures an editor reports, the context menu target) and every `clap.params` call goes through one table from the host's id to the position (`openplugin_core::ParamIdMap`: a binary search, no allocation on the audio thread). An event for an id the plugin does not have is skipped. A table with pins saves its parameters by id, so a project survives a reordered or extended table in every format; `examples/pinned/tests/session.rs` and the native identity proofs show it, with the unpinned builds as the negative control. LV2 has no pins of its own: a saved LV2 session maps ports by symbol, which is the string id.

## ARA

Built with an ARA SDK checkout (`--ara-sdk`), the formats below are ARA 2 plug-ins, and every plugin gets the same model of the host's document and its instance's link through `Plugin::set_ara` ([ARA.md](ARA.md), shell ABI 11 in [SHELL.md](SHELL.md#ara-abi-11)).

| Format | System | Factory and binding | The plugin's link | Proven |
|---|---|---|---|---|
| VST3 | macOS | ARA main factory class; `IPlugInEntryPoint2::bindToDocumentControllerWithRoles` | at each `setActive(true)`, and at the binding when an engine exists | `ara_vst3_proof`, in process |
| VST3 | Windows, Linux | the same glue (`native/ara/ara.cmake`) | as on macOS | compiled by CI (Windows with the import check; the Linux module loaded by Steinberg's validator); the model and the binding are not run there |
| Audio Unit | macOS | `kAudioUnitProperty_ARAFactory`, `..._ARAPlugInExtensionBindingWithRoles`, the `ARA` tag | at each `Initialize`, and at the binding when initialized | `ara_au_proof`, in process |
| CLAP | macOS | `org.ara-audio.ara.factory/2`, `org.ara-audio.ara.pluginextension/2`, from `Resources/libOpenPluginARA.dylib` | at `bind_to_document_controller` | `ara_clap_proof`, in process |
| CLAP | Windows, Linux | none: the ARA library for CLAP is built on macOS only | | |
| AAX | any | none: the AAX SDK has no ARA route | | |
| LV2 | any | none: ARA has no LV2 companion API | | |

## LV2 ports

Port order, computed from the plugin by `lv2::PortMap::of` so the instance, the editor and the `.ttl` agree:

| Ports | What |
|---|---|
| 0, 1 | audio in L, R (absent for an instrument, `PluginInfo::is_instrument`) |
| next two | audio out L, R (an instrument: ports 0 and 1) |
| from `first_param` | one control input per parameter (4 for an effect, 2 for an instrument) |
| next | `freewheel`, `lv2:designation lv2:freeWheeling`; above 0.5 calls `Plugin::set_offline(true)` |
| next, if `note_ports().input` | `events_in`, `atom:Sequence` supporting `midi:MidiEvent` and `time:Position` |
| next, if `note_ports().output` | `events_out`, `atom:Sequence` with `midi:MidiEvent` from `Plugin::pull_midi` |
| next | one `lv2:isSideChain` audio input per sidechain channel of the chosen layout (`lv2::layout_of`) |
| last | `latency`, a control output with `lv2:designation lv2:latency` and `lv2:reportsLatency` (`PortMap::latency`), written with `Plugin::latency` after every `run` |

The three atom/sidechain kinds, `freewheel` and `latency` are `lv2:connectionOptional`. A plugin with atom ports lists `urid:map` as a required feature; if a host passes none anyway, atoms are ignored and audio still runs.

- **Notes.** Events are delivered at their frame offsets by rendering in segments, as CLAP does: note-on through `note_on_channel`, note-off through `note_off`, every other message through `midi::deliver`. Events must be ordered by time; one that goes back in time is delivered at the current position, one outside the block is dropped.
- **Transport.** A `time:Position` object (Object or Blank) maps to `Transport`: `speed` to `playing`, `beatsPerMinute` to `tempo`, `beatsPerBar` and `beatUnit` to `numerator` and `denominator`, `bar` to `bar_number`, `barBeat` to `quarter_notes` (converted from the signature's beat unit), `frame` to `sample_pos` and `seconds`. Hosts send a position only when it changes, so between positions the SDK advances `sample_pos`, `seconds` and `quarter_notes` itself while `playing`. A plugin that returns `note_ports().input == false` has no atom port and gets no transport.
- **MIDI out.** `pull_midi` is drained after every block into the host's sequence, without allocating, up to the capacity the host gave in the atom's `size`. What does not fit is dropped; the plugin's queue is always emptied.
- **Layout.** The LV2 entry is stereo. It runs the first supported layout with a stereo output and a stereo or absent input, preferring one with a sidechain.
- **Hostile atoms.** Wrong types, sequences smaller than their header or larger than 16 MiB, truncated or oversized events, beat-timed sequences, damaged objects and misaligned buffers are ignored. Proven in `tests/lv2_atoms_hostile.rs`.
- **State.** The control ports are the parameters' state, which the host saves itself. A plugin with a chunk (`state_is_parameters_only` is `false` and a new instance's `save_state` returns `Some`) also has its `save_state` bytes saved through `state:interface`, listed as `lv2:extensionData`: `save` stores them as one `atom:Chunk` property, key `urn:openplugin:state#chunk`, flags POD and portable, and `restore` passes them to `load_state` (loaders it makes run on the host's worker, as at instantiation) and republishes the parameter values. `save` may run during `run`: it takes the plugin in a gap between blocks (in real time early in one); a block that meets it spins at most 20 us from its first sight of the save (about 40 us in all with the soft bit's turn) and then passes its input through, and with `freeWheeling` on it waits for the save instead, at most 2 s from that sight and at most 20 us and 2 s from its start (the cap); at either end it makes one final attempt at a free plugin and passes its input through if the plugin is still held, or if that attempt loses its compare-exchange to a call's soft bit; `save` waits at most 250 ms. A `freeWheeling` port that is not connected (it is optional) means real time. The entry counts skipped blocks like the others but has no accessor for the count. A plugin without a chunk, a `save_state` of `None`, or a session without the property stores or restores nothing. Without `urid:map` a plugin with a chunk answers `LV2_STATE_ERR_NO_FEATURE`. Proven in `tests/lv2_state.rs` (fake host store: save, restore into a new instance, no chunk, wrong type, no `urid:map`, a block during a save) and by a lilv round trip (`lilv_state_new_from_instance`, `lilv_state_save`, `lilv_state_new_from_file`, `lilv_state_restore` into a new instance).
- **Worker.** The TTL lists `lv2:optionalFeature work:schedule` and `lv2:extensionData work:interface`. When the host offers `worker:schedule`, loaders made by `openplugin_core::worker` (in the plugin's constructor or `prepare`) run their jobs on the host's worker thread; a plugin needs no LV2 code. `submit` and the swap in `Slot::poll` only bump atomic counters, and the end of `run` turns them into `schedule_work` calls with a four-byte task number (allocation-free, on the audio thread). The host calls `work` on its thread, which runs one job and answers with `respond`; the host then calls `work_response` before a later `run`, and `Slot::poll` takes the result. A host that refuses `schedule_work` leaves the request pending for the next `run` (`lv2::worker_stats` counts refusals). Without the feature, or past eight loaders in one instance, a loader keeps its own thread. `work` refuses payloads that are not a four-byte aligned task number of a live loader, and any call after `cleanup`. `submit` still boxes its closure on the calling thread, so submit from `run` only a closure that captures nothing, or accept that allocation. Proven in `tests/lv2_worker.rs` (fake host worker: scheduling from `run`, `work` on another thread, `work_response` before the next `run`, fallback, refusal, hostile calls, `lv2_validate`) and `tests/lv2_worker_no_alloc.rs`.
