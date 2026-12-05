// SPDX-License-Identifier: MIT
// The VST3 shell's change timer (OpenPluginVST3.cpp), in a header of its own so that a proof can
// drive it with stand-ins (native/vst3/changes_timer_proof.cpp, on macOS, Windows and Linux).
#pragma once
#include "base/source/timer.h"
#include "pluginterfaces/base/smartpointer.h"
#include <algorithm>
#include <mutex>
#include <thread>
#include <vector>

namespace openplugin_vst3 {

// How often a processor asks its engine what changed (op_shell_take_changes).
constexpr Steinberg::uint32 kChangesPollMs = 30;

// The platform timer the shared timer runs on: the VST3 SDK's. The lifecycle proof puts a stand-in
// in its place that records the threads it is made and stopped on.
struct SdkTimer {
    using Handle = Steinberg::Timer;
    static Handle* create(Steinberg::ITimerCallback* callback, Steinberg::uint32 milliseconds) { return Steinberg::Timer::create(callback, milliseconds); }
    static void destroy(Handle* timer) {
        timer->stop();
        timer->release();
    }
};

// One main-thread timer for every processor in the process. Each tick asks each registered
// processor what changed (`pollChanges`). The lock is never held during a poll: a poll leads to host
// callbacks, in which a host may activate, deactivate or release processors.
//
// The platform timer is made, stopped and released on the main thread only. The SDK's timers are
// not thread-safe (on Windows a timer made on a thread without a message loop never fires, and
// stopping it from another thread changes the SDK's unlocked list of timers; on Linux the host's
// run loop is for the main thread), while a host may activate, deactivate or release a processor
// on any thread (REAPER does on its audio thread). So the timer runs while processors are
// initialized or registered: the first `attach` (initialize, on the main thread by the standard)
// makes it; it stops on the timer's thread once nothing is initialized and nothing registered any
// more, at the last `detach` or `remove` there, else at its own next tick; and the module's exit
// stops it in any case (`shutdown`), so no tick can come into an unloaded module. From any other
// thread `add`, `remove` and `detach` only change the counts and the registrations.
//
// A registration is no reference: the processor's destructor removes it. A tick turns it into a
// reference only while the processor still holds one (`tryRetain`, which never counts up from
// zero). Once the last reference went, the destructor is on its way; it removes the registration
// under this lock, so the memory is still there while the lock is held, and the tick skips it.
// The reference a tick holds is given back when the poll returns or unwinds, so a host that
// releases the processor during the poll destroys it then, on this thread.
template <class Polled, class Platform = SdkTimer> class ChangesTimer final : public Steinberg::ITimerCallback {
public:
    static ChangesTimer& shared() {
        static ChangesTimer* timer = new ChangesTimer;  // never destroyed: no order to get wrong at exit
        return *timer;
    }
    // A processor was initialized (main thread): the timer runs from now on.
    void attach() {
        std::lock_guard<std::mutex> lock(lock_);
        ++users_;
        if (!timer_) {
            timer_ = Platform::create(this, kChangesPollMs);
            owner_ = std::this_thread::get_id();
        }
    }
    // A processor was terminated or destroyed. On the timer's thread the timer stops if nothing is
    // left; from another thread its next tick (or the module's exit) stops it.
    void detach() {
        std::lock_guard<std::mutex> lock(lock_);
        if (users_ > 0) --users_;
        if (std::this_thread::get_id() == owner_) stopIfUnused();
    }
    // The module's exit: the timer stops, whatever is still counted, when this runs on the timer's
    // thread (the host's main thread, by the standard; from another one it cannot be stopped).
    void shutdown() {
        std::lock_guard<std::mutex> lock(lock_);
        if (timer_ && std::this_thread::get_id() == owner_) {
            Platform::destroy(timer_);
            timer_ = nullptr;
        }
    }
    void add(Polled* polled) {
        std::lock_guard<std::mutex> lock(lock_);
        if (std::find(polled_.begin(), polled_.end(), polled) == polled_.end()) polled_.push_back(polled);
    }
    // Never waits for a poll in progress: that poll holds its own reference.
    void remove(Polled* polled) {
        std::lock_guard<std::mutex> lock(lock_);
        polled_.erase(std::remove(polled_.begin(), polled_.end(), polled), polled_.end());
        if (std::this_thread::get_id() == owner_) stopIfUnused();
    }
    void onTimer(Steinberg::Timer*) SMTG_OVERRIDE {
        // By index: a poll may add or remove processors.
        for (size_t i = 0;; ++i) {
            Steinberg::IPtr<Polled> polled;
            {
                std::lock_guard<std::mutex> lock(lock_);
                if (i >= polled_.size()) {
                    stopIfUnused();  // a detach from another thread left it running
                    return;
                }
                if (!polled_[i]->tryRetain()) continue;
                polled = Steinberg::owned(polled_[i]);
            }
            polled->pollChanges();
        }
    }

private:
    // Under the lock, on the timer's thread: nothing initialized and nothing registered any more.
    // From the timer's own tick too: the SDK's timers allow being stopped inside their callback.
    void stopIfUnused() {
        if (users_ == 0 && polled_.empty() && timer_) {
            Platform::destroy(timer_);
            timer_ = nullptr;
        }
    }
    std::mutex lock_;
    std::vector<Polled*> polled_;
    typename Platform::Handle* timer_ = nullptr;
    std::thread::id owner_;  // the thread that made the timer
    size_t users_ = 0;       // processors initialized
};

}  // namespace openplugin_vst3
