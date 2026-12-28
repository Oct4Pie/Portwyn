// Eight threads fight over Windows locks and the heap while doing
// floating-point work whose NaN signs and upper lanes differ between x86 and
// ARM. Any lost mode bit, lost update or damaged block is an error.
#include <windows.h>
#include <process.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <xmmintrin.h>

enum { THREADS = 8, ROUNDS = 200000 };
static CRITICAL_SECTION cs;
static SRWLOCK srw = SRWLOCK_INIT;
static volatile LONG64 by_cs, by_srw, errors;
static void *(*alloc)(size_t);
static void (*release)(void*);
static float (*root)(float);

static int fp_wrong(void) {
  volatile float zero = 0;
  const __m128 a = _mm_set_ps(4, 3, 2, zero), r = _mm_div_ss(a, _mm_set_ps(9, 9, 9, zero));
  uint32_t v[4];
  _mm_storeu_ps((float*)v, r);
  // x86 makes a negative NaN and keeps the first operand's upper lanes.
  return v[0] != 0xffc00000 || v[1] != 0x40000000 || v[2] != 0x40400000 || v[3] != 0x40800000;
}

static unsigned __stdcall work(void* arg) {
  const unsigned id = (unsigned)(uintptr_t)arg;
  char* kept[16] = {0};
  size_t size[16] = {0};
  for (int i = 0; i < ROUNDS; i++) {
    LONG64 bad = fp_wrong();
    EnterCriticalSection(&cs);
    bad += fp_wrong();
    by_cs++;
    if (i % 512 == 0) Sleep(0);
    LeaveCriticalSection(&cs);
    bad += fp_wrong();
    AcquireSRWLockExclusive(&srw);
    by_srw++;
    ReleaseSRWLockExclusive(&srw);
    bad += fp_wrong();
    AcquireSRWLockShared(&srw);
    bad += by_srw < i;
    ReleaseSRWLockShared(&srw);
    const int k = i % 16;
    for (size_t j = 0; kept[k] && j < size[k]; j += 97) bad += kept[k][j] != (char)(id + k);
    release(kept[k]);
    size[k] = 1 + (i * 7919u + id) % (i % 1000 == 0 ? 1200000 : 3000);
    kept[k] = alloc(size[k]);
    if (kept[k]) memset(kept[k], id + k, size[k]);
    bad += !kept[k] || fp_wrong() || root(i * (float)i) != (float)i || fp_wrong();
    if (bad) InterlockedAdd64(&errors, bad);
  }
  for (int k = 0; k < 16; k++) release(kept[k]);
  return 0;
}

int main(int argc, char** argv) {
  FILE* out = fopen(argc > 1 ? argv[1] : "lock_fp.txt", "w");
  HMODULE m = LoadLibraryA("ucrtbase.dll");
  HANDLE t[THREADS];
  if (!out || !m) return 2;
  alloc = (void*)GetProcAddress(m, "malloc");
  release = (void*)GetProcAddress(m, "free");
  root = (void*)GetProcAddress(m, "sqrtf");
  InitializeCriticalSection(&cs);
  for (int i = 0; i < THREADS; i++) t[i] = (HANDLE)_beginthreadex(0, 0, work, (void*)(uintptr_t)i, 0, 0);
  const int late = WaitForMultipleObjects(THREADS, t, TRUE, 120000) != WAIT_OBJECT_0;
  const LONG64 want = (LONG64)THREADS * ROUNDS;
  const int failed = late || errors || by_cs != want || by_srw != want;
  if (late) fprintf(out, "threads still running after 120 s\n");
  fprintf(out, "errors %lld, updates lost %lld and %lld: %s\n", (long long)errors, (long long)(want - by_cs), (long long)(want - by_srw),
    failed ? "LOCK_FP_FAILED" : "LOCK_FP_OK");
  fclose(out);
  if (failed) TerminateProcess(GetCurrentProcess(), 1);
  return 0;
}
