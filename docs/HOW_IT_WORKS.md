# How it works

You don't need any of this to play. It's here if you're curious, or if
someone helping you asks which graphics setting a game used.

## The short version

Windows games can't run on macOS directly, so Portwyn puts three things between
them:

1. **A small Linux computer inside your Mac.** Portwyn starts a lightweight
   virtual machine: a Linux system that runs in its own protected space, using
   macOS's built-in Hypervisor support. Its desktop appears in the Portwyn
   window.
2. **Steam and Proton inside Linux.** The Linux version of Steam runs there.
   Proton, Valve's tool for running Windows games on Linux, starts each game.
   Portwyn ships its own build of Proton for Apple silicon, and FEX translates
   the game's Intel-style processor code as it runs.
3. **Graphics drawn by your Mac.** A game's graphics commands are passed out of
   the Linux system and drawn with Metal, the Mac's own graphics system, then
   shown in the Portwyn window.

A typical Direct3D game takes this path:

```text
Windows game
  └ Proton + FEX           runs the game on ARM64 Linux
      └ DXVK, VKD3D-Proton  turns Direct3D into Vulkan
          └ Venus           carries Vulkan out of the virtual machine
              └ KosmicKrisp  draws it with Metal on your Mac
```

Your games and saves live in a single file on your Mac, *Portwyn's disk*,
separate from Portwyn's own software, so updates don't touch them.

## The parts

### The app and the virtual machine

The Mac app manages setup, storage, settings and the window. A separate
virtual machine program, written in Rust on Apple's Hypervisor framework,
runs the ARM64 Linux system and provides its virtual devices: storage,
network, graphics, input, sound and shared folders. Only that program has
the permission to run a virtual machine.

The app and Portwyn's launchers inside Linux decide how each game runs and
which graphics it uses. The virtual machine only provides the hardware.

### Linux and Windows games

