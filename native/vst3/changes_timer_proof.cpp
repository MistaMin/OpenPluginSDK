// SPDX-License-Identifier: MIT
// Proves the rules of the VST3 shell's change timer (changes_timer.h) with stand-ins, so it runs
// wherever the shell builds (macOS, Windows, Linux) and loads no plugin:
//   VST3TimerProof timer          a tick between the last release and the destructor's removal
//                                 takes no reference from zero (a counting fixture)
//   VST3TimerProof timerthreads   the platform timer is made and stopped on the main thread only,
//                                 whatever thread activates, deactivates or terminates
//   VST3TimerProof teardown       after the standard teardown, and after the module's exit, no
//                                 platform timer is left armed to fire into an unloaded module
// Run from the native build: ctest -R vst3_lifecycle_timer --output-on-failure
#include "changes_timer.h"
#include <algorithm>
#include <atomic>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <mutex>
#include <thread>
#include <utility>
#include <vector>
using namespace Steinberg;

#define CHECK(cond) do { if (!(cond)) { std::fprintf(stderr, "VST3 timer proof failed line %d: %s\n", __LINE__, #cond); std::exit(1); } } while (0)

// A processor as the change timer sees it, counting its references. Its "destructor" (the count
// reaching zero) is counted, and so is a reference taken while the count was zero.
struct Counted {
    std::atomic<int32> refs{1};
    int destroyed = 0, polls = 0, fromZero = 0;
    uint32 PLUGIN_API addRef() {
        if (refs.fetch_add(1) == 0) ++fromZero;
        return static_cast<uint32>(refs.load());
    }
    uint32 PLUGIN_API release() {
        const int32 left = refs.fetch_sub(1) - 1;
        if (left == 0) ++destroyed;
        return static_cast<uint32>(left);
    }
    bool tryRetain() {
        int32 n = refs.load();
        while (n > 0)
            if (refs.compare_exchange_weak(n, n + 1)) return true;
        return false;
    }
    void pollChanges() { ++polls; }
};

// The registration in the change timer is no reference. Staged as the independent review's
// section 13 describes it: the last reference goes, and before the destructor removes the
// registration (in the shell it waits for the lifecycle lock meanwhile) a tick selects it. The
// tick must leave it alone: a reference counted up from zero is given back after the poll and
// destroys the processor a second time.
static int timerRace() {
    openplugin_vst3::ChangesTimer<Counted> timer;
    Counted counted;
    timer.add(&counted);
    timer.onTimer(nullptr);
    CHECK(counted.polls == 1 && counted.refs.load() == 1 && counted.destroyed == 0);
    counted.release();       // the last reference: the destructor is on its way
    timer.onTimer(nullptr);  // a tick before it removes the registration
    timer.remove(&counted);  // the destructor removes it
    std::printf("VST3 lifecycle proof (timer): a tick after the last release polled %d time(s), took %d reference(s) from zero; destroyed %d time(s)\n",
                counted.polls - 1, counted.fromZero, counted.destroyed);
    CHECK(counted.fromZero == 0 && counted.polls == 1 && counted.destroyed == 1);
    return 0;
}

// A stand-in for the VST3 SDK's platform timer: it records the threads it is made and stopped on.
// It also keeps the timers that are armed, and fires them as a run loop would.
struct CountingPlatform {
    struct Handle {
        ITimerCallback* callback;
    };
    static std::mutex lock;
    static std::vector<std::pair<bool, std::thread::id>> events;  // (made, thread)
    static std::vector<Handle*> armed;
    static Handle* create(ITimerCallback* callback, uint32) {
        std::lock_guard<std::mutex> hold(lock);
        events.emplace_back(true, std::this_thread::get_id());
        armed.push_back(new Handle{callback});
        return armed.back();
    }
    static void destroy(Handle* timer) {
        {
            std::lock_guard<std::mutex> hold(lock);
            events.emplace_back(false, std::this_thread::get_id());
            armed.erase(std::remove(armed.begin(), armed.end(), timer), armed.end());
        }
        delete timer;
    }
    static int armedCount() {
        std::lock_guard<std::mutex> hold(lock);
        return static_cast<int>(armed.size());
    }
    // Every armed timer fires once; how many did.
    static int fire() {
        std::vector<Handle*> now;
        {
            std::lock_guard<std::mutex> hold(lock);
            now = armed;
        }
        for (Handle* timer : now) timer->callback->onTimer(nullptr);
        return static_cast<int>(now.size());
    }
};
std::mutex CountingPlatform::lock;
std::vector<std::pair<bool, std::thread::id>> CountingPlatform::events;
std::vector<CountingPlatform::Handle*> CountingPlatform::armed;

