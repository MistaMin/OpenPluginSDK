// SPDX-License-Identifier: MIT
// Proves that the VST3 shell's engine lifecycle holds when a host breaks the standard's order:
// REAPER, setting up a hidden ARA instance, calls setActive from its main thread and from its
// audio thread at the same instant, and while blocks run. Before the shell took that into account
// the two calls destroyed the same engine (a double free), or a block ran on a freed engine.
//
//   VST3LifeProof <bundle> [rounds]   two threads switch an instance off and on at once while a
//                                      third processes; every call succeeds; a value survives
//   VST3LifeProof <bundle> reenter    setActive(false) from inside a block (a host callback):
//                                      refused at once, the block ends, the instance stays active
//   VST3LifeProof <bundle> hold       a block held in a host callback while another thread
//                                      deactivates: the engine outlives the block, then goes
//   VST3LifeProof <bundle> flush      a flush (no samples) while inactive keeps its parameter
//                                      change for the next activation
//   VST3LifeProof <bundle> offline    an offline block held while another thread activates
//                                      (for the thread sanitizer: no shared state changes under it)
//   VST3LifeProof <bundle> bridge     the engine notice of the main-thread poll reaches a host that
//                                      deactivates on another thread and waits: both complete
//   VST3LifeProof <bundle> notice     a deactivation off the main thread: the controller still
//                                      hears that there is no engine, on the main thread
//   VST3LifeProof <bundle> latency    a block held while another thread withdraws its engine: the
//                                      block's own latency query sees that engine (a latency stub)
//   VST3LifeProof <bundle> retry      the host refuses the message for the notice of no engine
//                                      once: a later tick of the main loop sends it
//   VST3LifeProof <bundle> pin        a notice held while a worker swaps five engines: the engine
//                                      it names lives until a later notice replaced it (latency stub)
//   VST3LifeProof <bundle> last       the host drops its last references inside a notice: the
//                                      processor goes once, after the notice, on the main thread
//   VST3LifeProof <bundle> strand     a flush that cannot take the lock after its notice: the next
//                                      tick destroys what it left (latency stub)
// The change timer's own rules are proved with stand-ins in changes_timer_proof.cpp.
// Run from the native build (see native/CMakeLists.txt):
//   ctest --test-dir build-shell -R vst3_lifecycle --output-on-failure
#include <CoreFoundation/CoreFoundation.h>
#include "pluginterfaces/base/funknown.h"
#include "pluginterfaces/base/ibstream.h"
#include "pluginterfaces/base/ipluginbase.h"
#include "pluginterfaces/vst/ivstaudioprocessor.h"
#include "pluginterfaces/vst/ivstcomponent.h"
#include "pluginterfaces/vst/ivsteditcontroller.h"
#include "pluginterfaces/vst/ivstparameterchanges.h"
#include "public.sdk/source/common/memorystream.h"
#include "public.sdk/source/vst/hosting/hostclasses.h"
#include "pluginterfaces/vst/ivstmessage.h"
#include "public.sdk/source/vst/hosting/parameterchanges.h"
#include <atomic>
#include <cctype>
#include <chrono>
#include <cmath>
#include <functional>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <thread>
#include <vector>
using namespace Steinberg;
using namespace Steinberg::Vst;
using Clock = std::chrono::steady_clock;

#define CHECK(cond) do { if (!(cond)) { std::fprintf(stderr, "VST3 lifecycle proof failed line %d: %s\n", __LINE__, #cond); std::exit(1); } } while (0)

constexpr int32 kFrames = 256;

// One block of a stereo signal through the processor; its result.
static tresult block(IAudioProcessor* processor, IParameterChanges* changes = nullptr, int32 mode = kRealtime, int32 frames = kFrames) {
    std::vector<float> l(kFrames, 0.1f), r(kFrames, -0.1f);
    float* ptrs[] = {l.data(), r.data()};
    AudioBusBuffers input{}, output{};
    input.numChannels = output.numChannels = 2;
    input.channelBuffers32 = output.channelBuffers32 = ptrs;
    ProcessData data{};
    data.processMode = mode;
    data.symbolicSampleSize = kSample32;
    data.numSamples = frames;
    data.numInputs = data.numOutputs = frames ? 1 : 0;
    data.inputs = frames ? &input : nullptr;
    data.outputs = frames ? &output : nullptr;
    data.inputParameterChanges = changes;
    return processor->process(data);
}

