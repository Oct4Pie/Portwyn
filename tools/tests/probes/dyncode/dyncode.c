/* Dynamic code correctness under FEX. dyncode MODE [N]
 * Prints "PASS mode ..." or "FAIL mode ..." and exits 0 or 1. INFO modes only print times. */
#include <windows.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef unsigned char u8;
typedef unsigned (*Fn)(void);
#define RWX PAGE_EXECUTE_READWRITE
#define COUNT(a) (sizeof(a) / sizeof *(a))

static int result(const char *mode, int failed, int total)
{
    printf("%s %s %d of %d wrong\n", failed ? "FAIL" : "PASS", mode, failed, total);
    fflush(stdout);
    return failed != 0;
}
static u8 *pages(size_t size, DWORD prot) { return VirtualAlloc(NULL, size, MEM_COMMIT | MEM_RESERVE, prot); }
static void constant(u8 *p, unsigned v) { *p = 0xb8; memcpy(p + 1, &v, 4); p[5] = 0xc3; } /* mov eax, v; ret */
static double now(void)
{
    LARGE_INTEGER t, f;
    QueryPerformanceCounter(&t);
    QueryPerformanceFrequency(&f);
    return t.QuadPart * 1e6 / f.QuadPart;
}
static HANDLE temp_file(const void *data, DWORD size)
{
    char dir[MAX_PATH], name[MAX_PATH];
    DWORD done;
    GetTempPathA(sizeof dir, dir);
    GetTempFileNameA(dir, "dyn", 0, name);
    HANDLE f = CreateFileA(name, GENERIC_READ | GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_FLAG_DELETE_ON_CLOSE, NULL);
    WriteFile(f, data, size, &done, NULL);
    SetFilePointer(f, 0, NULL, FILE_BEGIN);
    return f;
}

/* ReadFile and a system call that write into a page holding code already run. */
static int m_read(int n)
{
    u8 code[6], *p = pages(4096, RWX);
    DWORD done = 0;
    int bad = 0;
    constant(p, 1);
    ((Fn)p)();
    constant(code, 2);
    HANDLE f = temp_file(code, sizeof code);
    if (!ReadFile(f, p + 2048, sizeof code, &done, NULL) || done != sizeof code) { printf("  data beside code: error %lu\n", GetLastError()); bad++; }
    ((Fn)p)();
    SetFilePointer(f, 0, NULL, FILE_BEGIN);
    if (!ReadFile(f, p, sizeof code, &done, NULL) || ((Fn)p)() != 2) { printf("  over the code: error %lu\n", GetLastError()); bad++; }
    constant(p, 3);
    ((Fn)p)();
    LONG(WINAPI * query)(LARGE_INTEGER *, LARGE_INTEGER *) = (void *)GetProcAddress(GetModuleHandleA("ntdll"), "NtQueryPerformanceCounter");
    LONG status = query((LARGE_INTEGER *)(p + 3072), NULL);
    if (status) { printf("  system call output: status %lx\n", status); bad++; }
    return result("read", bad, 3);
}

/* A write to the program's own read-only code must raise an exception. */
static volatile LONG faults;
static u8 *guarded;
static LONG WINAPI allow(EXCEPTION_POINTERS *e)
{
    DWORD old;
    if (e->ExceptionRecord->ExceptionCode != EXCEPTION_ACCESS_VIOLATION) return EXCEPTION_CONTINUE_SEARCH;
    faults++;
    VirtualProtect(guarded, 4096, RWX, &old);
    return EXCEPTION_CONTINUE_EXECUTION;
}
static int m_readonly(int n)
{
    DWORD old;
    guarded = pages(4096, RWX);
    AddVectoredExceptionHandler(1, allow);
    constant(guarded, 1);
    ((Fn)guarded)();
    VirtualProtect(guarded, 4096, PAGE_EXECUTE_READ, &old);
    ((Fn)guarded)();
    *(volatile u8 *)(guarded + 2048) = 1;
    return result("readonly", faults != 1, 1);
}

/* One thread runs new code while another changes one aligned constant in it. The next call must see the change.
 * Each round uses a new page. The area is over 64 MB, so FEX never marks it volatile. */