The Linux desktop uses the labwc window manager with Xwayland for older X11
programs. The native ARM64 Steam client runs Windows games through Portwyn's
ARM64 build of Proton and Wine. FEX translates x86 and x64 game code inside
Linux. Everything Portwyn ships for macOS is ARM64-only, except Apple's Metal
Shader Converter library, of which only the ARM64 part loads (see
[Third-party components](#third-party-components)). Portwyn doesn't use
Rosetta, and it runs its own virtual machine rather than QEMU or the UTM app
(some graphics components come from UTM's projects; see
[Credits and licences](CREDITS.md)).

### Storage and trust

Portwyn's Linux system is downloaded as a fixed, signed package and checked
before it's installed. Portwyn's disk, which games write to, is created
separately, so games and saves survive updates to that package. Signed manifests tie each
Linux component to its exact source revision and file hash, and package
checksums cover the download itself. Portwyn rechecks its Linux boot files at
each start and verifies the seed before using it to set up or update Portwyn's
disk.

Developer builds can opt into guest shell access. Shared folders and the clipboard follow
your settings. Games are treated as untrusted: the virtual machine and the
Mac-side graphics code are the security-sensitive parts. See
[Security](../SECURITY.md).

## Graphics routes

A Windows game draws with a graphics *API*: Direct3D 8 to 12, Vulkan or OpenGL.
To reach your Mac's graphics hardware, its commands pass through four
layers:

1. **Translator** (in Linux) turns the game's API into one that can be passed
   out of Linux. DXVK turns Direct3D 8–11 into Vulkan; VKD3D-Proton and Wine
   vkd3d turn Direct3D 12 into Vulkan; WineD3D turns Direct3D into OpenGL;
   Zink turns OpenGL into Vulkan. DXMT instead passes Direct3D 11 on
   directly.
2. **Transport** carries the commands out of the virtual machine. Venus
   carries Vulkan, and Zink's OpenGL as Vulkan; VirGL carries OpenGL for the
   **Experimental** choice of **Desktop graphics**; Neptune carries Direct3D
   for DXMT.
3. **Mac driver** runs the commands with Metal. **KosmicKrisp** is Mesa's
   Vulkan driver for Metal; **MoltenVK** is another Vulkan-on-Metal driver;
   **DXMT** runs Direct3D on Metal; Apple's OpenGL handles the VirGL path.
4. **Presentation** shows the finished picture in the Portwyn window.

A **route** is one combination of these, written like
`DXVK / Venus / KosmicKrisp`. Settings lists routes as **Option 1**,
**Option 2** and so on, with a shorter name such as DXVK · KosmicKrisp in
small text under each. Each Direct3D version, Vulkan and OpenGL has its own
route, so different games can use different routes at the same time. A game
that uses several Direct3D versions must use routes that work together, so
Portwyn may ask before changing one (see
[Per-game settings](APP_SETTINGS.md#when-portwyn-asks-about-a-graphics-setting)). History records
what each program actually used.

A route with fewer layers isn't automatically faster or more compatible. The
best route depends on the game, its version and your Mac.

### Defaults

**All routes are experimental.** A new Portwyn installation starts with:

| Graphics | Default route |
| --- | --- |
| Direct3D 8, 9, 10, 11 | DXVK / Venus / KosmicKrisp |
| Direct3D 12 | VKD3D-Proton / Venus / KosmicKrisp |
| OpenGL | WineD3D / Zink / Venus / KosmicKrisp |
| Vulkan | Venus / KosmicKrisp |
| The Linux desktop itself | Zink / Venus / KosmicKrisp |

MoltenVK is available as an alternative Mac driver. Settings you saved
earlier stay as they are.

### All routes

Every route is experimental unless marked otherwise.

- **DXVK / Venus / KosmicKrisp**, Direct3D 8–11: the default for older
  Direct3D, and the most-tested route.
- **DXVK / Venus / MoltenVK**, Direct3D 8–11: the same translator on MoltenVK.
- **VKD3D-Proton / Venus / KosmicKrisp**, Direct3D 12: the default for
  Direct3D 12. Reports feature level 12.0, or 11.1 with **Direct3D 12
  compatibility** off.
- **VKD3D-Proton / Venus / MoltenVK**, Direct3D 12: can't be used. MoltenVK
  lacks Vulkan features that VKD3D-Proton needs.
- **Wine vkd3d / Venus / KosmicKrisp** or **MoltenVK**, Direct3D 12: Wine's
  own, simpler translator.
- **WineD3D / Zink / Venus / KosmicKrisp**, OpenGL and Direct3D 8–10: the
  default for OpenGL games. It can also run Direct3D 11 (Not recommended:
  slow).
- **Neptune / DXMT**, Direct3D 11 (Not recommended): some scenes may draw
  incorrectly. Needs the **Standard (Recommended)** choice of **Desktop graphics**.
- **Venus / KosmicKrisp** and **Venus / MoltenVK**, Vulkan: KosmicKrisp is
  the default, and Settings marks MoltenVK as the fallback.
- **WineD3D / VirGL / Apple OpenGL**, OpenGL and Direct3D 8–11: needs the
  **Experimental** (OpenGL 4.1 · Apple OpenGL) choice of **Desktop graphics**.

What the route statuses mean:

- Experimental, the status of every route not marked otherwise: available
  for testing, not yet proven. It doesn't mean a
  particular game has run on it, and some routes can fail before the game
  shows anything.
- **Not recommended**: works for some games but has known problems. Portwyn
  never picks these by default.
- No route is marked stable yet.

Settings only offers routes that work with your Mac and your current
**Desktop graphics** choice. See
[Some graphics options are missing or greyed out](TROUBLESHOOTING_GRAPHICS.md#some-graphics-options-are-missing-or-greyed-out).

## Third-party components

Each component Portwyn includes keeps its own licence. The optional Apple Metal
Shader Converter library is proprietary and is shipped unchanged, with its
original signature and notices. It contains slices for more than one
processor type; Portwyn loads only the ARM64 slice. All other bundled macOS
programs and libraries are ARM64-only. See
[Third-party notices](CREDITS.md#third-party-notices)
for where to read them.
