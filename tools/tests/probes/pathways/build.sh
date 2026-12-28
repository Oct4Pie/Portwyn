#!/bin/bash
# Builds every host and guest form of pathways.cpp, and the Windows correctness
# checks, into the directory given.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
out=$(mkdir -p "$1" && cd "$1" && pwd)
flags="-O2 -std=c++17 -Wall -Wextra -Werror"
xcrun clang++ $flags -arch arm64 "$here/pathways.cpp" -o "$out/pathways-arm64" &
xcrun clang++ $flags -arch x86_64 -march=x86-64-v2 "$here/pathways.cpp" -o "$out/pathways-x86_64" &
x86_64-w64-mingw32-g++ $flags -march=x86-64-v2 "$here/pathways.cpp" -static -o "$out/pathways.exe" &
x86_64-w64-mingw32-g++ $flags -Wno-cast-function-type "$here/rewritten_code.cpp" -static -o "$out/rewritten-code-x64.exe" &
i686-w64-mingw32-g++ $flags -Wno-cast-function-type "$here/rewritten_code.cpp" -static -o "$out/rewritten-code-x86.exe" &
for check in sse_bits crt_bits fp_mode fp_flow fma_bits crt_speed lock_fp; do
    x86_64-w64-mingw32-gcc -O2 -msse4.1 -Wall -Wno-incompatible-pointer-types -Wno-unused-variable -Wno-unused-but-set-variable "$here/$check.c" -static -o "$out/$check-x64.exe" &
done
# fp_mode checks the ARM64EC bridge, so it has no x86 form.
for check in sse_bits fp_flow; do
    i686-w64-mingw32-gcc -O2 -msse4.1 -mfpmath=sse -mstackrealign -Wall -Wno-incompatible-pointer-types -Wno-unused-variable "$here/$check.c" -static -o "$out/$check-x86.exe" &
done
docker run --rm --network none -v "$here:/src:ro" portwyn-fex-builder:debian-trixie-arm64 \
    sh -c "c++ $flags -march=armv8.4-a /src/pathways.cpp -static -pthread -o /tmp/p && cat /tmp/p" > "$out/pathways-linux" &
for job in $(jobs -p); do wait "$job"; done
chmod +x "$out/pathways-linux"
