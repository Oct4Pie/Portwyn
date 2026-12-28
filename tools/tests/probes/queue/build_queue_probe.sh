#!/bin/sh
# Build the offscreen queue tests against one Portwyn app's pinned Vulkan loader.
set -eu
if [ "$#" -ne 2 ]; then
    echo "Usage: sh build_queue_probe.sh /path/to/Portwyn.app output-directory" >&2
    exit 2
fi
src=$(cd "$(dirname "$0")" && pwd)
app=$(cd "$1/Contents" && pwd)
out=$2
test -f "$app/Frameworks/libvulkan.1.dylib"
mkdir -p "$out"
if [ -n "${PROBE_DXIL:-}" ]; then
    python3 - "$PROBE_DXIL" "$src/queue_probe.hlsl" <<'PY'
from hashlib import sha256
from pathlib import Path
import sys
for path, digest in zip(sys.argv[1:], [
    '7ced426eefd4c6d0939f326694113a8ac887c4ca7d63e8aa0dd3392a1b405125',
    '9b48745d377797d4e4c34ce5a4a12a9e20e93bdba55e7d4f6f141c042e7d9148',
]):
    if sha256(Path(path).read_bytes()).hexdigest() != digest:
        sys.exit(f"Unexpected hash for {path}. Recompile with DXC.")
PY
else
    "${DXC:-dxc}" -T cs_6_0 -E main -O3 -Fo "$out/probe.dxil" "$src/queue_probe.hlsl"
    PROBE_DXIL="$out/probe.dxil"
fi
xxd -i -n probe_dxil "$PROBE_DXIL" > "$out/probe_dxil.h"
glslangValidator -V --vn probe_spv "$src/queue_probe.comp" -o "$out/probe_spv.h"
set -- -std=c++17 -O2 -Wall -Wextra -Werror "$src/queue_probe.cpp"
if [ "${PROBE_ROOTS:-0}" = 1 ]; then
    if [ -n "${PROBE_SHAPE_DIR:-}" ]; then
        python3 - "$src" "$PROBE_SHAPE_DIR" <<'PY'
from hashlib import sha256
from pathlib import Path
import sys
src, data = map(Path, sys.argv[1:])
for path, digest in {
    src/'queue_scale.hlsl': 'cb6d9d58039b8b93bcbc133ab91fb74ddfa12f8bbfe72f6cd1c0e2e136d8b495',
    src/'queue_roots.hlsl': '015511a40d45a89f4bb8e089c3313b259fc4a88e2a6b02e7ba7b638356c1152a',
    data/'vs.dxil': '030489bb19d2dcee22539c3c7389ff7a376c7e4c780e1ccec93b57ffad4dbf16',
    data/'ps.dxil': '18facbc847c96f551cc25e86acda0c72617d919b8096c4dcba58ecb5f2cf11f3',
    data/'alternate.dxil': '81695eac82222cdef4e54b90db93d2f942dd22d3b1f3a95a42412a616c3c5593',
}.items():
    if sha256(path.read_bytes()).hexdigest() != digest:
        sys.exit(f"Unexpected hash for {path}. Recompile with DXC.")
PY
    else
        "${DXC:-dxc}" -T vs_6_0 -E vs -O3 -Fo "$out/vs.dxil" "$src/queue_roots.hlsl"
        "${DXC:-dxc}" -T ps_6_0 -E roots -O3 -Fo "$out/ps.dxil" "$src/queue_roots.hlsl"
        "${DXC:-dxc}" -T ps_6_0 -E rootsAlt -O3 -Fo "$out/alternate.dxil" "$src/queue_roots.hlsl"
        PROBE_SHAPE_DIR=$out
    fi
    for entry in vs ps alternate; do
        xxd -i -n "${entry}_dxil" "$PROBE_SHAPE_DIR/$entry.dxil" > "$out/${entry}_dxil.h"
    done
    x86_64-w64-mingw32-g++ "$@" -I"$out" -DPROBE_SHAPES -DPROBE_DX12 -DPROBE_SCALE \
        -DPROBE_MIX -DPROBE_ADDRESSES -DPROBE_ROOTS -static -Wl,--no-insert-timestamp \
        -ld3d12 -ldxgi -ldxguid -o "$out/QueueMixRoots.exe"
    exit 0
