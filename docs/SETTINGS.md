# Portwyn Settings

In Settings you choose how many CPU cores, how much memory and how much disk
Portwyn uses, and set up the display, graphics and sharing with your Mac. Its
panes are **General**, **Display**, **Graphics**, **Sharing** and
**Advanced**.

Open Settings with **Command–,** (Portwyn menu → **Settings…**). Changes are
saved automatically and apply right away or to programs you open next, except
where the tables say "Applies the next time Portwyn starts": Settings then
shows **Restart Now**, which restarts Portwyn cleanly and asks first if an app
is running. To change one game only, use its
[Per-game settings](APP_SETTINGS.md).

When Portwyn first starts, it picks CPU cores and memory from your Mac: 4
cores on M1–M5 Macs with up to 10 cores, otherwise all but two (at most 8),
and about half of your memory (between 8 and 16 GB; 3.5 GB on 8 GB Macs).
Games' graphics memory comes out of the same memory. If a choice doesn't fit
this Mac, for example after moving Portwyn to a Mac with less memory,
Settings says so and Portwyn starts with what fits. A choice that leaves
macOS little memory shows "This leaves macOS little memory. Your Mac may slow
down while games run."

## General

Controls are grouped under Hardware, Connections, Storage, Updates and
Privacy. Point at an unavailable control for a short explanation.

