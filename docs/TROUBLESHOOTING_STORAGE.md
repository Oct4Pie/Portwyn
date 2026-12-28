# Disk space problems

What to do when your Mac or Portwyn's disk runs out of space, or Portwyn
asks to check its disk. [Disk space](UPDATES_AND_STORAGE.md#disk-space)
explains how Portwyn's disk grows. For other problems, see
[Troubleshooting](TROUBLESHOOTING.md).

## "Your Mac is low on space"

Portwyn shows this once when your Mac has less than about 15 GB free, and the
toolbar shows a warning. Games keep running, but a large download or update
can fill your Mac.
Uninstall a game you don't play in Steam (the space goes back to your Mac
right away) or free up space on your Mac. The message closes by itself once
there's enough free space again, or choose **OK** to dismiss it.

## "Your Mac is almost out of space"

Below about 2 GB free, the toolbar shows this warning while Portwyn keeps
running. At about 1 GB, Portwyn pauses before your Mac's storage fills up,
without losing data. Free some space, then choose **Resume**; Portwyn also
resumes by itself once about 1.6 GB is free.

## Portwyn's disk is full

Steam may say there isn't enough disk space, or Portwyn says **Portwyn’s disk
is almost full**. Choose **Make Bigger…** in that message, or go to Settings →
General → **Disk size**. The new size applies after Portwyn restarts
(**Restart Now** in Settings). It can't be made smaller later.

To free space instead, uninstall games in Steam, or choose **Show Unused
Apps…** in the message to see
[Windows apps you removed or no longer use](LIBRARY.md#apps-you-add-yourself).

## Portwyn asks to check or recover the disk

Portwyn's disk needs checking after a forced stop, or if the desktop couldn't
finish writing to it during shutdown. **Check Disk** looks for problems without
changing the disk, **Full Backup** saves a complete copy of it first, and
**Recover** repairs it in place without a backup. A backup made before an
update is kept. The same tools are in the Portwyn menu → **Disk
Recovery…**. To
avoid this, quit with **Command–Q** so the desktop shuts down cleanly.

Some damage can't be repaired without risk to files. **Recover** then becomes
**Copy and Repair…**: Portwyn tells you how much space a copy of the whole disk
needs, and copies and repairs only after you agree. If the copy doesn't fit, the
disk isn't changed. If a game doesn't start afterwards,
check its files in Steam. The copy stays until you choose **Delete Copies…** in
Settings → General → **Recovery copies**.

If Portwyn itself closed unexpectedly or you force quit it, the desktop still
shuts down by itself. When you open Portwyn again meanwhile, it says
**Finishing the last shutdown…** and starts when that's done. It asks to check
the disk only if the shutdown didn't finish.

## Portwyn can't use its disk

"Portwyn can’t safely use its disk" can appear if the disk file was moved or
replaced with a link. If you moved it, quit Portwyn, put the file itself back
and open Portwyn again. If you didn't, or Portwyn says it couldn't check the
disk each time you open it, [report it](REPORTING_A_PROBLEM.md). Don't delete
the disk: your games and saves are on it.

**Portwyn’s disk is in use by another app.** Quit that app, such as a backup or
disk tool, then choose **Start**.

## Portwyn can't free up space

- **Portwyn’s disk is missing, so old copies were kept.** An old copy may be
  the only one with your games. Put the disk back if you moved it, or use
  **Disk Recovery…** in the Portwyn menu, before you clean up.
- **Portwyn can’t clean up storage until its disk problem is fixed.** Check the
  disk first; see
  [Portwyn asks to check or recover the disk](#portwyn-asks-to-check-or-recover-the-disk).

## macOS checks a program from a shared folder

This can happen when you open a program that the Portwyn desktop created in a
Mac folder. See [Shared folders](FILES_AND_CLIPBOARD.md#shared-folders).
