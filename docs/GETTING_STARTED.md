# Getting started

Portwyn lets you play Windows games from Steam on a Mac with Apple silicon.
This page takes you from download to your first game.

## Will it work on my Mac?

- A Mac with Apple silicon, M1 or later. Intel Macs don't work.
- macOS 26 or later.
- 8 GB of memory; 16 GB is better.
- About 30 GB of free space is a useful starting point, plus room for your
  games. It isn’t a fixed launch requirement.
- An internet connection for setup, Steam and game downloads.

To check your Mac, choose Apple menu → **About This Mac**. **Chip** should
say Apple M1 or later, **macOS** should be 26 or later, and **Memory** shows
how much your Mac has.

On an 8 GB Mac, start with low texture quality and 1280 × 720.
Leave **Graphics memory** on **Automatic**. Some games need more
memory even at their lowest settings. See
[Playing on an 8 GB Mac](TROUBLESHOOTING_GRAPHICS.md#games-stutter-and-the-mac-slows-down-on-an-8-gb-mac).

Every graphics option is still experimental, so expect some games not to
start or to draw incorrectly. Single-player games that use DirectX 9 to 12
are the best ones to try. Online games with anti-cheat usually don't work; see
[Games with anti-cheat](TROUBLESHOOTING_GAMES.md#games-with-anti-cheat).
[Compatibility](COMPATIBILITY.md) shows how games run for other players.

Portwyn is in English only, and VoiceOver and larger text aren't supported
yet. Older and smaller Macs have had the least testing, so reports from them
are especially welcome.

### Download sizes

The disk image is under 100 MB. On first start Portwyn downloads its Linux
system, 1–1.5 GB, and Steam then downloads about 1 GB. Once set up, Portwyn
and Steam take up to about 11 GB of your Mac's space. Each game takes its own
size on top of that; see [Disk space](UPDATES_AND_STORAGE.md#disk-space).

## 1. Install Portwyn

1. Open the [Releases page](../../../releases) and
   download `Portwyn.dmg` from the newest release. You only need that file.
2. Open the disk image and drag **Portwyn** to **Applications**.
3. Open Portwyn from Applications. macOS asks once whether you want to open an
   app downloaded from the Internet. Choose **Open**.

Portwyn doesn't ask for your camera, microphone or screen. If macOS says it
can't check Portwyn, or that Portwyn is damaged, see
[macOS won't open Portwyn](TROUBLESHOOTING_SETUP.md#macos-wont-open-portwyn).

## 2. Set up

Portwyn asks two questions before it sets up the desktop. **Help improve Portwyn?**
asks whether to share anonymous summaries of how games run, and **Share
shaders?** asks whether to share shader recordings that reduce stutter for
other players. Choose **Share** or **Don’t Share** for each; you can change
both later in Settings. [Privacy and sharing](PRIVACY.md) explains what is
sent.

Portwyn then downloads and checks the software it needs. Installing it and
starting the desktop take about a minute once the download has arrived. If your
connection drops, Portwyn keeps what it has: choose **Try Again**, or
**Details…** to see what went wrong. **Cancel** pauses setup and shows
**Setup Paused**; choose **Resume** to continue where you left off.

When setup finishes, the Linux desktop opens inside the Portwyn window and
Steam starts by itself. A short welcome appears once; choose **Get Started**.
macOS then asks whether Portwyn may send notifications, so it can tell you when
a game crashes or your Mac is low on space.

## 3. Play your first game

1. Wait for Steam. The first time, it downloads its client from Valve and
   the Portwyn window shows **Getting Steam ready…** with the progress. On a
   fast connection the sign-in window appears after about four minutes.
2. Sign in to Steam. **Command–V** pastes a password copied on your Mac.
3. Install a Windows game from your library, then choose **Play**.

Your installed games also appear in Portwyn's **Library**, where **Play**
starts them directly next time.

A game's first launch can take several minutes while its graphics are
prepared, and it may stutter in new areas. Later launches are usually faster.
[Playing games](PLAYING_GAMES.md) explains what to expect.

## 4. Get your mouse back

When you click in a full-screen game, Portwyn keeps the mouse so the game can
use it. Press **Command–Escape** to give it back to your Mac, and click the
game to return. On the desktop and in Steam, the mouse moves freely in and out
of the window. [Keyboard, mouse and controllers](KEYBOARD_AND_MOUSE.md) lists
every shortcut.

## 5. Quit

Save your game, then press **Command–Q**. Portwyn closes Steam and the
desktop for you, and asks first if a game is still running. You can also
restart or shut down your Mac with Portwyn open; it shuts the desktop down
first. [Quitting and shutting down](WINDOW_AND_DESKTOP.md#quitting-and-shutting-down)
has the details.

## What next

- [The window and desktop](WINDOW_AND_DESKTOP.md): the toolbar, the Linux
  desktop and its apps.
- [Per-game settings](APP_SETTINGS.md): change one game's graphics when it doesn't
  run well.
- [Troubleshooting](TROUBLESHOOTING.md): what to do when a game doesn't start,
  draws incorrectly or runs slowly.
