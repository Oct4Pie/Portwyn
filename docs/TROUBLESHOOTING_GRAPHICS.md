# Graphics and performance problems

What to try when a game is slow, stutters, or draws something wrong. For
other problems, see [Troubleshooting](TROUBLESHOOTING.md).

## Fixing a game with its own settings

Most graphics problems can be tried one game at a time. In the Library, select
the game and choose **App Settings…**; [Per-game settings](APP_SETTINGS.md)
explains each choice. Change one thing, restart the game and check before
changing the next. **Reset to Defaults** undoes everything.

| What you see | Try |
| --- | --- |
| An effect, light or object appears a moment late in a new area | Normal with **Cold-scene effects** on **Skip until ready**, the default. Choose **Wait briefly, then skip**, or **Off** to wait for every effect |
| Explosions or other short effects never show | Turn on **Protect one-off effects** (Advanced), or set **Cold-scene effects** to **Off** |
| Objects blink out while you look around | Turn off **Skip visibility-tested effects** (Advanced; on by default only for Warframe) |
| The game freezes for a moment in every new area | Keep **Cold-scene effects** on **Skip until ready** and **Faster shader preparation** on |
| Pauses continue long after the first visit | Turn off **Extra shader preparation** (Advanced) |
| Wrong colours, corruption, a black screen or a crash at start | Under **Graphics**, choose another option for the kind of graphics the game uses |
| The game says your graphics card isn't supported | For a Direct3D 12 game, see [feature level 12.1](#a-direct3d-12-game-asks-for-feature-level-121) first; otherwise **Report a different GPU** (Advanced) |

In some Vulkan games Portwyn can't tell when frames are shown, so you may
still see pauses with **Skip until ready**. The desktop, browser, Files and
Steam always draw everything; if part of one of them stays blank until the
pointer moves over it, please report it, because no setting fixes that.

## The first launch is very slow, or the game stutters at first

The first time a game uses a piece of graphics (a *shader*), Portwyn has to
prepare it. A first launch can take minutes before the menu appears: one
Direct3D 12 game took about 20 minutes and ignored input meanwhile. New areas
stutter while their graphics are prepared. Later launches reuse that work and
are much faster, so don't force-quit a slow first launch. Meanwhile the
Portwyn window and the game's Library card can show **Preparing graphics…**.

