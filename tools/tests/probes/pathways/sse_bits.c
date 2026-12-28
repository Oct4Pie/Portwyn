// Writes the raw result of SSE operations on edge-case and random inputs in
// every rounding and denormal mode. Compare the files from two translators
// with sse_diff.py.
#include <emmintrin.h>
#include <smmintrin.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#ifdef _WIN32
#include <windows.h>
#define CROSS() ((void)GetCurrentThreadId())
#else
#include <unistd.h>
#define CROSS() ((void)getppid())
#endif

#define N 40
static uint32_t F[N] = {0, 0x80000000, 0x3f800000, 0xbf800000, 1, 0x80000001, 0x007fffff, 0x807fffff,
  0x00800000, 0x80800000, 0x7f7fffff, 0xff7fffff, 0x7f800000, 0xff800000, 0x7fc00000, 0xffc00000,
  0x7fc12345, 0xffc54321, 0x7f812345, 0xff854321, 0x7e800000, 0x00400000, 0x40490fdb, 0xc2f6e979,
  0x4f000000, 0xcf000000, 0x4effffff, 0x3f000000};
static uint64_t D[N] = {0, 1ull << 63, 0x3ff0000000000000, 0xbff0000000000000, 1, 0x8000000000000001,
  0x000fffffffffffff, 0x800fffffffffffff, 0x0010000000000000, 0x8010000000000000, 0x7fefffffffffffff,
  0xffefffffffffffff, 0x7ff0000000000000, 0xfff0000000000000, 0x7ff8000000000000, 0xfff8000000000000,
  0x7ff8000012345678, 0xfff8000087654321, 0x7ff0000012345678, 0xfff0000087654321, 0x7fd0000000000000,
  0x0008000000000000, 0x400921fb54442d18, 0xc05edd3c07ee0b0b, 0x41e0000000000000, 0xc1e0000000000000,
  0x41dfffffffc00000, 0x3fe0000000000000, 0x3690000000000000, 0x3800000000000000};

static FILE* out;
static int cross;
static volatile __m128i va, vb, vr;

static void put(const char* op, unsigned mode, int i, int j, __m128i r) {
  struct { char op[12]; uint16_t mode; uint8_t i, j; uint8_t r[16]; } rec;
  memset(&rec, 0, sizeof rec);
  strncpy(rec.op, op, 11);
  rec.mode = mode | (cross ? 1 : 0);
  rec.i = i; rec.j = j;
  _mm_storeu_si128((__m128i*)rec.r, r);
  fwrite(&rec, sizeof rec, 1, out);
}

#define S(x) _mm_castsi128_ps(x)
#define P(x) _mm_castsi128_pd(x)
#define IS(x) _mm_castps_si128(x)
#define ID(x) _mm_castpd_si128(x)
#define RUN(name, expr) do { \
    va = a; vb = b; \
    _mm_setcsr(mode | 0x1f80); \
    if (cross) CROSS(); \
    { __m128i x = va, y = vb; vr = (expr); } \
    _mm_setcsr(0x1f80); \
    put(name, mode, i, j, vr); } while (0)

