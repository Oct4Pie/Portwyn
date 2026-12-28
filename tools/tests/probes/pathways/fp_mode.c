// Checks that x64 code keeps x86 floating point and native Windows code keeps
// its own, across calls, faults in both, callbacks and thread suspension.
#include <windows.h>
#include <math.h>
#include <setjmp.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <emmintrin.h>

static double (*crt_copysign)(double, double);
static double (*crt_sinh)(double);
static void* (*crt_memcpy)(void*, const void*, size_t);
static void (*crt_qsort)(void*, size_t, size_t, int (*)(const void*, const void*));
static LONG bad[4];
static volatile LONG stop, rounds[3];
static __thread jmp_buf env;
static __thread int armed;
static __thread int handler_bad;

static uint64_t bits(double d) { uint64_t u; memcpy(&u, &d, 8); return u; }

// x86 gives a negative NaN for 0/0 and the second operand for min(NaN, x). Without FPCR.AH both differ.
static int x64_ok(void) {
  volatile double zero = 0, one = 1;
  __m128d nan = _mm_div_sd(_mm_set_sd(zero), _mm_set_sd(zero));
  __m128d min = _mm_min_sd(nan, _mm_set_sd(one));
  return bits(_mm_cvtsd_f64(nan)) == 0xfff8000000000000 && _mm_cvtsd_f64(min) == 1;
}

// Wrong when native code runs with FPCR.AH set.
static int native_ok(void) {
  return bits(crt_copysign(1.5, -0.0)) == 0xbff8000000000000 && bits(crt_copysign(-0.0, 1.0)) == 0 && crt_sinh(-1.0) < -1.1;
}

static void check(int where) {
  if (!x64_ok()) InterlockedIncrement(&bad[where]);
  if (!native_ok()) InterlockedIncrement(&bad[where]);
  if (!x64_ok()) InterlockedIncrement(&bad[where]);
}

static LONG CALLBACK on_fault(EXCEPTION_POINTERS* info) {
  if (!armed || info->ExceptionRecord->ExceptionCode != EXCEPTION_ACCESS_VIOLATION) return EXCEPTION_CONTINUE_SEARCH;
  armed = 0;
  if (!native_ok() || !x64_ok()) handler_bad = 1;
  longjmp(env, 1);
}

static int compare(const void* a, const void* b) {
  if (!x64_ok()) InterlockedIncrement(&bad[2]);
  double x = *(const double*)a, y = *(const double*)b;
  return x < y ? -1 : x > y;
}

static DWORD WINAPI worker(void* arg) {
  while (!stop) { check(3); InterlockedIncrement(&rounds[(INT_PTR)arg]); }
  return 0;
}

int main(int argc, char** argv) {
  FILE* out = argc > 1 ? fopen(argv[1], "w") : stdout;
  HMODULE m = LoadLibraryA("ucrtbase.dll");
  crt_copysign = (void*)GetProcAddress(m, "copysign");
  crt_sinh = (void*)GetProcAddress(m, "sinh");
  crt_memcpy = (void*)GetProcAddress(m, "memcpy");
  crt_qsort = (void*)GetProcAddress(m, "qsort");
  AddVectoredExceptionHandler(1, on_fault);
  char* page = VirtualAlloc(0, 4096, MEM_RESERVE, PAGE_NOACCESS);
  char buffer[256] = {0};

  for (int i = 0; i < 200000; i++) check(0);

  // The faults land in native memcpy, called with x64 floating point in use, and in x64 code.
  for (int i = 0; i < 4000; i++) {
    volatile int kind = i & 1;
    if (!setjmp(env)) {
      if (!x64_ok()) bad[1]++;
      armed = 1;
      if (kind) crt_memcpy(buffer, page, 64);
      else *(volatile double*)page = sqrt((double)i) * 1.5;
      bad[1]++;
    }
    check(1);
    if (handler_bad) { bad[1]++; handler_bad = 0; }
  }

  double values[64];
  for (int k = 0; k < 2000; k++) {
    for (int i = 0; i < 64; i++) values[i] = (double)((i * 37 + k) % 64) / 3;
    crt_qsort(values, 64, sizeof(double), compare);
    check(2);
    for (int i = 1; i < 64; i++) if (values[i - 1] > values[i]) bad[2]++;
  }

  HANDLE t[3];
  for (int i = 0; i < 3; i++) t[i] = CreateThread(0, 0, worker, (void*)(INT_PTR)i, 0, 0);
  int failed = 0;
  for (int i = 0; i < 3; i++) while (!rounds[i]) Sleep(1);
  LONG first[3] = {rounds[0], rounds[1], rounds[2]};
  for (int i = 0; i < 1500; i++) {
    CONTEXT c;
    c.ContextFlags = CONTEXT_FULL;
    if (SuspendThread(t[i % 3]) == (DWORD)-1 || !GetThreadContext(t[i % 3], &c)) failed++;
    else if (i % 2 && !SetThreadContext(t[i % 3], &c)) failed++;
    if (ResumeThread(t[i % 3]) == (DWORD)-1) failed++;
  }
  stop = 1;
  if (WaitForMultipleObjects(3, t, TRUE, 10000) != WAIT_OBJECT_0) failed++;
  for (int i = 0; i < 3; i++) failed += rounds[i] == first[i];
  failed += bad[0] | bad[1] | bad[2] | bad[3] ? 1 : 0;
  fprintf(out, "calls %ld\nfaults %ld\ncallbacks %ld\nsuspends %ld\nfailures %d\n%s\n", bad[0], bad[1], bad[2], bad[3], failed,
          failed ? "FP_MODE_FAILED" : "FP_MODE_OK");
  fclose(out);
  if (failed) TerminateProcess(GetCurrentProcess(), 1); /* a stuck thread would hold the exit */
  return 0;
}
