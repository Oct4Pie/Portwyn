# Updates and storage

How Portwyn updates itself, how much space it uses, where it keeps your data
and how to remove it.

## Updating Portwyn

**Check at startup** (Settings → General) is on for new installs. Portwyn
checks for a new version each time it opens. After setup, Portwyn waits
until you’re back in Portwyn, outside a game and done with other alerts,
before showing what’s new and the download size. To check yourself, choose
**Portwyn → Check for Updates…**, or
**Check for Updates…** in Settings → General.

Choose **Install Update**. Portwyn downloads the update and checks that it
comes from the same developer as your copy and that Apple has checked it. When
it's ready, Portwyn shows **Portwyn *‹version›* Is Ready to Install** (or
**Couldn’t Install the Update**). If you accepted a startup offer and started a
game or switched apps, these messages and any instructions for installing by
hand wait for you to return. Save your game, then choose **Install and
Relaunch**. Portwyn closes your games, replaces itself and opens again. It
keeps the old app until the new version opens. With **Install and Relaunch**,
if the new app isn't running after two minutes, Portwyn tries to put the old
one back. This does not roll back your games, saves or desktop, and it won't
undo a later problem inside a game. **Later** installs the update the next
time you quit normally without opening or monitoring the new app. If Portwyn
closes before that, it offers the
finished update again the next time it opens. Nothing is installed without your
approval. If your Mac doesn't have room for the update, Portwyn says how much
it needs.

If Portwyn can't replace itself, for example when it runs from the disk image
or was opened without being moved to Applications, it shows **Install the
Update** instead. Choose
**Open Disk Image**, quit Portwyn, then drag Portwyn to Applications,
replacing the old one.

**Update channel** controls which newer versions Portwyn offers:

| Setting | Releases offered |
| --- | --- |
| **Stable** | Stable only |
| **Beta** | Beta and Stable |
| **Alpha** | Alpha, Beta and Stable |

New installs follow the channel they came from. Existing installs keep their
previous update behavior until you choose a channel. You can change it even
while running a prerelease. For example, on Alpha 1, choose **Stable** to skip
future alphas and betas and wait for a newer stable release. Portwyn never
downgrades. A downloaded or scheduled update that no longer fits your choice
won't install when you quit.

Switching channels does not create a second installation, desktop or profile.
Games, saves, Steam and Heroic sign-ins, settings, history and both sharing
choices stay with the same macOS user. Runtime packages and prepared shaders
are reused only when compatible. Changing channel does not opt you into
[sharing summaries or shaders](PRIVACY.md).

When a new version brings new supporting software, Portwyn shows "Updating
Portwyn…" and updates Portwyn's disk in place. Your home folder, Steam,
installed games and saves stay. A large disk can take several minutes; don't
quit meanwhile. If an update is interrupted, Portwyn finishes or repairs it the
next time it opens, or when you choose **Start**. If its supporting software is
damaged, Portwyn installs it again. Keep your own backup of saves that Steam
doesn't sync.

**Keep a backup before updates** (Settings → General, off by default) keeps
one space-saving copy of Portwyn's disk from before the update, and removes it
once the updated disk has started and shut down cleanly. After an update that
replaces more of Portwyn's Linux system than before, it keeps the copy until
the next update. **Delete Backup** removes it sooner. Portwyn can't
restore it for you yet.

## Disk space

Your games, Steam and the desktop live on Portwyn's disk, a file on your
Mac that uses only as much space as it holds.

- When it's new, Portwyn's disk can grow to 137 GB, or three quarters of your
  Mac's drive if that's less. On a Mac with little free space it starts
  smaller: the free space less 20 GB, but normally at least 34 GB. This is
  space *inside* the virtual disk, not space reserved on your Mac. Steam can
  show more free space than the Mac currently has; check the Mac’s available
  space before a large download.
- To make room for more games, type a larger **Disk size** in Settings →
  General, in GB or TB; it applies the next time Portwyn starts. The size can
  be more than your Mac has free, up to the size of your Mac's drive (at most
  about 4.4 TB). Growing needs 1 GB
  free; without it, Portwyn starts with the current size, and a message at the
  top of the window says why. The disk can't be made smaller.
- When the disk is 90% full, Portwyn says **Portwyn’s disk is almost
  full**; **Make Bigger…** opens the setting and **Show Unused Apps…** shows
  Windows apps whose files you can delete.
