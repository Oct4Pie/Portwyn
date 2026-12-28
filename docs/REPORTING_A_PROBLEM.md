# Reporting a problem

A good report helps fix a problem for everyone. Look at the session in
History, collect logs if you can, then send a report from Portwyn. For quick
questions, [Getting help](GETTING_HELP.md) lists where to ask.

## Look at the session in History

Choose **View → History…**, or select a game in the Library and choose **…** →
**History…**. A session that didn't end normally offers **Try Again…** →
**Play with Diagnostics**, which collects extra information for one launch;
see [History](LIBRARY.md#history).

## Collect detailed logs

Portwyn keeps game logs short by default, because detailed logs can slow a
game down. To collect detailed logs, run just that game with diagnostics while
you make the problem happen. The easiest way is **Play with Diagnostics** in
[History](#look-at-the-session-in-history). You can also choose it yourself, then
switch back:

- Steam games: choose **Portwyn Proton 11 (Diagnostics)** as the game's
  compatibility tool, as described in
  [Portwyn Proton](PLAYING_GAMES.md#portwyn-proton). Play until the problem
  happens, then choose **Portwyn Proton 11** again.
- `.exe` and `.msi` files: right-click the program and choose **Open With** →
  **Run with Diagnostics**. A double-click still runs it normally.
- Steam game icons on the desktop start the game through Steam, so they use
  the tool chosen in Steam.

Only that game is affected, and it uses its usual graphics settings. If
neither Diagnostics entry is there after an update, quit and reopen Steam
once. As a last resort, turn on Settings → Advanced → **Detailed app logs**
for every app and choose **Restart Now**. Turn it off the same way when you're done; otherwise
Portwyn turns it off at the first start after 24 hours.

The logs are saved on your Mac in:

```text
~/Library/Application Support/Portwyn/machines/default/game-logs/
```

In Finder, choose **Go → Go to Folder…** and paste that path.
[Where Portwyn keeps its data](UPDATES_AND_STORAGE.md#where-portwyn-keeps-its-data)
says what each folder holds, including Portwyn's own logs.

> **Warning.** Check logs before you share them. They can contain your Mac
> user name, folder names and Steam account or player names. Remove anything
> you don't want to share.

## Make a report

When a game crashes, stops responding or runs out of memory, its graphics
stop working, Portwyn's graphics or Linux system stops unexpectedly, or
Portwyn quit unexpectedly last time, Portwyn shows a short notice with
**Report a Problem…**. If you share anonymous summaries, a short problem
note has already been sent, or waits until you're online; a report adds your
description and logs.

Choose **Help → Report a Problem…**, or select a game in the Library and choose
**…** → **Report a Problem…**. If you have played, choose the session to report
from the list, which shows each session's program, date and result, then
choose **Continue**. If Steam didn't start, choose **No Session**: that report
includes the end of Steam's start log. Add a description and, if useful, an image with
**Include a Screenshot** (Portwyn doesn't take one for you), then choose
**Preview Report**. Portwyn removes common personal details from the text and
shows **Review Your Report**, with the names of the attached files. Graphics
logs include only entries from the selected session's time. Other logs can
contain activity from other games. Check the report and any screenshot for
personal information; **Details…** shows exactly what's sent.

Choose **Send Report** to send it to the Portwyn developers. Portwyn shows a
report ID, such as `7KQ3M-X9TWD`; quote it if you open an issue about the
problem. Sending a report doesn't need summary sharing;
[Problem reports](PRIVACY.md#problem-reports) says who reads it, and
[Can I delete my data?](PRIVACY.md#can-i-delete-my-data) how long it's kept.

If Portwyn says **Couldn’t Send Report**, check your internet connection and
choose **Send Report** again.

To keep a copy instead, or without an internet connection, choose **Save
Report…**. A saved report hasn't been sent, so the developers don't know its
report ID; it stays on your Mac until you share it yourself.

## Open an issue

For a bug, open an issue on GitHub as well; [Getting help](GETTING_HELP.md)
has the link. Choose **New issue**, then **Bug report** or **Game report**,
one issue per problem. A report sent from Portwyn already includes your
Portwyn version, Mac model, chip, macOS version, memory and the game, if you
chose one. In an issue,
include:

1. Your Portwyn version, from **Portwyn → About Portwyn**.
2. Your Mac model, chip, memory and macOS version.
3. The game, its store (such as Steam or Epic) and how you started it.
4. The game's graphics setting, and any Settings or launch options you
   changed.
5. What you expected, what happened, and how far the game got.
6. The diagnostics logs (zipped), the report ID of a sent report or the
   saved report file, and a screenshot if something looked wrong.

For security problems, follow [Security](../SECURITY.md) instead.