static volatile LONG round_no, left;
static u8 *area;
static int rounds, delay_max;
#define BODY 1200 /* 400 instructions: one FEX block (limit 500) */
static DWORD WINAPI writer(void *arg)
{
    for (LONG r = 0; r < rounds; r++) {
        while (round_no <= r) YieldProcessor();
        for (volatile int d = (r * 7919) % delay_max; d > 0; d--) {}
        *(volatile LONG *)(area + r * 4096 + BODY + 4) = 2;
        InterlockedDecrement(&left);
    }
    return 0;
}
static int m_race(int n)
{
    int bad = 0;
    rounds = n ? n : 20000;
    delay_max = 100000;
    area = pages((size_t)96 << 20, RWX);
    if (rounds > 24576) rounds = 24576;
    HANDLE t = CreateThread(NULL, 0, writer, NULL, 0, NULL);
    for (LONG r = 0; r < rounds; r++) {
        u8 *p = area + r * 4096;
        memset(p, 0x90, BODY + 3);
        for (int i = 0; i + 3 <= BODY; i += 3) memcpy(p + i, "\x83\xc1\x01", 3); /* add ecx, 1 */
        constant(p + BODY + 3, 1);
        left = 1;
        InterlockedIncrement(&round_no);
        unsigned first = ((Fn)p)();
        while (left) YieldProcessor();
        FlushProcessWriteBuffers();
        if (((Fn)p)() != 2) bad++;
        else if (first != 1 && first != 2) bad++;
    }
    WaitForSingleObject(t, INFINITE);
    return result("race", bad, rounds);
}

/* The same address gets new code: overwritten, freed and allocated again, or changed from data back to code. */
static int m_reuse(int n)
{
    int bad = 0;
    DWORD old;
    n = n ? n : 2000;
    u8 *p = pages(65536, RWX), *where = p;
    for (int i = 0; i < n; i++) {
        constant(p + 64, i);
        if (((Fn)(p + 64))() != (unsigned)i) bad++;
        if (i % 3 == 1) {
            VirtualFree(p, 0, MEM_RELEASE);
            p = VirtualAlloc(where, 65536, MEM_COMMIT | MEM_RESERVE, RWX);
            if (!p) return result("reuse-no-address", 1, 1);
        } else if (i % 3 == 2) {
            VirtualProtect(p, 4096, PAGE_READWRITE, &old);
            VirtualProtect(p, 4096, RWX, &old);
        }
    }
    return result("reuse", bad, n);
}

/* A section mapped twice: written through one view, run through the other. */
static int two_views(const char *name, int flush, int n)
{
    int bad = 0;
    HANDLE s = CreateFileMappingA(INVALID_HANDLE_VALUE, NULL, RWX, 0, 65536, NULL);
    u8 *w = MapViewOfFile(s, FILE_MAP_WRITE, 0, 0, 0), *x = MapViewOfFile(s, FILE_MAP_READ | FILE_MAP_EXECUTE, 0, 0, 0);
    n = n ? n : 1000;
    for (int i = 0; i < n; i++) {
        constant(w, i);
        if (flush) FlushInstructionCache(GetCurrentProcess(), x, 6);
        if (((Fn)x)() != (unsigned)i) bad++;
    }
    return result(name, bad, n);
}
static int m_views(int n) { return two_views("views", 1, n); }
static int m_views_noflush(int n) { return two_views("views-noflush", 0, n); }

/* Code changed while another thread is inside a function that it called. The return must land in the new code. */
static volatile LONG inside, go;
static unsigned hold(void)
{
    if (inside >= 0) {
        InterlockedIncrement(&inside);
        while (!go) Sleep(0);
    }
    return 0;
}
static u8 *caller_page, *code_page;
static DWORD WINAPI returner(void *arg) { return ((Fn)caller_page)(); }
static int m_return(int n)
{
    int bad = 0;
    n = n ? n : 200;
    for (int i = 0; i < n; i++) {
        DWORD value = 0;
        void *target = hold;
        int at = 0, imm;
        u8 *base = pages((size_t)80 << 20, RWX);
        caller_page = base;
        code_page = base + 65536;
#ifdef _WIN64
        memcpy(code_page, "\x48\x83\xec\x28\x48\xb8", 6); at = 6;
#else
        code_page[at++] = 0xb8;
#endif
        memcpy(code_page + at, &target, sizeof target); at += sizeof target;
        code_page[at++] = 0xff; code_page[at++] = 0xd0; /* call the function */
        code_page[at++] = 0xb8; imm = at; memcpy(code_page + at, "\1\0\0\0", 4); at += 4;
#ifdef _WIN64
        memcpy(code_page + at, "\x48\x83\xc4\x28", 4); at += 4;
        memcpy(caller_page, "\x48\x83\xec\x28\xe8", 5); { LONG d = 65536 - 9; memcpy(caller_page + 5, &d, 4); }
        memcpy(caller_page + 9, "\x48\x83\xc4\x28\xc3", 5);
#else
        caller_page[0] = 0xe8; { LONG d = 65536 - 5; memcpy(caller_page + 1, &d, 4); } caller_page[5] = 0xc3;
#endif
        code_page[at] = 0xc3;
        inside = -1; /* this thread links caller to code first */
        go = 0;
        ((Fn)caller_page)();
        ((Fn)caller_page)();
        inside = 0;
        HANDLE t = CreateThread(NULL, 0, returner, NULL, 0, NULL);
        while (!inside) Sleep(0);
        code_page[imm] = 2;
        FlushInstructionCache(GetCurrentProcess(), code_page, 4096);
        go = 1;
        WaitForSingleObject(t, INFINITE);
        GetExitCodeThread(t, &value);
        CloseHandle(t);
        if (value != 2) bad++;
        VirtualFree(base, 0, MEM_RELEASE);
    }
    return result("return", bad, n);
}

