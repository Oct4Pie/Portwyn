// Wake delay through a futex after a run of quick hand-offs.
// ho busy|burst|pinned|pair : p50 p99 max in us
// ho two|twobusy|twopin : also wake a second thread right after the first, then keep running.
//   two: other CPUs idle. twobusy: other CPUs just turned busy. twopin: the second thread may only run
//   on the waker's CPU, like a per-CPU kernel worker, with other CPUs idle. Needs 2 CPUs or more.
#define _GNU_SOURCE
#include <linux/futex.h>
#include <pthread.h>
#include <sched.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>
#include <stdatomic.h>
static atomic_int a, b, c2, stop; static int two, twopin, n2; static long long *d2; static atomic_llong sent2; static atomic_llong sent; static long long *d; static int n, pin, burst; static atomic_int hot; enum { N = 400 };
static long long now(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec * 1000000000ll + t.tv_nsec; }
static void w(atomic_int *f, int v) { while (atomic_load(f) == v) syscall(SYS_futex, f, FUTEX_WAIT_PRIVATE, v, 0, 0, 0); }
static void k(atomic_int *f) { atomic_fetch_add(f, 1); syscall(SYS_futex, f, FUTEX_WAKE_PRIVATE, 1, 0, 0, 0); }
static void spin(long long ns) { long long e = now() + ns; while (now() < e); }
static void on(int c) { cpu_set_t s; CPU_ZERO(&s); CPU_SET(c, &s); sched_setaffinity(0, sizeof s, &s); }
static void *wakee(void *x) { if (pin) on(1); int v = 0; for (;;) { w(&a, v); long long t = now(), s = atomic_load(&sent); v++; if (stop) return 0; if (s) d[n++] = t - s; else k(&b); } }
static void *second(void *x) { if (twopin) on(1); int v = 0; for (;;) { w(&c2, v); long long t = now(); v++; if (stop) return 0; d2[n2++] = t - atomic_load(&sent2); } }
static void *busy(void *x) { while (!stop) { if (!burst || hot) spin(20000); else usleep(50); } return 0; }
static int cmp(const void *x, const void *y) { long long p = *(long long *)x, q = *(long long *)y; return p < q ? -1 : p > q; }
int main(int c, char **v) {
  int cpus = sysconf(_SC_NPROCESSORS_ONLN); pthread_t t, bt[64]; d = calloc(N + 8, 8); pin = !strcmp(v[1], "pinned"); burst = !strcmp(v[1], "burst") || !strcmp(v[1], "twobusy"); twopin = !strcmp(v[1], "twopin"); two = twopin || !strcmp(v[1], "two") || !strcmp(v[1], "twobusy"); d2 = calloc(N + 8, 8); pthread_t t2; int load = burst || !strcmp(v[1], "busy") ? cpus - 1 : 0;
  pthread_create(&t, 0, wakee, 0); if (two) pthread_create(&t2, 0, second, 0);
  if (pin || twopin) on(1);
  for (int i = 0; i < load; i++) pthread_create(bt + i, 0, busy, 0);
  int bv = 0; usleep(20000);
  for (int i = 0; i < N; i++) {
    for (int j = 0; j < 10; j++) { atomic_store(&sent, 0); k(&a); w(&b, bv); bv++; }
    hot = 1; if (burst) spin(300000); int before = n, before2 = n2; atomic_store(&sent, now()); k(&a); if (two) { atomic_store(&sent2, now()); k(&c2); } spin(5000000); hot = 0; while (n == before || (two && n2 == before2)) usleep(50); if (burst) usleep(300);
  }
  stop = 1; k(&a); pthread_join(t, 0); if (two) { k(&c2); pthread_join(t2, 0); } for (int i = 0; i < load; i++) pthread_join(bt[i], 0);
  qsort(d, n, 8, cmp); printf("%s p50 %.1f p90 %.1f p99 %.1f max %.1f us\n", v[1], d[n / 2] / 1e3, d[n * 9 / 10] / 1e3, d[n * 99 / 100] / 1e3, d[n - 1] / 1e3);
  if (two) { qsort(d2, n2, 8, cmp); printf("%s second p50 %.1f p90 %.1f p99 %.1f max %.1f us\n", v[1], d2[n2 / 2] / 1e3, d2[n2 * 9 / 10] / 1e3, d2[n2 * 99 / 100] / 1e3, d2[n2 - 1] / 1e3); }
}
