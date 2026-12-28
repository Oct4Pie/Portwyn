/* The part of Win32 that the guest graphics programs use, for a native build
 * without windows. The first window procedure gets every message. */
#pragma once
#include <limits.h>
#include <stddef.h>
#include <stdlib.h>
#include <time.h>
#include <unistd.h>
#ifndef __cplusplus
#include <wchar.h>
#endif
#include_next <windows.h>

#define CALLBACK
#define FORCEINLINE inline
#define WS_OVERLAPPEDWINDOW 0xcf0000
#define WS_VISIBLE 0x10000000
#define CW_USEDEFAULT ((int)0x80000000)
#define IDC_ARROW ((const char *)32512)
#define LOWORD(value) ((WORD)(value))
#define HIWORD(value) ((WORD)((uintptr_t)(value) >> 16))
#define _byteswap_ulong __builtin_bswap32

typedef uintptr_t WPARAM;
typedef intptr_t LPARAM, LRESULT;
typedef WORD ATOM;
typedef LRESULT (*WNDPROC)(HWND, UINT, WPARAM, LPARAM);
typedef struct { UINT style; WNDPROC lpfnWndProc; HINSTANCE hInstance; HANDLE hCursor; const char *lpszClassName; } WNDCLASSA;
typedef struct { UINT style; WNDPROC lpfnWndProc; HINSTANCE hInstance; HANDLE hCursor; const wchar_t *lpszClassName; } WNDCLASSW;
typedef struct { HWND hwnd; UINT message; WPARAM wParam; LPARAM lParam; } MSG;
typedef struct { WORD wVk; DWORD dwFlags; } KEYBDINPUT;
typedef struct { DWORD type; KEYBDINPUT ki; } INPUT;
typedef struct { DWORD cb; } STARTUPINFOA;
typedef struct { HANDLE hProcess, hThread; } PROCESS_INFORMATION;
typedef struct { WORD wProcessorArchitecture; } SYSTEM_INFO;
enum {
    WM_DESTROY = 2, WM_SIZE = 5, WM_CLOSE = 16, WM_QUIT = 18, WM_KEYDOWN = 256, VK_SPACE = 32, PM_REMOVE = 1,
    SW_SHOWNOACTIVATE = 4, SW_SHOW = 5, SWP_NOMOVE = 2, SWP_NOZORDER = 4, INPUT_KEYBOARD = 1, KEYEVENTF_KEYUP = 2,
    ERROR_CLASS_ALREADY_EXISTS = 1410,
};

extern WNDPROC native_window_proc;
extern unsigned native_window_width, native_window_height;
void native_post_message(UINT message, WPARAM wparam, LPARAM lparam);
int native_next_message(MSG *message);
void *native_symbol(const char *name);

#define NATIVE_WINDOW ((HWND)(uintptr_t)0x1000)
#define NATIVE_MODULE ((HMODULE)(uintptr_t)1)
#define LoadCursor(instance, name) NULL
#define RegisterClassA(info) (native_window_proc = (info)->lpfnWndProc, (ATOM)1)
#define RegisterClassW RegisterClassA
#define UnregisterClassW(name, instance) 1
#define CreateWindowA(name, title, style, x, y, width, height, ...) \
    (native_window_width = (width), native_window_height = (height), NATIVE_WINDOW)
#define CreateWindowW CreateWindowA
#define CreateWindowExW(extended, ...) CreateWindowA(__VA_ARGS__)
#define ShowWindow(window, how) 1
#define UpdateWindow(window) 1
#define SetForegroundWindow(window) 1
#define GetForegroundWindow() NATIVE_WINDOW
#define DestroyWindow(window) 1
#define PostQuitMessage(code) (void)0
#define DefWindowProcA(...) 0
#define DefWindowProcW(...) 0
#define PeekMessageA(message, ...) native_next_message(message)
#define PeekMessageW PeekMessageA
#define TranslateMessage(message) 1
#define DispatchMessageA(m) native_window_proc((m)->hwnd, (m)->message, (m)->wParam, (m)->lParam)
#define DispatchMessageW DispatchMessageA
#define SendInput(count, input, size) (native_post_message(WM_KEYDOWN, (input)->ki.wVk, 0), (count))
#define SetWindowPos(window, after, x, y, width, height, flags) \
    (native_window_width = (width), native_window_height = (height), \
     native_post_message(WM_SIZE, 0, (width) | (height) << 16))
#define GetClientRect(window, rect) \
    (*(rect) = (RECT){0, 0, (LONG)native_window_width, (LONG)native_window_height}, 1)

#define GetLastError() 0ul
#define GetModuleHandleA(name) NATIVE_MODULE
#define GetModuleHandleW(name) NATIVE_MODULE
#define LoadLibraryA(name) NATIVE_MODULE
#define GetModuleFileNameA(module, path, size) ((DWORD)snprintf(path, size, "native"))
#define GetProcAddress(module, name) ((void)(module), native_symbol(name))
#define GetCurrentProcess() NULL
#define GetCurrentProcessId() ((DWORD)getpid())
#define GetNativeSystemInfo(info) ((info)->wProcessorArchitecture = 12)
#define CreateProcessA(...) 1
#define GetExitCodeProcess(process, code) (*(code) = 0, 1)
#define TerminateProcess(process, code) (void)0
#define Sleep(milliseconds) usleep((milliseconds) * 1000)
#define GetTickCount64() ((ULONGLONG)(clock_gettime_nsec_np(CLOCK_MONOTONIC) / 1000000))
#define GetEnvironmentVariableA(name, value, size) \
    (getenv(name) ? (DWORD)snprintf(value, size, "%s", getenv(name)) : 0u)

/* Only the Direct3D 12 program waits on an event; other handles are null. */
HANDLE vkd3d_create_event(void);
unsigned vkd3d_wait_event(HANDLE event, unsigned milliseconds);
void vkd3d_destroy_event(HANDLE event);
#define CreateEventW(...) vkd3d_create_event()
#define WaitForSingleObject(event, ms) ((event) ? vkd3d_wait_event(event, ms) : WAIT_OBJECT_0)
#define CloseHandle(event) ((event) ? vkd3d_destroy_event(event) : (void)0)

#ifndef __cplusplus
#undef THIS
#undef THIS_
#define THIS INTERFACE *This
#define THIS_ INTERFACE *This,
#endif
