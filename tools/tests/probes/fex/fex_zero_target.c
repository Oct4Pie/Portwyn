/* Build with clang --target=x86_64-w64-windows-gnu -fms-extensions
 * -fseh-exceptions. Run under Portwyn Proton. */
#define _WIN32_WINNT 0x0a00
#include <windows.h>
#include <stdio.h>

static LONG check(EXCEPTION_POINTERS *info, DWORD expected) {
    ULONG_PTR low, high;
    GetCurrentThreadStackLimits(&low, &high);
    DWORD code = info->ExceptionRecord->ExceptionCode;
    DWORD64 sp = info->ContextRecord->Rsp;
    int valid = low <= sp && sp < high;
    fprintf(stderr, "FEX_SEH code=%08lx stack_ok=%d\n", (unsigned long)code, valid);
    if (code != expected || !valid)
        ExitProcess(4);
    return EXCEPTION_EXECUTE_HANDLER;
}

__declspec(noinline) static void call_missing(void) {
    FARPROC callback = GetProcAddress(GetModuleHandleW(NULL), "MissingCallbackInFixture");
    if (callback)
        ExitProcess(3);
    callback();
}

int main(void) {
    __try {
        RaiseException(0xe0001234, 0, 0, NULL);
        return 1;
    } __except (check(GetExceptionInformation(), 0xe0001234)) {}
    __try {
        call_missing();
        return 2;
    } __except (check(GetExceptionInformation(), EXCEPTION_ACCESS_VIOLATION)) {}
    fprintf(stderr, "FEX_SEH passed\n");
    return 0;
}
