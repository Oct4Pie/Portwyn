// Writes the raw results and errno of the C library functions that have a
// processor instruction, in each rounding and denormal mode. Two builds of the
// C runtime must write the same file, apart from the sign of a new NaN.
#include <windows.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <xmmintrin.h>

int main(int argc, char** argv) {
  FILE* out = fopen(argc > 1 ? argv[1] : "fma.bin", "wb");
  HMODULE m = LoadLibraryA(argc > 2 ? argv[2] : "ucrtbase.dll");
  if (!out || !m) return 2;
  static const char* names[] = {"sqrt", "floor", "ceil", "trunc", "round", "rint"};
  double (*fma3)(double, double, double) = (void*)GetProcAddress(m, "fma");
  float (*fma3f)(float, float, float) = (void*)GetProcAddress(m, "fmaf");
  int* (*err)(void) = (void*)GetProcAddress(m, "_errno");
  double (*f[6])(double);
  float (*g[6])(float);
  for (int i = 0; i < 6; i++) {
    char n[16];
    f[i] = (void*)GetProcAddress(m, names[i]);
    snprintf(n, sizeof(n), "%sf", names[i]);
    g[i] = (void*)GetProcAddress(m, n);
  }
  static const double edge[] = {0.0, -0.0, 0.5, -0.5, 1.5, 2.5, -2.5, 0.49999999999999994, 4503599627370495.5, 8388607.5, 1e-310, -1e-310, 1e-40,
    1e308, -1e308, 3e38, INFINITY, -INFINITY, NAN, 1.0000001, 3.0, -7.25};
  enum { E = sizeof(edge) / sizeof(*edge), N = 4096 };
  uint64_t s = 1;
  double v[N];
  float w[N];
  for (int i = 0; i < N; i++) {
    uint64_t b;
    s = s * 6364136223846793005ull + 1442695040888963407ull;
    b = s ^ s >> 29;
    if (i % 3 == 0) b = (b & 0x800fffffffffffffull) | (uint64_t)(1023 - 8 + (b >> 52) % 60) << 52;
    memcpy(&v[i], &b, 8);
    b = b >> 32 ^ b;
    memcpy(&w[i], &b, 4);
    if (i % 3 == 1) w[i] = (float)((int32_t)b) / 4096;
    if (i < E) v[i] = edge[i], w[i] = (float)edge[i];
  }
  for (int mode = 0; mode < 8; mode++) {
    _mm_setcsr(0x1f80 | (mode & 3) << 13 | (mode & 4 ? 0x8040 : 0));
    for (int i = 0; i < 6; i++)
      for (int j = 0; j < N; j++) {
        struct { double d; float f; int e; } r;
        memset(&r, 0, sizeof(r));
        if (err) *err() = 0;
        if (f[i]) r.d = f[i](v[j]);
        if (g[i]) r.f = g[i](w[j]);
        if (err) r.e = *err();
        fwrite(&r, sizeof(r), 1, out);
      }
    for (int j = 0; j < 8 * N; j++) {
      const int a = j < E * E * 24 ? j % E : j * 7 % N, b = j < E * E * 24 ? j / E % E : j * 13 % N, c = j < E * E * 24 ? j / E / E % E : j * 31 % N;
      struct { double d; float f; int e; } r;
      memset(&r, 0, sizeof(r));
      if (err) *err() = 0;
      if (fma3) r.d = fma3(v[a], v[b], v[c]);
      if (fma3f) r.f = fma3f(w[a], w[b], w[c]);
      if (err) r.e = *err();
      fwrite(&r, sizeof(r), 1, out);
    }
  }
  _mm_setcsr(0x1f80);
  fclose(out);
  puts("FMA_DONE");
  return 0;
}