/* An instruction changes the one after it. */
static int m_inline(int n)
{
    int bad = 0;
    u8 *p = pages(4096, RWX);
    n = n ? n : 2000;
    for (int i = 0; i < n; i++) {
        int at = 0;
        u8 *q = p + 512; /* p holds the code, q == target of the write is inside it */
        q[at++] = 0xc6; q[at++] = 0x05; /* mov byte [rip+1 or absolute], i */
#ifdef _WIN64
        memcpy(q + at, "\1\0\0\0", 4);
#else
        { u8 *a = q + 8; memcpy(q + at, &a, 4); }
#endif
        at += 4;
        q[at++] = (u8)i;
        constant(q + at, 0xaa);
        if ((((Fn)q)() & 0xff) != (i & 0xff)) bad++;
    }
    return result("inline", bad, n);
}

/* FEX's traps must not show in the protection a program reads back. */
__asm__(".section .wxtest,\"xw\"\n.globl _wx_code\n_wx_code: .byte 0xb8,1,0,0,0,0xc3\n.space 64\n.text\n");
#ifdef _WIN64
extern u8 wx_code[] __asm__("_wx_code");
#else
extern u8 wx_code[];
#endif
static int m_query(int n)
{
    MEMORY_BASIC_INFORMATION a, b;
    DWORD old = 0;
    int bad = 0;
    u8 *p = pages(4096, RWX);
    constant(p, 1);
    ((Fn)p)();
    VirtualQuery(p, &b, sizeof b);
    if (b.Protect != RWX) { printf("  private page: %lx, expected 40\n", b.Protect); bad++; }
    ((Fn)p)();
    VirtualProtect(p, 4096, RWX, &old);
    if (old != RWX) { printf("  old protection: %lx, expected 40\n", old); bad++; }
    VirtualQuery(wx_code, &a, sizeof a);
    ((Fn)wx_code)();
    VirtualQuery(wx_code, &b, sizeof b);
    if (a.Protect != b.Protect) { printf("  image page: %lx before the call, %lx after\n", a.Protect, b.Protect); bad++; }
    return result("query", bad, 3);
}

