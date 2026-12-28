/* A thread's alert has to survive a wait the emulator does in between.
 *
 * thread_alert OUT MODE [SECONDS]
 *   self  threads alert themselves, run new code, then ask for the alert. For 32-bit
 *         programs only: a 64-bit one can still lose alerts it sends itself
 *   pool  32 new threads take work from a condition variable, then stop. Repeated in new
 *         processes, because the code has to be new to the emulator
 *   lock  four threads share one lock; prints the rate, always passes
 * The first line of OUT is the verdict; OUT ends with DONE. */
#include <windows.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define POOL 32
#define CODE_SIZE 0x10000
static LONG (WINAPI *wait_alert)(const void *, const LARGE_INTEGER *);
static LONG (WINAPI *alert)(HANDLE);
static volatile LONG stop, lost, kept;
static const char *out;

static void verdict(int code, const char *format, ...)
{
    FILE *file = fopen(out, "w");
    va_list args;
    if (!file) ExitProcess(9);
    va_start(args, format);
    vfprintf(file, format, args);
    va_end(args);
    fputs("\nDONE\n", file);
    fclose(file);
    TerminateProcess(GetCurrentProcess(), code);
}

/* 40 short blocks the emulator hasn't seen yet. */
static void run_new_code(unsigned char *code, int *offset)
{
    unsigned char *p = code + *offset, *start = p;
    for (int i = 0; i < 40; i++)
    {
        int value = rand() | 1;
        *p++ = 0x05; memcpy(p, &value, 4); p += 4; /* add eax, value */
        *p++ = 0xeb; *p++ = 16; memset(p, 0xcc, 16); p += 16; /* jmp over int3 */
    }
    *p++ = 0xc3;
    FlushInstructionCache(GetCurrentProcess(), start, p - start);
    ((void (*)(void))start)();
    *offset = (*offset + 2048) % CODE_SIZE;
}

static unsigned char *new_code(void)
{
    return VirtualAlloc(NULL, CODE_SIZE, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE);
}

static DWORD WINAPI nothing(void *arg) { (void)arg; return 0; }

static DWORD WINAPI noise(void *arg)
{
    unsigned char *code = new_code();
    int offset = 0;
    while (!stop)
    {
        run_new_code(code, &offset);
        if (arg)
        {
            HANDLE thread = CreateThread(NULL, 65536, nothing, NULL, 0, NULL);
            WaitForSingleObject(thread, INFINITE);
            CloseHandle(thread);
        }
    }
    return 0;
}

static DWORD WINAPI self(void *arg)
{
    LARGE_INTEGER zero = {{0}};
    unsigned char *code = new_code();
    int offset = 0;
    (void)arg;
    while (!stop)
    {
        wait_alert(NULL, &zero);
        alert((HANDLE)(ULONG_PTR)GetCurrentThreadId());
        run_new_code(code, &offset);
        InterlockedIncrement(wait_alert(NULL, &zero) == WAIT_TIMEOUT ? &lost : &kept);
    }
    return 0;
}

static SRWLOCK lock = SRWLOCK_INIT;
static CONDITION_VARIABLE wake = CONDITION_VARIABLE_INIT;
static int work, quit;

static DWORD WINAPI worker(void *arg)
{
    (void)arg;
    AcquireSRWLockExclusive(&lock);
    for (;;)
    {
        while (!work && !quit) SleepConditionVariableSRW(&wake, &lock, INFINITE, 0);
        if (!work) break;
        work--;
    }
    ReleaseSRWLockExclusive(&lock);
    return 0;
}

