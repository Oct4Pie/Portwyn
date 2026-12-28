/* Threads run while main suspends them, reads their context and resumes them.
 *
 * thread_pause OUT MODE [SECONDS]
 *   code  workers write, run, protect and free executable memory
 *   lane  workers call the heap between scalar SSE instructions, which must keep the upper lanes
 *   spin  one worker waits in a loop with no call; suspending it must not wait for the loop to end
 *   exit  main returns while a worker spins; the caller checks that the process ends
 * Append -none to code or lane for the control without suspends.
 * -stuck and -bad break one worker, and the test must then fail.
 * The first line of OUT is the verdict; OUT ends with DONE. */
#include <windows.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <xmmintrin.h>

#define WORKERS 4
#define STALL_MS 5000
static volatile LONG stop, up, once, ops[WORKERS], wrong[WORKERS];
static const char *out;
static int stuck, bad;

static void verdict(int code, const char *format, ...)
{
    va_list args;
    FILE *file;
    if (InterlockedExchange(&once, 1)) Sleep(INFINITE);
    if (!(file = fopen(out, "w"))) ExitProcess(9);
    va_start(args, format);
    vfprintf(file, format, args);
    va_end(args);
    fprintf(file, "\nDONE\n");
    fclose(file);
    if (code >= 0) ExitProcess(code);
}

static LONG WINAPI crashed(EXCEPTION_POINTERS *e)
{
    verdict(5, "FAIL crash %lx at %p", e->ExceptionRecord->ExceptionCode, e->ExceptionRecord->ExceptionAddress);
    return 0;
}

static void broken(int i)
{
    if (stuck && i == 1 && ops[i] > 60) Sleep(INFINITE);
    if (bad && i == 2 && ops[i] == 60) InterlockedIncrement(&wrong[i]);
}

static DWORD WINAPI code_worker(void *arg)
{
    int i = (int)(INT_PTR)arg;
    while (!stop) {
        DWORD old;
        unsigned char *p = VirtualAlloc(0, 65536, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE);
        if (!p) { InterlockedIncrement(&wrong[i]); continue; }
        memcpy(p, "\xb8\0\0\0\0\xc3", 6);
        p[1] = (unsigned char)i;
        FlushInstructionCache(GetCurrentProcess(), p, 6);
        if (((int (*)(void))p)() != i) InterlockedIncrement(&wrong[i]);
        if (!VirtualProtect(p, 4096, PAGE_READONLY, &old) || !VirtualFree(p, 0, MEM_RELEASE)) InterlockedIncrement(&wrong[i]);
        InterlockedIncrement(&ops[i]);
        broken(i);
    }
    return 0;
}

static int lanes_wrong(void)
{
    float in[4] = {1, 2, 3, 4}, result[4];
    __m128 a = _mm_loadu_ps(in), b = _mm_set_ss(1.0f);
    __asm__ volatile("addss %1,%0\n\tsqrtss %0,%0" : "+x"(a) : "x"(b));
    _mm_storeu_ps(result, a);
    return result[1] != 2 || result[2] != 3 || result[3] != 4;
}

static DWORD WINAPI lane_worker(void *arg)
{
    int i = (int)(INT_PTR)arg, k;
    HANDLE heap = GetProcessHeap();
    while (!stop) {
        for (k = 0; k < 20; k++) {
            void *p = HeapAlloc(heap, 0, (i & 1) ? 300000 + k * 70000 : 64 + k * 900);
            if (!p || !HeapFree(heap, 0, p) || lanes_wrong()) InterlockedIncrement(&wrong[i]);
        }
        InterlockedIncrement(&ops[i]);
        broken(i);
    }
    return 0;
}

static DWORD WINAPI spin_worker(void *arg)
{
    up = 1;
    __asm__ volatile("1: pause\n\tcmpl $0,%0\n\tje 1b" :: "m"(stop) : "cc");
    return 0;
}

static DWORD WINAPI release(void *arg) { Sleep(STALL_MS); stop = 1; return 0; }

