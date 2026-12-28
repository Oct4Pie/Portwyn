// Writes the bits of x87 conversions, explicit rounding and SSE results across
// branches, loops and native calls. Compare the file between FEX builds.
#include <smmintrin.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <windows.h>

static FILE* out;
static uint64_t seed = 0x9e3779b97f4a7c15;
static void (WINAPI *volatile native)(DWORD);

static uint64_t next(void) {
  seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17;
  return seed;
}
static void put(const void* p, size_t n) { fwrite(p, 1, n, out); }

static void convert(uint64_t mantissa, uint16_t exponent) {
  struct { uint64_t m; uint16_t e; } __attribute__((packed)) v = {mantissa, exponent};
  double d; float f; uint16_t status;
  __asm__ volatile("fnclex; fldt %3; fstl %0; fstps %1; fnstsw %2" : "=m"(d), "=m"(f), "=a"(status) : "m"(v));
  status &= 1;
  put(&d, 8); put(&f, 4); put(&status, 2);
}

static void conversions(void) {
  static const uint64_t low[] = {0, 1, 0x3ff, 0x400, 0x401, 0x7ff, 0x800, 0xbff, 0xc00, 0xc01, 0x7fffffffff, 0x8000000000, 0x8000000001,
                                 0xffffffffff, 0x18000000000, 0x7fffffffffffffff, 0x7ffffffffffffbff, 0x7ffffffffffffc00, 0x7fffff7fffffffff, 0x7fffff8000000000};
  static const uint16_t exps[] = {0, 1, 0x3bcc, 0x3bcd, 0x3bff, 0x3c00, 0x3c01, 0x3c02, 0x3f69, 0x3f80, 0x3f81, 0x3f82, 0x3ffe, 0x3fff,
                                  0x4000, 0x407d, 0x407e, 0x407f, 0x43fd, 0x43fe, 0x43ff, 0x7ffe, 0x7fff};
  for (int rc = 0; rc < 4; rc++) {
    uint16_t cw = 0x37f | rc << 10;
    __asm__ volatile("fldcw %0" : : "m"(cw));
    for (unsigned e = 0; e < sizeof(exps) / 2; e++)
      for (unsigned l = 0; l < sizeof(low) / 8; l++)
        for (int s = 0; s < 4; s++) convert(low[l] | (uint64_t)(s & 1) << 63, exps[e] | (s & 2) << 14);
    for (int i = 0; i < 250000; i++) {
      uint64_t m = next(), r = next();
      if (r & 1) m &= ~0x3ffULL;
      if (r & 2) m &= ~0x7fffffffffULL;
      convert(m | 1ULL << 63, (uint16_t)((r >> 8) % 0x900 + 0x3b80) | (uint16_t)(r >> 63 << 15));
    }
  }
  uint16_t cw = 0x37f;
  __asm__ volatile("fldcw %0" : : "m"(cw));
}

// The first float operation follows a rounding mode change, a call or a branch, in every combination.
__attribute__((noinline)) static void flow(unsigned path, __m128 a, __m128 b) {
  __m128 r[5];
  memset(r, 0, sizeof(r));
  if (path & 1) native(0);
  if (path & 2) r[0] = _mm_round_ss(a, b, _MM_FROUND_TO_NEG_INF | _MM_FROUND_NO_EXC);
  if (path & 4) r[1] = _mm_div_ss(a, b);
  for (unsigned i = 0; i < (path >> 6 & 3); i++) {
    if (path & 8) native(0);
    r[2] = _mm_min_ss(_mm_add_ss(r[2], a), b);
    if (path & 16) r[3] = _mm_round_ps(_mm_sub_ps(r[2], b), _MM_FROUND_TO_POS_INF | _MM_FROUND_NO_EXC);
  }
  if (path & 32) native(0);
  r[4] = _mm_max_ss(_mm_mul_ss(a, b), r[1]);
  r[4] = _mm_sub_ss(_mm_sqrt_ss(r[4]), a);
  put(r, sizeof(r));
}

int main(int argc, char** argv) {
  if (argc < 2 || !(out = fopen(argv[1], "wb"))) return 1;
  native = (void (WINAPI *)(DWORD))GetProcAddress(GetModuleHandleA("kernel32.dll"), "SetLastError");
  static const uint32_t values[] = {0, 0x80000000, 0x3f800000, 0xbfc00000, 0x7f800000, 0xff800000, 0x7fc00000, 0xffc00001, 0x7f800001, 1, 0x4b7fffff, 0xc0200000};
  for (int again = 0; again < 3; again++)
    for (unsigned mode = 0; mode < 8; mode++) {
      _mm_setcsr(0x1f80 | (mode & 3) << 13 | (mode & 4 ? 0x8040 : 0));
      for (unsigned path = 0; path < 256; path++)
        for (int i = 0; i < 12; i++)
          for (int j = 0; j < 12; j++)
            flow(path, _mm_castsi128_ps(_mm_setr_epi32(values[i], 0x11111111, 0x40000000, 0x7fc12345)),
                 _mm_castsi128_ps(_mm_setr_epi32(values[j], 0x22222222, 0xc0400000, 0x3f000000)));
    }
  _mm_setcsr(0x1f80);
  conversions();
  fclose(out);
  char done[600];
  snprintf(done, sizeof(done), "%s.txt", argv[1]);
  FILE* f = fopen(done, "w");
  fputs("FP_FLOW_DONE\n", f);
  fclose(f);
  return 0;
}
