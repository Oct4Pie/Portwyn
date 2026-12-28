# Game problems

What to do when a game won't start, crashes or stops responding in
Portwyn. Slow or wrong-looking graphics are on
[Graphics and performance problems](TROUBLESHOOTING_GRAPHICS.md); for anything
else, see [Troubleshooting](TROUBLESHOOTING.md).

## A game won't start, crashes or draws incorrectly

Follow [First try this](TROUBLESHOOTING.md#first-try-this) first.

When a game doesn't start at all, History lists the session as **Couldn’t
start**. Open it there and choose **Try Again…** to start the game with
diagnostics or another graphics option; see
[Trying again after a problem](LIBRARY.md#trying-again-after-a-problem).

When a game crashes, Portwyn offers **Play Again** (Return), **Show
Details**, **OK** (Esc) and **Report a Problem…**. If Portwyn saw the
game lose its graphics connection, the message says "Graphics stopped
working in *‹game›*." Otherwise it says "*‹game›* quit unexpectedly."
**Show Details** shows the end of the game's log, with a **Copy** button.
When another graphics option can run the game, the message also offers
**Try Another Setting**. Portwyn switches the game to that option and
asks before playing it again.

If the game stays open after its graphics stop working, the message
offers **Try Another Setting** (or **Quit Game** if there's no other
option), **Not Now** (Esc) and **Report a Problem…**. It closes by itself
when the game closes.

If Portwyn says a game reached the graphics memory limit, lower the
game's texture quality or resolution. If that barely helps, try turning
down global illumination in the game's lighting settings. Some games use
the same amount of memory for lighting at every resolution. Even the
lowest settings may be too much for an 8 GB Mac. See
[graphics memory on an 8 GB Mac](TROUBLESHOOTING_GRAPHICS.md#games-stutter-and-the-mac-slows-down-on-an-8-gb-mac).

To pick an option yourself, open the game's **App Settings…**, choose another
option under **Graphics** for the kind of graphics the game uses, and restart
the game. If Portwyn asks you to restart Portwyn, do that first. A different
option can help a game start without making all its effects work. Games that
need graphics features your Mac doesn't have may not work at all, and online
games with [anti-cheat](#games-with-anti-cheat) usually don't work.

If a game behaves differently while Portwyn's window is hidden or minimized,
turn on **Keep full speed in background** in its **App Settings…**.

## A game stops responding

Portwyn shows "*‹game›* stopped responding." Choose **Keep Waiting**, **Quit
Game** or **Report a Problem…** on the sheet;
it closes by itself if the game responds again. **Quit Game** asks the game to
close, and if it stays open, Portwyn can force it to quit after five seconds,
which can lose unsaved progress.

Portwyn shows it when the game's picture hasn't changed for ten seconds and
its window hasn't answered for five. History then lists the session as
**Stopped responding**. On startup, Portwyn
gives the game extra time between batches of shader compilation. If the
message appears during a long first launch, try **Keep Waiting**.

You can also use **Close Window** in the toolbar. If the app doesn't close,
the button becomes **Force Quit…**: choose it, then **Force Quit**, or
**Cancel** and wait. If the app is in its own Mac window, close that window a
second time to get the same question. Force quitting also closes the app's
other windows.

## Games with anti-cheat

Online games with anti-cheat (Easy Anti-Cheat, BattlEye and others) usually
don't work. Don't use Portwyn for protected online play; you risk being
flagged. For a few reviewed games, currently Team Fortress 2, Portwyn starts
the Windows version in a mode that allows offline practice and private
servers but can't join official secure (VAC) servers. Portwyn then says
**Online multiplayer isn’t available for this game. Single-player and offline
modes work.** Your own Launch Options are kept.

Portwyn warns about every Steam game listed by
[AreWeAntiCheatYet](https://areweanticheatyet.com), including games marked as
working on Linux or Steam Deck, because that support doesn't carry over to
Portwyn. It says "This game uses anti-cheat that may not work on Portwyn. It
might not start or might get you kicked online." once per game: when Steam
starts downloading it, or before you first choose **Play** in the Library if
you didn't see it then. The game's Library details and **App Settings…** say
so too. You can still play. Portwyn updates the list once a day while it's
online; Epic, GOG and Amazon games aren't covered. A game without the warning
may still use anti-cheat, and protected online play may still be unsafe.

## Messages after a problem

These messages can appear after something goes wrong, with what to do about each.

### "Graphics Setting Unavailable"

The desktop shows this when a program can't use the graphics option chosen
for it. Open the game's **App Settings…** in the Library and choose the
**Default** option under **Graphics** (it may read **Default
(Recommended)**), or another option.

### "Game Setup Didn’t Finish"

Before some games, Steam installs parts of Windows they need, such as DirectX
or Visual C++. The desktop shows this when that couldn't start. If the message
mentions another program, close it first. Then start the game again from Steam.

### "Another Program Is Open"

The desktop shows this when a program shares its Windows folder with one that
is still open, and the two use different **Graphics** options. Close the open
program, or choose the same options for both, then try again.

A Steam game also shows it when a program from its last run is still open. The
game waits, and starts by itself when you close that program. If you can't see
one, choose **Shut Down** in the toolbar, then **Start**.

### "Couldn’t Start Game"

Something Portwyn needs before the game failed: the file was moved or deleted,
a Windows component didn't install, or an installer is still running. Close
other installers and try again. If it keeps happening, choose **Help** →
**Report a Problem…**.

### "*‹game›* ran out of memory."

Quit other Mac apps, then play again. If it keeps happening, lower the game's
graphics quality or give Portwyn more **Memory**; see
[Running low on memory](TROUBLESHOOTING_DESKTOP.md#running-low-on-memory).

### "Portwyn’s graphics stopped unexpectedly."

The part of Portwyn that draws for the desktop and games stopped. If a game
stopped responding, quit it and play again. If it keeps happening,
[report it](REPORTING_A_PROBLEM.md).

### "Portwyn’s Linux system stopped unexpectedly."

Start it again from the Portwyn window. If it keeps happening,
[report it](REPORTING_A_PROBLEM.md).

### "This install changed."

The app was moved, updated or installed again while Portwyn was open. Restart
Portwyn to update the Library, then try again.

## Playing online with friends

Online play in games without anti-cheat, such as co-op with friends, may work,
but it hasn't been tested yet.

## Steam uses memory even when no game is running

Steam's store and library pages use memory while Steam is open. If your Mac
runs low, close unused Mac apps, and quit Steam when you aren't playing a
Steam game.

## A game opens another launcher and stops

Some Steam games start a publisher's launcher first, such as the EA app,
Ubisoft Connect or the Rockstar Games Launcher. These often fail in Portwyn,
and there's no fix yet. Please [report](REPORTING_A_PROBLEM.md) which game it
was.

## A game says it's activated on too many PCs

Games with an activation limit may count Portwyn as a new PC. Deactivate a PC
you no longer use on the publisher's website, then start the game again.
Portwyn shows **Game Activation Failed** when it recognizes a license or
activation refusal.

## SecuROM Couldn’t Start the Game

BioShock Demo can stop with SecuROM error 8016, “A required security module
cannot be activated,” or close later during startup. Portwyn applies a
compatibility setting to detected SecuROM games, but BioShock Demo can still
fail to start. Check whether the publisher offers an updated edition.

## Windows installers and components

.NET, Visual C++ and DirectX installers mostly work, but some installers
still fail. PhysX can't be installed; Portwyn shows "Component Not Available"
for it once. When a game needs a component, the desktop asks **Install Missing
Components?**; choose **Not Now** to skip it. Portwyn remembers that, and asks
once more only if the game then fails because of it. Later, in the Library, open
**…** → **Windows Components…**, choose **Install at Next Launch** and confirm
with **Install**. **Reset Windows Setup…** gives the game a fresh Windows
setup and keeps a backup of the old one, including saves. Please report
installers that fail, with their logs.

## Java games

Java games are currently too slow to play. For Drag Racing 3D: Streets 2,
Portwyn applies a startup fix automatically; your own Java launch options take
priority.

## Game intro videos don't play

Video support differs between games, the desktop browser and Steam, so a
video that plays in one may not play in another. Skip the video if the game
allows it, and when reporting, include the game and whether picture or sound
is missing. DRM-protected streaming isn't supported.

## Known problems with specific games

- Jurassic World Evolution 2
  [stops at startup](TROUBLESHOOTING_GRAPHICS.md#jurassic-world-evolution-2-says-no-suitable-3d-graphics-adapter-is-available).
- Path of Exile can fail in Vulkan mode and switch to DirectX11 while its
  Renderer label still says Vulkan. In the game's **Options → Graphics**,
  select **DirectX11** under **Renderer**, then **Save** and restart the game.
  Portwyn's Direct3D 11 setting doesn't choose the game's renderer.
- Warframe shows evenly spaced horizontal bands over large, steeply angled
  surfaces that move as the camera turns, with both Direct3D 11 and 12. There
  is no workaround yet.
- If Warframe on Direct3D 12 stops responding to the keyboard, choose
  DirectX 11 in the settings of Warframe's own launcher.
- GTA IV in full screen freezes for about a second at intervals. Windowed
  mode (Option–Enter) is smoother but not fully fixed.
- Little Nightmares II Demo (Steam): **Resolution on Retina** defaults to
  **Full** for this game because Standard can show only the upper-left quarter
  of the fullscreen scene. Full renders more pixels and may cost performance.
  If needed, use windowed mode (Option–Enter). Other games keep their own
  resolution settings.
- Outskirts can stop with a graphics error on Vulkan. Try Direct3D 12 or
  OpenGL, or its lighter Vulkan renderer: add
  `--rendering-driver vulkan --rendering-method mobile --max-fps 30`
  to the game's launch arguments. Shadows look lighter with it.
- The RE4 Chainsaw Demo on Direct3D 12 can stop about a minute in. See
  ["device lost"](TROUBLESHOOTING_GRAPHICS.md#a-game-crashes-with-device-lost-after-the-graphics-card-stalls).
- The FINAL FANTASY XVI demo asks for Direct3D 12 feature level 12.2, which
  isn't offered, and shows "GPU not supported".
- Warframe's Steam settings turn off Steam's shader downloads, so Steam never
  offers "Processing Vulkan shaders" for it.
- GTA IV's Rockstar launcher doesn't start with the **Direct3D 11** option
  shown as DXMT, one of the two marked **(Not recommended)**. Keep the
  **Default** option.
- Dota 2 stays around 90 frames per second in a match. The cause isn't known
  yet.

## If support asks you

Use these Steam **Launch Options** only when one fits your problem or support
asks you to. In Steam, right-click the game → **Properties** → **General**,
enter the line in **Launch Options**, and remove it again if it doesn't help.
See [Portwyn Proton](PLAYING_GAMES.md#portwyn-proton) for which of Portwyn's
settings they can override.

- Frame pacing got worse after an update: `PORTWYN_DEADLINE_WAIT=0 %command%`.
- A Direct3D 12 feature level or shader model for one launch:
  `VKD3D_FEATURE_LEVEL=12_1 VKD3D_SHADER_MODEL=6_6 %command%`. The game's
  **App Settings…** have the same choices.
