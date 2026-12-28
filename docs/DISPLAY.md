# Full screen, Retina and Pop Out

Portwyn shows the desktop on one display at a time; multiple displays aren't
supported.
The settings named here are in Settings → Display; see
[Portwyn Settings](SETTINGS.md#display) for the full list.

## Window size and resolution

With **Window resizing** set to **Match Window Size**, the default, drag the
edge of the Portwyn window and the desktop changes to match when you let go;
**Resolution** then shows **Matches window**. With **Fixed Resolution**, the
desktop keeps the **Resolution** you chose and the window can't be resized.
When the desktop or a game changes the resolution, Portwyn fits the whole
picture inside the window and keeps its proportions.

A game window too big to fit below the desktop's top bar opens full screen,
so nothing is cut off; smaller game windows keep their title bar. To play in
a window, choose a smaller window size in the game or make the Portwyn window
larger first. A game you switch back to windowed stays windowed until it
changes to another size that doesn't fit.

When a game runs full screen, resizing the Mac window scales the picture while
the game keeps its own display mode, and black bars keep the picture's shape.
The desktop follows the window again after the game leaves full screen.

**Display refresh** applies right away when you choose a rate. **Automatic** is
decided each time Portwyn starts. Neither changes your Mac display's own
setting. If a message at the top of the window, or in Settings, says that
motion may not be perfectly smooth, Portwyn couldn't confirm that the desktop
times each screen update to the refresh. A game can still stutter if it takes
too long to draw a frame, even without a warning.

## Full screen

Choose **View → Toggle Full Screen** (**Control–Command–F**) or **Full
Screen** in the toolbar. The Mac menu bar, Dock and toolbar hide. **Start in**
→ **Full Screen** opens Portwyn in full screen every time.

## Retina displays

**Interface scale** → **Automatic** normally uses **Retina (2×)** on a Retina
display. With **Match Window Size**, Portwyn uses **Standard (1×)** instead
if there isn't enough memory headroom for the extra pixels. The window stays
the same size. **Fixed Resolution** keeps your chosen pixel dimensions. You
can still choose either scale yourself. Settings shows the automatic choice;
Portwyn checks again at startup, then holds the scale until the next restart.

Retina makes text, controls and the pointer sharper. It is experimental.
Portwyn doubles the picture in games by default. To let a game use every
pixel, choose [Resolution on Retina](APP_SETTINGS.md#resolution-on-retina)
→ **Full**. The game can then draw four times as many pixels. Check the
game's own resolution setting if the picture still looks soft.

If you choose [Upscaling](APP_SETTINGS.md#upscaling), it replaces
**Resolution on Retina**. **Quality** and **Balanced** can draw more
pixels than **Standard**. Compare them with **Full** if you're looking
for a sharper picture, or try **Performance** if you need more speed.

If something looks wrong, see
[Retina makes Steam or a game look wrong](TROUBLESHOOTING_DESKTOP.md#retina-makes-steam-or-a-game-look-wrong).

## Picture in Picture

Choose **View → Enter Picture in Picture** (**Control–Command–P**). The window
shrinks to a corner, floats above other apps on every Space and shows the
whole desktop at its usual resolution. Clicks and keys still work, but the
mouse isn't captured.

Drag the edges or corners to resize. Point at the top edge and drag the bar
that appears to move the window. **View → Opacity**, or a right-click on the
bar, makes it see-through. Exit with the bar's button or **View → Exit Picture
in Picture**. Size, position and opacity are kept for next time.

## Pop Out and Always on Mac

**Pop Out** in the toolbar, or **Window → Pop Out to Mac**
(**Control–Command–O**), shows the desktop window you're using as its own Mac
window. **Window → Pop Out** and Portwyn's Dock menu list the other windows.
If **Pop Out** is dimmed while a game fills the desktop, switch the
game to a window small enough to fit below the desktop's top bar.
Click the app in the dock on the Portwyn desktop to bring its Mac window
back to the front.
In **Files**, you can open menus and read toolbar tips without changing
the size of the Mac window.
To put a window back, choose **Window → Pop Back into Portwyn**
(**Control–Command–O**) in it, or click the button at the right of its title
bar; Portwyn's **Window → Pop Back** and Dock menu do the same.

**Always on Mac** shows every app window on the Mac, the way a Mac app runs.
Turn it on in Settings → Display → **App windows**; it applies right away.
**View → Show Portwyn Desktop** brings the desktop back; clicking Portwyn in
the Dock opens the Library instead. **View → Exit Always on Mac**
(**Control–Command–C**) turns it off. When an app's own window is in front, the
same items are in its **Window** menu.

Mac windows resize and minimize the desktop windows they show. If a game
uses a fixed window size, resizing its Mac window scales the picture.
When you hide, minimize or completely cover a window, Portwyn stops
copying its picture to the Mac. When you show it again, you see the
latest picture. The app can still run while hidden.
**Pop Back** keeps the original position when it fits and moves an enlarged
window into view when needed. Dialogs and menus open over their app's
window. If you use **Pop Back** with a dialog open, it goes back with
the window. You can answer it from the keyboard. Quitting an app closes
its windows. A new window takes the keyboard only when you opened it.
A window larger than 4K, or one
that doesn't fit beside the other Mac windows, stays on the Portwyn desktop.
Popped-out apps appear as **Portwyn App**, with Portwyn's icon, in the Dock
and in Command–Tab,
and notifications from the desktop start with **Linux:** and the app's name.