// A host's parameter list for one block that runs `inside` when the shell first reads it, so a
// test acts from inside the block (a host callback during process).
struct Probe final : IParameterChanges {
    std::function<void()> inside;
    uint32 PLUGIN_API addRef() override { return 1; }
    uint32 PLUGIN_API release() override { return 1; }
    tresult PLUGIN_API queryInterface(const TUID, void** out) override {
        *out = nullptr;
        return kNoInterface;
    }
    int32 PLUGIN_API getParameterCount() override {
        if (inside) {
            auto once = std::move(inside);
            inside = nullptr;
            once();
        }
        return 0;
    }
    IParamValueQueue* PLUGIN_API getParameterData(int32) override { return nullptr; }
    IParamValueQueue* PLUGIN_API addParameterData(const ParamID&, int32&) override { return nullptr; }
};

// Fails the proof if `done` is not set within `seconds` (a call that waits on its own block).
static std::thread watchdog(std::atomic<bool>& done, double seconds, const char* what) {
    return std::thread([&done, seconds, what] {
        const auto end = Clock::now() + std::chrono::duration<double>(seconds);
        while (!done.load()) {
            if (Clock::now() > end) {
                std::fprintf(stderr, "VST3 lifecycle proof failed: %s still waiting after %.1f s\n", what, seconds);
                std::_Exit(1);
            }
            std::this_thread::sleep_for(std::chrono::milliseconds(5));
        }
    });
}

struct Instance {
    CFBundleRef bundle = nullptr;
    IPluginFactory* factory = nullptr;
    IComponent* component = nullptr;
    IAudioProcessor* processor = nullptr;
    ParamID param = 0;  // the first parameter the controller lists
};

static Instance open(const char* path, FUnknown* host = nullptr) {
    CFURLRef url = CFURLCreateFromFileSystemRepresentation(nullptr, reinterpret_cast<const UInt8*>(path), static_cast<CFIndex>(std::strlen(path)), true);
    CHECK(url);
    CFBundleRef bundle = CFBundleCreate(nullptr, url);
    CFRelease(url);
    CHECK(bundle && CFBundleLoadExecutable(bundle));
    auto entry = reinterpret_cast<bool (*)(CFBundleRef)>(CFBundleGetFunctionPointerForName(bundle, CFSTR("bundleEntry")));
    auto getFactory = reinterpret_cast<IPluginFactory* (*)()>(CFBundleGetFunctionPointerForName(bundle, CFSTR("GetPluginFactory")));
    CHECK(entry && getFactory && entry(bundle));
    Instance in;
    in.bundle = bundle;
    in.factory = getFactory();
    CHECK(in.factory);
    TUID id{};
    bool found = false;
    for (int32 i = 0; i < in.factory->countClasses(); ++i) {
        PClassInfo info{};
        CHECK(in.factory->getClassInfo(i, &info) == kResultOk);
        if (std::strcmp(info.category, kVstAudioEffectClass) == 0) {
            std::memcpy(id, info.cid, 16);
            found = true;
        }
    }
    CHECK(found);
    CHECK(in.factory->createInstance(id, IComponent::iid, reinterpret_cast<void**>(&in.component)) == kResultOk && in.component);
    CHECK(in.component->initialize(host) == kResultOk);
    CHECK(in.component->queryInterface(IAudioProcessor::iid, reinterpret_cast<void**>(&in.processor)) == kResultOk && in.processor);
    SpeakerArrangement stereo = SpeakerArr::kStereo;
    CHECK(in.processor->setBusArrangements(&stereo, 1, &stereo, 1) == kResultOk);
    CHECK(in.component->activateBus(kAudio, kInput, 0, true) == kResultOk);
    CHECK(in.component->activateBus(kAudio, kOutput, 0, true) == kResultOk);
    ProcessSetup setup{kRealtime, kSample32, kFrames, 48000.0};
    CHECK(in.processor->setupProcessing(setup) == kResultOk);
    TUID controllerId{};
    CHECK(in.component->getControllerClassId(controllerId) == kResultOk);
    IEditController* controller = nullptr;
    CHECK(in.factory->createInstance(controllerId, IEditController::iid, reinterpret_cast<void**>(&controller)) == kResultOk && controller);
    CHECK(controller->initialize(nullptr) == kResultOk);
    CHECK(controller->getParameterCount() > 0);
    ParameterInfo info{};
    CHECK(controller->getParameterInfo(0, info) == kResultOk);
    in.param = info.id;
    CHECK(controller->terminate() == kResultOk);
    controller->release();
    return in;
}

