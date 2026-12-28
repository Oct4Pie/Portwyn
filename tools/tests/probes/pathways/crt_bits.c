// Writes the raw results of Windows C library maths on edge-case and random
// inputs, called from x64 code in each denormal mode. Two FEX builds must
// write the same file.
#include <windows.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <xmmintrin.h>

typedef double (*F1)(double);
typedef double (*F2)(double, double);
typedef float (*G1)(float);
typedef float (*G2)(float, float);

int main(int argc, char** argv) {
  FILE* out = fopen(argc > 1 ? argv[1] : "crt.bin", "wb");
  HMODULE m = LoadLibraryA("ucrtbase.dll");
  if (!out || !m) return 2;
  static const char* n1[] = {"sin", "cos", "tan", "asin", "acos", "atan", "sinh", "cosh", "tanh", "exp", "exp2", "expm1",
    "log", "log2", "log10", "log1p", "sqrt", "cbrt", "floor", "ceil", "trunc", "round", "rint", "nearbyint", "fabs", "erf", "tgamma", "lgamma"};
  static const char* n2[] = {"pow", "atan2", "fmod", "fmin", "fmax", "hypot", "remainder", "copysign", "nextafter", "fdim"};
  static const uint64_t edge[] = {0, 1ull << 63, 0x3ff0000000000000, 0xbff0000000000000, 1, 0x8000000000000001, 0x000fffffffffffff,
    0x0010000000000000, 0x7fefffffffffffff, 0xffefffffffffffff, 0x7ff0000000000000, 0xfff0000000000000, 0x7ff8000000000000,
    0xfff8000000000000, 0x7ff8000012345678, 0x3fe0000000000000, 0x4000000000000000, 0x400921fb54442d18, 0x3810000000000000, 0x3690000000000000};
  double v[256];
  uint64_t s = 1;
  for (int i = 0; i < 256; i++) {
    uint64_t b;
    s = s * 6364136223846793005ull + 1442695040888963407ull;
    b = i < 20 ? edge[i] : i < 160 ? (s & 0x800fffffffffffff) | ((0x3f0 + (s >> 52) % 32) << 52) : s;
    memcpy(&v[i], &b, 8);
  }
  static const unsigned modes[] = {0, 0x8000, 0x40, 0x8040};
  int missing = 0;
  for (int k = 0; k < 4; k++) {
    char name[32];
#define EACH(list, i) for (unsigned i = 0; i < sizeof(list) / sizeof(*list); i++)
    EACH(n1, f) {
      F1 d = (F1)(void*)GetProcAddress(m, n1[f]);
      snprintf(name, 32, "%sf", n1[f]);
      G1 g = (G1)(void*)GetProcAddress(m, name);
      if (!d || !g) missing++;
      for (int i = 0; i < 256; i++) {
        double r = 0; float q = 0;
        _mm_setcsr(0x1f80 | modes[k]);
        if (d) r = d(v[i]);
        if (g) q = g((float)v[i]);
        _mm_setcsr(0x1f80);
        fwrite(&r, 8, 1, out); fwrite(&q, 4, 1, out);
      }
    }
    EACH(n2, f) {
      F2 d = (F2)(void*)GetProcAddress(m, n2[f]);
      snprintf(name, 32, "%sf", n2[f]);
      G2 g = (G2)(void*)GetProcAddress(m, name);
      if (!d || !g) missing++;
      for (int i = 0; i < 96; i++) for (int j = 0; j < 96; j++) {
        double r = 0; float q = 0;
        _mm_setcsr(0x1f80 | modes[k]);
        if (d) r = d(v[i * 2], v[j * 2]);
        if (g) q = g((float)v[i * 2], (float)v[j * 2]);
        _mm_setcsr(0x1f80);
        fwrite(&r, 8, 1, out); fwrite(&q, 4, 1, out);
      }
    }
  }
  fprintf(stderr, "missing %d\n", missing);
  fclose(out);
  return 0;
}
