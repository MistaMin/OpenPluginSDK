# ARA 2

ARA (Audio Random Access, by Celemony) lets a host hand a plugin the audio of its clips and tell it where each clip plays in the song. A plugin built with an ARA SDK checkout (`--ara-sdk`, [BUILD.md](BUILD.md#options)) is an ARA 2 plug-in in these formats:

| Format | System | ARA | Proven here |
|---|---|---|---|
| VST3 | macOS | yes: ARA main factory class, `IPlugInEntryPoint2` on the processor | `ara_vst3_proof`, in process |
| Audio Unit | macOS | yes: `kAudioUnitProperty_ARAFactory`, `..._ARAPlugInExtensionBindingWithRoles`, the `ARA` component tag | `ara_au_proof`, in process |
| CLAP | macOS | yes: the ARA library in the bundle's `Resources`, `org.ara-audio.ara.factory/2` and `org.ara-audio.ara.pluginextension/2` | `ara_clap_proof`, in process |
| VST3 | Windows, Linux | yes, from the same glue (`native/ara/ara.cmake`) | the ARA SDK's test host, in CI (`scripts/ara_test_host.sh`) |
| CLAP | Windows, Linux | no: the ARA library for CLAP is built on macOS only | |
| AAX | any | no: the AAX SDK has no ARA route; the AAX shell is unchanged | |
| LV2 | any | no: ARA has no LV2 companion API | |

What a plugin gets, in Rust (`openplugin::core::ara`, through shell ABI 11, [SHELL.md](SHELL.md#ara-abi-11)):

- the host's **document**: its audio sources (the clips' audio, with persistent IDs that last across sessions) and its playback regions (a stretch of a source placed on the song timeline), kept up to date as the host edits;
- for each **instance**, its roles, the regions of each role and the host's selection, and when they change;
- the **samples** of each source, read on the host's ARA model thread;
- a place in the host's **ARA archive** for its own bytes, for the document and for each source.

What the shells did before ABI 11 and still do: an instance bound as a playback renderer gets the regions assigned to it rendered into its input, read from the document's copy of each source; `op_ara_analyze` hands the plugin each source once; `op_ara_select` hands it the selection's sources.

## Building

```bash
scripts/build_plugin.sh ... --ara-sdk /path/to/ARA_SDK   # Linux: build_plugin_linux.sh --ara-sdk; Windows: -AraSdk
```

The ARA SDK (2.3, Apache 2.0) is compiled into each bundle, and its licence and notice are copied into the bundle's `Resources`. A plugin built with it exports three hooks of its own (`native/include/op_shell.h`): `op_ara_url`, the web page ARA requires of a factory, `op_ara_analyze` and `op_ara_select`. A plugin that reads ARA through its link writes one line for them:

```rust
openplugin::targets::export_ara!("https://example.com/my-plugin");
```

A plugin written before ABI 11 keeps its own three; it builds against ABI 11 as it is (tested with a released plugin built on the SDK). `export_shell!` exports the ABI 11 calls; there is nothing else to export.

## The model

`Link::document()` is a snapshot of one document, taken under a lock and then free to keep (it does not change when the document does):

| Item | What it holds |
|---|---|
| `Document` | `sources()`, `regions()`, `source(key)`, `source_by_id(persistent_id)`, `region(key)`, `regions_of(source)`, `is_editing()`, the plugin's `data()` and `source_data(source)` |
| `Source` | `key`, `persistent_id`, `name`, `sample_rate`, `sample_count`, `channels`, `samples_readable` (the host allows reads now), `deactivated` (kept for the host's undo history), `content` (rises each time the samples become readable or change) |
| `Region` | `key`, `source`, `sequence` (the track lane), `start_in_song` and `duration_in_song` (seconds, ARA playback time), `start_in_source` and `duration_in_source` (seconds, ARA modification time, the source's own timeline), `time_stretch`, `stretch_follows_tempo`, `fade_at_head`, `fade_at_tail`, `name` |

Keys (`SourceKey`, `RegionKey`, `SequenceKey`, `DocumentKey`) are numbers the shell gives the objects, unique in the process while it runs; they are not stored anywhere. The persistent ID is the name that lasts: keep analysis results and files under it. A persistent ID is unique within one document, not across documents.

Times are seconds, as ARA gives them. `Region::song_samples(rate)` and `Region::source_samples(source_rate)` turn them into sample ranges with ARA's rounding (`ara::sample_at`: to the nearest sample, a half up), the same the shells use when they play the regions, so a plugin's sample positions agree with theirs. Without time stretch the two durations are equal and song sample `t` of a region plays source sample `t - song.start + source.start`.

## Roles and the instance's link

The host binds each instance to a document in one or more roles: a **playback renderer** plays the regions assigned to it, an **editor renderer** plays regions while the user edits them, an **editor view** shows the user's selection. A host that knows a role and does not assign it leaves the instance without it; a role the host does not know of is held (ARA's rule, `Roles::from_flags`).

The shell makes one link per bound instance and hands a clone to the plugin through `Plugin::set_ara(link)`, between blocks (the plugin object is taken as for a state call), on the thread the host makes the call below on: its main thread as the formats ask, though a host may use another (REAPER calls a VST3's `setActive` from its audio thread too; the calls that reach the host then refuse there, see Threads, so act on the document from a listener). What the plugin has at that moment differs by format:

| Format | `set_ara` is called | What the plugin has then |
|---|---|---|
| VST3 | at each `setActive(true)`, for the engine it makes; at the binding too, when an engine already exists (the engine is withdrawn while the binding changes) | at `setActive`: its prepared engine, the state the host set and every parameter value; at a late binding: the running engine as it is |
| Audio Unit | at each `Initialize`; at the binding too, when the unit is initialized | its prepared engine and a restored state; other parameter values arrive with the next render |
| CLAP | at the binding (`bind_to_document_controller`), before `activate` | no `prepare` yet (no sample rate) and no state: ARA binds before state and editor; the rest arrives with `activate` and the state calls |

`Link::roles()` says which roles the instance has. `Link::regions(role)` gives the regions of one role, in document order: for the playback renderer the regions assigned to it, for the editor renderer the regions assigned to it and every region on a sequence assigned to it, for the editor view the host's current selection (its effective regions). A region the host removes leaves every role at once.

### What a playback renderer hears

An instance bound as a playback renderer does not get the host's input: in each block the shell plays the regions assigned to it into the plugin's input, at the transport's song position (`Renderer::render` in `native/ara/ara_glue.cpp`, the same for every format). A plugin that prepares work for that input ahead of time (a capture keyed by song position, stems) reproduces it with these rules, at the instance's sample `rate`:

- A region plays song samples `song_samples(rate)`; song sample `t` plays source sample `t + source_samples(source.sample_rate).start - song_samples(rate).start`, and only where that is inside `0..source.sample_count`.
- Only a source whose samples are readable plays. A source at the instance's rate plays as the host gave it, bit for bit.
- A source at another rate plays from a copy at the instance's rate (see [A source at another sample rate](#a-source-at-another-sample-rate)): song sample `t` plays sample `t + source_samples(rate).start - song_samples(rate).start` of the copy, inside `0..ara_resampled_len(source.sample_count, source.sample_rate, rate)`. While the copy is not made, the source is silent.
- A source with as many channels as the plugin's input plays channel by channel; any other plays the mean of its channels on every channel, and one without channels is silent.
- Regions that overlap add up. Where no region plays, and while the host is stopped or editing the document, the input is silence.
- The position is the plugin's `Transport::sample_pos`, from one computation in every format. In CLAP it comes from the host's seconds timeline; a host that gives beats only has no song position, and then both the renderer and the plugin use its steady sample counter (an ARA host gives seconds); a block with no transport is not playing.
- The VST3 shell renders blocks of up to 65536 samples, the Audio Unit and CLAP shells blocks up to the host's largest block; a longer block keeps the host's own input.

### A source at another sample rate

The shell resamples such a source once, whole, on the ARA model thread, and the audio thread only reads the result. The copy is `openplugin::targets::shell::ara_resample(channel, source.sample_rate, rate, out)` per channel (shell ABI 15, [SHELL.md](SHELL.md#an-ara-source-at-another-sample-rate-abi-15)): `openplugin_dsp::SincKernel` of `Quality::High` (64 taps, 100 dB), sample `i` of the copy being the source at position `i * source.sample_rate / rate`, with no delay; going down, the kernel removes what the new rate cannot hold. It has `ara_resampled_len(sample_count, source.sample_rate, rate)` samples: `ceil(sample_count * rate / source.sample_rate)`. A plugin that plays from its own copy of a source gets the same samples from the same call. `Link::read_audio`, `Source::sample_rate`, `sample_count` and `op_ara_analyze` stay the source as the host gave it.

- **When.** A copy is made for a source that a playback renderer plays at another rate: when the host enables the samples or changes them, when it assigns a region, when it ends an edit, and when the instance is activated on the model thread. Inside an edit none is made: all of them at its end, once playback is let go on. An activation on another thread (REAPER activates a VST3 on its audio thread at times) only notes the rate: the copy is made at the host's next of those calls, and the source is silent until then.
- **While it is made** everything else goes on playing: the renderers are held off only for the moment a copy is put in or taken out. A source whose samples the host is still reading or changing is silent until its copy is in; a renderer never hears half of one, nor the old samples.
- **Memory.** One more 32-bit float copy per source and playback rate, `rate / source.sample_rate` times the source's own, only for sources a renderer plays at another rate. A copy stays until the next of the calls above after its last renderer has gone or was activated at another rate: nothing frees it at that moment, and an instance that is only switched off keeps its copies. Without memory for it the source is silent.
- **Time.** In a release build on an M1 Max, 10 seconds of mono from 44.1 to 48 kHz take 60 ms: about 7 seconds for 10 minutes of stereo, during which the host waits in its call. Going down costs `source.sample_rate / rate` times that.
- **Limits.** `source.sample_rate / rate` from 1/64 to 16 (the kernel's range) and at most 2^40 samples; outside that, and with a CLAP entry or ARA library from before ABI 15, the source is silent, as before.

## What is called when

Every call below arrives on the host's ARA model thread: the thread the host made the document on. In the hosts tested that is the main thread, but ARA lets a host use another, so this text says model thread where that matters. Never the audio thread. A listener (`Link::set_listener`) hears the events; document events reach every instance bound to the document, `Bound` and `Assigned` only the instance they are about.

| The host | The listener hears |
|---|---|
| `beginEditing`, `endEditing` | `EditBegan`, `EditEnded`: act on a batch of edits at its end |
| `createAudioSource` | `SourceAdded(key)` |
| `updateAudioSourceProperties`, `deactivateAudioSourceForUndoHistory` | `SourceChanged(key)` |
| `enableAudioSourceSamplesAccess`, `updateAudioSourceContent` with samples | `SourceSamples(key)`: check `samples_readable` and `content` |
| `destroyAudioSource` | `SourceRemoved(source)`, after its regions were removed |
| `createPlaybackRegion` | `RegionAdded(key)` |
| `updatePlaybackRegionProperties` | `RegionChanged(key)`: moved, trimmed, on another lane, renamed |
| `destroyPlaybackRegion` | `RegionRemoved(region)` |
| `restoreObjectsFromArchive`, or a link's data setter | `DataChanged` |
| `destroyDocumentController` | `Closed`; `Link::document()` is `None` from then on |
| binds the instance | `Bound` |
| `add/removePlaybackRegion` on the playback or editor renderer, `add/removeRegionSequence` on the editor renderer, `notifySelection` on the view | `Assigned(role)`, only when the regions of the role changed |

The model is level-triggered: a listener hears what happens after it is set, and the host may fill the document before it makes the instance. So a plugin compares the snapshot with what it has done, rather than counting on every event: analyse a source when its `content` moved, rebuild its region table when `Link::generation()` moved or an event says so. A listener is given the link (it should not keep a clone of its own link, so nothing holds the link in a cycle); the shell drops it when the instance goes, and drops one that panics. Every listener of a document hears every event, in the order the events happen: an event a listener causes (a data setter called from inside it) is delivered once the event being delivered has reached every listener, and then to every listener, the one that caused it included; `Link::generation()` rises at once. It must not block for long: the host waits.

Threads:

- `Link::generation()` is the only call for the audio thread: one atomic load, no lock, no allocation (`crates/openplugin-core/tests/ara_no_alloc.rs`).
- The calls that reach the host are taken on the ARA model thread only: `Link::read_audio(source, start, out)` (it copies samples from the shell's in-memory copy of the source), `Link::set_document_data` and `Link::set_source_data` (they tell the host to save). Anywhere else they return `false`, change nothing and call nothing, and a link kept after its document closed calls nothing either. To analyse on a worker, copy on the model thread first; to store a worker's result, hand it back to the model thread (a listener runs there).
- Every other call of `Link` (the snapshot, roles, regions, setting a listener) takes a lock and may allocate: any thread but the audio thread. Hand the audio thread what it needs through `openplugin::core::worker::loader`, as the example does.

## The archive

What belongs to the audio of an ARA document (a reference to files made from a source's samples, a key per source) goes here, not into the plugin's session data ([SHELL.md](SHELL.md#session-data-abi-12)): under ARA the document is what the host saves, and the playback and editor renderers are transient, so an instance bound to ARA finds the document's data in the archive before anything plays. Session data is for instances without ARA.

`Link::set_document_data(bytes)` keeps the plugin's bytes for the document, `Link::set_source_data(source, bytes)` for one source, stored under the source's persistent ID. Each call tells the host the document changed (`notifyDocumentDataChanged`), so it saves it, and every instance hears `DataChanged`. Empty bytes remove the data. Read them back from the snapshot: `Document::data()` and `source_data(source)`.

When the host stores the document (`storeObjectsToArchive`), the shell writes the plugin's data in the SDK's container; when it restores one (`restoreObjectsFromArchive`, inside an edit) it reads it back. The host's filters are honoured:

- A store holds the sources the host names (all of them, without a filter), and the document's data only when the host asks for it (a copy and paste between documents does not). An archive stored with the document data always has its section, empty when there is none, so a restore can tell "no document data" from "not stored".
- A restore merges: each archived source goes onto the source the host maps its persistent ID to (`ARARestoreObjectsFilter`), sources the host does not map or the document does not have are skipped, and the document data is replaced only by an archive that holds it. A host may restore several partial archives in one edit.
- An archive that is damaged, truncated or from a newer SDK is refused whole: the restore returns false to the host and nothing changes. An empty archive (what every plugin wrote before ABI 11) holds no data. A plugin without data now writes the container with an empty document section when the host asks for the document data, and nothing otherwise: no plugin data either way.

The bytes inside are the plugin's own format: give them a version and read them as carefully as `Plugin::load_state` reads a chunk. Keep them small: one call takes at most `MAX_DATA` (256 MiB) and an archive at most `MAX_ARCHIVE` (1 GiB); large results belong in the plugin's own files, named by the persistent ID, with the archive holding what finds them again. The document archive ID stays `<plugin id>.ara.archive.1`.

The container, version 1, little-endian:

| Bytes | Field |
|---|---|
| 4 | `OPAR` |
| 4 | version, 1 |
| 4 | section count |
| per section: 1 | kind: 1 document, 2 source |
| 3 | zero |
| 4 | length of the persistent ID (0 for the document) |
| 4 | length of the data |
| id, then data | the persistent ID (UTF-8, 1 to 4096 bytes) and the plugin's bytes |
| 4 | CRC-32 (IEEE) of everything before it |

One rule for the writer and the reader: the document section has no id and 0 to 256 MiB of data; a source section's persistent ID is 1 to 4096 bytes of UTF-8 without a NUL, and its data 1 byte to 256 MiB (a source without data has no section). At most one document section, one section per persistent ID, and 1,048,576 sections. A store leaves out a source whose persistent ID cannot be held, so it never writes what a restore refuses; a restore refuses anything else, whole.

## Worked example: analyse each source once, play back per region

`examples/ara` (ARA Example) is the whole pattern in one file: it measures each source's peak once (the stand-in for a real analysis), keeps the result in the archive, and plays each region of its playback renderer from its own copy of the source, scaled so the source's peak lands at its Target parameter. The native ARA proofs check what it plays sample for sample.

The link arrives on the main thread; the plugin makes the queue its audio thread reads, looks at the document as it is now, and listens:

```rust,ignore
fn set_ara(&mut self, link: Link) {
    let (loader, slot) = loader(Arc::new(Table::default()), QUEUE);
    self.slot = Some(slot); // the audio side
    let mut main = Main { loader, doc: None };
    main.refresh(&link); // the document as it is now
    link.set_listener(move |link, event| main.heard(link, event));
}
```

On each change (except inside a batch of edits) it analyses what it has not analysed yet, then sends the audio thread a new table. A source is analysed once per `content` value, and not at all when the archive already holds its result:

```rust,ignore
for source in doc.sources() {
    if !source.samples_readable || analysed(source.key, source.content) {
        continue;
    }
    let mut audio = vec![vec![0.0f32; source.sample_count as usize]; source.channels.min(2) as usize];
    let mut out: Vec<&mut [f32]> = audio.iter_mut().map(Vec::as_mut_slice).collect();
    if !link.read_audio(source.key, 0, &mut out) {
        continue;
    }
    let peak = match doc.source_data(source.key).and_then(decode_peak) {
        Some(peak) => peak, // stored by an earlier session
        None => {
            let peak = measure(&audio);
            link.set_source_data(source.key, encode_peak(peak));
            peak
        }
    };
    keep(source, audio, peak);
}
let regions = link.regions(Role::PlaybackRenderer);
// One entry per region: the region, its source's audio, the peak to scale by.
```

The audio thread takes the newest table without a lock and plays each region where it sits:

```rust,ignore
fn process(&mut self, io: &mut [&mut [f32]], frames: usize) {
    let Some(slot) = self.slot.as_mut() else { return };
    slot.poll();
    let table = slot.get();
    // ... silence, then for each (region, clip, peak) of the table:
    let song = region.song_samples(self.rate);
    let first_in_source = region.source_samples(clip.rate).start;
    for t in song.start.max(start)..song.end.min(end) {
        let i = t - song.start + first_in_source; // the source sample under song sample t
        // out[t - start] += clip[i] * target / peak
    }
}
```

`start` is `Transport::sample_pos` of the block, from `Plugin::set_transport`: the song position in every format (in CLAP from the host's seconds timeline; before this release CLAP gave its steady sample counter there, and `ara_clap_proof` fails on such a build). A plugin that only needs the regions of one source at a time (a stem separation per source, say) does the same with its own analysis in place of the peak and its own data in place of the copy.

## Proofs

- `crates/openplugin-core/src/ara.rs` (unit tests): the model follows the host's edits, each event once and in order; samples are read only while readable, and bad reads are refused before the shell is asked; each role's regions, the editor renderer's by sequence; links live as long as someone holds them and the shell's `link_free` drops the listener; listeners may reenter, a panicking one is dropped; the archive round-trips, every truncation and every flipped bit is refused, the data survives store and restore by persistent ID, through the host's mapping and filters.
- `crates/openplugin-core/tests/ara_no_alloc.rs`: `Link::generation` allocates and frees nothing while another thread edits the document.
- `crates/openplugin-host/tests/shell_ara.rs`: the ABI 11 calls from a fake glue: the model, a link handed to two engines in turn, hostile calls ignored, the archive through the glue's writer and map, refused when damaged.
- `examples/ara/tests/ara.rs`: the example against a simulated host.
- `crates/openplugin-targets/tests/ara_resample.rs`: the copy of a source at another rate keeps pitch, level, length and place, loses what would fold, and is refused outside the kernel's range.
- `ara_vst3_proof`, `ara_au_proof`, `ara_clap_proof` (`native/ara/ara_host.cpp`): an in-process ARA host loads the example's VST3, Audio Unit and CLAP bundles and drives a document through each format's own binding: two sources on two lanes, an instance with every role that must play each region where it sits (exact to the sample), an instance with the editor roles (regions by region and by sequence, the selection), a region moved while playing, one removed and one added while inactive, `notifyDocumentDataChanged`, the archive stored whole and in part, restored into a new document whose source has other audio under the same persistent ID (the output shows the stored result was used), restored with the host's ID mapping, refused when damaged, an empty one accepted; then a renderer-only instance, which passes the shell's own playback through, with a 1 kHz sine at 44.1 kHz and a source at 48 kHz in one song at 48 kHz: the first comes out as the 1 kHz sine at 48 kHz within 2e-5 (measured 1.7e-6), assigned before and after the activation and again after the host changed its samples, the second sample for sample; the instance's rate changed from 48 to 96, 48, 44.1 and 48 kHz with the source enabled, and two instances at 48 and 96 kHz on the one source, each hearing the tone at its own rate; a source without channels, silent at both rates; and the end of an edit that changed two minutes of 44.1 kHz audio, during which an instance on another source is heard in at least nine blocks of ten and the changed one plays nothing or its new samples. Build them with `-DOP_ARA_PROOF_SDK=/path/to/ARA_SDK` and `cargo build --release --lib -p example-ara` next to `OP_RUST_LIB` ([SHELL.md](SHELL.md#build)).

`scripts/ara_test_host.sh HOST MODULE` runs the ARA SDK's own test host (`ARATestHost`, a Debug build from `ARA_Examples`) on an ARA VST3, on Windows and Linux: twelve test cases, among them editing, archives, cloning, drag and drop and playback, with every ARA call checked against the API. It fails on a violation, a crash or a missing test case. It checks the calls, not the audio. CI runs it on ARA Example; the script takes any ARA VST3.

`AraProof vst3|au|clap <bundle> smoke` drives the same document through any plugin built with the SDK (regions played, moved, removed and added, every sample finite, the archive stored and restored into a new document) without the checks that belong to ARA Example. A released plugin built on the SDK, unchanged (its own `op_ara_analyze`, `op_ara_url` and `op_ara_select`), built against ABI 11 with `--ara-sdk`, passes it as a VST3, an Audio Unit and a CLAP, and its own log shows its `op_ara_analyze` measuring both sources in each.

In a DAW, once, by hand (the check is not one of the SDK's scripts): REAPER 7.80 on macOS (arm64), in an instance of its own (`-newinst`, its own configuration, the machine's plug-in folders hidden), 5 December 2026. ARA Example as an ARA VST3 take FX on a clip placed 1.0 s into the song and starting 0.25 s into its file (a 440 Hz sine, peak 0.100006). The project rendered with the take FX on peaks at 0.50119 inside the clip, the plug-in's Target of -6 dBFS; it equals the render with the take FX off times 5.0116 (the Target over the peak the plug-in measured in the source) to within 8.7e-8, the 24-bit rounding, so REAPER bound the plug-in, it read the source, and it played the region at the right place, sample for sample; outside the clip it is silent. Not tried: other hosts (Logic, Studio One, Cubase), the Audio Unit and CLAP in a DAW, a host that splits the roles over several instances, a session saved and reopened in a DAW.

## Known limits

- **No time stretching.** The ARA factory declares no playback transformations, since the shells play regions unstretched, so hosts send regions whose two durations are equal and `time_stretch` false. The flags are in the model as the host sets them.
- **A renderer-only instance plays its regions unprocessed**, as before ABI 11: a host that splits the roles over a hidden playback renderer and the track's editor instance gets the plugin's processing from the editor instance only (`renderer_only` in `native/ara/ara_glue.h`).
- The shells keep a 32-bit float copy of every source whose samples are readable, in memory, as before ABI 11, and one more per rate it is played at when that is not its own ([A source at another sample rate](#a-source-at-another-sample-rate)).
- The ARA factory is one per plugin binary; the model is process-wide per binary, and a plugin binary loaded twice (two bundles) has two.
- **A source at another sample rate is resampled on the ARA model thread, whole**: the host waits for it (about 7 s for 10 minutes of stereo), and it is silent until the copy is there, which after an activation off the model thread is the host's next model call. ARA Example plays from its own copies and leaves such a source out.
- **Parameter changes reach the plugin with the next block.** A host that runs no blocks while it is stopped (REAPER runs take FX only while their item plays) passes on a change made while stopped when it plays next; the model meanwhile changes at once. A plugin whose work on the document depends on its parameters takes its own editor's changes directly as well; the rest arrives with the next block, and a restored state's values before `set_ara` (the VST3 shell also sets every value it holds at each `setActive`).

## Moving a plugin to the region model

- **A plugin that implements `op_ara_analyze`, `op_ara_url` and `op_ara_select` itself** (written before ABI 11): nothing to change. It builds against ABI 11 unchanged, its hooks are called as before, and its archive holds no plugin data (when the host asks for the document data, the container holds an empty document section). It may adopt the model one step at a time: implement `Plugin::set_ara` and read `Link::regions(Role::PlaybackRenderer)` to know which clips this instance plays, store its per-source results with `Link::set_source_data` so a reopened session does not measure again, and then replace the three hooks with `export_ara!`.
- **A plugin that maps the song to its own data** (a capture keyed by song position, stems per source): read the regions of its playback renderer from the link, take each source's audio with `Link::read_audio` once per `content`, and place it with `Region::song_samples` and `Region::source_samples` at the instance's rate, by the rules of [What a playback renderer hears](#what-a-playback-renderer-hears): a source at another rate is resampled there, so resample your copy with the same call on the model thread, or leave it out. The source is the clip before the host's clip gain and fades, and before anything in front of the plugin. Parameters that decide such work (whether the part that uses it is on, say) reach the plugin with the next block; see the last limit below.
