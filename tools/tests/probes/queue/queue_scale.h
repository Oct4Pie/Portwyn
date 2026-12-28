// SPDX-License-Identifier: MIT
// A full 320 x 32 R32Uint target with a D3D12-aligned row pitch. Keep all
// 10,240 triangles in order even when the draw count doesn't divide it.
constexpr unsigned tiles = 32, lanes = 320, words = tiles * lanes;
// Explicit indices keep vertex IDs identical across APIs at nonzero offsets.
constexpr unsigned indexBytes = words * 3 * sizeof(uint32_t);
static void fillIndices(void *memory) {
    for (unsigned i = 0; i < words * 3; ++i)
        static_cast<uint32_t *>(memory)[i] = i;
}

#ifdef PROBE_MIX
// The trace counts calls, not their order. Compare even spacing with
// the same switches clustered between two long runs of equal length.
constexpr unsigned mixDraws = 5076, mixBinds = 1422;
#ifdef PROBE_ROOTS
#include "queue_roots.h"
#endif
enum class Switches { Fixed, Even, Cluster };
struct ScaleState {
    Switches order = Switches::Fixed;
    bool pushes = false;
#ifdef PROBE_ADDRESSES
    enum class Lookup { Created, FirstUse, Always };
    Lookup lookup = Lookup::Created;
#ifdef PROBE_ROOTS
    RootCase roots = RootCase::Static;
#endif
#endif

    template<class Bind, class Push, class Draw>
    void encode(unsigned calls, unsigned seed, Bind bind, Push constant, Draw draw) const {
        unsigned pipeline = 0, phase = 0;
        constexpr unsigned pad = (mixDraws - mixBinds) / 2;
        for (unsigned i = 0; i < calls; ++i) {
            if (!i) {
                bind(0);
            } else if (order == Switches::Even) {
                phase += mixBinds;
                if (phase >= mixDraws) {
                    phase -= mixDraws;
                    pipeline ^= 1;
                    bind(pipeline);
                }
            } else if (order == Switches::Cluster && i > pad && i < pad + mixBinds) {
                pipeline ^= 1;
                bind(pipeline);
            }
            // The last two draws share one constant.
            if (!i || (pushes && i + 1 < calls)) constant(seed + i);
            unsigned first = i * words / calls;
            unsigned end = (i + 1) * words / calls;
            draw(3 * first, 3 * (end - first));
        }
    }
};
#else
struct ScaleState {
    unsigned period = 0;
    // A repeated bind and a repeated constant write are independent API calls.
    unsigned pushPeriod = 0;
    bool rebind = false, rewrite = false;

    template<class Bind, class Push, class Draw>
    void encode(unsigned calls, unsigned seed, Bind bind, Push constant, Draw draw) const {
        for (unsigned i = 0; i < calls; ++i) {
            if (!i || rebind || (period && i % period == 0))
                bind(period ? (i / period) & 1 : 0);
            if (!i || rewrite || (pushPeriod && i % pushPeriod == 0))
                constant(seed + (pushPeriod ? i : 0));
            unsigned first = i * words / calls;
            unsigned end = (i + 1) * words / calls;
            draw(3 * first, 3 * (end - first));
        }
    }
};
#endif
