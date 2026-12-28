// Correctness and cost of generated code that keeps changing, for x86 Windows builds under FEX.
// Every call checks its result, so running stale code fails the test.
#include <windows.h>
#include <atomic>
#include <cstdint>
#include <cstdio>
#include <cstring>

using u8 = uint8_t;
using u32 = uint32_t;
typedef u32 (*Made)();

static constexpr size_t Region = 1 << 20;
static u8 *code, *outside;
static std::atomic<u32> bad;
static u32 failures;

// mov eax, value; ret
static void function(u8 *p, u32 value) {
    u8 b[6] = {0xb8, 0, 0, 0, 0, 0xc3};
    memcpy(b + 1, &value, 4);
    memcpy(p, b, sizeof b);
}
// mov eax, value; jmp outside, where a ret is
static void stub(u8 *p, u32 value) {
    u8 b[10] = {0xb8, 0, 0, 0, 0, 0xe9};
    const int32_t to = int32_t(outside - (p + sizeof b));
    memcpy(b + 1, &value, 4);
    memcpy(b + 6, &to, 4);
    memcpy(p, b, sizeof b);
}
static void check(u8 *p, u32 value) {
    if (((Made)p)() != value) bad++;
}
static double now() {
    LARGE_INTEGER t, f;
    QueryPerformanceCounter(&t);
    QueryPerformanceFrequency(&f);
    return double(t.QuadPart) / double(f.QuadPart);
}
template <class F> static void run(FILE *out, const char *name, F f) {
    bad = 0;
    u32 n = 0;
    const double start = now();
    while (now() - start < 1.5) for (int i = 0; i < 64; i++) f(n++);
    failures += bad;
    fprintf(out, "REWRITE %-24s %10.1f ns %8u calls %s\n", name, (now() - start) * 1e9 / n, n, bad ? "STALE" : "ok");
    fflush(out);
}

struct Worker { u8 *page; u32 seed; };
static DWORD WINAPI work(void *arg) {
    Worker &w = *(Worker *)arg;
    const double start = now();
    for (u32 i = 0; now() - start < 1.5; i++) {
        const u32 v = w.seed + i;
        function(w.page + 64 * (i % 8), v);
        check(w.page + 64 * (i % 8), v);
        stub(w.page + 1024 + 16 * (i % 32), v & 7);
        check(w.page + 1024 + 16 * (i % 32), v & 7);
    }
    return 0;
}

static std::atomic<u32> posted, taken;
static DWORD WINAPI reader(void *) {
    for (u32 seen = 0;;) {
        const u32 v = posted.load();
        if (v == ~0u) return 0;
        if (v == seen) { YieldProcessor(); continue; }
        FlushInstructionCache(GetCurrentProcess(), code + 65536, 64);
        for (int i = 0; i < 20; i++) check(code + 65536, v);
        taken = seen = v;
    }
}

int main(int argc, char **argv) {
    FILE *out = argc > 1 ? fopen(argv[1], "w") : stdout;
    // The return sits in its own allocation, right after the generated code.
    u8 *both = (u8 *)VirtualAlloc(nullptr, Region * 2, MEM_RESERVE, PAGE_NOACCESS);
    VirtualFree(both, 0, MEM_RELEASE);
    code = (u8 *)VirtualAlloc(both, Region, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE);
    outside = (u8 *)VirtualAlloc(both + Region, 65536, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE);
    if (!out || !code || !outside) return 2;
    *outside = 0xc3;

    run(out, "stub_few_values", [](u32 i) { u8 *p = code + 16 * (i % 256); stub(p, i & 7); check(p, i & 7); });
    run(out, "stub_new_values", [](u32 i) { u8 *p = code + 16 * (i % 256); stub(p, i); check(p, i); });
    run(out, "function_every_call", [](u32 i) { function(code + 8192, i); check(code + 8192, i); });
    run(out, "function_every_100", [](u32 i) { if (i % 100 == 0) function(code + 12288, i); check(code + 12288, i - i % 100); });
    run(out, "function_every_10000", [](u32 i) { if (i % 10000 == 0) function(code + 16384, i); check(code + 16384, i - i % 10000); });
    run(out, "stub_beside_function", [](u32 i) {
        if (i == 0) function(code + 20480, 99);
        u8 *p = code + 20480 + 1024 + 16 * (i % 128);
        stub(p, i & 7); check(p, i & 7); check(code + 20480, 99);
    });
    function(code + 24576, 7);
    run(out, "function_unchanged", [](u32) { check(code + 24576, 7); });

    bad = 0;
    HANDLE t[4];
    Worker w[4];
    for (int i = 0; i < 4; i++) { w[i] = {code + 131072 + 4096 * i, u32(i) << 24}; t[i] = CreateThread(nullptr, 0, work, &w[i], 0, nullptr); }
    WaitForMultipleObjects(4, t, TRUE, INFINITE);
    failures += bad;
    fprintf(out, "REWRITE %-24s %s\n", "four_threads", bad ? "STALE" : "ok");

    bad = 0;
    HANDLE r = CreateThread(nullptr, 0, reader, nullptr, 0, nullptr);
    u32 v = 0;
    for (const double start = now(); now() - start < 1.5;) {
        function(code + 65536, ++v);
        posted = v;
        while (taken != v) YieldProcessor();
    }
    posted = ~0u;
    WaitForSingleObject(r, INFINITE);
    failures += bad;
    fprintf(out, "REWRITE %-24s %8u changes %s\nREWRITE_DONE\n", "changed_by_other_thread", v, bad ? "STALE" : "ok");
    fclose(out);
    return failures != 0;
}
