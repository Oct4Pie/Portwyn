# Files and clipboard

The desktop can use folders from your Mac and share its clipboard with
macOS. Both are set in Settings → Sharing. Check them before running
unfamiliar software.

## Shared folders

Shared folders let the desktop and its games use Mac folders directly; the
files stay on your Mac. In Settings → Sharing, choose **Add Folder…**.
Each folder appears in the desktop under `Mac/Shared/<name>` in your home
folder (also `/mnt/mac/Shared/<name>`). You can share up to 8 folders.

New folders start as **Read Only**, so games can't change the files. Set
**Access** to **Read and Write** only for a folder a game must write to, and
only share folders a game needs. In a **Read and Write** folder the desktop
can't create links that point outside the folder. When the Mac drive holding
the folder has less than 2 GB free, saving there fails with a "disk full"
error until you free space.

Portwyn adds the macOS quarantine mark to files the desktop creates in a
shared folder, so macOS may check a program from there before opening it.
The mark doesn't stop save files from being read or written.

Changes reach a running desktop within about a second. **Remove** ends
access at once, even to files that are already open; for about a second
the desktop can still read what it had just read from them. If a shared folder
isn't there when the desktop starts, for example on a drive that isn't
connected, the desktop starts without it, and a message at the top of the
window says which folder is missing. A folder that goes away while the
desktop runs is back once its drive is connected again.

## Clipboard

**Clipboard** shares copied text up to 64 KB and images up to 16 MB, as soon
as you copy. Choose **Off**, **Mac → Portwyn**, **Portwyn → Mac** or **Both
Directions**, the default. Copy again after changing it.
If pasting from your Mac is off, the first **Command–V** after you open
Portwyn shows "Pasting from your Mac is off." with **Turn On Clipboard**, which
adds **Mac → Portwyn**.

In the desktop, paste with **Command–V**; in Terminal, **Control–Shift–V**
works too. PNG images sent from your Mac lose their text, EXIF and embedded
colour profiles on the way. PNGs sent to your Mac are rebuilt from their pixels
without metadata, and damaged or oversized images are refused.

## Menu bar icons

**Menu bar icons** shows the icons that apps such as Steam and Heroic put in
their system tray in your Mac menu bar, with their menus. It's on by default;
turn it off in Settings → Sharing.
