# The window and desktop

Portwyn shows a small Linux desktop inside a Mac window. Steam and your games
run on that desktop, and the toolbar above it controls Portwyn.

A few words used on these pages:

- *Desktop*: the Linux desktop inside the Portwyn window.
- *Portwyn's disk*: the file on your Mac that holds the desktop, Steam, your
  games and their saves.
- *‹game›*, *‹version›* and the like in a quoted message: where Portwyn
  shows the game's name, the version number or another value.
- *Graphics setting*: how a game's graphics are turned into something your Mac
  can draw. You rarely need to change it; see [Per-game settings](APP_SETTINGS.md).

## The toolbar

| Button | What it does |
| --- | --- |
| **Desktop** | Shows the Linux desktop |
| **Windows** | Switches to another open window |
| **Close Window** | Closes the front window. If it doesn't close, the button becomes **Force Quit…**, which also closes that app's other windows |
| **Pop Out** | Shows the front window as its own Mac window; see [Pop Out and Always on Mac](DISPLAY.md#pop-out-and-always-on-mac) |
| **Library** | Opens your games and apps; see [Library and history](LIBRARY.md) |
| **Start** | Starts the desktop when it isn't running |
| **Mouse Capture** | Keeps the mouse and keyboard inside Portwyn, even outside a game. **Command–Escape** gives them back; **Control–Option** gives back only the mouse |
| **Sound & Brightness** | Portwyn's own volume and brightness, not your Mac's |
| **Full Screen** | Fills the screen |
| **Settings** | Opens [Settings](SETTINGS.md) |
| **Shut Down** | Shuts down the desktop and keeps Portwyn open; **Start** starts it again. Asks first while a game is running |

**Portwyn → About Portwyn** shows your version, such as `0.1.0-alpha.1`.

Messages from Portwyn appear at the top of the window. Most go away by
themselves. One about a problem stays until the problem is solved or you close
it. During a full-screen game they wait until you leave full screen.

The **Help** menu opens **Portwyn Help** (this site's
[Getting started](GETTING_STARTED.md) page), **Troubleshooting**, **Join the
Discord** and **Ask a Question**, and has **Report a Problem…**; see
[Reporting a problem](REPORTING_A_PROBLEM.md).

## The Linux desktop

The desktop is a small Linux system made for running Steam.

The top bar has **Apps** on the left. Click it and start typing to find an
app: Enter opens the first match, Down moves into the gallery, and Escape
closes it. Click the network, sound and power icons on the right for **Quick
Settings**: internet status, sound, brightness, **Settings…** and **Shut
Down…**. Scroll over them to change the volume. Click an open window's icon in
the bar to bring it to the front.

The dock at the bottom starts with an **Apps** button, the same list as in
the top bar, then **Steam**, **Heroic**, **Browser**, **Files** and
**Terminal**. Click an icon to open or switch to the app. Right-click it for
**Open** or **New Window**, **Hide** and **Close**. With several windows open,
the menu lists them, and **Hide** and **Close** let you pick one window or
choose **All Windows** or **Quit**. Steam's menu also has **Quit Steam**. A
small dot under an icon means the app is running.

- **Files** opens your home folder. **Apps → Downloads** opens its
  **Downloads** folder. Your [shared Mac folders](FILES_AND_CLIPBOARD.md)
  are under `Mac/Shared`. Use the menu button in the **Files** toolbar
  to show the menu.
- **Terminal** is a Linux command line, without administrator (`sudo`)
  access.
- **Browser** is Chromium. It's fine for reading and downloads, but slower
  than a browser on macOS.
- Desktop icons are the files and shortcuts in the desktop's `Desktop`
  folder. It starts empty.

### Desktop settings

Open **Settings** from **Apps**, or **Settings…** in Quick Settings, for the
desktop's own settings:

| Pane | What you can change |
| --- | --- |
| **Network** | Nothing; shows whether the desktop is online, its address and DNS servers. The connection follows your Mac |
| **Sound** | Output volume and mute. If you have several output devices, you can choose one |
| **Displays** | **Brightness**, **Text size**, and **Draw Steam with the graphics card** (turn it off if Steam's window stays black; it applies the next time Steam opens) |
| **Appearance** | The wallpaper (**Choose Picture…** for your own) and the clock options **24-hour time**, **Show date** and **Show seconds** |
| **Keyboard** | **Layout** and key repeat |
| **Mouse** | **Scroll speed** and **Double-click speed** |
| **Date & Time** | The time zone, which follows your Mac, and the same clock switches |
| **Storage** | **Portwyn’s disk** shows how much space is used. **Open Files** opens your home folder |
| **About** | Nothing; shows system details, which **Copy Details** copies. **Shut Down…** shuts the desktop down |

When the desktop starts, it picks the 16:9 or 16:10 version of the built-in
**Arcade** wallpaper that best fits your window. If you chose your own picture
or a solid colour, the desktop keeps it.

The pointer speed and scroll direction follow your Mac. The desktop's size and scale are
set in Portwyn's own Settings; see [Full screen, Retina and Pop Out](DISPLAY.md).

## Quitting and shutting down

To quit, press **Command–Q**, or close the Portwyn window while the desktop is
running. Portwyn closes Steam and the desktop for you, shows "Shutting
Down…" meanwhile, then quits. While a
game is running, it asks first.

To shut down only the desktop and keep Portwyn open, choose **Shut Down** in
the toolbar, or **Quick Settings** → **Shut Down…** → **Shut Down** in the
desktop. Choose **Start** to start it again.

You can restart, shut down or log out of your Mac with Portwyn open; Portwyn
shuts the desktop down cleanly first. If a game is running, Portwyn asks, and
after 30 seconds without an answer (during an overnight macOS update, for
example) it closes the game and continues. If the desktop still hasn't shut
down about 30 seconds later, Portwyn stops the restart rather than risk
Portwyn's disk, and says "Linux didn’t shut down in time, so your Mac didn’t
restart. Wait for Portwyn to finish, or choose Force Stop, then try again." (or
"shut down" or "log out", whichever you chose).

While your Mac quits its apps, windows you popped out close, but the games and
apps in them keep running. If you cancel, the windows open again.

When shutdown takes longer than about 30 seconds, Portwyn offers **Force
Stop**. Waiting is safer: a forced stop can interrupt files being saved, and
Portwyn then asks you to check the disk before you play again; see
[Portwyn asks to check or recover the disk](TROUBLESHOOTING_STORAGE.md#portwyn-asks-to-check-or-recover-the-disk).
