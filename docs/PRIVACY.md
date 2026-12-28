# Privacy and sharing

Portwyn asks two questions before it first starts the desktop: **Help improve
Portwyn?** and **Share shaders?**. Neither is needed to play, and you can
change both later in Settings. Updates, recommended settings and prepared
shaders still download if you choose **Don’t Share**.

## Sharing anonymous summaries

**Help improve Portwyn?** says: "Share anonymous summaries of how games run,
so we know which ones need work. You can change this anytime in Settings →
General."
Click **Share** or **Don’t Share**; Escape chooses **Don’t Share**. Change
the answer in Settings → General → **Share anonymous summaries**, where
**What Portwyn shares** → **Show Details…** describes what's shared.

With sharing on, each game session's summary is sent after the game ends.
When something goes wrong (a game crashes, hangs, runs out of memory or
doesn't start, its graphics stop working or aren't supported, or Portwyn or
its Linux system quits unexpectedly), Portwyn also sends a short problem
note right away: the kind of problem, the game, any Windows error code, the
graphics it used, the Portwyn and Linux system versions, how long the game
had run, your Mac's chip, memory size and macOS major version, and a random
ID so it's counted once. This ID is independent of the session summary ID.
Notes never include logs or text. Offline, they wait up to 7 days.

A summary carries:

- the game's store and its ID there (a Steam App ID, or an Epic, GOG or Amazon
  game ID), how long it ran, and whether it started, crashed, hung or failed
  in another way, with any Windows error code;
- your Mac's chip, memory size and macOS major version, its model (such as
  `Mac17,7`) and its CPU and GPU core counts;
- coarse display and power conditions: display size and refresh rate, full
  screen or window, battery or plugged in, Low Power Mode and heat;
- the graphics settings, the graphics that actually ran, frame timing, the
  time to the first frame, how many frames were drawn and shown, which
  upscaling and frame generation methods ran, the share of generated
  frames and how often Portwyn went back to showing only real frames;
- the shader settings, how many shaders were prepared and how, shader cache
  hits, and how often and how long the game waited for shaders;
- CPU, GPU and memory use by Portwyn and the game, power estimates, memory
  pressure and running out of memory;
- the CPU cores and memory given to Portwyn, the frame rate limit, whether
  games slow down while hidden, whether the chip's speed-up for Windows game
  code is on, and how often settings changed;
- the Portwyn and Linux system versions, how long the desktop took to start,
  any Portwyn or Linux system failures, whether the game had to be forced to
  quit, whether it used other graphics than you chose, and a random ID so no
  summary counts twice.

Memory size is rounded. Measurements Portwyn couldn't take stay empty.

If you rate a session, the rating is sent with that summary's random ID.

Setup events carry the step, elapsed time, any failure kind and whether you
were signed in at the Steam sign-in step, with a random install ID that
changes monthly. Summaries and setup events carry no account details, serial
numbers, file names or logs. A program no store knows, such as one you added
yourself, is never named: its summaries stay on your Mac, and its problem
notes leave the game out.

## What the service keeps

