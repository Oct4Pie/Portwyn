/* Stands in for libSDL3 in DXVK's native build: one display, and a Vulkan
 * surface without a window. */
#include <SDL3/SDL.h>
#include <dlfcn.h>
#include <stdlib.h>
#include <vulkan/vulkan.h>

static SDL_DisplayMode mode = {.displayID = 1, .format = SDL_PIXELFORMAT_XRGB8888, .w = 1920, .h = 1080,
    .pixel_density = 1, .refresh_rate = 60, .refresh_rate_numerator = 60, .refresh_rate_denominator = 1};

const char *SDL_GetError(void) { return "none"; }
bool SDL_InitSubSystem(SDL_InitFlags flags) { return true; }
void SDL_QuitSubSystem(SDL_InitFlags flags) {}
void SDL_free(void *memory) { free(memory); }

SDL_DisplayID *SDL_GetDisplays(int *count) {
    SDL_DisplayID *displays = calloc(2, sizeof(*displays));
    displays[0] = 1;
    *count = 1;
    return displays;
}
bool SDL_GetDisplayBounds(SDL_DisplayID display, SDL_Rect *rect) {
    *rect = (SDL_Rect){0, 0, mode.w, mode.h};
    return true;
}
bool SDL_GetDisplayUsableBounds(SDL_DisplayID display, SDL_Rect *rect) { return SDL_GetDisplayBounds(display, rect); }
const SDL_DisplayMode *SDL_GetCurrentDisplayMode(SDL_DisplayID display) { return &mode; }
const SDL_DisplayMode *SDL_GetDesktopDisplayMode(SDL_DisplayID display) { return &mode; }
SDL_DisplayMode **SDL_GetFullscreenDisplayModes(SDL_DisplayID display, int *count) {
    SDL_DisplayMode **modes = calloc(2, sizeof(*modes));
    modes[0] = &mode;
    *count = 1;
    return modes;
}
bool SDL_GetClosestFullscreenDisplayMode(SDL_DisplayID display, int width, int height, float rate, bool high_density,
                                         SDL_DisplayMode *closest) {
    *closest = mode;
    return true;
}

SDL_DisplayID SDL_GetDisplayForWindow(SDL_Window *window) { return 1; }
SDL_WindowFlags SDL_GetWindowFlags(SDL_Window *window) { return 0; }
bool SDL_GetWindowSizeInPixels(SDL_Window *window, int *width, int *height) {
    unsigned *native_width = dlsym(RTLD_DEFAULT, "native_window_width");
    unsigned *native_height = dlsym(RTLD_DEFAULT, "native_window_height");
    *width = native_width ? *native_width : 640;
    *height = native_height ? *native_height : 360;
    return true;
}
bool SDL_SetWindowSize(SDL_Window *window, int width, int height) { return true; }
bool SDL_SetWindowPosition(SDL_Window *window, int x, int y) { return true; }
bool SDL_SetWindowFullscreen(SDL_Window *window, bool fullscreen) { return true; }
bool SDL_SetWindowFullscreenMode(SDL_Window *window, const SDL_DisplayMode *fullscreen) { return true; }

char const *const *SDL_Vulkan_GetInstanceExtensions(Uint32 *count) {
    static const char *extensions[] = {"VK_KHR_surface", "VK_EXT_headless_surface"};
    *count = 2;
    return extensions;
}
bool SDL_Vulkan_LoadLibrary(const char *path) { return true; }
bool SDL_Vulkan_CreateSurface(SDL_Window *window, VkInstance instance, const VkAllocationCallbacks *allocator,
                              VkSurfaceKHR *surface) {
    PFN_vkGetInstanceProcAddr get = dlsym(dlopen("libvulkan.1.dylib", RTLD_NOW), "vkGetInstanceProcAddr");
    PFN_vkCreateHeadlessSurfaceEXT create = (void *)get(instance, "vkCreateHeadlessSurfaceEXT");
    VkHeadlessSurfaceCreateInfoEXT info = {VK_STRUCTURE_TYPE_HEADLESS_SURFACE_CREATE_INFO_EXT};
    return create && create(instance, &info, allocator, surface) == VK_SUCCESS;
}
