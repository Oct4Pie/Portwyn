# Steam and Heroic problems

What to do when Steam won't open or misbehaves, and fixes for Heroic, which
Portwyn uses for Epic, GOG and Amazon games. For other problems, see
[Troubleshooting](TROUBLESHOOTING.md).

## Steam doesn't open

The first time, Steam needs an internet connection to download its client;
see [Steam games](PLAYING_GAMES.md#steam-games). If you turned off **Start
Steam automatically**, click **Steam** in the dock. If Steam stays open
without a window, right-click it in the dock, choose **Quit Steam**, then open
it again.

## "Steam Didn’t Respond"

Portwyn asked Steam to open a game, and Steam didn't take the request within
five minutes. Check that Steam is open and you're signed in, let any Steam
update finish, then choose **Play** again.

## "Steam Couldn’t Start" or "Steam Couldn’t Quit"

If Steam couldn't start, check your internet connection, since Steam may not
have finished downloading its client, then click **Steam** in the dock again.
If it couldn't quit, close your game, wait for Steam to finish syncing, then
choose **Quit Steam** again. If it keeps happening,
[report it](REPORTING_A_PROBLEM.md).

## "Steam didn’t confirm that the app started."

Your game may already be starting. Look at Steam on the desktop first: it may
be updating the game or asking you something. Choose **Play** again only if
nothing is happening there.

## Steam's window is black

Steam draws its window with the graphics card. If the window stays black, open
**Settings** inside the desktop (in **Apps**, or **Settings…** in Quick
Settings), choose **Displays**, turn off **Draw Steam with the graphics
card**, then quit and open Steam again. Steam then draws on the processor: it
feels slower, and games aren't affected.

## The buttons in a Steam dialog are off the desktop

If a Steam install or settings dialog is partly outside the desktop, make
Portwyn’s window larger or enter macOS full screen using the green window
button. With **Match Window Size**, the Linux desktop gets more room to fit the
dialog. After dismissing it you can return to your previous window size.
Changing a game's graphics driver isn't needed for this workaround.

## Steam keeps running after I close its window

That's normal: Steam keeps running in the background, and its own **Exit**
can leave it open too. Save and close your game, let Steam finish syncing,
then right-click Steam in the dock and choose **Quit Steam**.

## Steam lists Proton versions that don't work

Only Valve's Proton versions marked `(ARM64)` work in Portwyn; the others
need software that Portwyn doesn't include. If a game uses one, Portwyn shows
"Choose Another Proton Version". Choose **Portwyn Proton 11** or a version
marked `(ARM64)` for the game, as described in
[Portwyn Proton](PLAYING_GAMES.md#portwyn-proton).

## Steam's "Processing Vulkan shaders" is extremely slow or stuck at 0%

Let processing finish when you can. **Skip** starts the game sooner but moves
the work into play, which can cause long pauses in new areas. Steam decides
what it downloads, and some games have nothing to download at all. Large
downloads containing millions of items can take hours.

Some games turn these downloads off; see
[Known problems with specific games](TROUBLESHOOTING_GAMES.md#known-problems-with-specific-games).

## Steam uses CPU while the Library is idle

The full Steam Library can keep redrawing even when it looks still. If you're
on battery and just want the game list, choose **View → Small Mode** in Steam;
**View → Large Mode** brings back the full Library and Store. Steam can stop
redrawing while its window is minimized or fully covered, so a Store trailer
can pause until you uncover it.

## Steam downloads use a lot of processor time

Downloading games costs noticeable processor time. Let large downloads finish
before playing.

## "Heroic needs an internet connection the first time."

Portwyn downloads Heroic the first time you click **Heroic** in the dock, and
shows "Getting Heroic ready…" until it opens. Check that your Mac is online,
then click **Heroic** again; an interrupted download continues where it
stopped. "Heroic couldn’t be downloaded. Try again later." means the download
failed for another reason, such as too little free space on your Mac.

## "Couldn’t Start Heroic"

Click **Heroic** in the dock again. If it still doesn't open, restart Portwyn
and try once more, then [report it](REPORTING_A_PROBLEM.md).

## Signing in to Epic, GOG or Amazon fails

- If the sign-in page stays blank, check that the desktop browser can open web
  pages. If it can't, see
  [Nothing inside Portwyn can reach the internet](TROUBLESHOOTING_SETUP.md#nothing-inside-portwyn-can-reach-the-internet).
- If the sign-in window closes but Heroic still shows you signed out, close
  Heroic from the dock, open it again and sign in once more.
- With two-step sign-in, the store's own page asks for the code.

## A Heroic game doesn't start

1. In Heroic, open the game's settings and check that its Wine version is
   **Portwyn Proton**; see
   [Epic, GOG and Amazon games](PLAYING_GAMES.md#epic-gog-and-amazon-games),
   which also lists games that aren't expected to work.
2. Then try the steps for any game: its **App Settings…** in Portwyn's
   Library, and [Game problems](TROUBLESHOOTING_GAMES.md).

If a video in the GOG edition of CAYNE stays black, remove any Windows
version you set for `cayne.exe` in Wine, and leave the game on Direct3D 11.

If the Portwyn desktop shows **Couldn’t Start Game**, open the game's
**History…** in Portwyn's Library to see the attempt, then choose **Try
Again…** → **Play with Diagnostics**. Heroic's output is in `launcher/heroic.log`
in Portwyn's [game logs](REPORTING_A_PROBLEM.md#collect-detailed-logs).

## Play in Library says "Start the desktop to play this app."

Games run inside Portwyn's desktop, which isn't running. Choose **Start** in
the toolbar, wait for the desktop to open, then choose **Play** again.

## Play in Library says "Open Heroic in Portwyn once to get it ready, then choose Play."

Heroic isn't downloaded yet, for example after **Remove** in Settings. Click
**Heroic** in the dock, wait for it to open, then choose **Play** again.
