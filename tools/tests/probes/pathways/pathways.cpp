// SPDX-License-Identifier: MIT
// Cost of single operations between a game and the system, in ns per operation.
// The same source builds for macOS (arm64, x86_64), Linux and Windows x64.
// pathways OUTPUT [name-prefix]
#include <algorithm>
#include <atomic>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <functional>
#include <vector>
#ifdef _WIN32
#include <windows.h>
#else
#include <csignal>
#include <condition_variable>
#include <fcntl.h>
#include <mutex>
#include <pthread.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <thread>
#include <time.h>
#include <unistd.h>
#endif
#ifdef __APPLE__
#include <libkern/OSCacheControl.h>
#include <pthread/qos.h>
#endif

using u8 = uint8_t;
using u32 = uint32_t;
using u64 = uint64_t;
static FILE *out;
static const char *only = "";
static volatile u64 sink;
static volatile double fsink;

#ifdef _WIN32
static double now() {
    static LARGE_INTEGER f = [] { LARGE_INTEGER v; QueryPerformanceFrequency(&v); return v; }();
    LARGE_INTEGER t;
    QueryPerformanceCounter(&t);
    return t.QuadPart * 1e9 / f.QuadPart;
}
#else
static double now() {
    timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec * 1e9 + t.tv_nsec;
}
#endif

static void foreground() {
#ifdef __APPLE__
    pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE, 0);
#endif
}

// Size each sample to about 4 ms, then keep 15 samples. A test that starts threads needs a minimum, or starting them is all it measures.
static void bench(const char *name, const std::function<void(u64)> &body, u64 maximum = 1ull << 26, u64 minimum = 1) {
    if (strncmp(name, only, strlen(only))) return;
    u64 n = minimum;
    double took = 0;
    for (;;) {
        const double t = now();
        body(n);
        took = now() - t;
        if (took > 2e6 || n >= maximum) break;
        n *= took < 2e5 ? 8 : 2;
    }
    n = std::min<u64>(maximum, std::max<u64>(minimum, u64(n * 4e6 / std::max(took, 1.0))));
    double s[15];
    for (double &v : s) {
        const double t = now();
        body(n);
        v = (now() - t) / n;
    }
    std::sort(s, s + 15);
    fprintf(out, "PATH %s %.3f %.3f %.3f %llu\n", name, s[7], s[0], s[14], (unsigned long long)n);
    fflush(out);
}

// Called through volatile pointers so the compiler cannot inline the library.
static void *(*volatile copy)(void *, const void *, size_t) = memcpy;
static void *(*volatile fill)(void *, int, size_t) = memset;
static size_t (*volatile length)(const char *) = strlen;
static double (*volatile sine)(double) = sin;
static float (*volatile rootf)(float) = sqrtf;
static double (*volatile power)(double, double) = pow;
static void (*volatile sorter)(void *, size_t, size_t, int (*)(const void *, const void *)) = qsort;
static int __attribute__((noinline)) order(const void *a, const void *b) {
    const u32 x = *(const u32 *)a, y = *(const u32 *)b;
    return (x > y) - (x < y);
}
static u64 __attribute__((noinline)) plain(u64 x) { return x * 3 + 1; }
static u64 (*volatile inner)(u64) = plain;