- Space the desktop frees, for example when you uninstall a game in Steam,
  goes back to your Mac right away.
- Prepared graphics use up to 8.6 GB on your Mac for all games together, and
  up to an eighth of Portwyn's disk (2 to 17 GB) inside it. Portwyn removes
  those of the games you haven't played for longest; they're prepared again
  when you play.
- If Portwyn copied its disk while checking or repairing it, **Recovery
  copies** in Settings → General shows **Delete Copies…**.
- Time Machine backs up Portwyn's disk as one file. It changes each time you
  use Portwyn, so backups can grow quickly. You can exclude
  `~/Library/Application Support/Portwyn` in Time Machine's options, but then
  saves that Steam doesn't sync aren't backed up.

Portwyn also watches your Mac's free space, warns when it runs low and pauses
before it runs out;
[Disk space problems](TROUBLESHOOTING_STORAGE.md#your-mac-is-low-on-space)
says when and what to do.

If Portwyn asks **Free up space from older Portwyn versions?** at startup,
choose **Delete** to clean up or **Not Now**. You can still choose **Free Up
Space…** in Settings → General later.

## Where Portwyn keeps its data

Everything is in `~/Library/Application Support/Portwyn`. To open it, choose
**Portwyn → Show Portwyn Data in Finder**. Downloads of Portwyn's Linux system
are in `~/Library/Caches/Portwyn`.

| Folder or file | What it holds |
| --- | --- |
| `preferences.toml` | Your Settings. If Portwyn can't read this file, it uses the default settings, tells you, and keeps the old file as `preferences.damaged-….toml` |
| `games/` | Settings for each game |
| `runtime/` | Portwyn's supporting software |
| `machines/default/` | Portwyn's disk, the optional update backup, and the folders below |
| `machines/default/game-logs/` | Game logs, Heroic's log, logs from **Run with Diagnostics**, and crash memory copies from **Detailed app logs**, which can contain account details |
| `machines/default/shader-caches/`, `machines/default/prepared-shaders/` | Prepared graphics for your games |
| `machines/default/dependency-downloads/` | Windows components downloaded for your games |
| `app-updates/` | Downloaded Portwyn updates |
| `Sessions/` | Past sessions shown in History |
| `library-favorites.json` | Your Library favorites |
| `cache/` | Cover art and icons shown in the Library |
| `recovery/` | Files Portwyn kept while checking or recovering Portwyn's disk |
| `TelemetryPending/`, `CommunityPending/` | Anonymous summaries, problem notes and ratings waiting to be sent; removed after 7 days or when you stop sharing |
| `telemetry-consent.json` | Your sharing choice |
| `Logs/`, `Incidents/`, `app-health/` | Portwyn's own logs and problem records |

## Uninstalling Portwyn

To uninstall Portwyn, remove its data first: moving Portwyn to the Trash
alone doesn't free the space its games use.

1. Copy anything you want to keep, such as saves that Steam doesn't sync, to
   a [shared folder](FILES_AND_CLIPBOARD.md#shared-folders).
2. Choose **Portwyn → Remove Portwyn Data…**. It lists **Games and saves**,
   **Portwyn’s Linux system**, **Caches**, **Logs** and **Settings and play
   history**, with the space each uses. Select all of them, choose
   **Remove…**, then **Remove and Quit**. Portwyn quits, then deletes them. If
   it doesn't quit, nothing is deleted. If Portwyn says it's still finishing
   its last shutdown, wait a minute and try again. If something couldn't be deleted,
   Portwyn lists it the next time it opens.
3. Move **Portwyn** from Applications to the Trash.

Removing settings does not delete unrelated files you placed in the Portwyn
data folder. Even if you select every category, the folder itself, the small
file Portwyn uses to keep two copies from running, and unrecognized top-level
files or folders stay. **Games and saves** still removes the game disks and
recovery copies you selected. Keep your own backups outside those folders.

To free space without uninstalling, remove only some parts. **Caches** comes
back as you play, and **Portwyn’s Linux system** downloads again the next time
you open Portwyn. Removing **Games and saves** deletes your installed games and
any saves that haven't synced to the cloud.

**Logs** removes Portwyn’s logs, game logs and crash reports, including
copies of game memory saved after a crash. It keeps your games and saves.
