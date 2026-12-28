/* Native Wine broker control: window close, ignored close, exact exit status. */
#include <windows.h>
#include <string.h>
#include <stdio.h>
static int ignore_close;
static LRESULT CALLBACK window_proc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp)
{
    if (msg == WM_CLOSE) {
        if (!ignore_close) PostQuitMessage(37);
        return 0;
    }
    return DefWindowProcW(hwnd, msg, wp, lp);
}
int main(int argc, char **argv)
{
    /* Start more than one wait group without opening dozens of windows.
     * Release them together, with a deadline if the harness goes away. */
    if (argc == 2 && !strcmp(argv[1], "wait-for-release")) {
        puts("ready");
        fflush(stdout);
        for (unsigned i = 0; i < 600; i++) {
            if (GetFileAttributesW(L"release") != INVALID_FILE_ATTRIBUTES)
                return 37;
            Sleep(100);
        }
        return 2;
    }
    ignore_close = argc > 1 && !strcmp(argv[1], "ignore-close");
    WNDCLASSW cls = { .lpfnWndProc = window_proc, .lpszClassName = L"PortwynBrokerControl",
                     .hInstance = GetModuleHandleW(NULL) };
    if (!RegisterClassW(&cls)) { fprintf(stderr, "RegisterClass error=%lu\n", GetLastError()); return 2; }
    HWND hwnd = CreateWindowW(cls.lpszClassName, L"Portwyn broker test", WS_OVERLAPPEDWINDOW,
                             0, 0, 320, 200, NULL, NULL, cls.hInstance, NULL);
    if (!hwnd) { fprintf(stderr, "CreateWindow error=%lu\n", GetLastError()); return 2; }
    ShowWindow(hwnd, SW_SHOW);
    puts("ready");
    fflush(stdout);
    MSG msg;
    while (GetMessageW(&msg, NULL, 0, 0) > 0) {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    return (int)msg.wParam;
}
