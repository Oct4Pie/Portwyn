#include <windows.h>
#include <dlfcn.h>

WNDPROC native_window_proc;
unsigned native_window_width, native_window_height;
static MSG queue[16];
static unsigned queue_read, queue_write;

void native_post_message(UINT message, WPARAM wparam, LPARAM lparam) {
    queue[queue_write++ % 16] = (MSG){NATIVE_WINDOW, message, wparam, lparam};
}

int native_next_message(MSG *message) {
    if (queue_read == queue_write) return 0;
    *message = queue[queue_read++ % 16];
    return 1;
}

void *native_symbol(const char *name) {
    return dlsym(RTLD_DEFAULT, name);
}