| Setting | What it does | When to change it |
| --- | --- | --- |
| **CPU cores** | Processor cores Portwyn can use. Two always stay with macOS. Applies the next time Portwyn starts. | Lower it if macOS feels slow while playing; raise it for demanding games. |
| **Memory** | Memory Portwyn can use. 4 GB or a quarter of your Mac's memory, whichever is more, always stays with macOS. Applies the next time Portwyn starts. | Raise it if games run out of memory; lower it if your Mac slows down. |
| **Graphics memory** | How much graphics memory Portwyn tells games is available. **Automatic** takes your Mac's memory and **Memory** setting into account. On an 8 GB Mac, 1 GB is the most you can choose. The game and desktop together can use more. Applies the next time Portwyn starts. | Leave it on **Automatic** to start. If a game runs short of [graphics memory](TROUBLESHOOTING_GAMES.md#a-game-wont-start-crashes-or-draws-incorrectly), reduce detail in the game. |
| **Internet access** | Network access for games, downloads and the browser. On by default. Applies the next time Portwyn starts. | Turn off to play offline. |
| **Sound** | Plays the desktop's sound through your Mac. On by default. Applies the next time Portwyn starts. | Turn off to rule out sound problems. |
| **Start Steam automatically** | Opens Steam when the desktop starts. On by default. | Turn off if you mostly use the desktop without Steam. |
| **Disk size** | The largest size Portwyn's disk can grow to; see [Disk space](UPDATES_AND_STORAGE.md#disk-space). Type a size in GB or TB, or use the arrows. Applies the next time Portwyn starts. | When games need more room. It can't be made smaller later. |
| **Keep a backup before updates** | Keeps one copy of Portwyn's disk during an update. Off by default. | If you want an extra copy while updating. |
| **Free up space** | **Delete Backup** removes the update backup; **Free Up Space…** removes older versions of the disk. | To get Mac space back after an update. |
| **Recovery copies** | **Delete Copies…** removes copies of Portwyn's disk made while checking or repairing it. | When Portwyn works again and you have the files you need. |
| **Cleanup** | **Retry Cleanup** runs storage cleanup again. | Only if cleanup reported a problem. |
| **Heroic** | Whether Heroic is downloaded and its size. **Download** gets it now; **Remove** deletes it while the desktop is shut down. | To free space if you don't play Epic, GOG or Amazon games. |
| **Update channel**, **Check at startup**, **Check now** | See [Updating Portwyn](UPDATES_AND_STORAGE.md#updating-portwyn). | |
| **Share anonymous summaries** | Your answer to **Help improve Portwyn?**. **What Portwyn shares** → **Show Details…** describes the data. See [Privacy and sharing](PRIVACY.md). | Whenever you change your mind. |
| **Share shaders** | Your answer to **Share shaders?** during setup; off until you answer. A Steam game's [Per-game settings](APP_SETTINGS.md#performance) can differ. See [Sharing shaders](PRIVACY.md#sharing-shaders). | Whenever you change your mind. |

## Display

| Setting | What it does | When to change it |
| --- | --- | --- |
| **Resolution** | With **Fixed Resolution**, the desktop size, from 1280 × 720 up to your display's own resolution, marked **(This Display)**. A size larger than your display at the **Standard (1×)** interface scale applies after a restart. With **Match Window Size** it shows **Matches window**. | For a large display. |
| **Interface scale** | **Automatic** (default): **Retina (2×)** on a Retina display, or **Standard (1×)** on other displays and when **Match Window Size** needs to save memory. Retina is experimental. Applies the next time Portwyn starts. | **Standard (1×)** if Retina looks wrong. |
| **Start in** | **Windowed** (default) or **Full Screen**. | If you always play full screen. |
| **Window resizing** | **Match Window Size** (default) or **Fixed Resolution**. | **Fixed Resolution** if a game misbehaves when the desktop size changes. |
| **Display refresh** | **Automatic** (default): 120 Hz on a 120 Hz display, 60 Hz on others and when Low Power Mode is on, decided when Portwyn starts. Or choose 30, 60 or 120 Hz. | 60 or 30 Hz to save power. |
| **Frame rate** | **Automatic (up to 60 fps)** (default) keeps games at 60 fps or less. **Match display** caps them at **Display refresh** instead. Choose **Unlimited** to remove the limit, or **30 fps**, **40 fps** or **60 fps** for a fixed limit. | For 120 fps on a 120 Hz display, choose **Match display**. It uses more power. If a game can't keep up, **40 fps** divides evenly into 120 Hz too. Relaunch the game to apply the limit. |
| **App windows** | **In Portwyn window** (default) or **Always on Mac**. | See [Pop Out and Always on Mac](DISPLAY.md#pop-out-and-always-on-mac). |

**Frame rate** applies to every game except a game's
[Linux version](APP_SETTINGS.md#version). Wine vkd3d and Apple's own OpenGL use
their own timing. A game's own lower cap can still limit its frame rate, and so
does a limit in a `dxvk.conf` file beside the game, except with DXMT.

[Full screen, Retina and Pop Out](DISPLAY.md) explains resizing, full screen and Retina.

## Graphics

Portwyn chooses graphics for each game, so most players never need this pane.
Click **Advanced** in it to show a menu for each kind of graphics a game can
use: **Direct3D 8**, **Direct3D 9**, **Direct3D 10**, **Direct3D 11**,
**Direct3D 12**, **OpenGL** and **Vulkan**. Each lists the options that work
with your current desktop graphics, labelled as in
[Per-game settings](APP_SETTINGS.md#graphics). Changes apply to programs you
open next. [How it works](HOW_IT_WORKS.md#graphics-routes) explains the
options.

**Desktop graphics**, under Portwyn desktop in the same **Advanced** list,
chooses how the desktop itself is drawn: **Standard (Recommended)** or
**Experimental**. Changing it needs a restart and may reset graphics settings
that don't work with the new choice; Portwyn tells you if it does.

## Sharing

| Setting | What it does |
| --- | --- |
| **Clipboard** | Which way copied text and images are shared |
| **Menu bar icons** | Shows desktop apps' tray icons in your Mac menu bar. On by default |
| **Shared folders**, under **Folders** | Mac folders the desktop can see, up to 8, with **Access** (**Read and Write** or **Read Only**) for the selected folder and **Manage** (**Add Folder…** and **Remove**) |

See [Files and clipboard](FILES_AND_CLIPBOARD.md).

## Advanced

In the **Advanced** pane, **Compatibility** options apply to every game, from
the next app you start;
**Frame buffering** applies right away. A game's
[Per-game settings](APP_SETTINGS.md#advanced) can change **Report a different
GPU**, **Direct3D 12 shader model 6.6** and **Direct3D 12 feature level** for
that game only. **Compatibility** options don't apply to a game's
[Linux version](APP_SETTINGS.md#version).

| Setting | What it does | When to change it |
| --- | --- | --- |
| **Frame buffering** | **2 frames** or **3 frames (recommended)** (default) waiting to be shown. | Only when asked to while solving a problem. |
| **Report a different GPU** | Makes games see an AMD Radeon RX 6800, NVIDIA GeForce RTX 3070 or Intel Arc A770 instead of your Mac's graphics. The default, **This Mac**, reports your Mac's own graphics. | For games that refuse to start on an unknown or Apple graphics card. |
| **Direct3D 12 compatibility** | On by default. Stricter memory handling so Direct3D 12 games can see feature level 12.0, which some need. | Turn off only for a Direct3D 12 game with missing or flickering textures. |
| **Direct3D 12 shader model 6.6** | Tells games shader model 6.6 is available, although some of it isn't. Not available with **Wine vkd3d**. | For Direct3D 12 games that refuse to start without it. |
| **Direct3D 12 feature level** | Claims 12.0 or 12.1 whatever the Mac supports. Effects it can't do may be missing or fail. Not available with **Wine vkd3d**. | Last resort for a game that refuses to start. |
| **Download prepared shaders** | Gets shaders other players already prepared, so there is less stutter the first time you play a game. On by default. See [Prepared shaders](#prepared-shaders). | Turn off to stop these downloads. |

Choose [**Upscaling**](APP_SETTINGS.md#upscaling) and experimental
[**Frame generation**](APP_SETTINGS.md#frame-generation) for each game in
**App Settings…**. With **Frame generation** on, **Automatic** limits
the game to 30 fps at 60 Hz or 40 fps at 120 Hz so Portwyn can add frames
in between.

**Diagnostics** has logging and cache controls. **Saved logs** → **Show in
Finder** opens Portwyn's logs.

| Setting | What it does | When to change it |
| --- | --- | --- |
| **Translation cache** | Keeps each game's translated code on Portwyn's disk, so it starts and loads faster after the first time. Off by default. Uses up to 1/32 of Portwyn's disk (between 1 and 4 GB) in all, removing the oldest games' entries first. Never uploaded. Applies the next time Portwyn starts. | For faster repeat starts. |
| **Detailed app logs** | More detailed logs for every app, and a copy of an app's memory when it crashes. Off by default. Takes effect after **Restart Now**. A day after that start, Portwyn turns it off the next time it starts, and a message at the top of the window says so. | Prefer [diagnostics for one game](REPORTING_A_PROBLEM.md#collect-detailed-logs): detailed logs slow games down. |

## Prepared shaders

With **Download prepared shaders** on, Portwyn downloads shaders other
players already prepared and finishes preparing them on your Mac in the
background; **Play** stays available. Portwyn uses only signed packages that
its curator checked.

When a package exists for a game, its Library details show **Preparing
shaders…** with a percentage, **Shaders ready**, or **Shaders partly ready**;
no label means there's no package yet. A package covers only the scenes it
was recorded from and matches the game's build and graphics settings, so new
areas, game updates and changed settings can still need preparing.