static void close(Instance& in) {
    in.processor->release();
    CHECK(in.component->terminate() == kResultOk);
    in.component->release();
    in.factory->release();
}

// The normalized value the component's state holds for `id` (the shell's state head: version,
// count, then per parameter its id when the ids are pinned (version 2) and its value).
static double saved(IComponent* component, ParamID id, ParamID first) {
    MemoryStream stream;
    CHECK(component->getState(&stream) == kResultOk);
    const char* data = stream.getData();
    int32 version = 0, count = 0;
    std::memcpy(&version, data, 4);
    std::memcpy(&count, data + 4, 4);
    CHECK((version == 1 || version == 2) && count > 0);
    size_t at = 8;
    for (int32 i = 0; i < count; ++i) {
        int32 pid = static_cast<int32>(i == 0 ? first : 0);
        if (version == 2) {
            std::memcpy(&pid, data + at, 4);
            at += 4;
        }
        double value = 0.0;
        std::memcpy(&value, data + at, 8);
        at += 8;
        if (static_cast<ParamID>(pid) == id && (version == 2 || i == 0)) return value;
    }
    CHECK(!"parameter not in the state");
    return 0.0;
}

static void point(ParameterChanges& changes, ParamID id, double value) {
    int32 index = 0;
    auto* queue = changes.addParameterData(id, index);
    queue->addPoint(0, value, index);
}

// The controller's side of the connection: the engine notices the processor sends it. It counts
// the references the processor holds on it, so a test sees when the processor lets it go (its
// destructor does), on which thread, and whether that was inside a notice.
struct Peer final : IConnectionPoint {
    IComponent* component = nullptr;
    bool deactivateOnNotice = false;
    std::atomic<int> engines{0}, nulls{0};
    std::atomic<bool> workerDone{false};
    std::function<void(void*)> onEngine;  // inside each notice of an engine
    std::function<void()> onNull;         // inside each notice of no engine
    std::atomic<void*> last{nullptr};     // the engine of the latest notice of one
    std::atomic<int> refs{0}, letGo{0};
    std::atomic<bool> inside{false}, letGoInside{false};
    std::thread::id letGoOn;
    uint32 PLUGIN_API addRef() override { return static_cast<uint32>(refs.fetch_add(1) + 1); }
    uint32 PLUGIN_API release() override {
        const int left = refs.fetch_sub(1) - 1;
        if (left == 0) {
            letGo.fetch_add(1);
            letGoOn = std::this_thread::get_id();
            letGoInside.store(inside.load());
        }
        return static_cast<uint32>(left);
    }
    tresult PLUGIN_API queryInterface(const TUID, void** out) override {
        *out = nullptr;
        return kNoInterface;
    }
    tresult PLUGIN_API connect(IConnectionPoint*) override { return kResultOk; }
    tresult PLUGIN_API disconnect(IConnectionPoint*) override { return kResultOk; }
    tresult PLUGIN_API notify(IMessage* message) override {
        if (std::strcmp(message->getMessageID(), "openplugin.engine") != 0) return kResultOk;
        int64 engine = 0;
        CHECK(message->getAttributes()->getInt("engine", engine) == kResultOk);
        (engine ? engines : nulls).fetch_add(1);
        if (engine) {
            last.store(reinterpret_cast<void*>(static_cast<intptr_t>(engine)));
            if (onEngine) {
                auto hook = onEngine;  // a copy: the hook may reset onEngine
                inside.store(true);
                hook(reinterpret_cast<void*>(static_cast<intptr_t>(engine)));
                inside.store(false);
            }
        }
        if (!engine && onNull) {
            auto hook = onNull;  // a copy: the hook may reset onNull
            hook();
        }
        if (engine && deactivateOnNotice) {
            // A host that hands the deactivation to another thread and waits for it.
            deactivateOnNotice = false;
            std::thread worker([&] {
                CHECK(component->setActive(false) == kResultOk);
                workerDone.store(true);
            });
            worker.join();
        }
        return kResultOk;
    }
};