/* Another process changes code, more often than the message list holds. */
struct Shared { u8 *base; volatile LONG bad, checked; };
static int m_process(int n)
{
    char self[MAX_PATH], line[MAX_PATH + 32];
    STARTUPINFOA si = {sizeof si};
    PROCESS_INFORMATION pi;
    n = n ? n : 2000;
    HANDLE s = CreateFileMappingA(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, 0, sizeof(struct Shared), "dyncode-shared");
    HANDLE ready = CreateEventA(NULL, FALSE, FALSE, "dyncode-ready"), changed = CreateEventA(NULL, FALSE, FALSE, "dyncode-changed");
    volatile struct Shared *m = MapViewOfFile(s, FILE_MAP_WRITE, 0, 0, 0);
    GetModuleFileNameA(NULL, self, sizeof self);
    sprintf(line, "\"%s\" child %d", self, n);
    if (!CreateProcessA(NULL, line, NULL, NULL, FALSE, 0, NULL, NULL, &si, &pi)) return result("process-start", 1, 1);
    HANDLE first[2] = {ready, pi.hProcess};
    if (WaitForMultipleObjects(2, first, FALSE, INFINITE)) { printf("  the other process ended early\n"); return result("process", n, n); }
    int unwritten = 0;
    for (int i = 0; i < n; i++) {
        unsigned v = 2;
        SIZE_T done = 0;
        if (!WriteProcessMemory(pi.hProcess, m->base + i * 4096 + 1, &v, 4, &done) || done != 4) unwritten++;
        FlushInstructionCache(pi.hProcess, m->base + i * 4096, 6);
    }
    SetEvent(changed);
    WaitForSingleObject(pi.hProcess, INFINITE);
    DWORD code = 1;
    GetExitCodeProcess(pi.hProcess, &code);
    if (code || unwritten) printf("  the other process ended with %lx, %d writes failed\n", code, unwritten);
    int bad = m->bad + n - m->checked;
    return result("process", bad ? bad : unwritten + (code != 0), n);
}
static int child(int n)
{
    HANDLE s = OpenFileMappingA(FILE_MAP_WRITE, FALSE, "dyncode-shared");
    HANDLE ready = OpenEventA(EVENT_ALL_ACCESS, FALSE, "dyncode-ready"), changed = OpenEventA(EVENT_ALL_ACCESS, FALSE, "dyncode-changed");
    volatile struct Shared *m = MapViewOfFile(s, FILE_MAP_WRITE, 0, 0, 0);
    u8 *p = pages((size_t)n * 4096, RWX);
    for (int i = 0; i < n; i++) { constant(p + i * 4096, 1); ((Fn)(p + i * 4096))(); }
    m->base = p;
    SetEvent(ready);
    WaitForSingleObject(changed, INFINITE);
    for (int i = 0; i < n; i++) {
        if (((Fn)(p + i * 4096))() != 2) InterlockedIncrement(&m->bad);
        InterlockedIncrement(&m->checked);
    }
    return 0;
}

/* Short threads. Run four copies at once; a run that has not ended after 120 s has hung (FEX issue 6073). */
static DWORD WINAPI nothing(void *arg) { return 7; }
static int m_churn(int n)
{
    HANDLE t[8];
    DWORD value;
    int bad = 0;
    n = n ? n : 64;
    for (int i = 0; i < n; i++) {
        for (int j = 0; j < 8; j++) t[j] = CreateThread(NULL, 0, nothing, NULL, 0, NULL);
        for (int j = 0; j < 8; j++) {
            if (!t[j]) { bad++; continue; }
            WaitForSingleObject(t[j], INFINITE);
            if (!GetExitCodeThread(t[j], &value) || value != 7) bad++;
            CloseHandle(t[j]);
        }
    }
    return result("churn", bad, n * 8);
}

/* A blocked read must not stop other threads from running new code (FEX issue 5907).
 * With DEP off (32-bit only) the stack buffer counts as executable. */
static HANDLE pipe_read;
static DWORD WINAPI reader(void *arg)
{
    char buffer[64];
    DWORD done;
    ReadFile(pipe_read, buffer, sizeof buffer, &done, NULL);
    return 0;
}
static DWORD WINAPI dep_worker(void *arg)
{
    int bad = 0;
    DWORD old;
    for (int i = 0; i < 3000; i++) {
        u8 *p = pages(4096, i & 1 ? PAGE_READWRITE : RWX);
        constant(p, i);
        if (((Fn)p)() != (unsigned)i) bad++;
        if (i % 4 == 1) VirtualProtect(p, 4096, RWX, &old);
        constant(p, i + 1);
        if (((Fn)p)() != (unsigned)i + 1) bad++;
        VirtualFree(p, 0, MEM_RELEASE);
    }
    return bad;
}
static int m_dep(int n)
{
    HANDLE t[4], pipe_write, r;
    DWORD done, bad = 0, value;
#ifdef _WIN64
    printf("  32-bit only\n");
    return result("dep", 1, 1);
#endif
    ULONG flags = 2; /* MEM_EXECUTE_OPTION_ENABLE */
    LONG(WINAPI * set)(HANDLE, int, void *, ULONG) = (void *)GetProcAddress(GetModuleHandleA("ntdll"), "NtSetInformationProcess");
    LONG status = set(GetCurrentProcess(), 34, &flags, sizeof flags);
    if (status) { printf("  DEP not changed: status %lx\n", status); return result("dep", 1, 1); }
    CreatePipe(&pipe_read, &pipe_write, NULL, 0);
    r = CreateThread(NULL, 0, reader, NULL, 0, NULL);
    Sleep(200);
    for (int i = 0; i < 4; i++) t[i] = CreateThread(NULL, 0, dep_worker, NULL, 0, NULL);
    if (WaitForMultipleObjects(4, t, TRUE, 60000)) { printf("FAIL dep hung\n"); fflush(stdout); TerminateProcess(GetCurrentProcess(), 1); }
    for (int i = 0; i < 4; i++) { GetExitCodeThread(t[i], &value); bad += value; }
    WriteFile(pipe_write, "x", 1, &done, NULL);
    WaitForSingleObject(r, INFINITE);
    return result("dep", bad, 4 * 3000 * 2);
}

