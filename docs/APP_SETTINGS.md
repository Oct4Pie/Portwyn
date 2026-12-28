# Per-game settings

Each game and app has its own settings. Select it in the
[Library](LIBRARY.md) and choose **App Settings…**. Changes apply the next
time the game starts; if it's running, the window says so. If a graphics
choice needs a restart, Portwyn asks first.

**Reset to Defaults** removes this game's changes, except its **Share
shaders** choice, and sets **Version** back to Windows; your saves and Windows
setup stay. These settings also apply to Windows programs started outside
Steam, and they survive Portwyn updates. The desktop, browser, Files and Steam
itself don't use them. For settings that apply to every game, see
[Portwyn Settings](SETTINGS.md).

## Graphics

**Graphics** lists the kinds of graphics the game was seen using, such as
Direct3D 11 or Vulkan, and any you changed; a game that hasn't run yet lists
all seven. Each menu starts on **Default**, Portwyn's choice for
this game, shown as **Default (Recommended)** when it's the recommended
option. The other choices are **Option 1**, **Option 2** and so on, with
**(Recommended)** on Portwyn's pick and **(Not recommended)** on options with
known problems. The small text under each names the parts it uses, for
support. When some kinds are hidden, click the arrow next to **All graphics
types** to see them. A coloured dot marks anything you changed. [How it works](HOW_IT_WORKS.md#graphics-routes) explains the
options.

If a game has its own renderer setting, choose that inside the game too:
Portwyn's settings control how that renderer runs, not which one the game
picks. For Path of Exile, see
[Known problems with specific games](TROUBLESHOOTING_GAMES.md#known-problems-with-specific-games).

### Recommendations

When a recommendation is available, a line under **Graphics** says whether
the game uses it, and the line below says whether Portwyn tested it or
players reported it working. Point at the first line to see the technical
names. **Default** follows the recommendation, and anything you choose for
this game takes priority. If your choices differ from it, **Use Recommended**
returns to it. It removes this game's other changes too, but unlike **Reset to
Defaults** it keeps **Version**.

Portwyn prefers settings that worked for players once they have at least 20
sessions, then its own tested list, then smaller public results. It skips
settings this version or your Mac can't use, and ones that already failed for
this game on your Mac. Without a recommendation, the game uses your global
settings.

### When Portwyn asks about a graphics setting

If a graphics setting is known not to work for a game, or failed for it
before, Portwyn asks before the game starts. After a failure, it asks
only when it knows which kind of graphics the game was using and another option
can run on your Mac. In "*‹game›* May Not Run with Its
Graphics Setting", choose **Use Another Option** for the suggested setting or
**Keep My Setting** to keep yours, and tick **Remember for this app** to save
the choice. Escape keeps your setting. When the same launcher retries
with the same choices, Portwyn uses your answer for that launch. Closing or
force quitting a game, or shutting down Linux, doesn't count as a failure
unless the game had crashed or stopped responding.

The question comes to the front while you're using Portwyn, and the game waits
for your answer. After 30 seconds, Portwyn uses the suggested setting for this
launch only, and the toolbar says "Using another graphics option for *‹game›*"
until the game quits. If you were last using a controller, that takes 10
seconds. If you're using another Mac app, Portwyn doesn't ask: the game starts
with your setting, or with the suggested one if it can't start with yours.

Once the game failed with your setting and then ran and quit normally with the
suggested one, Portwyn uses the suggested one without asking and shows the same
toolbar message. Your saved setting doesn't change. To go back to it, choose it
again in **App Settings…**. In **History…**, open a session and choose
**Details…** to see which setting it used and why.

If a setting can't run the program at all, Portwyn says "*‹game›* Needs Another
Setting": choose **Open Settings…** to change it, or **Keep Settings** to
cancel this launch. If the game is already waiting for your answer, Portwyn
cancels the launch after 30 seconds and keeps your settings. If you're using
another Mac app, it cancels the launch at once and sends a notification. Some
games use more than one version of Direct3D, so a Direct3D 11 setting can stop
a game that also needs Direct3D 12.
**History…** shows the graphics each program actually used.

## Performance

For a higher game frame rate, try [Upscaling](#upscaling). For smoother
motion at a steady 30 or 40 fps, try [Frame generation](#frame-generation).
Both start **Off**. Restart the game after changing either setting.

For Steam games, **Share shaders** → **Default** follows Portwyn Settings and names its value.
Choose **Off** or **On** to override it for this game.
See [Sharing shaders](PRIVACY.md#sharing-shaders).

With **Faster shader preparation** on (the default), Portwyn prepares graphics recorded
from your own earlier sessions before the game starts, skipping recordings
another one already covers. New areas can still pause during play.

After an update, Portwyn also does this in the background for the games you
played last, so they start faster. It waits until no game runs and your Mac is
plugged in or its battery is at least half full, and stops when you press
**Play**. Low Power Mode, a hot Mac or less than 10 GB of free space also
stop it.

By default Portwyn slows a game while the Portwyn window is hidden. Turn on
**Keep full speed in background** for a game that needs full speed then; it
applies right away.

### Cold-scene effects

When a game reaches a new area, some effects need preparing before they can be
drawn. **Cold-scene effects** decides what happens meanwhile:

| Choice | What happens |
| --- | --- |
| **Off** | Waits for every effect, so you may see short freezes instead |
| **Skip until ready** (default) | The game keeps going; a new effect may appear a moment late |
| **Wait briefly, then skip** | Waits up to the **Wait limit** (10 ms at first) before skipping the effect |

Even with **Skip until ready**, a game can pause while it starts: Portwyn
waits for every effect until the game's first frames are on screen, and
always waits in games where it can't tell. Only games use this setting; the
desktop, browser, Files and Steam always draw everything.

[Graphics and performance problems](TROUBLESHOOTING_GRAPHICS.md#fixing-a-game-with-its-own-settings)
lists which setting to change for what you see.

## Upscaling

**Upscaling** lets the game draw fewer pixels. MetalFX sharpens the picture
as it enlarges it to fit the window. This can help when graphics are slowing
the game down. If you already use upscaling in the game, leave Portwyn's
setting **Off** so the picture is only scaled once.

Try **Quality** first. **Balanced** and **Performance** draw fewer pixels
but can make small text and fine detail harder to see. On an 8 GB Mac,
Portwyn suggests **Performance (Recommended)** to save graphics memory.
Recommendations leave your selection unchanged.

While the game runs, Portwyn changes the desktop resolution. The setting
replaces [Resolution on Retina](#resolution-on-retina) and follows the game
into **Pop Out**. If the game has a separate resolution setting, choose
borderless full screen or the resolution of the desktop you see in the game.
If part of a launcher disappears, see
[A game launcher is cut off](TROUBLESHOOTING_GRAPHICS.md#a-game-launcher-is-cut-off).

## Frame generation

**Frame generation** is **Experimental**. Choose **On** to add frames
between the ones the game draws in Portwyn's window. Motion looks smoother, but the
game still reads input at its own rate and controls respond a little later.
Leave it **Off** if the game already reaches your display's refresh rate,
if timing matters or if you use the game's own frame generation.

Start with [**Frame rate**](SETTINGS.md#display) set to **Automatic (up to 60 fps)**.
Portwyn uses **Display refresh** to choose a target.

| **Display refresh** | **Frame rate** | Game fps → displayed fps |
| --- | --- | --- |
| **60 Hz** | **Automatic**, **Match display** or **30 fps** | 30 → 60 |
| **120 Hz** | **Automatic**, **Match display** or **40 fps** | 40 → 120 |
| **120 Hz** | **30 fps** | 30 → 60 |

On a 120 Hz display, **Automatic** and **Match display** suggest **Performance** upscaling.
Choosing **40 fps** suggests **Quality**. If the game struggles to reach
40 fps, try **30 fps**. Below 30 fps, Portwyn shows the game's own frames
until the rate steadies.

Other limits, including **60 fps** and **Unlimited**, leave generation
inactive, and the line under the setting says which one to change. **Pop Out** and **Picture in Picture** don't add frames.

Open **Details…** to see which methods showed frames in the current
or most recent session. **Quality (inactive)** means you chose **Quality**
but Portwyn didn't display an upscaled frame. **While in front** compares the game's own
frame rate with the displayed rate, including generated frames.
Both averages cover the same periods with the game in front.

## Resolution on Retina

**Resolution on Retina** appears when Portwyn uses Retina. **Standard**, the
default, doubles the picture. **Full** lets games use all the pixels in
the window. It can look sharper, run slower or make older menus smaller.
[Retina displays](DISPLAY.md#retina-displays) explains the difference.

## Advanced

**Advanced** holds rarely needed choices, and opens by itself if one of them
is changed:

- **Report a different GPU**, the same as in
  [Portwyn Settings](SETTINGS.md#advanced) but for this game only.
- **Direct3D 12 shader model 6.6** and **Direct3D 12 feature level**, for
  Direct3D 12 games that ask for more than Portwyn reports by default.
- **Direct full screen**, off by default and experimental, shows a full-screen
  game without the desktop's own copy of the picture. It can reduce delay. Turn
  it off if the picture freezes or an old one stays.
- **Extra shader preparation** (**Off**, **On** or **Auto**). Leave it off;
  it can add pauses.
- **Wait limit**, shown while **Cold-scene effects** is **Wait briefly, then
  skip**: 0, 1, 2, 5, 10, 16, 33 or 100 ms.
- **Protect one-off effects** waits for effects that appear only briefly,
  such as explosions, at the cost of some stutter.
- **Skip visibility-tested effects**, off by default except for Warframe, can
  remove more pauses, but objects may briefly disappear.

Restart the game after changing these.

## Version

Portwyn runs a game's Windows version. **Version** appears only when
Portwyn includes the Linux Games download option and the game has a Linux
version. Leave it on **Windows (Recommended)**. Steam restarts to use a
change. With the Linux version, **Graphics**, **Resolution on Retina** and the
Windows-only choices under **Advanced** don't apply, so they're hidden.