// Runs the main run loop (where the shell's change timer ticks) for `seconds`.
static void runMainLoop(double seconds) { CFRunLoopRunInMode(kCFRunLoopDefaultMode, seconds, false); }

static int notices(const char* path, bool bridge) {
    IPtr<HostApplication> app = owned(new HostApplication);
    Instance in = open(path, app);
    Peer peer;
    peer.component = in.component;
    peer.deactivateOnNotice = bridge;
    IConnectionPoint* point = nullptr;
    CHECK(in.component->queryInterface(IConnectionPoint::iid, reinterpret_cast<void**>(&point)) == kResultOk && point);
    CHECK(point->connect(&peer) == kResultOk);
    if (bridge) {
        // Activated off the main thread: the main thread's poll sends the engine notice, and the
        // host deactivates on a worker from inside that notice and waits for it.
        std::thread worker([&] { CHECK(in.component->setActive(true) == kResultOk); });
        worker.join();
        std::atomic<bool> done{false};
        std::thread dog = watchdog(done, 3.0, "the main poll's notice and the worker's deactivation");
        runMainLoop(0.5);
        done.store(true);
        dog.join();
        std::printf("VST3 lifecycle proof (bridge): engine notices %d; the deactivation on the worker %s\n", peer.engines.load(), peer.workerDone.load() ? "completed" : "did not run");
        CHECK(peer.engines.load() >= 1 && peer.workerDone.load());
    } else {
        CHECK(in.component->setActive(true) == kResultOk);
        CHECK(peer.engines.load() == 1);
        std::thread worker([&] { CHECK(in.component->setActive(false) == kResultOk); });
        worker.join();
        runMainLoop(0.5);
        std::printf("VST3 lifecycle proof (notice): after a deactivation off the main thread: engine notices %d, notices of no engine %d\n", peer.engines.load(), peer.nulls.load());
        CHECK(peer.nulls.load() == 1);
    }
    CHECK(point->disconnect(&peer) == kResultOk);
    point->release();
    close(in);
    return 0;
}

// A host application whose message allocation fails while `refuse` counts down.
struct RefusingHost final : IHostApplication {
    IPtr<HostApplication> inner = owned(new HostApplication);
    std::atomic<int> refuse{0};
    uint32 PLUGIN_API addRef() override { return 1; }
    uint32 PLUGIN_API release() override { return 1; }
    tresult PLUGIN_API queryInterface(const TUID iid, void** out) override {
        if (FUID::fromTUID(iid) == IHostApplication::iid || FUID::fromTUID(iid) == FUnknown::iid) {
            *out = static_cast<IHostApplication*>(this);
            return kResultOk;
        }
        return inner->queryInterface(iid, out);
    }
    tresult PLUGIN_API getName(String128 name) override { return inner->getName(name); }
    tresult PLUGIN_API createInstance(TUID cid, TUID iid, void** out) override {
        if (FUID::fromTUID(cid) == IMessage::iid && refuse.load() > 0) {
            refuse.fetch_sub(1);
            *out = nullptr;
            return kResultFalse;
        }
        return inner->createInstance(cid, iid, out);
    }
};

static IConnectionPoint* connectPeer(Instance& in, Peer& peer) {
    IConnectionPoint* point = nullptr;
    CHECK(in.component->queryInterface(IConnectionPoint::iid, reinterpret_cast<void**>(&point)) == kResultOk && point);
    CHECK(point->connect(&peer) == kResultOk);
    return point;
}

// A notice that could not be sent is sent later (the independent review's section 13): the host
// refuses the message for the notice of a deactivation on the main thread once. Nothing while the
// host runs no main loop; once it runs one, a tick sends the notice.
static int retry(const char* path) {
    RefusingHost host;
    Instance in = open(path, &host);
    Peer peer;
    IConnectionPoint* point = connectPeer(in, peer);
    CHECK(in.component->setActive(true) == kResultOk);
    CHECK(peer.engines.load() == 1);
    host.refuse.store(1);
    CHECK(in.component->setActive(false) == kResultOk);
    const int refused = 1 - host.refuse.load(), before = peer.nulls.load();
    runMainLoop(0.5);
    std::printf("VST3 lifecycle proof (retry): the notice of no engine refused %d time(s); received %d time(s) before the main loop ran, %d after\n", refused, before, peer.nulls.load());
    CHECK(refused == 1 && before == 0 && peer.nulls.load() == 1);
    CHECK(point->disconnect(&peer) == kResultOk);
    point->release();
    close(in);
    return 0;
}

