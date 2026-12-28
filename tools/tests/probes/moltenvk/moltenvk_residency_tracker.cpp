#include "MVKResidencyTracker.h"

#include <algorithm>
#include <chrono>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <vector>

using Tracker = MVKResidencyTracker<void*>;

static void fail(const char* message) {
    std::fprintf(stderr, "FAIL: %s\n", message);
    std::exit(1);
}

static void expect(bool condition, const char* message) {
    if (!condition) { fail(message); }
}

static void* token(uintptr_t value) {
    return reinterpret_cast<void*>(value);
}

static void expectOnly(const std::vector<void*>& values, void* expected, const char* message) {
    expect(values.size() == 1 && values[0] == expected, message);
}

// Cost of freeing one allocation while `live` others stay resident.
static double freeCost(uintptr_t live) {
    Tracker tracker;
    for (uintptr_t i = 1; i <= live; i++) { tracker.makeResident(token(i << 8), token(i << 8)); }
    double best = 1e30;
    for (int round = 0; round < 5; round++) {
        auto start = std::chrono::steady_clock::now();
        for (int i = 0; i < 200; i++) {
            tracker.makeResident(token(1), token(1));
            tracker.removeResidency(token(1));
            expectOnly(tracker.takeSafeRetirements(), token(1), "only the freed allocation retires");
        }
        best = std::min(best, std::chrono::duration<double>(std::chrono::steady_clock::now() - start).count());
    }
    return best;
}

int main() {
    void* a = token(0x1000);
    void* b = token(0x2000);

    {
        Tracker tracker;
        expect(tracker.makeResident(a, a) == Tracker::MakeResult::FirstOwner,
               "one-owner first add");
        const auto* state = tracker.find(a);
        expect(state && state->logicalOwnerRefs == 1 && !state->pending,
               "one-owner state");
        expect(tracker.removeResidency(a) == Tracker::RemoveResult::BecamePending,
               "one-owner final remove");
        expectOnly(tracker.takeSafeRetirements(), a,
                   "final remove without in-flight work retires immediately");
    }

    {
        Tracker tracker;
        expect(tracker.makeResident(a, a) == Tracker::MakeResult::FirstOwner,
               "shared allocation first owner");
        expect(tracker.makeResident(a, a) == Tracker::MakeResult::AdditionalOwner,
               "shared allocation second owner");
        const auto* state = tracker.find(a);
        expect(state && state->logicalOwnerRefs == 2 && !state->pending,
               "shared allocation refcount is two");
        expect(tracker.removeResidency(a) == Tracker::RemoveResult::StillOwned,
               "remove one shared owner");
        state = tracker.find(a);
        expect(state && state->logicalOwnerRefs == 1 && !state->pending,
               "one shared owner remains");
        expect(tracker.takeSafeRetirements().empty(),
               "shared allocation stays resident while owned");
        expect(tracker.removeResidency(a) == Tracker::RemoveResult::BecamePending,
               "final shared owner removal");
        expectOnly(tracker.takeSafeRetirements(), a,
                   "shared allocation retires after final owner");
    }

    {
        Tracker tracker;
        tracker.makeResident(a, a);
        const uint64_t serial = tracker.registerCommandBuffer();
        expect(tracker.removeResidency(a) == Tracker::RemoveResult::BecamePending,
               "in-flight final removal becomes pending");
        const auto* state = tracker.find(a);
        expect(state && state->pending && state->cutoffSerial == serial,
               "pending cutoff captures last issued serial");
        expect(tracker.takeSafeRetirements().empty(),
               "allocation cannot retire while cutoff command is outstanding");
        tracker.commandBufferCompleted(serial);
        expectOnly(tracker.takeSafeRetirements(), a,
                   "allocation retires when cutoff command completes");
    }

    {
        Tracker tracker;
        tracker.makeResident(a, a);
        const uint64_t first = tracker.registerCommandBuffer();
        const uint64_t second = tracker.registerCommandBuffer();
        tracker.removeResidency(a);
        tracker.commandBufferCompleted(second);
        expect(tracker.takeSafeRetirements().empty(),
               "out-of-order later completion cannot advance retirement past older work");
        tracker.commandBufferCompleted(first);
        expectOnly(tracker.takeSafeRetirements(), a,
                   "out-of-order multi-queue completion retires after oldest serial");
    }

    {
        Tracker tracker;
        tracker.makeResident(a, a);
        const uint64_t serial = tracker.registerCommandBuffer();
        tracker.removeResidency(a);
        expect(tracker.makeResident(a, a) == Tracker::MakeResult::Reactivated,
               "pending allocation reactivates without physical add");
        const auto* state = tracker.find(a);
        expect(state && state->logicalOwnerRefs == 1 && !state->pending && state->cutoffSerial == 0,
               "reactivation cancels pending retirement");
        tracker.commandBufferCompleted(serial);
        expect(tracker.takeSafeRetirements().empty(),
               "reactivated allocation stays continuously resident");
        tracker.removeResidency(a);
        expectOnly(tracker.takeSafeRetirements(), a,
                   "reactivated allocation later retires normally");
    }

    {
        Tracker tracker;
        tracker.makeResident(a, a);
        tracker.makeResident(b, b);
        const uint64_t first = tracker.registerCommandBuffer();
        tracker.removeResidency(a);
        const uint64_t second = tracker.registerCommandBuffer();
        tracker.removeResidency(b);

        tracker.commandBufferCompleted(first);
        expectOnly(tracker.takeSafeRetirements(), a,
                   "different cutoffs retire independently");
        expect(tracker.find(b) != nullptr && tracker.find(b)->pending,
               "later-cutoff allocation remains pending");

        tracker.commandBufferCompleted(second);
        expectOnly(tracker.takeSafeRetirements(), b,
                   "later-cutoff allocation retires after its cutoff");
    }

    {
        Tracker tracker;
        tracker.makeResident(a, a);
        const uint64_t first = tracker.registerCommandBuffer();
        tracker.removeResidency(a);
        tracker.makeResident(a, a);
        const uint64_t second = tracker.registerCommandBuffer();
        tracker.removeResidency(a);
        tracker.commandBufferCompleted(first);
        expect(tracker.takeSafeRetirements().empty(),
               "a reactivated allocation waits for its last cutoff");
        tracker.commandBufferCompleted(second);
        expectOnly(tracker.takeSafeRetirements(), a,
                   "a reactivated allocation retires once");
        expect(tracker.takeSafeRetirements().empty() && !tracker.allocationCount(),
               "nothing is left after it retires");
    }

    expect(freeCost(50000) < 20 * freeCost(50),
           "freeing an allocation costs the same however many are resident");

    std::puts("PASS: MoltenVK residency tracker ownership/serial state machine");
    return 0;
}
