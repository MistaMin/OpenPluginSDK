// SPDX-License-Identifier: MIT
// Proves the rules of the VST3 shell's change timer (changes_timer.h) with stand-ins, so it runs
// wherever the shell builds (macOS, Windows, Linux) and loads no plugin:
//   VST3TimerProof timer          a tick between the last release and the destructor's removal
//                                 takes no reference from zero (a counting fixture)
//   VST3TimerProof timerthreads   the platform timer is made and stopped on the main thread only,
//                                 whatever thread activates, deactivates or terminates
// Run from the native build: ctest -R vst3_lifecycle_timer --output-on-failure
#include "changes_timer.h"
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
struct CountingPlatform {
    struct Handle {};
    static std::mutex lock;
    static std::vector<std::pair<bool, std::thread::id>> events;  // (made, thread)
    static Handle* create(ITimerCallback*, uint32) {
        std::lock_guard<std::mutex> hold(lock);
        events.emplace_back(true, std::this_thread::get_id());
        return new Handle;
    }
    static void destroy(Handle* timer) {
        {
            std::lock_guard<std::mutex> hold(lock);
            events.emplace_back(false, std::this_thread::get_id());
        }
        delete timer;
    }
};
std::mutex CountingPlatform::lock;
std::vector<std::pair<bool, std::thread::id>> CountingPlatform::events;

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

int main(int argc, char** argv) {
    CHECK(argc == 2);
    if (std::strcmp(argv[1], "timer") == 0) return timerRace();
    if (std::strcmp(argv[1], "timerthreads") == 0) return timerThreads();
    std::fprintf(stderr, "VST3 timer proof: unknown mode %s\n", argv[1]);
    return 1;
}