// The engine a notice names lives while the notice is out and until a later notice replaced it
// (the independent review's section 13): the notice of the first engine is held while a worker
// switches the instance off and on five times, so five engines retire, more than the four the
// shell keeps. Then the main loop runs: the last notice names a live engine, and the first engine
// is gone. Over the latency stub, which tells which engines are alive.
static int pin(const char* path) {
    IPtr<HostApplication> app = owned(new HostApplication);
    Instance in = open(path, app);
    auto alive = reinterpret_cast<int (*)(const void*)>(CFBundleGetFunctionPointerForName(in.bundle, CFSTR("op_stub_engine_alive")));
    CHECK(alive);
    Peer peer;
    IConnectionPoint* point = connectPeer(in, peer);
    void* first = nullptr;
    int deadOnArrival = 0, firstAliveAfterSwaps = -1;
    peer.onEngine = [&](void* engine) {
        if (!alive(engine)) ++deadOnArrival;
        if (first) return;
        first = engine;
        std::thread worker([&] {
            for (int i = 0; i < 5; ++i) {
                CHECK(in.component->setActive(false) == kResultOk);
                CHECK(in.component->setActive(true) == kResultOk);
            }
        });
        worker.join();
        firstAliveAfterSwaps = alive(engine);
    };
    CHECK(in.component->setActive(true) == kResultOk);
    runMainLoop(0.5);
    void* latest = peer.last.load();
    std::printf("VST3 lifecycle proof (pin): the first engine %s at the end of its notice; %d notice(s) named a dead engine; the latest notice names %s engine; the first one %s\n",
                firstAliveAfterSwaps == 1 ? "alive" : "destroyed", deadOnArrival, latest != first && alive(latest) ? "a newer, live" : "a stale", alive(first) ? "still alive" : "freed");
    CHECK(firstAliveAfterSwaps == 1 && deadOnArrival == 0 && latest != first && alive(latest) && !alive(first));

    // Inside a notice the host deactivates on the main thread (a host that acts on the notice
    // there): that deactivation's own notice waits for the next tick, so the engine of the notice
    // that is out lives until it returns, and goes after the next notice.
    peer.onEngine = nullptr;
    CHECK(in.component->setActive(false) == kResultOk);
    const int nullsBefore = peer.nulls.load();
    void* outer = nullptr;
    int outerAlive = -1;
    peer.onEngine = [&](void* engine) {
        peer.onEngine = nullptr;
        outer = engine;
        CHECK(in.component->setActive(false) == kResultOk);
        outerAlive = alive(engine);
    };
    CHECK(in.component->setActive(true) == kResultOk);
    const int nullsInside = peer.nulls.load() - nullsBefore;
    runMainLoop(0.3);
    std::printf("VST3 lifecycle proof (pin, nested): after a deactivation inside its notice the engine %s; notices of no engine inside it %d, after the main loop ran %d; the engine then %s\n",
                outerAlive == 1 ? "alive" : "destroyed", nullsInside, peer.nulls.load() - nullsBefore, alive(outer) ? "still alive" : "freed");
    CHECK(outerAlive == 1 && nullsInside == 0 && peer.nulls.load() - nullsBefore == 1 && !alive(outer));
    CHECK(point->disconnect(&peer) == kResultOk);
    point->release();
    close(in);
    return 0;
}

// A host that drops its last references to the processor from inside the processor's notice (the
// independent review's section 13): the processor outlives the notice, then goes once, on the
// main thread (it lets the peer go then). First the notice of an activation on the main thread,
// inside setActive; then the notice a tick of the main loop sends after an activation elsewhere.
static int last(const char* path) {
    const std::thread::id mainThread = std::this_thread::get_id();
    for (const bool tick : {false, true}) {
        IPtr<HostApplication> app = owned(new HostApplication);
        Instance in = open(path, app);
        Peer peer;
        IConnectionPoint* point = connectPeer(in, peer);
        point->release();  // the host keeps its component and processor references only
        bool releasedInside = false;
        peer.onEngine = [&](void*) {
            peer.onEngine = nullptr;
            in.processor->release();
            in.component->release();
            releasedInside = true;
        };
        if (tick) {
            std::thread worker([&] { CHECK(in.component->setActive(true) == kResultOk); });
            worker.join();
            runMainLoop(0.5);
        } else {
            CHECK(in.component->setActive(true) == kResultOk);
        }
        std::printf("VST3 lifecycle proof (last, notice %s): the host's references went inside the notice: %s; the processor let its peer go %d time(s), %s the notice, on the %s thread\n",
                    tick ? "from a tick" : "inside setActive", releasedInside ? "yes" : "no", peer.letGo.load(), peer.letGoInside.load() ? "inside" : "after",
                    peer.letGoOn == mainThread ? "main" : "another");
        CHECK(releasedInside && peer.letGo.load() == 1 && !peer.letGoInside.load() && peer.letGoOn == mainThread && peer.refs.load() == 0);
        in.factory->release();
    }
    return 0;
}

