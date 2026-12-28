# Compatibility

How games run in Portwyn on different Macs. Results come from anonymous
session summaries that players choose to share and from Portwyn's own test
Macs. Portwyn is a pre-release, and only a few games have been tried.

<!-- compatibility:data -->

<!-- hand-checked:start -->
## Checked by hand

These games were checked by hand on Portwyn pre-release builds. A check
says how far the game got; nothing was measured. When player or test-Mac
results arrive for a game, they replace its row.

| Game | Steam app ID | How far it got | Checked |
| --- | --- | --- | --- |
| Team Fortress 2 | 440 | Practice match played; official servers refuse it | 2026-10-27 |
| Dota 2 | 570 | Match played | 2026-10-29 |
| Driftline Peaks Demo | 3978180 | Time Trial race played | 2026-12-20 |
| Path of Exile | 238960 | Main menu with DirectX 11; sign-in and play not checked | 2026-11-03 |
| Warframe | 230410 | Sign-in screen; play not checked | 2026-10-29 |
| Grand Theft Auto IV | 12210 | Asks you to choose between local and cloud saves; play not checked | 2026-10-29 |
| Teeworlds | 380840 | Main menu of the Windows version; play not checked | 2026-11-03 |
<!-- hand-checked:end -->

A game update can change a result. The table lists Steam games only. In
Heroic, testers have played Warframe's tutorial from Epic, and CAYNE and
Beneath a Steel Sky from GOG;
[Epic, GOG and Amazon games](PLAYING_GAMES.md#epic-gog-and-amazon-games)
explains how to install games from those stores.

## What a result means

Player results cover the last 90 days. A game appears once it has at least
five sessions from three daily senders, and each Mac, Portwyn version or
other group needs the same minimums before it is shown; smaller groups still
count toward the game's overall figures. Daily senders aren't a count of people:
one player sending on three days counts three times.

- **Runs**: at least 80% of sessions worked, at most 10% of ratings say
  **Doesn’t run** and under 30% say **Has issues**.
- **Runs with issues**: at least 40% worked and under half the ratings say
  **Doesn’t run**, but short of Runs.
- **Fails**: under 40% worked, or at least half the ratings say
  **Doesn’t run**.
- **Blocked by anti-cheat**: AreWeAntiCheatYet lists the game's anti-cheat as
  denied or broken. This comes before the numbers.
- **Tested by Portwyn**: player results don't reach the minimums yet, but
  Portwyn's own test Macs have played the game. Their results use sessions on
  the newest Linux system version the test Macs ran plus any from the last
  60 days, follow the same rules as player results, need no minimum and never
  count toward player results.
- **Checked by hand**: a tester played the game on a Portwyn pre-release
  build and noted how far it got; nothing was measured. Player or test-Mac
  results replace it.
- **Not enough reports**: no player results reach the minimums and no test
  Mac has played it yet. The Library shows these games as **Not tested**.

A game page says **Uses anti-cheat that may not work on Portwyn** when
AreWeAntiCheatYet lists the game's anti-cheat without marking it denied or
broken. The game might still not start, or might get you kicked online.

A session worked when the game ended normally after at least two minutes of
play, with no other problem. A session in which Portwyn's Linux system failed
counts as not working. Sessions cut short because Portwyn quit or the
desktop shut down don't count either way.
Ratings are the **Works well**, **Playable**, **Has issues** and
**Doesn’t run** choices players make in Portwyn; they count once a game has
at least five rated sessions from three daily senders.

**Typical fps** is the middle band of the sessions' median frame rates, and
**1% low** the middle band of their slowest 1% of frames, in bands of under
20, 20–30, 30–45, 45–60, 60–90 and 90+ fps. Both use frames the game draws.
**Hitches per 10 min** counts frames longer than twice the median frame
time and longer than 50 ms.

Portwyn estimates when play starts from a steady run of frames. It leaves
out startup waits and long pauses that coincide with the game preparing
many new graphics pipelines. Other stalls count. Games rarely tell Portwyn
when a level starts, so animated menus and some loading screens can still
affect the numbers.

**Macs** lists chip families and memory classes; for player results, only
those with enough sessions. For player results, **Last tested** shows the
shortest recent period (the last 7, 30 or 90 days) with enough sessions of
its own, and below it the newest Portwyn version with enough sessions.

- Player results combine the Portwyn versions and settings players used.
  A game's page shows results by version and the settings that worked
  when enough sessions used them.
- **Upscaling and frame generation** shows up to five of the most used
  combinations with enough reports on the same chip. Limits that
  depend on the display are grouped by the desktop refresh rate when available. **Game fps** counts
  frames the game drew. **Displayed fps** includes generated frames.
  Portwyn compares the two rates while the game is in front.
  More displayed frames can make motion smoother without making controls
  respond faster.
- Reaching a menu or sign-in screen shows that the game starts, and says
  nothing yet about a whole play session.
- A demo or benchmark result applies to that download only.
- Nothing here promises performance on your Mac.

Portwyn can recommend startup settings for a game in its **App Settings…**
(select the game in the Library and choose **App Settings…**). The
shipped list currently covers Windows Teeworlds, Warframe, Path of Exile and
GTA IV. These games reach their first screen and exit cleanly, but longer
play and frame rates haven't been checked, so their recommendation says
"Checked by hand. Has some issues." and makes no frame-rate claim. Path of Exile's
native Vulkan mode has no recommendation. See
[Per-game settings](APP_SETTINGS.md#recommendations) for how recommendations and
your own choices interact.

## Games that are unlikely to work

- **Online games with anti-cheat** usually don't work; see
  [Games with anti-cheat](TROUBLESHOOTING_GAMES.md#games-with-anti-cheat).
- **Games that need graphics features your Mac lacks**, such as Direct3D 12
  feature level 12.2 (ray tracing, mesh shaders).
- **Java games** are currently too slow to play.
- **Games with older copy protection** can stop before play. BioShock Demo
  can show SecuROM error 8016 or close during startup. See
  [SecuROM Couldn’t Start the Game](TROUBLESHOOTING_GAMES.md#securom-couldnt-start-the-game).
- **Epic, GOG and Amazon games that need their store's own launcher** running
  beside them. Heroic starts games without Epic's or GOG's launcher.

Some games have known problems with a workaround; see
[Known problems with specific games](TROUBLESHOOTING_GAMES.md#known-problems-with-specific-games).

## Tell us how a game runs

Results come from players who share anonymous summaries and rate their
sessions; [Privacy and sharing](PRIVACY.md#sharing-anonymous-summaries) says
how to turn sharing on and what is sent. If a game goes wrong,
[report it](REPORTING_A_PROBLEM.md).