static DWORD WINAPI watch(void *arg)
{
    LONG last[WORKERS] = {0};
    DWORD since[WORKERS], now;
    int i;
    for (i = 0; i < WORKERS; i++) since[i] = GetTickCount();
    while (!stop) {
        Sleep(250);
        now = GetTickCount();
        for (i = 0; i < WORKERS; i++) {
            LONG n = ops[i];
            if (n != last[i]) { last[i] = n; since[i] = now; }
            else if (!stop && now - since[i] > STALL_MS) verdict(3, "FAIL worker %d stopped after %ld operations", i, n);
        }
    }
    return 0;
}

static int spin_test(int leave)
{
    CONTEXT context;
    DWORD start, took, count;
    BOOL ok;
    HANDLE thread = CreateThread(0, 0, spin_worker, 0, 0, 0);
    while (!up) Sleep(1);
    Sleep(200);
    if (leave) { verdict(-1, "RETURNED"); return 0; }
    CreateThread(0, 0, release, 0, 0, 0);
    context.ContextFlags = CONTEXT_FULL;
    start = GetTickCount();
    count = SuspendThread(thread);
    ok = GetThreadContext(thread, &context) && count == 0;
    took = GetTickCount() - start;
    ResumeThread(thread);
    if (!ok || took > 1000) verdict(4, "FAIL suspend ok %d took %lu ms", ok, took);
    verdict(0, "OK suspend took %lu ms", took);
    return 0;
}

int main(int argc, char **argv)
{
    HANDLE thread[WORKERS];
    LARGE_INTEGER hz, from, now;
    const char *mode;
    LONG n = 0, failed = 0, total = 0;
    DWORD start, seconds, waited;
    int i, suspend;
    if (argc < 3) return 2;
    out = argv[1];
    mode = argv[2];
    seconds = argc > 3 ? atoi(argv[3]) : 12;
    suspend = !strstr(mode, "-none");
    stuck = !!strstr(mode, "-stuck");
    bad = !!strstr(mode, "-bad");
    SetUnhandledExceptionFilter(crashed);
    if (!strncmp(mode, "spin", 4) || !strncmp(mode, "exit", 4)) return spin_test(mode[0] == 'e');
    if (strncmp(mode, "code", 4) && strncmp(mode, "lane", 4)) return 2;
    for (i = 0; i < WORKERS; i++)
        thread[i] = CreateThread(0, 0, mode[0] == 'c' ? code_worker : lane_worker, (void *)(INT_PTR)i, 0, 0);
    CreateThread(0, 0, watch, 0, 0, 0);
    for (i = 0; i < WORKERS; i++) while (ops[i] < 50) Sleep(1);
    QueryPerformanceFrequency(&hz);
    start = GetTickCount();
    while (GetTickCount() - start < seconds * 1000) {
        i = n & (WORKERS - 1);
        if (suspend) {
            CONTEXT context;
            context.ContextFlags = CONTEXT_FULL;
            if (SuspendThread(thread[i]) == (DWORD)-1 || !GetThreadContext(thread[i], &context) ||
                ResumeThread(thread[i]) == (DWORD)-1) failed++;
        }
        n++;
        QueryPerformanceCounter(&from);
        do QueryPerformanceCounter(&now);
        while ((now.QuadPart - from.QuadPart) * 1000000 / hz.QuadPart < (n * 37) % 200);
    }
    stop = 1;
    waited = WaitForMultipleObjects(WORKERS, thread, TRUE, STALL_MS);
    for (i = 0; i < WORKERS; i++) total += ops[i];
    if (waited != WAIT_OBJECT_0) verdict(3, "FAIL a worker did not stop (%lu), %ld suspends, %ld operations", waited, n, total);
    if (failed || wrong[0] || wrong[1] || wrong[2] || wrong[3])
        verdict(4, "FAIL wrong %ld %ld %ld %ld, failed suspends %ld of %ld", wrong[0], wrong[1], wrong[2], wrong[3], failed, n);
    verdict(0, "OK %ld suspends, %ld operations", n, total);
    return 0;
}
