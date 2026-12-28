# Setup and update problems

What to do when Portwyn won't open, set up or update. For
other problems, see [Troubleshooting](TROUBLESHOOTING.md).

## Setup or a download stops

Portwyn says **Setup Couldn’t Finish**. Check your internet connection and
free space, then choose **Try Again**, or
**Resume** if you paused setup. Portwyn continues from the part it already
has, or starts a new download by itself if it can't. You don't need to remove
your games or start over. Keep Portwyn open while it checks the download, and
open **Details…** if the same problem returns.

## macOS won't open Portwyn

The first time, macOS asks whether you want to open an app downloaded from the
Internet. That's normal: choose **Open**.

If macOS says it can't check Portwyn for malicious software, open **System
Settings → Privacy & Security**, scroll down and choose **Open Anyway** next to
the message about Portwyn. Only do this for a copy downloaded from Portwyn's
official Releases page on GitHub. Never turn off macOS security protections to
run a copy from somewhere else.

If macOS says Portwyn is damaged, there is no **Open Anyway**. Move Portwyn
from Applications to the Trash, download `Portwyn.dmg` again from the Releases
page and install it again. If the new copy is also "damaged",
[report it](REPORTING_A_PROBLEM.md).

## "Portwyn Couldn’t Open"

Portwyn shows this when it stops before its window appears. If it says your
Mac's storage is full, free up some space and open Portwyn again. Otherwise
open Portwyn again; if that doesn't help, download it again and replace the
copy in Applications. Your games and saves stay. **Get Help** opens
[Troubleshooting](TROUBLESHOOTING.md) on Portwyn's website.

## "Portwyn is already starting."

Another copy of Portwyn is opening. Wait a moment, then try again. If it
doesn't go away, restart your Mac.

## "Portwyn is already open."

The open copy didn't answer. Click Portwyn's icon in the Dock. If it doesn't
respond, Control-click the icon and choose **Quit**, then open Portwyn again.

## "Portwyn can’t keep its data private in *‹folder›*."

Other people who use this Mac could read Portwyn's files there. In Finder,
select the folder, choose File → Get Info, and under Sharing & Permissions
remove everyone except yourself and the entries macOS won't let you remove. Then open Portwyn again.

## Portwyn says it reset your settings

**Your Settings Couldn’t Be Read** means the settings file was damaged, so
Portwyn uses the default settings. **Your Graphics Settings Were Reset** means
you had chosen graphics that this version of Portwyn doesn't have, for example
after going back to an older version; only the graphics settings change. Your
games and saves aren't affected. **Show File** shows the old settings file.

## Nothing inside Portwyn can reach the internet

Check that Settings → General → **Internet access** is on; it applies the next
time Portwyn starts.

A firewall app such as Little Snitch or LuLu may ask whether **portwyn-vmm**
can connect to the internet. **portwyn-vmm** is the part of Portwyn that runs
the desktop, Steam and your games, so everything they download goes through it;
with **Experimental** desktop graphics, the same part is called
**portwyn-vmm-cgl**. Choose **Allow**. If Steam can't sign in and pages don't
load in the browser, the firewall app may be waiting for an answer or may have
blocked it earlier: allow both names in the firewall app's rules, then quit
Portwyn and open it again.

## Portwyn can't check for updates

"Couldn’t Check for Updates" appears after you check yourself; a failed check
at startup stays silent. Check your internet connection, then choose
**Portwyn → Check for Updates…** again in a few minutes.

## An update doesn't install

**Couldn’t Install the Update** means the download didn't finish or couldn't
be verified as a signed, notarized Portwyn release. Choose **OK** and try
**Check for Updates…** again later. If Portwyn offered the update at startup,
bring Portwyn to the front when you're done playing to see the result.

**Install the Update** means Portwyn can't replace itself where it is;
[Updating Portwyn](UPDATES_AND_STORAGE.md#updating-portwyn) says what to do.

## "Portwyn’s update didn’t finish."

Choose **Start** to try again. If it still can't finish,
[report it](REPORTING_A_PROBLEM.md). If the message says the update's saved
files are damaged, trying again won't help: report it straight away. In both
cases, don't delete Portwyn's disk; your games and saves are on it.

## An update takes a long time

If Portwyn's disk is large, an update can take several minutes. Don't quit
Portwyn meanwhile; your files and games stay in place. See
[Updating Portwyn](UPDATES_AND_STORAGE.md#updating-portwyn).

## Portwyn reports a checksum error

Portwyn checks its Linux system each time it starts, and before it sets up or
updates Portwyn's disk. If a file is damaged, Portwyn installs that system
again, which can mean another download. If the Portwyn window still reports a
checksum error, [report it](REPORTING_A_PROBLEM.md) with the message. Don't
remove Portwyn's disk: your games and saves are still there once it's fixed.

## "Portwyn Couldn’t Remove All of Its Data"

The message lists what's still on your Mac. Quit apps that use those files,
then choose **Portwyn → Remove Portwyn Data…** again.

## "Portwyn Couldn’t Start" inside the desktop

The desktop didn't finish starting. Quit Portwyn and open it again. If it keeps
happening, [report it](REPORTING_A_PROBLEM.md) with Portwyn's logs.