static int pool_round(void)
{
    HANDLE threads[POOL];
    int asleep = 0;
    work = quit = 0;
    for (int i = 0; i < POOL; i++) threads[i] = CreateThread(NULL, 65536, worker, NULL, 0, NULL);
    for (int i = 0; i < 64; i++)
    {
        AcquireSRWLockExclusive(&lock);
        work++;
        ReleaseSRWLockExclusive(&lock);
        WakeConditionVariable(&wake);
        if (i % 4 == 0) Sleep(0);
    }
    AcquireSRWLockExclusive(&lock);
    quit = 1;
    ReleaseSRWLockExclusive(&lock);
    WakeAllConditionVariable(&wake);
    for (int i = 0; i < POOL; i++)
    {
        if (WaitForSingleObject(threads[i], asleep ? 0 : 10000)) asleep++;
        CloseHandle(threads[i]);
    }
    return asleep;
}

static void pool(const char *program, int bits, int seconds)
{
    DWORD end = GetTickCount() + seconds * 1000, asleep;
    int rounds = 0, bad = 0;
    char command[MAX_PATH + 32];
    snprintf(command, sizeof(command), "\"%s\" - round", program);
    do
    {
        STARTUPINFOA startup = {sizeof(startup)};
        PROCESS_INFORMATION process;
        if (!CreateProcessA(NULL, command, NULL, NULL, FALSE, 0, NULL, NULL, &startup, &process))
            verdict(2, "FAIL no new process: %lu", GetLastError());
        if (WaitForSingleObject(process.hProcess, 60000)) TerminateProcess(process.hProcess, POOL);
        WaitForSingleObject(process.hProcess, INFINITE);
        GetExitCodeProcess(process.hProcess, &asleep);
        CloseHandle(process.hThread);
        CloseHandle(process.hProcess);
        rounds++;
        if (asleep) bad++;
    } while ((LONG)(end - GetTickCount()) > 0);
    verdict(bad != 0, "%s %d-bit: %d of %d rounds left threads asleep", bad ? "FAIL" : "OK", bits, bad, rounds);
}

static CRITICAL_SECTION section;
static volatile LONG taken;

static DWORD WINAPI locker(void *arg)
{
    LONG count = 0;
    (void)arg;
    while (!stop)
    {
        EnterCriticalSection(&section);
        for (volatile int i = 0; i < 200; i++) ;
        LeaveCriticalSection(&section);
        count++;
    }
    InterlockedExchangeAdd(&taken, count);
    return 0;
}

int main(int argc, char **argv)
{
    HMODULE ntdll = GetModuleHandleA("ntdll");
    int bits = sizeof(void *) * 8, seconds = argc > 3 ? atoi(argv[3]) : 10;
    HANDLE threads[4];
    if (argc < 3) return 9;
    out = argv[1];
    wait_alert = (void *)GetProcAddress(ntdll, "NtWaitForAlertByThreadId");
    alert = (void *)GetProcAddress(ntdll, "NtAlertThreadByThreadId");
    if (!wait_alert || !alert) verdict(2, "FAIL no thread alerts");
    if (!strcmp(argv[2], "lock"))
    {
        InitializeCriticalSectionAndSpinCount(&section, 0);
        for (int i = 0; i < 4; i++) threads[i] = CreateThread(NULL, 0, locker, NULL, 0, NULL);
        Sleep(seconds * 1000);
        stop = 1;
        WaitForMultipleObjects(4, threads, TRUE, INFINITE);
        verdict(0, "OK %d-bit lock taken %ld times a second", bits, taken / seconds);
    }
    if (!strcmp(argv[2], "pool")) pool(argv[0], bits, seconds);
    for (int i = 0; i < 4; i++) CloseHandle(CreateThread(NULL, 0, noise, (void *)(ULONG_PTR)(i & 1), 0, NULL));
    if (!strcmp(argv[2], "self"))
    {
        for (int i = 0; i < 4; i++) threads[i] = CreateThread(NULL, 0, self, NULL, 0, NULL);
        Sleep(seconds * 1000);
        stop = 1;
        WaitForMultipleObjects(4, threads, TRUE, INFINITE);
        verdict(lost || !kept, "%s %ld alerts kept, %ld lost", lost || !kept ? "FAIL" : "OK", kept, lost);
    }
    if (!strcmp(argv[2], "round")) TerminateProcess(GetCurrentProcess(), pool_round());
    return 9;
}