static void calls() {
    alignas(64) static char a[1 << 20], b[1 << 20];
    bench("call.inside_game", [](u64 n) { u64 x = 0; while (n--) x = inner(x); sink = x; });
#ifdef _WIN32
    static DWORD slot = TlsAlloc();
    TlsSetValue(slot, a);
    bench("call.thread_id", [](u64 n) { u64 x = 0; while (n--) x += GetCurrentThreadId(); sink = x; });
    bench("call.thread_slot", [](u64 n) { u64 x = 0; while (n--) x += (u64)TlsGetValue(slot); sink = x; });
    bench("call.clock", [](u64 n) { LARGE_INTEGER t; while (n--) QueryPerformanceCounter(&t); sink = t.QuadPart; });
    static CRITICAL_SECTION cs;
    InitializeCriticalSection(&cs);
    bench("call.lock_free_pair", [](u64 n) { while (n--) { EnterCriticalSection(&cs); LeaveCriticalSection(&cs); } });
#else
    static pthread_key_t slot;
    pthread_key_create(&slot, nullptr);
    pthread_setspecific(slot, a);
    static pthread_t (*volatile self)() = pthread_self;
    bench("call.thread_id", [](u64 n) { u64 x = 0; while (n--) x += (u64)self(); sink = x; });
    bench("call.thread_slot", [](u64 n) { u64 x = 0; while (n--) x += (u64)pthread_getspecific(slot); sink = x; });
    bench("call.clock", [](u64 n) { timespec t; while (n--) clock_gettime(CLOCK_MONOTONIC, &t); sink = t.tv_nsec; });
    static pthread_mutex_t m = PTHREAD_MUTEX_INITIALIZER;
    bench("call.lock_free_pair", [](u64 n) { while (n--) { pthread_mutex_lock(&m); pthread_mutex_unlock(&m); } });
#endif
    for (size_t size : {8, 64, 512, 4096, 65536, 1048576}) {
        char name[40];
        snprintf(name, sizeof name, "crt.memcpy_%zu", size);
        bench(name, [size](u64 n) { while (n--) copy(b, a, size); sink = b[size - 1]; });
    }
    bench("crt.memset_64", [](u64 n) { while (n--) fill(b, 1, 64); sink = b[1]; });
    memset(a, 'x', 24);
    a[24] = 0;
    bench("crt.strlen_24", [](u64 n) { u64 x = 0; while (n--) x += length(a); sink = x; });
    bench("crt.sin", [](u64 n) { double x = .3; while (n--) x = sine(x + 1); fsink = x; });
    bench("crt.pow", [](u64 n) { double x = 1.3; while (n--) x = power(x, .9) + .3; fsink = x; });
    bench("crt.sqrtf", [](u64 n) { float x = 9; while (n--) x = rootf(x) + 3; fsink = x; });
    for (size_t size : {32, 1024, 262144}) {
        char name[40];
        snprintf(name, sizeof name, "crt.malloc_%zu", size);
        bench(name, [size](u64 n) {
            void *q[16] = {};
            while (n--) { void *&p = q[n & 15]; free(p); p = malloc(size); *(volatile char *)p = 1; }
            for (void *p : q) free(p);
        });
    }
    static u32 source[1024], work[1024];
    for (u32 i = 0; i < 1024; i++) source[i] = i * 2654435761u;
    bench("callback.qsort_1024", [](u64 n) {
        while (n--) { memcpy(work, source, sizeof work); sorter(work, 1024, 4, order); }
        sink = work[7];
    });
}

struct Error { int code; };
static void __attribute__((noinline)) thrower(int x) { if (x >= 0) throw Error{x}; }

static void exceptions() {
    bench("exception.throw_catch", [](u64 n) {
        u64 x = 0;
        while (n--) try { thrower(int(n & 7)); } catch (const Error &e) { x += e.code; }
        sink = x;
    });
}

// A write to a read-only page that the handler makes writable. Garbage
// collectors and streaming systems use this for dirty tracking.
static constexpr size_t page = 16384;
static u8 *guarded;
static std::atomic<u64> faults;
#ifdef _WIN32
static LONG CALLBACK onFault(EXCEPTION_POINTERS *e) {
    if (e->ExceptionRecord->ExceptionCode != EXCEPTION_ACCESS_VIOLATION) return EXCEPTION_CONTINUE_SEARCH;
    u8 *p = (u8 *)e->ExceptionRecord->ExceptionInformation[1];
    if (p < guarded || p >= guarded + page) return EXCEPTION_CONTINUE_SEARCH;
    DWORD old;
    VirtualProtect(guarded, page, PAGE_READWRITE, &old);
    ++faults;
    return EXCEPTION_CONTINUE_EXECUTION;
}
static void protect() { DWORD old; VirtualProtect(guarded, page, PAGE_READONLY, &old); }
static void unprotect() { DWORD old; VirtualProtect(guarded, page, PAGE_READWRITE, &old); }
#else
static void onFault(int, siginfo_t *info, void *) {
    u8 *p = (u8 *)info->si_addr;
    if (p < guarded || p >= guarded + page) _exit(9);
    mprotect(guarded, page, PROT_READ | PROT_WRITE);
    ++faults;
}
static void protect() { mprotect(guarded, page, PROT_READ); }
static void unprotect() { mprotect(guarded, page, PROT_READ | PROT_WRITE); }
#endif