fi
if [ "${PROBE_TABLES:-0}" = 1 ]; then
    clang++ -x objective-c++ "$@" -fobjc-arc -DPROBE_METAL -DPROBE_TABLES \
        -framework Foundation -framework Metal -o "$out/shapes-metal-tables"
    clang++ -x objective-c++ "$@" -fobjc-arc -DPROBE_METAL -DPROBE_TABLES -DPROBE_CONCURRENT_TABLES \
        -framework Foundation -framework Metal -o "$out/shapes-metal-concurrent-tables"
    x86_64-w64-mingw32-g++ "$@" -I"$out" -DPROBE_DX12 -DPROBE_TABLES -static \
        -Wl,--no-insert-timestamp -ld3d12 -ldxgi -ldxguid -o "$out/QueueTables.exe"
    exit 0
fi
vulkan_probe() {
    clang++ -DPROBE_VK -I"$out" -I"${VULKAN_INCLUDE:-/opt/homebrew/include}" \
        "$@" -Wno-missing-field-initializers "$app/Frameworks/libvulkan.1.dylib" -Wl,-rpath,"$app/Frameworks"
}
windows_vulkan_probe() {
    # MinGW doesn't ship a Vulkan loader library. Import only the entry points
    # the probe actually references from the guest's vulkan-1.dll.
    mkdir -p "$out/include"
    for headers in vulkan vk_video; do
        mkdir -p "$out/include/$headers"
        cp "${VULKAN_INCLUDE:-/opt/homebrew/include}/$headers/"*.h "$out/include/$headers/"
    done
    x86_64-w64-mingw32-g++ "$@" -I"$out" -I"$out/include" -DPROBE_VK \
        -Wno-missing-field-initializers -c -o "$out/pack.o"
    {
        printf 'LIBRARY vulkan-1.dll\nEXPORTS\n'
        x86_64-w64-mingw32-nm -u "$out/pack.o" | awk '$NF ~ /^vk[A-Z]/ {print $NF}'
    } > "$out/pack.def"
    x86_64-w64-mingw32-dlltool -d "$out/pack.def" -l "$out/libprobe-vk.a"
    x86_64-w64-mingw32-g++ -static "$out/pack.o" "$out/libprobe-vk.a" -o "$out/$win_vk.exe"
}
if [ "${PROBE_PRESENT_FENCES:-0}" = 1 ]; then
    win_vk=QueueFencesVK
    windows_vulkan_probe "$@" -DPROBE_HANDOFF -DPROBE_PRESENT_FENCES
    vulkan_probe "$@" -DPROBE_HANDOFF -DPROBE_PRESENT_FENCES -o "$out/shapes-vk-fences-handoff"
    exit 0
fi
if [ "${PROBE_HANDOFF:-0}" = 1 ]; then
    win_vk=QueueHandoffVK
    windows_vulkan_probe "$@" -DPROBE_HANDOFF
    vulkan_probe "$@" -DPROBE_HANDOFF -o "$out/shapes-vk-handoff"
    x86_64-w64-mingw32-g++ "$@" -I"$out" -DPROBE_HANDOFF -DPROBE_DX12 -static \
        -Wl,--no-insert-timestamp -ld3d12 -ldxgi -ldxguid -o "$out/QueueHandoff.exe"
    exit 0