// A host's stream whose first write waits until `proceed`: a getState on another thread then holds
// the lifecycle lock for as long as the test wants.
struct HeldStream final : IBStream {
    std::atomic<bool> entered{false}, proceed{false};
    uint32 PLUGIN_API addRef() override { return 1; }
    uint32 PLUGIN_API release() override { return 1; }
    tresult PLUGIN_API queryInterface(const TUID iid, void** out) override {
        if (FUID::fromTUID(iid) == IBStream::iid || FUID::fromTUID(iid) == FUnknown::iid) {
            *out = static_cast<IBStream*>(this);
            return kResultOk;
        }
        *out = nullptr;
        return kNoInterface;
    }
    tresult PLUGIN_API read(void*, int32, int32* got) override {
        if (got) *got = 0;
        return kResultOk;
    }
    tresult PLUGIN_API write(void*, int32 bytes, int32* written) override {
        if (!entered.exchange(true))
            while (!proceed.load()) std::this_thread::yield();
        if (written) *written = bytes;
        return kResultOk;
    }
    tresult PLUGIN_API seek(int64, int32, int64* at) override {
        if (at) *at = 0;
        return kResultOk;
    }
    tresult PLUGIN_API tell(int64* at) override {
        if (at) *at = 0;
        return kResultOk;
    }
};

// Engines a flush could not bury are destroyed by the next tick of the main loop (the independent
// review's round 4, B-2, staged as its probe does): inside a notice a worker enters getState and
// holds the lifecycle lock in the host's stream, so the flush after the notice cannot take it.
// Once after a deactivation (the poll then ends), once while active (an engine replaced); the
// latency stub tells which engines are alive.
static int strand(const char* path) {
    IPtr<HostApplication> app = owned(new HostApplication);
    Instance in = open(path, app);
    auto alive = reinterpret_cast<int (*)(const void*)>(CFBundleGetFunctionPointerForName(in.bundle, CFSTR("op_stub_engine_alive")));
    CHECK(alive);
    Peer peer;
    IConnectionPoint* point = connectPeer(in, peer);
    void* first = nullptr;
    HeldStream held;
    std::thread reader;
    peer.onEngine = [&](void* engine) {
        if (!first) first = engine;
    };
    peer.onNull = [&] {
        peer.onNull = nullptr;
        reader = std::thread([&] { CHECK(in.component->getState(&held) == kResultOk); });
        while (!held.entered.load()) std::this_thread::yield();
    };
    CHECK(in.component->setActive(true) == kResultOk);
    CHECK(first && alive(first));
    CHECK(in.component->setActive(false) == kResultOk);
    held.proceed.store(true);
    reader.join();
    runMainLoop(0.3);
    const int retiredLeft = alive(first);
    void* second = nullptr;
    void* third = nullptr;
    HeldStream held2;
    std::thread reader2;
    peer.onEngine = [&](void* engine) {
        if (!second) {
            second = engine;
        } else if (!third) {
            third = engine;
            reader2 = std::thread([&] { CHECK(in.component->getState(&held2) == kResultOk); });
            while (!held2.entered.load()) std::this_thread::yield();
        }
    };
    CHECK(in.component->setActive(true) == kResultOk);
    CHECK(in.component->setActive(true) == kResultOk);  // a new engine replaces the second
    held2.proceed.store(true);
    reader2.join();
    runMainLoop(0.3);
    const int replacedLeft = alive(second);
    std::printf("VST3 lifecycle proof (strand): after a flush that could not take the lock and 0.3 s of ticks: the engine retired by a deactivation %s, the one replaced while active %s\n",
                retiredLeft ? "still alive" : "destroyed", replacedLeft ? "still alive" : "destroyed");
    CHECK(!retiredLeft && !replacedLeft && third && alive(third));
    peer.onEngine = nullptr;
    CHECK(in.component->setActive(false) == kResultOk);
    CHECK(point->disconnect(&peer) == kResultOk);
    point->release();
    close(in);
    return 0;
}

