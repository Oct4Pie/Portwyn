/* Preloaded into kk_device_destroy: vkDestroyDevice stops for a second after it
 * destroyed the retire list's lock. A compile worker that still releases its
 * result through the list then takes a destroyed lock. */
#include <dlfcn.h>
#include <errno.h>
#include <pthread.h>
#include <string.h>
#include <unistd.h>

#define INTERPOSE(replacement, original)                                                           \
    __attribute__((used, section("__DATA,__interpose"))) static const void *const                  \
        original##_pair[2] = {(const void *)replacement, (const void *)original}

static void say(const char *text) {
    write(STDERR_FILENO, text, strlen(text));
}

static int destroying(void) {
    static int *flag;
    if (!flag) flag = dlsym(RTLD_MAIN_ONLY, "destroying_device");
    return flag && *flag;
}

static int destroy(pthread_mutex_t *mutex) {
    int result = pthread_mutex_destroy(mutex);
    Dl_info caller;
    if (destroying() && dladdr(__builtin_return_address(0), &caller) && caller.dli_sname &&
        !strncmp(caller.dli_sname, "kk_retire_", 10)) {
        say("retire list destroyed\n");
        sleep(1);
    }
    return result;
}

static int lock(pthread_mutex_t *mutex) {
    int result = pthread_mutex_lock(mutex);
    if (result == EINVAL && destroying()) {
        say("a thread took a destroyed lock\n");
        _exit(3);
    }
    return result;
}

INTERPOSE(destroy, pthread_mutex_destroy);
INTERPOSE(lock, pthread_mutex_lock);
