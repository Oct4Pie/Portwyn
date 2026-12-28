<div align="center">

<img src="assets/branding/Portwyn.png" width="128" height="128" alt="">

# Portwyn

Play your Windows games from Steam on a Mac with Apple silicon. Free and open
source.

[Download Portwyn](../../releases) · [Getting started](docs/GETTING_STARTED.md) · [Compatibility](docs/COMPATIBILITY.md)

[![Status: alpha](https://img.shields.io/badge/status-alpha-7c5cff)](CHANGELOG.md)
[![CI](../../actions/workflows/ci.yml/badge.svg?branch=main)](../../actions/workflows/ci.yml)
[![macOS 26 or later](https://img.shields.io/badge/macOS-26%20or%20later-7c5cff)](docs/GETTING_STARTED.md)
[![Licence](https://img.shields.io/badge/licence-MIT%20or%20Apache--2.0-7c5cff)](LICENSE)
[![Discord](https://img.shields.io/badge/Discord-join-5865f2?logo=discord&logoColor=white)](https://discord.gg/sUexruxmfk)
[![Bluesky](https://img.shields.io/badge/Bluesky-follow-1185fe?logo=bluesky&logoColor=white)](https://bsky.app/profile/portwyn.app)

</div>

> **Pre-release.** Portwyn is experimental. Some games don't start, draw
> incorrectly or pause while preparing graphics. Online games with anti-cheat
> usually don't work. Don't use Portwyn for anything you can't afford to lose.

![Driftline Peaks Demo running in the Portwyn window on macOS](assets/screenshots/driftline-peaks.webp)

## What it does

- [Your Windows games](docs/PLAYING_GAMES.md): Portwyn sets up Steam in a
  small Linux desktop inside a Mac window. Sign in and play the Windows games
  you own. Epic, GOG and Amazon games can be installed through Heroic.
- [A Mac app](docs/WINDOW_AND_DESKTOP.md): play in a window or full screen,
  with Retina text, game controllers, shared folders and copy and paste.
- [Open source](docs/HOW_IT_WORKS.md): built on Proton, FEX and open graphics
  drivers. You don't need Windows, Rosetta or a separate virtual machine app.

| Games from other stores | Windows of their own |
| --- | --- |
| ![Beneath a Steel Sky from GOG, running in Portwyn](assets/screenshots/beneath-a-steel-sky.webp) | ![Freedoom in its own Mac window](assets/screenshots/pop-out.webp) |
| Beneath a Steel Sky, installed from GOG [with Heroic](docs/PLAYING_GAMES.md#epic-gog-and-amazon-games) | Freedoom, moved to the Mac desktop with [Pop Out](docs/DISPLAY.md#pop-out-and-always-on-mac) |

## Will it work on my Mac?

You'll need a Mac with Apple silicon (M1 or later), macOS 26 or later
and about 30 GB free, plus room for games. On an 8 GB Mac, start at
1280 × 720 with low texture quality. See [download sizes](docs/GETTING_STARTED.md#download-sizes)
and [first-time setup](docs/GETTING_STARTED.md#2-set-up).

Before downloading a big game, [check how far other players got](docs/COMPATIBILITY.md).
Some games stop at a [publisher's launcher](docs/TROUBLESHOOTING_GAMES.md#a-game-opens-another-launcher-and-stops)
or an [activation check](docs/TROUBLESHOOTING_GAMES.md#a-game-says-its-activated-on-too-many-pcs).
For co-op, check [online play](docs/TROUBLESHOOTING_GAMES.md#playing-online-with-friends)
and [anti-cheat](docs/TROUBLESHOOTING_GAMES.md#games-with-anti-cheat) first.

## Start playing

1. Download `Portwyn.dmg` from [Releases](../../releases) and drag **Portwyn**
   to **Applications**.
2. Open it. Setup downloads the Linux system and Steam for you.
3. Sign in to Steam, install a game and press Play.

[Getting started](docs/GETTING_STARTED.md) has the details, and
[Troubleshooting](docs/TROUBLESHOOTING.md) has fixes for common problems.

## How it works

Portwyn runs a small Linux system in its own virtual machine, written in Rust on
Apple's Hypervisor framework. Proton and FEX run the game there, and your Mac
draws it with Metal. [How it works](docs/HOW_IT_WORKS.md) covers each part.

## Community

| Where | What for |
| --- | --- |
| [Discord](https://discord.gg/sUexruxmfk) | Chat and quick help |
| [Discussions](../../discussions) | Questions, ideas and showing what you play |
| [Wiki](../../wiki) | Game notes and tips from players |
| [Issues](../../issues) | Bugs and game reports |
| [Bluesky](https://bsky.app/profile/portwyn.app) | News and progress |
| [portwyn.app](https://portwyn.app) | The full guide and the compatibility list |

## Contributing

Playing a game and [saying how it ran](docs/REPORTING_A_PROBLEM.md) helps as
much as code. To work on Portwyn, start with
[Building from source](docs/BUILDING.md) and [Contributing](CONTRIBUTING.md).

## Licence

Portwyn is free under [MIT or Apache-2.0](LICENSE). It builds on Proton, Wine,
FEX, Mesa, DXVK and many other projects; [Credits and licences](docs/CREDITS.md)
lists them. Portwyn isn't affiliated with Valve, Apple or any game's publisher.
