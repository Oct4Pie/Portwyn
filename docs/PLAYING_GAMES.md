# Playing games

Portwyn runs Windows games from Steam and Windows programs you install
yourself. Epic, GOG and Amazon games can be installed through
[Heroic](#epic-gog-and-amazon-games). New to
Portwyn? Start with [Getting started](GETTING_STARTED.md).

## Steam games

1. Steam starts by itself when the desktop starts. The first time, it downloads
   its client from Valve; see
   [Play your first game](GETTING_STARTED.md#3-play-your-first-game). If the
   download is interrupted, click **Steam** in the dock to continue.
2. Sign in, and install a Windows game as usual.
3. Choose **Play**, in Steam or in Portwyn's [Library](LIBRARY.md).

To stop Steam from opening by itself, turn off **Start Steam automatically**
in Settings → General, and click **Steam** in the dock when you want it.

When you're done, save and press **Command–Q**: Portwyn closes Steam and the
desktop for you. To close only Steam, right-click it in the dock and choose
**Quit Steam**. Closing Steam's window leaves it running in the background,
and Steam's own **Exit** menu can leave it open too. When a game quits,
Portwyn also closes known publisher launchers the game started, after a short
wait.

To save power while Steam is open, see
[Steam uses CPU while the Library is idle](TROUBLESHOOTING_STEAM.md#steam-uses-cpu-while-the-library-is-idle).

### Portwyn Proton

Portwyn runs Windows games through its own copy of Proton, **Portwyn Proton
11**, and Steam uses it for every game automatically, including games that
also have a Linux version. Steam also lists Valve's own Proton versions;
[only those marked (ARM64) work](TROUBLESHOOTING_STEAM.md#steam-lists-proton-versions-that-dont-work).

To choose the tool for one game, right-click it in Steam → **Properties** →
**Compatibility**, tick "Force the use of a specific Steam Play compatibility
tool" and choose **Portwyn Proton 11** or another entry marked `(ARM64)`.
**Portwyn Proton 11 (Diagnostics)** collects detailed logs; see
[Reporting a problem](REPORTING_A_PROBLEM.md#collect-detailed-logs).

Change a game's settings in Portwyn's [Per-game settings](APP_SETTINGS.md), not
in Steam's **Launch Options**. Portwyn ignores launch options that would
switch a game's graphics option, its Windows libraries or its shader cache
folder. It keeps the others, and some win over Portwyn's settings: DXVK and
VKD3D tuning, including your own configuration files and the DXVK HUD, the
Direct3D 12 feature level and shader model, the reported GPU
([A game refuses to start on an "unknown" graphics card](TROUBLESHOOTING_GRAPHICS.md#a-game-refuses-to-start-on-an-unknown-or-apple-graphics-card)),
and Proton's CPU and Java settings. To see what a session used, open it in
History and choose **Details…**: a setting that a launch option replaced
is marked **Not used**.
You can leave `gamemoderun`, `mangohud` and `gamescope` in there: Portwyn skips
them and `gamescope`'s own options, and starts the game.
[If support asks you](TROUBLESHOOTING_GAMES.md#if-support-asks-you) lists the
ones support may suggest.

## What to expect

- First launches are slow. A game's graphics (its *shaders*) are prepared the
  first time they're used, so a game can take minutes to reach its menu and
  can stutter in new areas. Meanwhile the Portwyn window and the game's
  Library card can show **Preparing graphics…**. Later launches are usually
  faster, and [prepared shaders](SETTINGS.md#prepared-shaders) can help.
- Steam's "Processing Vulkan shaders" prepares graphics before you play. Let
  it finish when you can; **Skip** starts the game sooner but may stutter
  more.
- If a game stops responding, quits unexpectedly or its graphics stop
  working, Portwyn says so and offers what you can do next; see
  [Game problems](TROUBLESHOOTING_GAMES.md).
- Online games with anti-cheat usually don't work; see
  [Games with anti-cheat](TROUBLESHOOTING_GAMES.md#games-with-anti-cheat).
- Some games also have a Linux version. Portwyn runs the Windows version;
  see [Version](APP_SETTINGS.md#version).

Controllers are covered in
[Keyboard, mouse and controllers](KEYBOARD_AND_MOUSE.md#game-controllers).

### Laptops and battery

When your Mac sleeps, Portwyn and your game pause with it, so save before you
close the lid. While you play with a controller, or a full-screen game plays
sound, the display stays on; ten minutes after the last of either, your Mac's
own sleep settings apply again. Plug in for long sessions. A MacBook Air has no
fan and slows down when it gets warm, so frame rates can drop after a while.
Settings → Display → **Frame rate** → **Automatic (up to 60 fps)**, the
default, saves battery and heat.

## Epic, GOG and Amazon games

Portwyn uses the Heroic Games Launcher for games from the Epic Games Store,
GOG and Amazon Games. Heroic runs them with Portwyn Proton, as Steam does.
Games from Epic and GOG have been played this way. Amazon games download, but
none has been tested in play yet.

1. Click **Heroic** in the dock, or choose it in **Apps**. The first time,
   Portwyn downloads Heroic (120 MB, about 390 MB once installed) and shows
   **Getting Heroic ready…** during the download. **Installing Heroic…**
   shows a separate percentage as Portwyn unpacks it.
2. Sign in to your Epic Games, GOG or Amazon account in Heroic.
3. Install a Windows game. Games go to `Games/Heroic` in the Linux home
   folder.
4. Choose **Play** in Heroic or in Portwyn's [Library](LIBRARY.md), or find
   the game under **Apps** → **Games**. Uninstall it in Heroic to remove it.
   If Steam is running, any Steam shortcut is kept; remove it manually in
   Steam if you added one.

Every Heroic game uses **Portwyn Proton** as its Wine version and gets its own
Windows setup (its *prefix*) under `Games/Heroic/Prefixes`. Keep **Portwyn
Proton**: Wine and Proton versions from Heroic's Wine Manager don't work in
Portwyn. Your other changes in Heroic's settings are kept.

Many games save in the game's prefix, but some save inside their installation
folder. For GOG Windows games, Portwyn keeps declared local save folders when
you leave **Remove prefix** off during uninstall. The folders are restored
after reinstalling the same game build. If the save location is unknown,
choose **Choose save folder** to select it yourself, back it up separately
and cancel, or choose **Uninstall anyway** to continue without a verified
backup. If a restored folder would replace a new save, Portwyn leaves the
recovery data in the retained prefix and refuses to overwrite it.

Heroic can also sync saves with Epic and GOG cloud storage; turn that on in
the game's settings in Heroic. Games that need
Epic's or GOG's own launcher running beside them, and online games with
anti-cheat, aren't expected to work. If a game doesn't start, see
[A Heroic game doesn't start](TROUBLESHOOTING_STEAM.md#a-heroic-game-doesnt-start).

Heroic’s update check and usage statistics start switched off. Heroic can
ask **Send Anonymous Analytics** when you first use it. Choose **Disable**
to keep sharing off. Portwyn’s sharing settings don’t cover Heroic.
Heroic, the stores and their games connect to their own servers.

**Heroic**, under Storage in Settings → General, shows whether Heroic is
downloaded and how much space it takes. **Remove** deletes it while the
desktop is shut down; your sign-ins, settings and games stay, and clicking
**Heroic** in the dock downloads it again. A new Portwyn version can bring a newer Heroic, which
downloads in the background while the old one keeps working.

## Other games in Steam

Steam can start a Windows game you installed some other way. In Steam, choose
**Games** → **Add a Non-Steam Game to My Library…** and pick the game's
program, then choose **Portwyn Proton 11** for it as described in
[Portwyn Proton](#portwyn-proton).

## Windows programs without Steam

Double-click a Windows `.exe` or `.msi` file in Files or on the desktop; it
opens with **Run with Portwyn**. Download installers with the browser (they
go to `Downloads`) or copy them in through a
[shared folder](FILES_AND_CLIPBOARD.md#shared-folders). Only run programs from
sources you trust.

Each program gets its own Windows setup, chosen by its file name and folder.
A game you install this way keeps its installer's setup when you start it from
Apps or the Library, and a program inside a Steam game's folder uses that
game's. Portwyn detects which kind of graphics the program uses and
applies your settings. If it quits unexpectedly, Portwyn says so, as it does
for games.

**Add App…** in the [Library](LIBRARY.md#apps-you-add-yourself) adds a
program without running it.