If a [prepared shader](SETTINGS.md#prepared-shaders) package exists for
the game, leave **Download prepared shaders** on and wait for **Shaders
ready** in the Library before starting it. **Shaders partly ready** means
preparation didn't finish; the game still prepares what it needs as it goes.
A game update or a changed graphics setting can need new work, and a new
Portwyn version that changes how shaders are built can too. Portwyn saves
work in progress, so a crash keeps some of it.

**Shader preparation stopped early. The game will finish preparing shaders
while it runs.** You don't need to do anything; the game may stutter more than
usual this time.

## A game runs slowly or has a low frame rate

If a game's frame rate (fps) is much lower than it should be:

- Check the game's Steam **Launch Options** (Properties → **General**) for
  leftover logging options such as `PROTON_LOG=1`, `VKD3D_DEBUG=…`,
  `DXVK_LOG_LEVEL=…`, `WINEDEBUG=…` or `+fex`. They can make a game several
  times slower. Remove them, and use
  [diagnostics for one game](REPORTING_A_PROBLEM.md#collect-detailed-logs)
  when you need logs.
- Check that Settings → Advanced → **Detailed app logs** is off. Turning it
  off takes effect after **Restart Now**.
- Keep **Extra shader preparation** off.
- If the game offers **Exclusive Full Screen**, try it at the same resolution.
  Some games can skip a copy of every frame this way. Switch back to
  borderless or windowed mode if the game minimizes, stutters more or shows
  a [black screen](#a-game-shows-a-black-screen).
- Lower the game's resolution and graphics quality, close other demanding Mac
  apps, and make sure your Mac has free space.
- Try [Upscaling](APP_SETTINGS.md#upscaling) in **App Settings…**. If the
  game already holds 30 or 40 fps and you want smoother motion, try
  [Frame generation](APP_SETTINGS.md#frame-generation).

## A game launcher is cut off

Some launchers have a fixed size. With **Balanced** or **Performance**
upscaling, the bottom of the launcher may be outside the desktop. Press
Return to start the game with the current choices. To see the whole
launcher, quit the game, make Portwyn's window larger or switch **Upscaling** to
**Quality** or **Off**, then open the game again. Try the same steps if
the game says the resolution is too low.

## Games stutter and the Mac slows down on an 8 GB Mac

Leave **Graphics memory** on **Automatic**. On an 8 GB Mac, Portwyn tells
games they have up to 1 GB of graphics memory, and larger sizes aren't
offered. If you chose 2 GB in an earlier version, Portwyn now uses 1 GB. A
game can still ask for more. Portwyn checks new requests against a shared 2 GB limit and keeps
256 MB of that space for the desktop. If a request would exceed the limit,
Portwyn refuses it. The game may lower its settings, show an error or close.

Start with low texture quality and 1280 × 720. Try **Upscaling** →
**Performance** in **App Settings…**. For a game that still runs out of
graphics memory, turn down lighting and shadows too.

macOS, other apps and the graphics driver also use memory outside this
limit. If the whole Mac slows down, quit other large apps. For a lighter
game, try lowering **Memory** in [Portwyn Settings](SETTINGS.md#general)
to **2 GB** and restart the desktop. Restore your earlier setting if the
game runs out of memory. If the Mac freezes or restarts, stop playing that
game and [report the problem](REPORTING_A_PROBLEM.md).

## A game shows a black screen

- On a first launch, wait: the game may still be preparing graphics; see
  [above](#the-first-launch-is-very-slow-or-the-game-stutters-at-first).
- If the picture stays black, switch the game from exclusive full screen to
  borderless or windowed mode in its settings. Many games switch with
  Alt–Enter, which is Option–Enter on your Mac keyboard.
- Then choose another option under **Graphics** in the game's **App
  Settings…**, as in [the table above](#fixing-a-game-with-its-own-settings).
- If Steam's own window is black, see
  [Steam's window is black](TROUBLESHOOTING_STEAM.md#steams-window-is-black).

## A game crashes with "device lost" after the graphics card stalls

“Device lost” means the game can no longer use its current graphics device.
macOS stopping a long-running shader is one possible cause; a driver error can
produce the same message. The message alone doesn't tell you which happened.

Relaunch the game. If the Portwyn desktop still responds, leave it running.
If you manually selected the MoltenVK fallback, retry the same scene with the
default KosmicKrisp driver for that game. You don't need to delete your saves,
prefix or shader cache. If the crash repeats, report the scene, the driver
shown in **History…**, and a diagnostics log. See
[known problems with specific games](TROUBLESHOOTING_GAMES.md#known-problems-with-specific-games)
for title-specific workarounds.

## Jurassic World Evolution 2 says no suitable 3D graphics adapter is available

The game can't be played in Portwyn yet. It needs a graphics feature that
Portwyn turns off for it, because loading a campaign can crash the graphics
driver. Changing **Direct3D 12 feature level** won't fix it.

## A Direct3D 12 game asks for feature level 12.1

With the default Direct3D 12 option, Portwyn tells Direct3D 12 games what
your Mac actually supports: feature level 12.0. Other Direct3D 12 options
report 11.x. Games that require 12.1 or 12.2 refuse to start, often saying
"GPU not supported" or "Direct3D 12 feature level 12_1 required". If you
turned off **Direct3D 12 compatibility** in Settings → Advanced, games see
11.1 instead; turn it back on for a game that needs 12.0.

You can make the game believe a higher level is available. Effects your Mac
can't do are then silently dropped or make the game fail later, so it may draw
wrongly or crash. Try it for one game:

1. In Portwyn's Library, select the game and choose **App Settings…**.
2. Under **Advanced**, set **Direct3D 12 feature level** to **12.1**.
3. Some Direct3D 12 games also need shader model 6.6: turn on **Direct3D 12
   shader model 6.6** as well.
4. Start the game. Choose **Reset to Defaults** if it doesn't help.

A game that really uses effects your Mac's graphics can't do still fails.
Feature level 12.2 (ray tracing, mesh shaders) isn't offered.

## A game refuses to start on an "unknown" or Apple graphics card

Some games check who made the graphics card. **Report a different GPU** in the
game's **App Settings…** → **Advanced** can show them a common PC card (AMD
Radeon RX 6800, NVIDIA GeForce RTX 3070 or Intel Arc A770). Settings →
Advanced has the same choice for every game; set it back to **This Mac** when
you're done.

Graphics options you add yourself, in a game's Steam **Launch Options** or in a
`dxvk.conf` file beside the game, override this choice.

## Some graphics options are missing or greyed out

Settings only lists options that work with your Mac and your current
**Desktop graphics** choice. It checks your Mac the first time the desktop
starts, so some options can disappear then. Changing **Desktop graphics**
refreshes the lists, and Portwyn tells you if a saved choice was reset. If
your saved choice is unavailable, choose another option before starting the
game.

Two options for Direct3D 11 are labelled **(Not recommended)**: one may draw
some scenes incorrectly, and the other is slow. Portwyn never picks them by
default. Some options, such as DXMT, are offered only with
**Standard (Recommended)** desktop graphics.

DXMT is experimental. In testing, *Schedule I: Free Sample* drew only part of
the picture and could not finish loading into the game. If this
happens, use **App Settings…** to return Direct3D 11 to the recommended
DXVK/KosmicKrisp option. DXVK/MoltenVK is the fallback if needed. Changing
Retina or window size has not been shown to fix this problem.

## The graphics a game used differ from Settings

- The Library's summary for a game can show its Direct3D 11 choice even when
  the game uses another kind of graphics. **History…** shows what was loaded
  when recorded, separately from each program’s launch-time choice.
- A launcher and its game can use different settings. Warframe's launcher, for
  example, uses your Direct3D 11 choice while the game itself uses Direct3D
  12.
- Changing the Direct3D 11 option or **Desktop graphics** can reset some of
  your other graphics choices. Check them afterwards.
- A saved choice that's no longer available shows as **Saved Choice
  Unavailable**; choose another option. If a game's settings can't be read,
  its **App Settings…** says "These settings can’t be read. Choose Reset to
  Defaults to start again."; other games aren't affected.
- Some programs choose their graphics while running. For example, a game can
  have Direct3D 11 imports but load Direct3D 12 later. Its launch-time DXGI
  family or graphics driver may not match your Direct3D 12 choice. A failed
  launch with only launch-time information does not prove the newly selected
  graphics option was used.

When you report a mismatch, include the game, the Portwyn version, the
graphics setting you chose and a diagnostics log.

## Portwyn asks before changing a graphics setting

When your setting is known not to work for a game, Portwyn asks before the
game starts; see
[When Portwyn asks about a graphics setting](APP_SETTINGS.md#when-portwyn-asks-about-a-graphics-setting).
To undo a game's choices, choose **Reset to Defaults** in its **App
Settings…**. A recommendation can disappear after that graphics option fails
on your Mac or becomes unavailable, and a failed daily recommendations download keeps the
last copy without stopping games from starting. If a setting keeps failing,
[report it](REPORTING_A_PROBLEM.md).