static void memory() {
#ifdef _WIN32
    guarded = (u8 *)VirtualAlloc(nullptr, page, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    AddVectoredExceptionHandler(1, onFault);
#else
    guarded = (u8 *)mmap(nullptr, page, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON, -1, 0);
    struct sigaction act = {};
    act.sa_sigaction = onFault;
    act.sa_flags = SA_SIGINFO;
    sigaction(SIGSEGV, &act, nullptr);
    sigaction(SIGBUS, &act, nullptr);
#endif
    guarded[0] = 1;
    bench("memory.protect_pair", [](u64 n) { while (n--) { protect(); unprotect(); } });
    faults = 0;
    u64 expected = 0;
    bench("memory.write_fault", [&](u64 n) { expected += n; while (n--) { protect(); *(volatile u8 *)guarded = u8(n); } });
    if (faults != expected) { fprintf(out, "FAIL faults\n"); exit(3); }
    bench("memory.commit_touch_free_1MB", [](u64 n) {
        while (n--) {
#ifdef _WIN32
            u8 *p = (u8 *)VirtualAlloc(nullptr, 1 << 20, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
#else
            u8 *p = (u8 *)mmap(nullptr, 1 << 20, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON, -1, 0);
#endif
            for (size_t i = 0; i < 1 << 20; i += 4096) p[i] = 1;
#ifdef _WIN32
            VirtualFree(p, 0, MEM_RELEASE);
#else
            munmap(p, 1 << 20);
#endif
        }
    });
}

// Runtime code generation: scripting engines, .NET, Mono and emulators.
using Made = int (*)();
static size_t emit(u8 *p, u32 value) {
#if defined(__x86_64__)
    p[0] = 0xb8;
    memcpy(p + 1, &value, 4);
    p[5] = 0xc3;
    return 6;
#else
    const u32 code[] = {0x52800000u | (value & 0xffff) << 5, 0xd65f03c0u};
    memcpy(p, code, 8);
    return 8;
#endif
}

static void generated() {
    static constexpr size_t size = 1 << 20;
#ifdef _WIN32
    static u8 *code = (u8 *)VirtualAlloc(nullptr, size, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE);
    auto open = [] {};
    auto close = [](u8 *p, size_t n) { FlushInstructionCache(GetCurrentProcess(), p, n); };
#elif defined(__APPLE__)
    static u8 *code = (u8 *)mmap(nullptr, size, PROT_READ | PROT_WRITE | PROT_EXEC, MAP_PRIVATE | MAP_ANON | MAP_JIT, -1, 0);
    auto open = [] { pthread_jit_write_protect_np(0); };
    auto close = [](u8 *p, size_t n) { pthread_jit_write_protect_np(1); sys_icache_invalidate(p, n); };
#else
    static u8 *code = (u8 *)mmap(nullptr, size, PROT_READ | PROT_WRITE | PROT_EXEC, MAP_PRIVATE | MAP_ANON, -1, 0);
    auto open = [] {};
    auto close = [](u8 *p, size_t n) { __builtin___clear_cache((char *)p, (char *)p + n); };
#endif
    if (!code || code == (u8 *)-1) { fprintf(out, "FAIL code memory\n"); exit(4); }
    static u32 value;
    auto check = [](u8 *p) { if (((Made)p)() != int(value & 0xffff)) { fprintf(out, "FAIL stale code\n"); exit(5); } };
    bench("code.call_generated", [&](u64 n) {
        open(); value = 77; const size_t k = emit(code, 77); close(code, k);
        Made volatile f = (Made)code;
        u64 x = 0;
        while (n--) x += f();
        sink = x;
    });
    bench("code.rewrite_and_call", [&](u64 n) {
        while (n--) { value = (value + 1) & 0xffff; open(); const size_t k = emit(code, value); close(code, k); check(code); }
    });
    bench("code.new_function_and_call", [&](u64 n) {
        static size_t at = 65536;
        while (n--) {
            value = (value + 1) & 0xffff;
            at = at + 64 >= size ? 65536 : at + 64;
            open(); const size_t k = emit(code + at, value); close(code + at, k); check(code + at);
        }
    });
    // Data next to code: writes to a page that also holds code already run.
    bench("code.write_data_beside_code", [&](u64 n) {
        open(); value = 5; const size_t k = emit(code, 5); close(code, k); check(code);
        volatile u32 *data = (volatile u32 *)(code + 2048);
        open();
        while (n--) *data = u32(n);
        close(code + 2048, 4);
    });
}

#ifdef _WIN32
using Thread = HANDLE;
static DWORD WINAPI entry(void *p) { (*(std::function<void()> *)p)(); return 0; }
static Thread start(std::function<void()> &f) { return CreateThread(nullptr, 0, entry, &f, 0, nullptr); }
static void join(Thread t) { WaitForSingleObject(t, INFINITE); CloseHandle(t); }
struct Event {
    HANDLE h = CreateEventA(nullptr, FALSE, FALSE, nullptr);
    ~Event() { CloseHandle(h); }
    void set() { SetEvent(h); }
    void wait() { WaitForSingleObject(h, INFINITE); }
};
struct Lock {
    CRITICAL_SECTION c;
    Lock() { InitializeCriticalSection(&c); }
    void lock() { EnterCriticalSection(&c); }
    void unlock() { LeaveCriticalSection(&c); }
};
static void nap() { Sleep(1); }
#else
using Thread = pthread_t;
static void *entry(void *p) { foreground(); (*(std::function<void()> *)p)(); return nullptr; }
static Thread start(std::function<void()> &f) { pthread_t t; pthread_create(&t, nullptr, entry, &f); return t; }
static void join(Thread t) { pthread_join(t, nullptr); }
struct Event {
    std::mutex m;
    std::condition_variable c;
    bool on = false;
    void set() { { std::lock_guard<std::mutex> g(m); on = true; } c.notify_one(); }
    void wait() { std::unique_lock<std::mutex> g(m); c.wait(g, [&] { return on; }); on = false; }
};
using Lock = std::mutex;
static void nap() { usleep(1000); }
#endif

static u64 spin(u64 x, int n) { while (n--) { x ^= x << 13; x ^= x >> 7; x ^= x << 17; } return x; }

// Translated code alone: no calls out of the program in the timed part.
static void compute() {
    static u32 table[256], data[4096], chain[1 << 16];
    static float a[64][16], b[16], c[64][16];
    static char text[8192];
    static double grid[66][66];
    for (u32 i = 0; i < 256; i++) { u32 x = i; for (int k = 0; k < 8; k++) x = x >> 1 ^ (x & 1 ? 0xedb88320u : 0); table[i] = x; }
    u64 seed = 88172645463325252ull;
    for (u32 &d : data) d = u32(seed = spin(seed, 1));
    for (u32 i = 0; i < 1 << 16; i++) chain[i] = i;
    for (u32 i = (1 << 16) - 1; i; i--) std::swap(chain[i], chain[(seed = spin(seed, 1)) % i]);
    for (int i = 0; i < 64; i++) for (int k = 0; k < 16; k++) a[i][k] = float(i * k % 7) * .25f + .5f;
    for (int k = 0; k < 16; k++) b[k] = float(k % 5) * .3f;
    for (int i = 0; i < 8191; i++) text[i] = i % 7 == 6 ? ' ' : char('0' + data[i & 4095] % 10);
    for (int i = 0; i < 66; i++) for (int k = 0; k < 66; k++) grid[i][k] = i ^ k;

    bench("compute.crc", [](u64 n) { u32 x = ~0u; while (n--) for (u32 d : data) x = table[(x ^ d) & 255] ^ x >> 8; sink = x; });
    bench("compute.pointer_chase", [](u64 n) { u32 x = 0; while (n--) for (int i = 0; i < 1024; i++) x = chain[x]; sink = x; });
    bench("compute.branches", [](u64 n) {
        u64 x = 0;
        while (n--) for (u32 d : data) { if (d & 1) x += d; else if (d & 6) x ^= d; if (d % 3 == 0) x -= 5; if (int(d) < 0) x = x << 1 | x >> 63; }
        sink = x;
    });
    bench("compute.parse", [](u64 n) {
        u64 total = 0;
        while (n--) for (const char *p = text; *p;) { u32 v = 0; while (*p >= '0' && *p <= '9') v = v * 10 + (*p++ - '0'); total += v; if (*p) p++; }
        sink = total;
    });
    bench("compute.sort_inline", [](u64 n) {
        static u32 copy[4096];
        while (n--) { for (int i = 0; i < 4096; i++) copy[i] = data[i]; std::sort(copy, copy + 4096); }
        sink = copy[7];
    });
    bench("compute.matrix_vector", [](u64 n) {
        while (n--) {
            for (int i = 0; i < 64; i++)
                for (int x = 0; x < 4; x++)
                    for (int y = 0; y < 4; y++) { float v = 0; for (int k = 0; k < 4; k++) v += a[i][x * 4 + k] * b[k * 4 + y]; c[i][x * 4 + y] = v; }
            a[n & 63][0] = c[(n + 1) & 63][3] * .5f;
        }
        sink = u64(c[5][5]);
    });
    bench("compute.scalar_float", [](u64 n) {
        double t = 0;
        while (n--) { for (int i = 1; i < 65; i++) for (int k = 1; k < 65; k++) grid[i][k] += .2 * (grid[i - 1][k] + grid[i + 1][k] + grid[i][k - 1] + grid[i][k + 1] - 4 * grid[i][k]); t += grid[9][9]; }
        sink = u64(t);
    });
    bench("compute.small_calls", [](u64 n) {
        struct Tree { static u64 __attribute__((noinline)) walk(u64 x, int depth) { return depth ? walk(x * 3 + 1, depth - 1) ^ walk(x + depth, depth - 1) : x; } };
        u64 x = 1;
        while (n--) x = Tree::walk(x, 10);
        sink = x;
    });
}

static void threads() {
    bench("thread.create_join", [](u64 n) {
        std::function<void()> f = [] {};
        while (n--) join(start(f));
    });
    bench("thread.round_trip", [](u64 n) {
        Event ping, pong;
        std::function<void()> f = [&, n] { for (u64 i = 0; i < n; i++) { ping.wait(); pong.set(); } };
        Thread t = start(f);
        for (u64 i = 0; i < n; i++) { ping.set(); pong.wait(); }
        join(t);
    });
    // One frame of a job system: wake four workers, 20 us of work each, wait for all.
    bench("thread.four_jobs", [](u64 n) {
        Event go[4], done[4];
        std::function<void()> f[4];
        Thread t[4];
        for (int k = 0; k < 4; k++) {
            f[k] = [&, k, n] { u64 x = k + 1; for (u64 i = 0; i < n; i++) { go[k].wait(); x = spin(x, 20000); done[k].set(); } sink = x; };
            t[k] = start(f[k]);
        }
        for (u64 i = 0; i < n; i++) { for (Event &e : go) e.set(); for (Event &e : done) e.wait(); }
        for (Thread h : t) join(h);
    }, 1ull << 26, 400);
    bench("thread.work_alone", [](u64 n) { u64 x = 1; while (n--) x = spin(x, 20000); sink = x; });
    bench("thread.contended_lock", [](u64 n) {
        Lock lock;
        u64 shared = 1;
        std::function<void()> f = [&, n] { for (u64 i = 0; i < n; i += 4) { lock.lock(); shared = spin(shared, 40); lock.unlock(); sink = spin(i + 1, 120); } };
        Thread t[4];
        for (Thread &h : t) h = start(f);
        for (Thread h : t) join(h);
        sink = shared;
    }, 1ull << 26, 200000);
    bench("thread.atomic_shared", [](u64 n) {
        std::atomic<u64> v{0};
        std::function<void()> f = [&, n] { for (u64 i = 0; i < n; i += 4) v.fetch_add(1); };
        Thread t[4];
        for (Thread &h : t) h = start(f);
        for (Thread h : t) join(h);
        sink = v;
    }, 1ull << 26, 4000000);
    bench("thread.sleep_1ms", [](u64 n) { while (n--) nap(); }, 4);
}

static void files(const char *dir) {
    static char path[600], data[1 << 20];
    snprintf(path, sizeof path, "%s.data", dir);
    FILE *f = fopen(path, "wb");
    for (int i = 0; i < 32; i++) fwrite(data, 1, sizeof data, f);
    fclose(f);
#ifdef _WIN32
    auto open = [] { return CreateFileA(path, GENERIC_READ, FILE_SHARE_READ, nullptr, OPEN_EXISTING, 0, nullptr); };
    auto read = [](HANDLE h, u64 at, u32 size) { OVERLAPPED o = {}; o.Offset = u32(at); DWORD got = 0; ReadFile(h, data, size, &got, &o); if (got != size) exit(6); };
    auto close = [](HANDLE h) { CloseHandle(h); };
    bench("file.attributes", [](u64 n) { u64 x = 0; while (n--) x += GetFileAttributesA(path); sink = x; });
#else
    auto open = [] { return ::open(path, O_RDONLY); };
    auto read = [](int h, u64 at, u32 size) { if (pread(h, data, size, at) != ssize_t(size)) exit(6); };
    auto close = [](int h) { ::close(h); };
    bench("file.attributes", [](u64 n) { struct stat s; while (n--) stat(path, &s); sink = s.st_size; });
#endif
    bench("file.open_close", [&](u64 n) { while (n--) close(open()); });
    const auto h = open();
    bench("file.read_4KB", [&](u64 n) { u64 x = 1; while (n--) { x = spin(x, 1); read(h, (x & 4095) * 4096, 4096); } });
    bench("file.read_1MB", [&](u64 n) { while (n--) read(h, (n & 15) << 20, 1 << 20); });
    close(h);
    remove(path);
}

int main(int argc, char **argv) {
    if (argc < 2 || !(out = fopen(argv[1], "w"))) return 2;
    if (argc > 2) only = argv[2];
    foreground();
    calls();
    memory();
    generated();
    exceptions();
    compute();
    threads();
    files(argv[1]);
    fprintf(out, "PATHWAYS_DONE\n");
    return fclose(out) ? 1 : 0;
}
