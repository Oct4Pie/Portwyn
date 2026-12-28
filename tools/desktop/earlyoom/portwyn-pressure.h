/* Portwyn policy, kept separate so the exact predicate is tested natively.
 * PSI full is the percentage of time ALL non-idle tasks stalled on memory.
 * Gate on headroom too: historical PSI must not kill after memory recovers.
 */
#ifndef PORTWYN_PRESSURE_H
#define PORTWYN_PRESSURE_H
#include <signal.h>
#include <stdbool.h>
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

/* Native Steam helpers can have the same comm as a Wine Chromium launcher.
 * The exe symlink identifies them without reading their address space.
 */
static inline bool portwyn_desktop_exe_exempt(const char *procdir, int pid)
{
    const char *enabled = getenv("PORTWYN_EARLYOOM_SAFE_DESKTOP");
    if (!enabled || strcmp(enabled, "1") != 0)
        return false;
    char path[PATH_MAX], exe[PATH_MAX];
    int written = snprintf(path, sizeof(path), "%s/%d/exe", procdir, pid);
    if (written < 0 || (size_t)written >= sizeof(path))
        return false;
    ssize_t length = readlink(path, exe, sizeof(exe) - 1);
    if (length < 0)
        return false;
    exe[length] = 0;
    char *deleted = strstr(exe, " (deleted)");
    if (deleted)
        *deleted = 0;
    const char *name = strrchr(exe, '/');
    if (!name)
        return false;
    ++name;
    return strcmp(name, "steam") == 0 || strcmp(name, "steamwebhelper") == 0 ||
           strcmp(name, "labwc") == 0 || strcmp(name, "Xwayland") == 0 ||
           strcmp(name, "portwyn-agent") == 0;
}
static inline int portwyn_pressure_signal(double available_percent, double full_avg10, bool fresh_stalls)
{
    if (!fresh_stalls || available_percent > 20.0 || full_avg10 < 10.0)
        return 0;
    return full_avg10 >= 25.0 ? SIGKILL : SIGTERM;
}

static unsigned long long portwyn_pressure_total;
static bool portwyn_pressure_initialized;
static bool portwyn_pressure_fresh;

static inline void portwyn_pressure_reset(void)
{
    portwyn_pressure_initialized = false;
    portwyn_pressure_fresh = false;
}

static inline bool portwyn_pressure_observe(unsigned long long total, bool consume)
{
    if (consume) {
        portwyn_pressure_fresh = portwyn_pressure_initialized && total > portwyn_pressure_total;
        portwyn_pressure_total = total;
        portwyn_pressure_initialized = true;
    }
    return portwyn_pressure_fresh;
}

/* Use the same predicate during victim selection and TERM escalation. */
static inline int portwyn_pressure_read_signal(double available_percent, bool consume)
{
    const char *enabled = getenv("PORTWYN_EARLYOOM_PSI");
    if (!enabled || strcmp(enabled, "1") != 0)
        return 0;
    FILE *psi = fopen("/proc/pressure/memory", "re");
    if (!psi)
        return 0; /* Ordinary memory thresholds still protect this case. */
    char line[256];
    double full = 0;
    unsigned long long total = 0;
    bool parsed = false;
    while (fgets(line, sizeof(line), psi)) {
        if (sscanf(line, "full avg10=%lf avg60=%*f avg300=%*f total=%llu", &full, &total) == 2) {
            parsed = true;
            break;
        }
    }
    fclose(psi);
    if (!parsed)
        return 0;
    int sig = portwyn_pressure_signal(available_percent, full, portwyn_pressure_observe(total, consume));
    if (sig)
        fprintf(stderr, "PORTWYN_MEMORY_PRESSURE:full_avg10=%.2f:available_percent=%.2f\n", full, available_percent);
    return sig;
}
#endif
