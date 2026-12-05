// SPDX-License-Identifier: MIT
// The VST3 shell's change timer (OpenPluginVST3.cpp), in a header of its own so that the lifecycle
// proof can drive it with a fixture (native/vst3/lifecycle.cpp, mode `timer`).
#pragma once
#include "base/source/timer.h"
#include "pluginterfaces/base/smartpointer.h"
#include <algorithm>
#include <mutex>
#include <vector>

namespace openplugin_vst3 {

// How often a processor asks its engine what changed (op_shell_take_changes).
constexpr Steinberg::uint32 kChangesPollMs = 30;

// One main-thread timer for every processor in the process, running while any of them is
// registered. Each tick asks each processor what changed (`pollChanges`). The lock is never held
// during a poll: a poll leads to host callbacks, in which a host may activate, deactivate or
// release processors.
//
// A registration is no reference: the processor's destructor removes it. A tick turns it into a
// reference only while the processor still holds one (`tryRetain`, which never counts up from
// zero). Once the last reference went, the destructor is on its way; it removes the registration
// under this lock, so the memory is still there while the lock is held, and the tick skips it.
// The reference a tick holds is given back when the poll returns or unwinds, so a host that
// releases the processor during the poll destroys it then, on this thread.
template <class Polled> class ChangesTimer final : public Steinberg::ITimerCallback {
public:
    static ChangesTimer& shared() {
        static ChangesTimer* timer = new ChangesTimer;  // never destroyed: no order to get wrong at exit
        return *timer;
    }
    void add(Polled* polled) {
        std::lock_guard<std::mutex> lock(lock_);
        if (std::find(polled_.begin(), polled_.end(), polled) != polled_.end()) return;
        polled_.push_back(polled);
        if (!timer_) timer_ = Steinberg::Timer::create(this, kChangesPollMs);
    }
    // Never waits for a poll in progress: that poll holds its own reference.
    void remove(Polled* polled) {
        std::lock_guard<std::mutex> lock(lock_);
        polled_.erase(std::remove(polled_.begin(), polled_.end(), polled), polled_.end());
        if (polled_.empty() && timer_) {
            timer_->stop();
            timer_->release();
            timer_ = nullptr;
        }
    }
    void onTimer(Steinberg::Timer*) SMTG_OVERRIDE {
        // By index: a poll may add or remove processors.
        for (size_t i = 0;; ++i) {
            Steinberg::IPtr<Polled> polled;
            {
                std::lock_guard<std::mutex> lock(lock_);
                if (i >= polled_.size()) return;
                if (!polled_[i]->tryRetain()) continue;
                polled = Steinberg::owned(polled_[i]);
            }
            polled->pollChanges();
        }
    }

private:
    std::mutex lock_;
    std::vector<Polled*> polled_;
    Steinberg::Timer* timer_ = nullptr;
};

}  // namespace openplugin_vst3