int main(int argc, char** argv) {
  out = fopen(argc > 1 ? argv[1] : "sse.bin", "wb");
  if (!out) return 2;
  uint64_t s = 0x9e3779b97f4a7c15;
  for (int i = 28; i < N; i++) { s = s * 6364136223846793005ull + 1442695040888963407ull; F[i] = s >> 32; }
  for (int i = 30; i < N; i++) { s = s * 6364136223846793005ull + 1442695040888963407ull; D[i] = s; }
  for (cross = 0; cross < 2; cross++)
  for (int m = 0; m < 16; m++) {
    unsigned mode = ((m & 3) << 13) | (m & 4 ? 0x8000 : 0) | (m & 8 ? 0x40 : 0);
    for (int i = 0; i < N; i++) for (int j = 0; j < N; j++) {
      __m128i a = _mm_set_epi32(F[(i + 7) % N], F[(i + 3) % N], 0x11223344, F[i]);
      __m128i b = _mm_set_epi32(F[(j + 5) % N], F[(j + 11) % N], F[(j + 1) % N], F[j]);
      RUN("addss", IS(_mm_add_ss(S(x), S(y)))); RUN("subss", IS(_mm_sub_ss(S(x), S(y))));
      RUN("mulss", IS(_mm_mul_ss(S(x), S(y)))); RUN("divss", IS(_mm_div_ss(S(x), S(y))));
      RUN("minss", IS(_mm_min_ss(S(x), S(y)))); RUN("maxss", IS(_mm_max_ss(S(x), S(y))));
      RUN("addps", IS(_mm_add_ps(S(x), S(y)))); RUN("subps", IS(_mm_sub_ps(S(x), S(y))));
      RUN("mulps", IS(_mm_mul_ps(S(x), S(y)))); RUN("divps", IS(_mm_div_ps(S(x), S(y))));
      RUN("minps", IS(_mm_min_ps(S(x), S(y)))); RUN("maxps", IS(_mm_max_ps(S(x), S(y))));
      RUN("cmpltss", IS(_mm_cmplt_ss(S(x), S(y)))); RUN("cmpleps", IS(_mm_cmple_ps(S(x), S(y))));
      RUN("cmpeqps", IS(_mm_cmpeq_ps(S(x), S(y)))); RUN("cmpunordps", IS(_mm_cmpunord_ps(S(x), S(y))));
      RUN("haddps", IS(_mm_hadd_ps(S(x), S(y)))); RUN("addsubps", IS(_mm_addsub_ps(S(x), S(y))));
      RUN("dpps", IS(_mm_dp_ps(S(x), S(y), 0xff)));
      RUN("comiss", _mm_set_epi32(0, _mm_comilt_ss(S(x), S(y)), _mm_comieq_ss(S(x), S(y)), _mm_comigt_ss(S(x), S(y))));
      if (j == 0) {
        RUN("sqrtss", IS(_mm_sqrt_ss(S(x)))); RUN("sqrtps", IS(_mm_sqrt_ps(S(x))));
        RUN("cvtss2sd", ID(_mm_cvtss_sd(P(y), S(x)))); RUN("cvtps2pd", ID(_mm_cvtps_pd(S(x))));
        RUN("cvtps2dq", _mm_cvtps_epi32(S(x))); RUN("cvttps2dq", _mm_cvttps_epi32(S(x)));
        RUN("roundps", IS(_mm_round_ps(S(x), 4))); RUN("floorss", IS(_mm_floor_ss(S(y), S(x))));
        RUN("rcpps", IS(_mm_rcp_ps(S(x)))); RUN("rsqrtps", IS(_mm_rsqrt_ps(S(x))));
      }
      a = _mm_set_epi64x(D[(i + 7) % N], D[i]); b = _mm_set_epi64x(D[(j + 5) % N], D[j]);
      RUN("addsd", ID(_mm_add_sd(P(x), P(y)))); RUN("subsd", ID(_mm_sub_sd(P(x), P(y))));
      RUN("mulsd", ID(_mm_mul_sd(P(x), P(y)))); RUN("divsd", ID(_mm_div_sd(P(x), P(y))));
      RUN("minsd", ID(_mm_min_sd(P(x), P(y)))); RUN("maxsd", ID(_mm_max_sd(P(x), P(y))));
      RUN("addpd", ID(_mm_add_pd(P(x), P(y)))); RUN("mulpd", ID(_mm_mul_pd(P(x), P(y))));
      RUN("divpd", ID(_mm_div_pd(P(x), P(y)))); RUN("minpd", ID(_mm_min_pd(P(x), P(y))));
      RUN("maxpd", ID(_mm_max_pd(P(x), P(y)))); RUN("cmpltpd", ID(_mm_cmplt_pd(P(x), P(y))));
      if (j == 0) {
        RUN("sqrtsd", ID(_mm_sqrt_sd(P(y), P(x)))); RUN("cvtsd2ss", IS(_mm_cvtsd_ss(S(y), P(x))));
        RUN("cvtpd2ps", IS(_mm_cvtpd_ps(P(x)))); RUN("cvtpd2dq", _mm_cvtpd_epi32(P(x)));
      }
    }
  }
  fclose(out);
  puts("SSE_BITS_DONE");
  return 0;
}
