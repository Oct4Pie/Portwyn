/* Local Portwyn process-handle broker. Policy lives in portwyn-launcher-lifecycle.
 * Native ARM64 PE: no FEX, debugger attachment, or prefix-wide termination.
 */
#define PSAPI_VERSION 2
#include <windows.h>
#include <psapi.h>
#include <stdio.h>
#include <stdlib.h>

typedef LONG (WINAPI *query_fn)(HANDLE, ULONG, void *, ULONG, ULONG *);
typedef LONG (WINAPI *set_fn)(HANDLE, ULONG, void *, ULONG);
struct watched { HANDLE handle; DWORD unix_pid, wine_pid; unsigned long long start; int exited; };
static struct watched watched[512];
static unsigned count;
static CRITICAL_SECTION lock;
static volatile LONG stopping;

/* Wine maps and unmaps a Toolhelp snapshot for every Process32Next.
 * Ask for just the IDs in one call. A full buffer may be truncated. */
static DWORD process_ids(DWORD **ids, DWORD *capacity)
{
    for (;;) {
        DWORD used;
        if (*capacity) {
            if (!EnumProcesses(*ids, *capacity, &used)) return 0;
            if (used < *capacity) return used / sizeof(DWORD);
        }
        if (*capacity > MAXDWORD / 2) return 0;
        DWORD bytes = *capacity ? *capacity * 2 : 4096;
        DWORD *larger = realloc(*ids, bytes);
        if (!larger) return 0;
        *ids = larger;
        *capacity = bytes;
    }
}

static unsigned long long start_ticks(DWORD pid)
{
    char path[80], line[2048];
    snprintf(path, sizeof(path), "Z:\\proc\\%lu\\stat", (unsigned long)pid);
    FILE *file = fopen(path, "r");
    if (!file) return 0;
    char *read = fgets(line, sizeof(line), file);
    fclose(file);
    if (!read) return 0;
    char *field = strrchr(line, ')');
    if (!field) return 0;
    field = strtok(field + 1, " ");
    for (int i = 0; field && i < 19; ++i) field = strtok(NULL, " ");
    return field ? strtoull(field, NULL, 10) : 0;
}

static BOOL CALLBACK close_window(HWND window, LPARAM pid)
{
    DWORD owner = 0;
    GetWindowThreadProcessId(window, &owner);
    if (owner == (DWORD)pid) PostMessageW(window, WM_CLOSE, 0, 0);
    return TRUE;
}

/* Process handles stay signaled after exit. In the common case one wait
 * rules out the whole group. On a signal or wait failure, check each
 * retained handle so simultaneous exits still get individual receipts. */
static void report_exits(void)
{
    HANDLE handles[MAXIMUM_WAIT_OBJECTS];
    for (unsigned first = 0; first < count; first += MAXIMUM_WAIT_OBJECTS) {
        unsigned end = first + MAXIMUM_WAIT_OBJECTS;
        if (end > count) end = count;
        DWORD n = 0;
        for (unsigned i = first; i < end; ++i)
            if (!watched[i].exited) handles[n++] = watched[i].handle;
        if (!n || WaitForMultipleObjects(n, handles, FALSE, 0) == WAIT_TIMEOUT) continue;
        for (unsigned i = first; i < end; ++i) {
            struct watched *w = &watched[i];
            DWORD status;
            if (!w->exited && WaitForSingleObject(w->handle, 0) == WAIT_OBJECT_0 &&
                GetExitCodeProcess(w->handle, &status)) {
                printf("exit %lu %lu %llu %lu\n", (unsigned long)w->unix_pid,
                       (unsigned long)w->wine_pid, w->start, (unsigned long)status);
                w->exited = 1;
                CloseHandle(w->handle);
            }
        }
    }
}

static DWORD WINAPI commands(void *unused)
{
    char line[128], action[16];
    unsigned long unix_pid, wine_pid;
    (void)unused;
    while (fgets(line, sizeof(line), stdin)) {
        if (sscanf(line, "%15s %lu %lu", action, &unix_pid, &wine_pid) != 3) continue;
        EnterCriticalSection(&lock);
        for (unsigned i = 0; i < count; ++i) {
            struct watched *w = &watched[i];
            if (w->unix_pid != unix_pid || w->wine_pid != wine_pid || w->exited ||
                WaitForSingleObject(w->handle, 0) != WAIT_TIMEOUT) continue;
            if (!strcmp(action, "close")) EnumWindows(close_window, (LPARAM)wine_pid);
            else if (!strcmp(action, "kill")) TerminateProcess(w->handle, 1);
        }
        LeaveCriticalSection(&lock);
    }
    InterlockedExchange(&stopping, 1);
    return 0;
}

int main(void)
{
    HMODULE ntdll = GetModuleHandleW(L"ntdll.dll");
    query_fn query = (query_fn)(void *)GetProcAddress(ntdll, "NtQueryInformationProcess");
    set_fn set = (set_fn)(void *)GetProcAddress(ntdll, "NtSetInformationProcess");
    if (!query || !set) return 2;
    /* Don't hold Proton's wait-for-game-exit open ourselves. */
    HANDLE shutdown_event = NULL;
    if (set(GetCurrentProcess(), 1000, &shutdown_event, sizeof(shutdown_event))) return 3;
    InitializeCriticalSection(&lock);
    HANDLE reader = CreateThread(NULL, 0, commands, NULL, 0, NULL);
    if (!reader) return 4;
    DWORD *ids = NULL, capacity = 0;
    while (!InterlockedCompareExchange(&stopping, 0, 0)) {
        DWORD n = process_ids(&ids, &capacity);
        EnterCriticalSection(&lock);
        for (DWORD index = 0; index < n; ++index) {
            DWORD pid = ids[index];
            if (pid == GetCurrentProcessId()) continue;
            unsigned i;
            for (i = 0; i < count; ++i)
                if (watched[i].wine_pid == pid && !watched[i].exited) break;
            if (i != count || count == 512) continue;
            /* ProcessWineUnixPid walks threads via NtGetNextThread, which
             * requires PROCESS_QUERY_INFORMATION in Wine's server. */
            HANDLE h = OpenProcess(SYNCHRONIZE | PROCESS_QUERY_INFORMATION |
                                   PROCESS_TERMINATE, FALSE, pid);
            int unix_pid = 0;
            if (!h) continue;
            if (query(h, 1101, &unix_pid, sizeof(unix_pid), NULL) || unix_pid <= 1) {
                CloseHandle(h);
                continue;
            }
            unsigned long long start = start_ticks((DWORD)unix_pid);
            if (!start || WaitForSingleObject(h, 0) != WAIT_TIMEOUT) {
                CloseHandle(h);
                continue;
            }
            watched[count++] = (struct watched){ h, (DWORD)unix_pid, pid, start, 0 };
            printf("start %u %lu %llu\n", (unsigned)unix_pid, (unsigned long)pid, start);
        }
        report_exits();
        fflush(stdout);
        LeaveCriticalSection(&lock);
        Sleep(200);
    }
    free(ids);
    for (unsigned i = 0; i < count; ++i)
        if (!watched[i].exited) CloseHandle(watched[i].handle);
    CloseHandle(reader);
    if (shutdown_event) CloseHandle(shutdown_event);
    return 0;
}
