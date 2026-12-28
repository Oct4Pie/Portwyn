// Times calls from x64 code into the Windows C library and kernel32, each with
// floating-point work in the caller, as games do. The first pass is FEX seeing
// each function for the first time, the second is how a running game calls it.
#include <windows.h>
#include <stdio.h>

static double ns(LARGE_INTEGER a, LARGE_INTEGER b, LARGE_INTEGER f, int n) { return (b.QuadPart - a.QuadPart) * 1e9 / f.QuadPart / n; }
#define TIME(name, body) do { double best = 1e9; for (int r = 0; r < 15; r++) { LARGE_INTEGER a, b; QueryPerformanceCounter(&a); \
  for (int i = 0; i < N; i++) { body; x = x * .999f + .25f; } QueryPerformanceCounter(&b); double t = ns(a, b, freq, N); if (t < best) best = t; } \
  fprintf(out, "PATH%d %s %.2f\n", pass, name, best); } while (0)

static int order(const void* a, const void* b) { return *(const char*)a - *(const char*)b; }

int main(int argc, char** argv) {
  enum { N = 20000 };
  FILE* out = fopen(argc > 1 ? argv[1] : "crt_speed.txt", "w");
  HMODULE m = LoadLibraryA("ucrtbase.dll");
  LARGE_INTEGER freq;
  volatile float x = 1;
  volatile double y;
  if (!out || !m) return 2;
  QueryPerformanceFrequency(&freq);
  static const char* f1[] = {"sqrtf", "sinf", "cosf", "tanf", "acosf", "atanf", "expf", "logf", "floorf", "ceilf", "rintf", "roundf"};
  static const char* d1[] = {"sqrt", "sin", "cos", "exp", "log", "floor", "rint"};
  char name[32];
  for (int pass = 1; pass <= 2; pass++) {
    TIME("none", (void)0);
    for (int k = 0; k < 12; k++) {
      float (*f)(float) = (void*)GetProcAddress(m, f1[k]);
      snprintf(name, sizeof(name), "ucrt.%s", f1[k]);
      TIME(name, y = f(x / 300));
    }
    for (int k = 0; k < 7; k++) {
      double (*f)(double) = (void*)GetProcAddress(m, d1[k]);
      snprintf(name, sizeof(name), "ucrt.%s", d1[k]);
      TIME(name, y = f(x / 300));
    }
    float (*powf_)(float, float) = (void*)GetProcAddress(m, "powf");
    float (*atan2f_)(float, float) = (void*)GetProcAddress(m, "atan2f");
    float (*fmodf_)(float, float) = (void*)GetProcAddress(m, "fmodf");
    float (*fmaf_)(float, float, float) = (void*)GetProcAddress(m, "fmaf");
    int (*rand_)(void) = (void*)GetProcAddress(m, "rand");
    void* (*malloc_)(size_t) = (void*)GetProcAddress(m, "malloc");
    void (*free_)(void*) = (void*)GetProcAddress(m, "free");
    TIME("ucrt.powf", y = powf_(x, 1.5f));
    TIME("ucrt.atan2f", y = atan2f_(x, 1.5f));
    TIME("ucrt.fmodf", y = fmodf_(x, 1.5f));
    TIME("ucrt.fmaf", y = fmaf_(x, x, 1.5f));
    TIME("ucrt.rand", y = rand_());
    TIME("ucrt.malloc_free_64", { void* p = malloc_(64); x = x + 1; free_(p); });
    CRITICAL_SECTION c;
    SRWLOCK s = SRWLOCK_INIT;
    InitializeCriticalSection(&c);
    TIME("lock.critical_section", { EnterCriticalSection(&c); x = x + 1; LeaveCriticalSection(&c); });
    TIME("lock.srw", { AcquireSRWLockExclusive(&s); x = x + 1; ReleaseSRWLockExclusive(&s); });
    TIME("call.QueryPerformanceCounter", { LARGE_INTEGER q; QueryPerformanceCounter(&q); });
    // FEX checks new functions when it next compiles code, so run some.
    if (pass == 1) qsort(name, 8, 1, order);
  }
  fputs("CRT_SPEED_DONE\n", out);
  fclose(out);
  return 0;
}
