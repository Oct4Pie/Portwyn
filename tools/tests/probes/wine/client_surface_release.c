/* surfrace REPORT COUNT: one thread destroys a Vulkan surface while another destroys its window. */
#define VK_USE_PLATFORM_WIN32_KHR
#define VK_NO_PROTOTYPES
#include <windows.h>
#include <vulkan/vulkan.h>
#include <stdio.h>
#include <stdlib.h>

static VkInstance instance;
static VkSurfaceKHR surface;
static PFN_vkDestroySurfaceKHR destroy_surface;
static volatile LONG turn, finished, spin;

static DWORD WINAPI worker(void *arg)
{
    LONG seen = 0;
    (void)arg;
    for (;;)
    {
        while (turn == seen) YieldProcessor();
        if (turn < 0) return 0;
        seen = turn;
        for (volatile LONG i = spin; i > 0; i--) ;
        destroy_surface(instance, surface, NULL);
        InterlockedExchange(&finished, seen);
    }
}

int main(int argc, char **argv)
{
    static const char *extensions[] = {"VK_KHR_surface", "VK_KHR_win32_surface"};
    VkInstanceCreateInfo info = {VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO};
    PFN_vkGetInstanceProcAddr get;
    PFN_vkCreateInstance create;
    PFN_vkCreateWin32SurfaceKHR create_surface;
    WNDCLASSA wc = {0};
    FILE *report;
    int i, count;
    if (argc != 3 || !(report = fopen(argv[1], "w"))) return 2;
    setvbuf(report, NULL, _IONBF, 0);
    count = atoi(argv[2]);
    get = (void *)GetProcAddress(LoadLibraryA("vulkan-1.dll"), "vkGetInstanceProcAddr");
    if (!get) return 3;
    create = (void *)get(NULL, "vkCreateInstance");
    info.enabledExtensionCount = 2;
    info.ppEnabledExtensionNames = extensions;
    if (create(&info, NULL, &instance)) { fprintf(report, "no instance\n"); return 3; }
    create_surface = (void *)get(instance, "vkCreateWin32SurfaceKHR");
    destroy_surface = (void *)get(instance, "vkDestroySurfaceKHR");
    wc.lpfnWndProc = DefWindowProcA; wc.lpszClassName = "surfrace"; wc.hInstance = GetModuleHandleA(NULL);
    RegisterClassA(&wc);
    CloseHandle(CreateThread(NULL, 0, worker, NULL, 0, NULL));
    for (i = 1; i <= count; i++)
    {
        VkWin32SurfaceCreateInfoKHR si = {VK_STRUCTURE_TYPE_WIN32_SURFACE_CREATE_INFO_KHR};
        si.hinstance = wc.hInstance;
        si.hwnd = CreateWindowA("surfrace", "", WS_POPUP, 0, 0, 64, 64, 0, 0, wc.hInstance, 0);
        if (create_surface(instance, &si, NULL, &surface)) { fprintf(report, "no surface %d\n", i); return 3; }
        spin = (i * 37) % 20000;
        InterlockedExchange(&turn, i);
        DestroyWindow(si.hwnd);
        while (finished != i) YieldProcessor();
        if (!(i % 1000)) fprintf(report, "%d ", i);
    }
    fprintf(report, "DONE %d\n", count);
    fclose(report);
    TerminateProcess(GetCurrentProcess(), 0);
    return 0;
}
