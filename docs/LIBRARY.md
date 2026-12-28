# Library and history

The Library shows every game and app Portwyn knows about, and History shows
how each session went. Both work while the desktop is shut down.

## The Library

Choose **View → Library…** (**Command–L**) or **Library** in the toolbar.
Every game and app appears as a cover: Steam games show their Steam cover art,
Epic, GOG and Amazon games show the cover Heroic downloaded, and other apps
show their icon. **Continue Playing** at the top shows what you played most
recently. The Library updates by itself when Steam or Heroic installs or
removes a game. Installers, crash reporters and other helper programs aren't
listed.

Use the buttons at the top to show **All**, **Installed**, **Recent** or
**Favorites**, and **Any Rating** to show only games that run a certain way.
Type in **Search** (**Command–F**) to find a game by name. The arrow keys
move between covers.

Under each cover is how well the game runs:

| Label | Meaning |
| --- | --- |
| **Works well**, **Playable**, **Has issues**, **Doesn’t run** | Your latest rating. If you haven't rated the game, **Works well**, **Has issues** or **Doesn’t run** show what other players report |
| **Blocked by anti-cheat** | AreWeAntiCheatYet lists its anti-cheat as denied or broken, so it's unlikely to run |
| **Tested by Portwyn** | Not enough player reports yet, but Portwyn's own test Macs have results for it in the [compatibility list](COMPATIBILITY.md) |
| **Checked by hand** | A tester tried the game. See [how far they got](COMPATIBILITY.md) before you install it |
| **Not tested** | No ratings yet, or not enough player reports yet |

[Compatibility](COMPATIBILITY.md#what-a-result-means) names other players'
results differently: Runs shows here as **Works well**, Runs with issues as
**Has issues** and Fails as **Doesn’t run**. **Not tested** includes
games with too few reports and no test results.

While something is happening, the line shows that instead: **Running**,
**Preparing graphics…**, **Starting Portwyn…**, **Starting…**,
**Downloading…**, **Needs an update**, **Needs setup**, **Files missing** or
**Settings need a reset**
(open its [Per-game settings](APP_SETTINGS.md) and choose **Reset to Defaults**).
When Steam reports progress, **Downloading** and **Installing** show their
own percentages. A game is ready when **Play** becomes available.

## Playing from the Library

Click a cover to see its details: when you last played, your total play time,
its size, its graphics (**Recommended**, **Changed for this game** or
**Changed in Settings**), and **Custom** when the game has its own
[Per-game settings](APP_SETTINGS.md). To start it, choose **Play**, press Return,
double-click the cover, or click the play button that appears when you point
at a cover.

For Steam games, **Play** starts the desktop if needed. Epic, GOG and Amazon
games need the desktop running and Heroic opened at least once. The Portwyn
window comes to the front when the game opens, unless you've moved on to
another window.

Right-click a cover, or use its **…** button, for **Add to Favorites**,
**History…**, **Windows Components…**, **Show Logs in Finder** (Portwyn's
logs folder) and **Report a Problem…**. The right-click menu also has **Play**
(**Choose App…** for an app that needs setup) and **App Settings…**; see
[Per-game settings](APP_SETTINGS.md).

## Apps you add yourself

**Add App…** at the top lets you choose a Windows app, installer or shortcut.
Adding an app doesn't start it. If **Play** is unavailable, open the program
from the Portwyn desktop. Windows programs you open outside Steam also
appear once Portwyn has seen them run. With no games yet, the Library offers
**Show Portwyn Desktop**, where you can install games in Steam.

- **Needs setup**: Portwyn found an install record but not the program.
  Select it and choose **Choose App…**.
- **Files missing**: the program is no longer where it was. Moving a program
  creates a new entry; updating it in place keeps its settings.

To take a Windows app out of the Library, right-click its cover and choose
**Remove from Library…**. Portwyn keeps the app, saves, settings and history.
Choose the same program with **Add App…** to put it back. Manage games
installed through Steam or Heroic in their launcher.

While Portwyn is running, the same message can also delete the app's Windows
files: turn on **Also delete its Windows files**. It shows their size and any
other apps in them. This deletes saves and settings in those files for good, so
it's off unless you turn it on. Quit the app first. A portable app's own
program file stays where you put it.

**Unused** at the top lists apps you removed or haven't used for 90 days with
the size of their Windows files, largest first. Right-click one and choose
**Delete Windows Files…** to free the space. Steam and Heroic games aren't
listed; uninstall them in their launcher.

## History

Choose **View → History…** to see past sessions, or select an app in the
Library and choose **…** → **History…** for just its sessions. Each entry
shows when it ran, how long it lasted, what happened and the graphics each
program actually used. Frame rate appears when available. A game can be recorded as crashed even if it
closed before showing a window. History also shows a small trend of frame
rate and outcomes with the Portwyn version and settings used.

Open a session and choose **Details…** to see the settings the game started
with and where each came from: **Default**, **All apps**, **Recommended** or
**This app**. A setting that wasn't used comes first. This list stays on your
Mac.

### Rating a session

Choose **Rate…** on a session for **Works well**, **Playable**, **Has
issues** or **Doesn’t run**. Ratings stay on your Mac unless you share
anonymous summaries; then they join that session's summary and feed
[Compatibility](COMPATIBILITY.md). You can change a shared rating for about
a week.

With sharing on, after a game that ran for at least two minutes quits, a
small **How did *‹game›* run?** panel can appear at the top of the Library, at
most once per game per day. Pick a rating, close it, or ignore it; it goes
away after a day.

### Trying again after a problem

When a session didn't end normally, for example after a crash, a stall or a
failed start, open it and choose **Try Again…**. **Play with Diagnostics**
collects extra information for one launch of that game; the request expires
after five minutes. **Change Graphics…** appears when another supported
choice is available. Close the game first if it's still running. **Try
Again…** needs the game to be in the Library.