fi
vulkan_probe "$@" -DPROBE_LOCK -o "$out/lock"
build_shapes() {
    suite=queue_shapes
    vk_name=vk-pack
    metal_name=metal
    win_vk=QueuePack
    win_dx=QueueShapes
    if [ "${PROBE_SCALE:-0}" = 1 ]; then
        suite=queue_scale
        vk_name=vk-scale
        metal_name=metal-scale
        win_vk=QueueScaleVK
        win_dx=QueueScale
        set -- "$@" -DPROBE_SCALE
        if [ "${PROBE_MIX:-0}" = 1 ]; then
            vk_name=vk-mix
            metal_name=metal-mix
            win_vk=QueueMixVK
            win_dx=QueueMix
            set -- "$@" -DPROBE_MIX
        elif [ "${PROBE_BINDINGS:-0}" = 1 ]; then
            vk_name=vk-bindings
            metal_name=metal-bindings
            win_vk=QueueBindingsVK
            win_dx=QueueBindings
            set -- "$@" -DPROBE_BINDINGS
        fi
    fi
    for stage in vert frag; do
        glslangValidator -V --vn "${stage}_spv" "$src/$suite.$stage" -o "$out/${stage}_spv.h"
    done
    if [ "$suite" = queue_shapes ]; then
        vulkan_probe "$@" -DPROBE_SHAPES -o "$out/shapes-vk"
    fi
    vulkan_probe "$@" -DPROBE_SHAPES -DPROBE_PACK -o "$out/shapes-$vk_name"
    windows_vulkan_probe "$@" -DPROBE_SHAPES -DPROBE_PACK
    clang++ -x objective-c++ "$@" -fobjc-arc -DPROBE_METAL -DPROBE_SHAPES \
        -framework Foundation -framework Metal -o "$out/shapes-$metal_name"
    if [ -n "${PROBE_SHAPE_DIR:-}" ]; then
        python3 - "$PROBE_SHAPE_DIR" "$src/$suite.hlsl" <<'PY'
from hashlib import sha256
from pathlib import Path
import sys
root = Path(sys.argv[1])
expected = {
    Path(sys.argv[2]): '6974041186c26697c9212850dad6e2f24a708d23f43975e5da660a30e1696c1a',
    root/'vs.dxil': '1b07c284f8a0c884b0be61f844cabb32a3981d0a0b9ad005839ea05867e3a6cb',
    root/'ps.dxil': '9b0ae17c9cc1b4ea59a87e69c9affab1bec60b705d3e38a05d4b4ebe8f101d31',
    root/'alternate.dxil': '65cdae01da8f19f21d6e376020ab261169a898652ea34dd2ca3b8578151af811',
}
if Path(sys.argv[2]).stem == 'queue_scale':
    expected = {
        Path(sys.argv[2]): 'cb6d9d58039b8b93bcbc133ab91fb74ddfa12f8bbfe72f6cd1c0e2e136d8b495',
        root/'vs.dxil': '030489bb19d2dcee22539c3c7389ff7a376c7e4c780e1ccec93b57ffad4dbf16',
        root/'ps.dxil': 'ed9e410cf0cc4c33640089f5993c7fd8daef1b91db804ae62fd5140337b5a562',
        root/'alternate.dxil': '84188dab99c49aede25e2dd3c42c527c5a911c59fd136df7883baabfc5d62b41',
    }
for path, digest in expected.items():
    if sha256(path.read_bytes()).hexdigest() != digest:
        sys.exit(f"Unexpected hash for {path}. Recompile with DXC.")
PY
    else
        for entry in vs ps alternate; do
            stage=ps
            if [ "$entry" = vs ]; then stage=vs; fi
            "${DXC:-dxc}" -T "${stage}_6_0" -E "$entry" -O3 -Fo "$out/$entry.dxil" "$src/$suite.hlsl"
        done
        PROBE_SHAPE_DIR=$out
    fi
    for entry in vs ps alternate; do
        xxd -i -n "${entry}_dxil" "$PROBE_SHAPE_DIR/$entry.dxil" > "$out/${entry}_dxil.h"
    done
    x86_64-w64-mingw32-g++ "$@" -I"$out" -DPROBE_SHAPES -DPROBE_DX12 -static -ld3d12 -ldxgi -ldxguid \
        -o "$out/$win_dx.exe"
    if [ "$win_dx" = QueueMix ]; then
        x86_64-w64-mingw32-g++ "$@" -I"$out" -DPROBE_SHAPES -DPROBE_DX12 -DPROBE_ADDRESSES \
            -static -Wl,--no-insert-timestamp -ld3d12 -ldxgi -ldxguid -o "$out/QueueMixAddresses.exe"
    fi
    if [ "$suite" = queue_scale ]; then return; fi
    x86_64-w64-mingw32-g++ "$@" -I"$out" -DPROBE_SHAPES -DPROBE_DX12 -DPROBE_BUNDLES \
        -static -ld3d12 -ldxgi -ldxguid -o "$out/QueueBundles.exe"
}
# Keep the original compute-only build usable without a second shader archive.
if [ "${PROBE_BINDINGS:-0}" = 1 ] || [ "${PROBE_MIX:-0}" = 1 ]; then PROBE_SCALE=1; fi
if [ "${PROBE_SCALE:-0}" = 1 ]; then
    build_shapes "$@"
    exit 0
elif [ -n "${PROBE_SHAPE_DIR:-}" ] || [ "${PROBE_SHAPES:-0}" = 1 ]; then
    build_shapes "$@"
fi
x86_64-w64-mingw32-g++ "$@" -I"$out" -DPROBE_DX12 -DPROBE_BLOCKS -static -ld3d12 -ldxgi -ldxguid \
    -o "$out/QueueProbe-blocks.exe"
for mode in plain timed; do
    if [ "$mode" = timed ]; then set -- "$@" -DPROBE_TIMESTAMPS; fi
    vulkan_probe "$@" -o "$out/vk-$mode"
    clang++ "$@" -DPROBE_GL -framework OpenGL -o "$out/gl-$mode"
    x86_64-w64-mingw32-g++ "$@" -I"$out" -DPROBE_DX12 -static -ld3d12 -ldxgi -ldxguid \
        -o "$out/QueueProbe-$mode.exe"
done
