# Game frame limiter

`layer.c` is a game-only implicit Vulkan layer for native Vulkan and OpenGL
on Zink, including WineD3D. DXVK and vkd3d keep their translator limiters by
default, and DXMT gets the limit through Neptune's swapchain
(`patches/neptune/0018`). This does not cover GL on VirGL/llvmpipe
or an x86 Linux Vulkan loader in the optional Linux Games provider. That
provider needs matching x86 guest layers; an ARM64 `.so` cannot load into it.

Build the small component (not a runtime image):

```sh
sh tools/desktop/vk-frame-limiter/build.sh /absolute/output/directory
```

The immutable AArch64 steamrt4 SDK matches the Proton builder. It supplies
the compiler, Vulkan headers and libc. The build runs arithmetic and mocked
dispatch tests, checks the ELF machine/dependencies, and records the SDK,
source hashes, header notice, package versions and output hashes.

Runtime assembly installs the library, manifest and shell policy together
under `/opt/portwyn/frame-limiter`, within the existing refresh allowlist and
Steam's read-only container bind. It installs no manifest into the
loader's standard search directories. Both a game-only search path and
`PORTWYN_FRAME_LIMITER_ENABLE=1` are required. `proton-run` and the native Linux
compatibility tools source the policy after resolving the title's settings;
the desktop and Steam never source it.

`PORTWYN_VK_FRAME_RATE` overrides the Vulkan/Zink limit and
`PORTWYN_DXMT_FRAME_RATE` the DXMT one (0 disables it).
`PORTWYN_FRAME_LIMITER_DISABLE` suppresses activation. A player's MangoHud
`MANGOHUD_FPS_LIMIT`/`MANGOHUD_CONFIG` `fps_limit`, or `STRANGLE_FPS`, including
zero, suppresses Portwyn's defaults across APIs. Player `DXVK_CONFIG` keys and
`VKD3D_FRAME_RATE` continue to win for their own translators. A player's
`dxgi.maxFrameRate`, in `DXVK_CONFIG` or `dxvk.conf`, also counts for Direct3D 12.
DXMT reads neither.

For a DXVK pacing comparison with the rebuilt layer, set
`PORTWYN_FRAME_LIMITER_DXVK=1` and turn off the two DXVK cap keys in that game's
launch environment. Keep Portwyn's game frame-rate setting at the desired cap.

```sh
export PORTWYN_FRAME_LIMITER_DXVK=1
export DXVK_CONFIG='dxgi.maxFrameRate=0; d3d9.maxFrameRate=0'
```

The loaded layer reports `PORTWYN_FRAME_LIMITER:engine=dxvk:hz=<rate>` when
the opt-in is active. The switch targets DXVK only.

Pacing uses absolute monotonic deadlines, sleeping after Present so a finished
frame isn't held before display. Each swapchain keeps its own
deadline; a batch sleeps only once. A late frame's delay
is made up, but one period at most. So a game close to the limit keeps its rate,
and after a pause there is one extra frame and no burst. The layer
reserves deadlines under the device
lock, then releases it before sleeping. Other queues on the same device
can progress during the wait. All present arguments/results pass through unchanged;
errors don't consume a pacing slot. No busy wait, present-mode rewrite, GPU
readback or telemetry is involved.

Zink presents in a thread of its own. A sleep there would let the game read its
input and start the next frame before the wait. Portwyn's Zink (`patches/mesa/0047`)
therefore asks the device for `vkPortwynPaceSwapchain` and calls it in the game's
thread after it queued the present. From then on Present doesn't sleep on that
device. The function is there only for a device with a limit. An older layer or an
older Zink keeps the sleep in Present. Presents that Zink makes to read a frame
back aren't paced.

The first frame is unpaced. The layer caps frequency; it doesn't lock to the
display's phase or promise lower input latency. Driver/compositor backpressure can
still produce a lower delivered rate. Use `PORTWYN_DISPLAY_REPORT` and guest
screenshots for live qualification; the CPU fixtures cannot prove presentation.
