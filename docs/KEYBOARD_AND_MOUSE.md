# Keyboard, mouse and controllers

## The mouse

The pointer moves freely on the desktop, in Steam and in windowed games.
It also stays free when Portwyn expands a game’s setup dialog to fit a
smaller window. When you click in a full-screen game, Portwyn keeps the
mouse so the game can use it. The first time, it shows "Press ⌘Esc
to release the mouse". It lets go by itself when you leave the game, or when
you switch to another Mac app. To keep the mouse in any app, choose **Mouse
Capture** in the toolbar. Extra mouse buttons and horizontal scrolling work
too.

Screen sharing and other remote pointer tools can send positions instead of
mouse movement. Portwyn can use consecutive positions when captured input has no
movement delta. The remote pointer still has limited travel; if it stops at
the edge of the screen, release the mouse and capture it again. Native relative
mouse input is unchanged.

## Shortcuts

| Shortcut | What it does |
| --- | --- |
| Command–Escape | Give the mouse and keyboard back to macOS (**View → Release Mouse and Keyboard**) |
| Control–Option | Give back only the mouse after **Mouse Capture** |
| Control–Command–F | Enter or leave full screen |
| Control–Command–P | Enter or leave Picture in Picture |
| Control–Command–O | Pop the front window out to the Mac, or back into Portwyn |
| Control–Command–C | Exit Always on Mac |
| Command–, | Open Settings |
| Command–L | Open the Library |
| Command–F | Search, in the Library |
| Shift–Command–P | Show or hide the performance overlay |
| Command–? | Open Portwyn Help |
| Command–Q | Quit Portwyn; the desktop shuts down cleanly first |

[Full screen, Retina and Pop Out](DISPLAY.md) explains full screen, Picture in Picture
and Pop Out.

## Mac keys in the desktop

When you close a game’s dialog, you can use the keyboard in the game
again without clicking it first. To switch to another open window in the
desktop, press **Option–Tab**.

In the desktop, Command acts as Ctrl, Option acts as Alt and Control stays
Control, so Command–C and Command–V copy and paste. No Mac key sends the
Windows key; use **Desktop** and **Windows** in the toolbar instead.
Portwyn's own shortcuts above stay with the Mac app. In Terminal, Command–V
pastes, and Shift–Command–C copies because Command–C stops the running
program there. Selecting text with the mouse also copies it.

| Shortcut | What it does |
| --- | --- |
| Option–Tab, Option–Shift–Tab | Switch windows (Command–Tab stays with macOS) |
| Option–F4 | Close the window (on most Mac keyboards, hold fn too) |
| Option–drag | Move a window |
| Option–right-drag | Resize a window |

## Game controllers

Connect an Xbox, DualSense or MFi controller to your Mac with Bluetooth or
USB, then bring Portwyn's window to the front. Portwyn passes up to four
controllers to Steam and games while its window, or a popped-out game window,
is active. Check Steam → **Settings** → **Controller**. Look for
**Portwyn Controller 1**. If it doesn't appear, disconnect it and connect
it again.

If Steam sees the controller but the game ignores it, open the game's
**Properties…** in Steam, choose **Controller** and try **Enable Steam Input**.
Restart the game. Choose **Use default settings** to undo the change.
Vibration isn't supported yet.