static int latency(const char* path) {
    Instance in = open(path);
    CHECK(in.component->setActive(true) == kResultOk);
    CHECK(in.processor->setProcessing(true) == kResultOk);
    const uint32 active = in.processor->getLatencySamples();
    CHECK(active > 0);
    std::atomic<bool> entered{false}, release{false}, started{false};
    uint32 during = 0;
    Probe probe;
    probe.inside = [&] {
        entered.store(true);
        while (!release.load()) std::this_thread::yield();
        during = in.processor->getLatencySamples();
    };
    std::thread audio([&] { CHECK(block(in.processor, &probe) == kResultOk); });
    while (!entered.load()) std::this_thread::yield();
    std::thread other([&] {
        started.store(true);
        CHECK(in.component->setActive(false) == kResultOk);
    });
    while (!started.load()) std::this_thread::yield();
    std::this_thread::sleep_for(std::chrono::milliseconds(200));  // the withdrawal waits on the held block
    release.store(true);
    audio.join();
    other.join();
    std::printf("VST3 lifecycle proof (latency): latency %u when active, %u asked from the held block while its engine was withdrawn\n", active, during);
    CHECK(during == active);
    CHECK(in.processor->setProcessing(false) == kResultOk);
    close(in);
    return 0;
}

int main(int argc, char** argv) {
    CHECK(argc == 2 || argc == 3);
    const char* mode = argc == 3 && !std::isdigit(static_cast<unsigned char>(argv[2][0])) ? argv[2] : "toggle";
    if (std::strcmp(mode, "strand") == 0) return strand(argv[1]);
    if (std::strcmp(mode, "retry") == 0) return retry(argv[1]);
    if (std::strcmp(mode, "pin") == 0) return pin(argv[1]);
    if (std::strcmp(mode, "last") == 0) return last(argv[1]);
    if (std::strcmp(mode, "bridge") == 0 || std::strcmp(mode, "notice") == 0) return notices(argv[1], std::strcmp(mode, "bridge") == 0);
    if (std::strcmp(mode, "latency") == 0) return latency(argv[1]);
    Instance in = open(argv[1]);
    CHECK(in.component->setActive(true) == kResultOk);
    CHECK(in.processor->setProcessing(true) == kResultOk);

    if (std::strcmp(mode, "reenter") == 0) {
        std::atomic<bool> done{false};
        tresult inner = kResultOk;
        double took = 0.0;
        Probe probe;
        probe.inside = [&] {
            const auto t0 = Clock::now();
            inner = in.component->setActive(false);
            took = std::chrono::duration<double>(Clock::now() - t0).count();
            done.store(true);
        };
        std::thread dog = watchdog(done, 3.0, "setActive(false) from inside a block");
        const tresult outer = block(in.processor, &probe);
        dog.join();
        std::printf("VST3 lifecycle proof (reenter): setActive(false) from inside a block returned %d after %.4f s; the block returned %d\n", int(inner), took, int(outer));
        CHECK(inner == kResultFalse && took < 0.5 && outer == kResultOk);
        CHECK(block(in.processor) == kResultOk);  // still active: the refused call changed nothing
    } else if (std::strcmp(mode, "hold") == 0) {
        std::atomic<bool> entered{false}, release{false}, returned{false};
        Probe probe;
        probe.inside = [&] {
            entered.store(true);
            while (!release.load()) std::this_thread::yield();
        };
        tresult held = kResultFalse;
        std::thread audio([&] { held = block(in.processor, &probe); });
        while (!entered.load()) std::this_thread::yield();
        tresult off = kResultFalse;
        std::thread other([&] {
            off = in.component->setActive(false);
            returned.store(true);
        });
        std::this_thread::sleep_for(std::chrono::milliseconds(200));
        const bool waited = !returned.load();
        const auto t0 = Clock::now();
        release.store(true);
        audio.join();
        std::atomic<bool> done{false};
        std::thread dog = watchdog(done, 3.0, "setActive(false) after its block ended");
        other.join();
        done.store(true);
        dog.join();
        const double after = std::chrono::duration<double>(Clock::now() - t0).count();
        std::printf("VST3 lifecycle proof (hold): deactivation waited for the held block: %s; returned %d, %.4f s after the block ended; the block returned %d\n", waited ? "yes" : "no", int(off), after, int(held));
        CHECK(waited && off == kResultOk && held == kResultOk);
        CHECK(block(in.processor) == kResultFalse);  // inactive now: no engine
        CHECK(in.component->setActive(true) == kResultOk);
    } else if (std::strcmp(mode, "flush") == 0) {
        CHECK(in.processor->setProcessing(false) == kResultOk);
        CHECK(in.component->setActive(false) == kResultOk);
        const double before = saved(in.component, in.param, in.param);
        const double wanted = before > 0.5 ? 0.125 : 0.875;
        ParameterChanges changes;
        point(changes, in.param, wanted);
        const tresult flushed = block(in.processor, &changes, kRealtime, 0);
        CHECK(in.component->setActive(true) == kResultOk);
        CHECK(in.processor->setProcessing(true) == kResultOk);
        CHECK(block(in.processor) == kResultOk);
        const double after = saved(in.component, in.param, in.param);
        std::printf("VST3 lifecycle proof (flush): a flush while inactive returned %d; the parameter was %.4f, is %.4f after activation (sent %.4f)\n", int(flushed), before, after, wanted);
        CHECK(flushed == kResultOk && std::fabs(after - wanted) < 1e-6);
    } else if (std::strcmp(mode, "offline") == 0) {
        std::atomic<bool> entered{false}, release{false};
        Probe probe;
        probe.inside = [&] {
            entered.store(true);
            while (!release.load()) std::this_thread::yield();
        };
        tresult held = kResultFalse;
        std::thread audio([&] { held = block(in.processor, &probe, kOffline); });
        while (!entered.load()) std::this_thread::yield();
        tresult on = kResultFalse;
        std::thread other([&] { on = in.component->setActive(true); });
        std::this_thread::sleep_for(std::chrono::milliseconds(100));
        release.store(true);
        audio.join();
        other.join();
        std::printf("VST3 lifecycle proof (offline): an offline block held while another thread activated: block %d, activation %d\n", int(held), int(on));
        CHECK(held == kResultOk && on == kResultOk);
        CHECK(block(in.processor) == kResultOk);
    } else {
        const int rounds = argc == 3 ? std::atoi(argv[2]) : 200;
        CHECK(rounds > 0);
        // A value the instance must keep through every swap.
        const double wanted = saved(in.component, in.param, in.param) > 0.5 ? 0.25 : 0.75;
        ParameterChanges changes;
        point(changes, in.param, wanted);
        CHECK(block(in.processor, &changes) == kResultOk);
        std::atomic<bool> stop{false};
        std::atomic<long> blocks{0}, ran{0}, failed{0};
        std::thread audio([&] {
            while (!stop.load()) {
                if (block(in.processor) == kResultOk) ran.fetch_add(1);
                blocks.fetch_add(1);
            }
        });
        std::atomic<int> ready{0};
        auto flip = [&] {
            ready.fetch_add(1);
            while (ready.load() < 2) std::this_thread::yield();
            for (int i = 0; i < rounds; ++i) {
                if (in.component->setActive(false) != kResultOk) failed.fetch_add(1);
                if (in.component->setActive(true) != kResultOk) failed.fetch_add(1);
            }
        };
        std::thread a(flip), b(flip);
        a.join();
        b.join();
        stop.store(true);
        audio.join();
        CHECK(failed.load() == 0);
        CHECK(block(in.processor) == kResultOk);
        const double kept = saved(in.component, in.param, in.param);
        std::printf("VST3 lifecycle proof: %d rounds of setActive(false) and setActive(true) on two threads at once, every call ok; "
                    "%ld blocks on a third (%ld with an engine); the parameter set before is %.4f after (sent %.4f)\n",
                    rounds, blocks.load(), ran.load(), kept, wanted);
        CHECK(std::fabs(kept - wanted) < 1e-6);
    }
    CHECK(in.processor->setProcessing(false) == kResultOk);
    CHECK(in.component->setActive(false) == kResultOk);
    close(in);
    return 0;
}