// The platform timer is made and stopped on the main thread only (the independent review's round
// 4, B-1): the VST3 SDK's timers are not thread-safe (on Windows one made on a thread without a
// message loop never fires; stopping it from another thread changes the SDK's unlocked list of
// timers), while REAPER activates and deactivates on its audio thread. With a counting stand-in:
// initialize on the main thread; activation, deactivation and terminate on another thread; the
// main thread's ticks; then an initialize and a terminate on the main thread.
static int timerThreads() {
    using Timer = openplugin_vst3::ChangesTimer<Counted, CountingPlatform>;
    const std::thread::id mainThread = std::this_thread::get_id();
    Timer timer;
    Counted polled;
    timer.attach();
    std::thread([&] { timer.add(&polled); }).join();
    timer.onTimer(nullptr);
    std::thread([&] {
        timer.remove(&polled);
        timer.detach();
    }).join();
    timer.onTimer(nullptr);
    timer.attach();
    timer.detach();
    int made = 0, stopped = 0, elsewhere = 0;
    for (const auto& [isMade, thread] : CountingPlatform::events) {
        (isMade ? made : stopped) += 1;
        if (thread != mainThread) ++elsewhere;
    }
    std::printf("VST3 lifecycle proof (timerthreads): the platform timer was made %d time(s) and stopped %d time(s), %d of these off the main thread; polled %d time(s)\n",
                made, stopped, elsewhere, polled.polls);
    CHECK(made == 2 && stopped == 2 && elsewhere == 0 && polled.polls == 1);
    return 0;
}

// No platform timer is left armed after the standard teardown, so none fires into a module the
// host unloads next (round 4's confirmation of the timer fix). Initialize, activate, deactivate,
// terminate and release on the main thread, the processor's calls in either order: terminate while
// the processor is still registered (it stays registered after a deactivation until the controller
// was told) and the destructor removing the registration afterwards, or the registration removed
// first. Then the last detach on another thread, which leaves the timer to its next tick, and the
// module's exit on the main thread before any tick.
static int teardown() {
    using Timer = openplugin_vst3::ChangesTimer<Counted, CountingPlatform>;
    int armedAfter[2] = {}, firedAfter = 0, armedBeforeExit = 0, armedAfterExit = 0;
    for (const bool registeredAtTerminate : {true, false}) {
        Timer timer;
        Counted polled;
        timer.attach();       // initialize
        timer.add(&polled);   // activate
        timer.add(&polled);   // deactivate: registered until the controller was told
        if (registeredAtTerminate) {
            timer.detach();         // terminate
            timer.remove(&polled);  // release: the destructor
        } else {
            timer.remove(&polled);  // terminate: polling stops first
            timer.detach();
        }
        armedAfter[registeredAtTerminate ? 0 : 1] = CountingPlatform::armedCount();
        firedAfter += CountingPlatform::fire();
        timer.shutdown();
    }
    {
        Timer timer;
        Counted polled;
        timer.attach();
        std::thread([&] {
            timer.add(&polled);
            timer.remove(&polled);
            timer.detach();
        }).join();
        armedBeforeExit = CountingPlatform::armedCount();
        timer.shutdown();  // the module's exit, on the main thread
        armedAfterExit = CountingPlatform::armedCount();
        firedAfter += CountingPlatform::fire();
    }
    std::printf("VST3 lifecycle proof (teardown): timers armed after terminate and release: %d (terminate while registered), %d (registration removed first); "
                "after the last detach off the main thread: %d, after the module's exit: %d; ticks into a torn-down timer: %d\n",
                armedAfter[0], armedAfter[1], armedBeforeExit, armedAfterExit, firedAfter);
    CHECK(armedAfter[0] == 0 && armedAfter[1] == 0 && armedAfterExit == 0 && firedAfter == 0);
    return 0;
}

int main(int argc, char** argv) {
    CHECK(argc == 2);
    if (std::strcmp(argv[1], "timer") == 0) return timerRace();
    if (std::strcmp(argv[1], "timerthreads") == 0) return timerThreads();
    if (std::strcmp(argv[1], "teardown") == 0) return teardown();
    std::fprintf(stderr, "VST3 timer proof: unknown mode %s\n", argv[1]);
    return 1;
}