/* INFO: cost of protection changes and empty calls that change no byte, with 1000 functions in use. */
static int m_cost(int n)
{
    enum { FNS = 1000, SPACING = 256 };
    DWORD old, done;
    u8 *p = pages(FNS * SPACING, RWX);
    HANDLE f = temp_file("x", 1);
    double t[4], start;
    for (int i = 0; i < FNS; i++) constant(p + i * SPACING, i);
    VirtualProtect(p, FNS * SPACING, PAGE_EXECUTE_READ, &old);
    for (int mode = 0; mode < 4; mode++) {
        for (int i = 0; i < FNS; i++) ((Fn)(p + i * SPACING))();
        start = now();
        for (int k = 0; k < 20; k++) {
            if (mode == 1) { VirtualProtect(p, FNS * SPACING, RWX, &old); VirtualProtect(p, FNS * SPACING, PAGE_EXECUTE_READ, &old); }
            if (mode == 2) FlushInstructionCache(GetCurrentProcess(), NULL, 0);
            if (mode == 3) ReadFile(f, NULL, 0, &done, NULL);
            for (int i = 0; i < FNS; i++) ((Fn)(p + i * SPACING))();
        }
        t[mode] = (now() - start) / 20;
    }
    printf("INFO cost us per round of 1000 calls: nothing %.1f, protect %.1f, flush all %.1f, empty read %.1f\n", t[0], t[1], t[2], t[3]);
    return 0;
}

/* Reads at a file offset into code that another thread keeps running. Every read has to be complete. */
enum { READ_PAGES = 64, READ_SIZE = READ_PAGES * 4096 };
static volatile LONG read_stop;
static DWORD WINAPI read_runner(void *code)
{
    while (!read_stop)
        for (int i = 0; i < READ_PAGES; i++) ((void (*)(void))((u8 *)code + i * 4096))();
    return 0;
}
static int m_read_offset(int n)
{
    u8 *code = pages(READ_SIZE, RWX), *data = malloc(2 * READ_SIZE);
    int bad = 0, cut = 0, failed = 0;
    DWORD done;
    n = n ? n : 20000;
    memset(code, 0xc3, READ_SIZE);
    memset(data, 0x90, READ_SIZE);
    memset(data + READ_SIZE, 0x91, READ_SIZE);
    for (int i = 0; i < 2 * READ_PAGES; i++) data[i * 4096] = 0xc3;
    HANDLE f = temp_file(data, 2 * READ_SIZE), t = CreateThread(NULL, 0, read_runner, code, 0, NULL);
    if (!t) return result("read-offset", n, n);
    for (int i = 0; i < n; i++) {
        OVERLAPPED at = {0};
        at.Offset = (i & 1) * READ_SIZE;
        if (!ReadFile(f, code, READ_SIZE, &done, &at)) failed++, bad++;
        else if (done != READ_SIZE) cut++, bad++;
        else if (memcmp(code, data + at.Offset, READ_SIZE)) bad++;
    }
    read_stop = 1;
    WaitForSingleObject(t, INFINITE);
    if (bad) printf("  %d reads failed, %d were short, %d had wrong data\n", failed, cut, bad - failed - cut);
    return result("read-offset", bad, n);
}

static const struct { const char *name; int (*run)(int); } modes[] = {
    {"inline", m_inline}, {"reuse", m_reuse}, {"read", m_read}, {"readonly", m_readonly}, {"race", m_race}, {"return", m_return},
    {"views", m_views}, {"views-noflush", m_views_noflush}, {"query", m_query}, {"process", m_process}, {"dep", m_dep},
    {"churn", m_churn}, {"read-offset", m_read_offset}, {"cost", m_cost}, {"child", child},
};
int main(int argc, char **argv)
{
    for (size_t i = 0; argc > 1 && i < COUNT(modes); i++)
        if (!strcmp(argv[1], modes[i].name)) return modes[i].run(argc > 2 ? atoi(argv[2]) : 0);
    printf("usage: dyncode MODE [N]\n");
    return 2;
}