To limit misuse, the service turns your internet address into a pseudonymous
sender code that changes every day, and discards the address. For problem
reports and shader uploads it also makes codes in the same way from the parts
of the address that your home and your wider network share. Codes are deleted
the next day, except those stored with a
[shader upload](#sharing-shaders).

Each summary is kept with the time it arrived, in one file with the others
your Mac sent at once, up to 32. Its measurements are also kept in a database
with the day only. Neither has a sender code.

Public results on [Compatibility](COMPATIBILITY.md) appear only above a
minimum number of sessions and daily senders;
[What a result means](COMPATIBILITY.md#what-a-result-means) has the rules.
Recommendations apply the same minimum to each group of settings;
compatibility ratings apply it to all of a game's ratings together, so a
single vote can show in a rating category. Game requests are counted once a
day per sender code. From the first request, the service's API publishes the
totals for the 100 most-requested games of the last 90 days.

## Can I delete my data?

Summaries and problem notes carry no account or name, and the sender code
changes every day, so the service can't find yours to delete. Instead it
deletes them on a schedule:

- summaries as they were sent, and their random IDs, after 90 days; setup IDs
  after 30 days; problem note IDs after 14 days;
- each summary's measurements, kept without the sender code, after a year. A
  rating can be changed for 7 days; it stays with that summary's measurements;
- daily totals, with the game IDs they count, after two years;
- sent problem reports, logs included, after 30 days.

Cloudflare stores this data for Portwyn. It can restore deleted database
entries for up to 30 more days.

Turning sharing off deletes what's still waiting to be sent from your Mac.
To delete everything Portwyn keeps on your Mac, use **Remove Portwyn Data…**;
see [Uninstalling Portwyn](UPDATES_AND_STORAGE.md#uninstalling-portwyn).

## Downloads that don't depend on sharing

Even with **Don’t Share**, Portwyn downloads one document of recommended
settings for all games, at most once a day. That request sends no game choice
or player details; the service sees your internet address to limit requests
but doesn't keep it. Portwyn also fetches community compatibility totals and,
when **Download prepared shaders** is on, a signed package index and shader
packages for your games; shader downloads tell the service which package you
ask for. If a download fails, Portwyn keeps its last copy.

## Who else sees your internet address

- Cloudflare, which runs Portwyn's service.
- GitHub, when Portwyn checks for updates, and when it downloads an
  update, its Linux system or Heroic. Turn off the check in Settings →
  General → **Check at startup**.
- Valve's Steam servers, for game covers in the Library and for a connection
  check every five minutes while the desktop is on.
- The publishers of Windows components you install, such as Microsoft.

Steam, Heroic, games and other programs on the desktop connect to their own
servers, as they would on a PC. Their own privacy policies apply.

## Sharing shaders

**Share shaders?** turns on **Share shaders** in Settings → General, which
uploads shader recordings from Steam games so a curator can build
[prepared shaders](SETTINGS.md#prepared-shaders) for other players, who then
stutter less. A Steam game's **App Settings…** can turn it on or off for that
game. A recording includes the game's program name, enabled graphics features, and
game build and graphics versions. Portwyn checks for common signs of personal
information before sending, but the check can miss some. The curator rebuilds
and checks the shaders from private uploads. Each upload is stored with that
day's sender and network codes, and the service deletes them after 30 days. The
curator removes local copies and their codes on the first import or
curation run after they reach 30 days. Prepared packages contain no
codes. Choosing **Off** in Settings stops all shader sharing and clears prior
per-game opt-ins. You can opt a particular game back in from its Library page;
Settings then says **Selected games only**. Queued contributions from a previous
consent period aren't uploaded, even if you turn sharing back on. Local shader
caches still work. Changing release channel does not grant consent.

## Problem reports

**Report a Problem…** sends a report only when you choose **Send Report**, and
it doesn't need summary sharing. The report leaves out the session ID,
start time, program file name and file hash from the session record.
A report about no session includes the last part of Steam's start log, if
there is one. It can name games Steam opened. As in other logs,
Portwyn removes common personal details, but the check can miss some.
Check the attached logs and any screenshot for personal details before
sending. Sent reports, logs included, are read only
by the developers; [Can I delete my data?](#can-i-delete-my-data) says when
they're deleted. See [Reporting a problem](REPORTING_A_PROBLEM.md).

## This website

portwyn.app uses Cloudflare Web Analytics to count visits. A small Cloudflare
script on each page reports the page, the site that linked to it, how fast it
loaded, and your country, browser, operating system and device type.
Cloudflare processes this data for Portwyn and sets no cookies. When a page
fails to load, your browser can also send Cloudflare a short network error
report. The site keeps your light or dark theme choice in your browser. The
Compatibility pages also load game results from Portwyn's service; those
requests carry no cookies or identity. The "Game not listed?" form sends the
Steam game you name to the same service, which turns your internet address
into a daily sender code as above. Game covers load
from this site or Portwyn's service. The service can fetch a missing cover
from Steam without forwarding your browser's request headers.

## On your Mac

Most of the code that draws games on your Mac runs in a macOS sandbox;
[Security](../SECURITY.md) says which parts. The desktop still sees the
folders you share with it and, while **Clipboard** is on, what you copy on
your Mac; see [Files and clipboard](FILES_AND_CLIPBOARD.md).

Portwyn keeps a short local summary when a game or desktop app crashes.
If you choose **Play with Diagnostics** for one launch or turn on
Settings → Advanced → **Detailed app logs** for all apps, Portwyn can also
save a copy of the crashed app's memory. These copies can contain account
data. They stay on your Mac when you send a problem report.
