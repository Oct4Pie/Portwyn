# Desktop and input problems

Fixes for the Linux desktop, the display, sound, the mouse, controllers and
copy and paste. For other problems, see
[Troubleshooting](TROUBLESHOOTING.md).

## The whole desktop stops updating

This can happen while Steam downloads a game, even with no game open.
Downloads may continue behind the frozen picture. Choose **Shut Down** in the
toolbar to shut the desktop down normally, then choose **Start**. Please report the
freeze; there isn't a reliable fix yet.

## Messages about the display or graphics

- **The display didn’t resume after sleep. Restart Portwyn to fix it.** Save
  your game if you still can, then quit Portwyn with **Command–Q** and open it
  again.
- **The display stopped.** or **The display stopped working.** Wait until the
  desktop has shut down, then choose **Start**.
- **The desktop’s graphics stopped working.** Restart Portwyn.
- **Some windows closed after a graphics error. The desktop is still
  running.** Open the programs that closed again.
- **Portwyn reported a graphics error.** The graphics driver reported a
  problem, but didn't identify which program it affected. If your game
  is running normally, you can keep playing. Otherwise, quit the affected
  program and open it again.
- **Graphics stopped working in *‹program›*. The desktop is still running.**
  Quit that program if it's still open, and open it again. For a game, try
  another option under **Graphics** in its **App Settings…**.
- **A window couldn’t be shown. The desktop is still running.** The message
  can name the program. Close that program and open it again.

If one of these keeps coming back, [report it](REPORTING_A_PROBLEM.md).

## "Running Low on Memory"

When the desktop runs short of memory, Portwyn asks a program to quit, or
closes it, and says which one: first pages in the web browser and in game
launchers, then the program that uses the most memory, usually the game. Steam
stays open. Close other apps before trying again, or give
Portwyn more **Memory** in Settings → General (applies the next time Portwyn
starts). On an 8 GB Mac, more memory for Portwyn leaves less for macOS; see
[Games stutter and the Mac slows down on an 8 GB Mac](TROUBLESHOOTING_GRAPHICS.md#games-stutter-and-the-mac-slows-down-on-an-8-gb-mac).

## "*‹number›* is more than this Mac can spare"

**CPU cores** or **Memory** is set higher than this Mac allows, for example
because the setting came from a bigger Mac. Portwyn starts with less, and the
message at the top of the window says how much: "Portwyn uses *‹number›* CPU
cores" or "Portwyn uses *‹size›* of memory". The message goes away by itself.
To stop it coming back, choose new values in Settings → General and restart
Portwyn.

## "The shared folder “*‹folder›*” wasn’t found"

The folder was moved, renamed or is on a drive that isn't connected, so
Portwyn started without it. Connect the drive and restart Portwyn, or remove
the folder in Settings → Sharing.

## "Can’t open “*‹file›*”"

A program on the desktop can only open Mac files from shared folders. Share
the folder the message names, or add the file's folder in Settings →
**Sharing**, then open the file again.

## A game window is cut off at the bottom

Set the game to full screen or a smaller window size in its own settings, or
make the Portwyn window larger; see
[Window size and resolution](DISPLAY.md#window-size-and-resolution).

## Retina makes Steam or a game look wrong

**Retina (2×)** is experimental; see [Retina displays](DISPLAY.md#retina-displays).

- If the picture looks soft, open the game's **App Settings…** and set
  **Resolution on Retina** to **Full**. Try borderless full screen in the
  game so it can use the desktop resolution.
- If an older game's menus are too small or the game runs slower, choose
  **Standard**. This doubles the picture, so text can look softer.
- If you set your own DPI or compatibility mode for a game in Wine, Portwyn
  keeps it, so that game may look larger or smaller than others.
- For a black screen in a game's exclusive full screen, see
  [A game shows a black screen](TROUBLESHOOTING_GRAPHICS.md#a-game-shows-a-black-screen).

To turn Retina off, set **Interface scale** to **Standard (1×)** in Settings →
Display and restart Portwyn.

## Text on the desktop looks blurry

On a Retina display, set **Interface scale** to **Automatic** or **Retina
(2×)** in Settings → Display and restart Portwyn. If you moved the Portwyn
window to another display, restart Portwyn so **Automatic** can match it.

## The pointer is stuck inside Portwyn

Portwyn keeps the pointer only after you click in a full-screen game, or after
you choose **Mouse Capture**. Press **Command–Escape**, then use the toolbar;
**Control–Option** gives back only the mouse.

## Key presses go missing

The first couple of key presses after a program starts can go missing. Click
into the program's window and try again.

## I can't find the toolbar or move the small window

That's [Picture in Picture](DISPLAY.md#picture-in-picture). Press
**Control–Command–P** to return to the normal window. Text is small there
because the whole desktop is scaled down.

## The window switcher stays open after Option–Tab

Press **Space**, or any other key, to close it. If you see this after a real
key press, please report it.

## The dock's Quit leaves a window open

Quitting an app from the dock closes the windows the dock knows about, but
some windows, such as a second Terminal, can stay open. Close them from inside
the window.

## The browser is slow

The desktop's browser draws about five times slower than a browser on macOS,
can't use WebGPU, and plays video without hardware help. It's fine for reading
and downloads but too slow for heavy web apps.

## No sound

Check that Settings → General → **Sound** is on (it applies the next time
Portwyn starts), Portwyn's volume in **Sound & Brightness** in the toolbar, and
the game's own sound settings. If sound stops in the middle of a session,
wait a few seconds: Portwyn connects to your Mac's sound again by itself. If it
stays off, restart Portwyn. Please report sound problems with the game
and its graphics setting.

**Sound isn’t available. Check sound on the Portwyn desktop.** means the
desktop didn't answer the volume control. Try the volume in the desktop's
**Quick Settings**; if that doesn't work either, restart Portwyn.

## Other players can't hear me

Portwyn can't use a microphone yet. You hear voice chat, but games and Steam
record silence from a device called **No Microphone**. For now, use a voice
chat app on your Mac.

## My game controller doesn't work

Follow the steps in [Game controllers](KEYBOARD_AND_MOUSE.md#game-controllers),
which also lists the controllers that work. If it still doesn't work,
[report it](REPORTING_A_PROBLEM.md) with the controller's name.

## Copy and paste doesn't work

If pasting from your Mac is off, the first **Command–V** after you open
Portwyn offers **Turn On Clipboard**; later, choose a direction in Settings →
Sharing → **Clipboard**. Then copy again. If an image you copied on your Mac
doesn't paste,
try a smaller, still PNG; [Clipboard](FILES_AND_CLIPBOARD.md#clipboard) has
the size limits.

## An app icon is missing in the Library

The Library shows the Portwyn icon if it can't load the desktop app's icon.
Open the app once in the desktop, then reopen Portwyn to refresh the Library's
icons.
