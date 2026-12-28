// SPDX-License-Identifier: MIT
// Outskirts step averages, rounded. The spacing and four-table layout are synthetic.
enum class RootCase { Static, Rewrite, Rotate, Resend, Switch, Spread, Count };
constexpr unsigned rootChanges = 643, tableCalls = 3097;
constexpr unsigned rootTables = 4, tableSlots = 64;

struct RootStep {
    bool setRoot;
    unsigned layout, first, count;
    std::array<unsigned, rootTables> slots;
    uint32_t correction;
};

static uint32_t uniformValue(unsigned slot) { return 11 + 37 * slot; }

// Build outside recording time. Each signature change coincides with a
// pipeline switch and reissues all four tables plus the root constant.
static auto rootPlans() {
    std::array<std::vector<RootStep>, unsigned(RootCase::Count)> plans;
    for (unsigned mode = 0; mode < plans.size(); ++mode) {
        RootCase test = RootCase(mode);
        auto& plan = plans[mode];
        std::array<unsigned, rootTables> slots{};
        unsigned tables = 0, signatures = 0, prevGroup = 0, prevEpoch = 0;
        constexpr unsigned extras = tableCalls - rootTables * rootChanges;
        constexpr unsigned spare = mixBinds - rootChanges;
        for (unsigned i = 0; i < mixDraws; ++i) {
            unsigned group = i * mixBinds / mixDraws;
            unsigned epoch = group * rootChanges / mixBinds;
            bool full = !i || epoch != prevEpoch;
            bool repeat = test == RootCase::Switch || test == RootCase::Resend;
            RootStep step{};
            step.setRoot = !i || (full && repeat);
            step.layout = test == RootCase::Switch ? epoch % 2 : 0;
            if (!i) {
                step.count = rootTables;
            } else if (test == RootCase::Spread) {
                // The final two draws share a constant. Leave the last draw alone.
                constexpr unsigned n = tableCalls - rootTables;
                constexpr unsigned span = mixDraws - 2;
                step.count = i <= span && i * n / span != (i - 1) * n / span;
            } else if (test != RootCase::Static && group != prevGroup) {
                const unsigned index = group - epoch;
                if (full) step.count = rootTables;
                else step.count = index * extras / spare != (index - 1) * extras / spare;
            }
            step.first = step.count == 1 ? tables % rootTables : 0;
            for (unsigned j = step.first; j < step.first + step.count; ++j) {
                if (test != RootCase::Rewrite && i) slots[j] = (slots[j] + 1) % tableSlots;
            }
            // Cancel the shader's contribution. A stale slot or swapped
            // parameter changes the pixel even when the pipeline is correct.
            for (unsigned j = 0; j < rootTables; ++j) {
                step.slots[j] = j * tableSlots + slots[j];
                step.correction += (2 * j + 1) * uniformValue(step.slots[j]);
            }
            tables += step.count;
            signatures += step.setRoot;
            prevGroup = group;
            prevEpoch = epoch;
            plan.push_back(step);
        }
        REQUIRE(tables == (test == RootCase::Static ? rootTables : tableCalls));
        REQUIRE(signatures == (test == RootCase::Switch || test == RootCase::Resend ? rootChanges : 1));
        REQUIRE(!plan.back().count && !plan.back().setRoot);
    }
    return plans;
}
