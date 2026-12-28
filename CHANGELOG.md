# Changelog

## 0.1.0-alpha.1 (unreleased)

The first public release. Portwyn runs Windows games from Steam on
Apple-silicon Macs. Compatibility and performance are experimental: some games
don't start or don't draw correctly, and a game's first launch can pause while
its graphics are prepared. See [Compatibility](docs/COMPATIBILITY.md) and
[Troubleshooting](docs/TROUBLESHOOTING.md).

- Guided setup. Downloads resume if your connection drops.
- Steam starts by itself and draws with the GPU. Games install and run from
  Steam as on Windows.
- Epic Games Store, GOG and Amazon Games titles through the Heroic Games
  Launcher, downloaded the first time you open it. We've played Epic and GOG
  games in development builds, but no Amazon game yet with this release's
  components.
- Windows programs you add yourself run from the Library.
- Per-game settings: graphics choices labeled **Recommended**, resolution on
  Retina and keeping full speed in the background. When a game crashes and
  another graphics option can run it, Portwyn offers **Try Another Setting**.
- **Upscaling** for each game, off by default: the game draws fewer pixels and
  MetalFX enlarges the picture.
- **Frame generation** for each game, **Experimental** and off by default: adds
  frames between the ones the game draws.
- Sharp text and pointer on Retina displays (**Interface scale** →
  **Automatic**). Games keep their usual size unless you choose **Full**.
- **Pop Out to Mac** moves a window onto your Mac desktop; **Always on Mac**
  in Settings does it for every app.
- Sound, shared folders (new ones start **Read Only**), a clipboard that works
  in both directions, and game controllers (no vibration).
- The mouse is captured only when you click in a full-screen game or choose
  **Mouse Capture**. **Command–Escape** releases it.
- Warnings before you play a game with anti-cheat, and a clear message when
  copy protection stops a game.
- Optional summaries of how games ran, used for the public compatibility
  list. Portwyn asks before sending anything.
- Updates install from inside the app after you choose
  **Install and Relaunch**. Portwyn checks they come from the same developer
  and that Apple has checked them.
- **Remove Portwyn Data…** shows the space games, Linux, caches and logs use
  and removes what you choose.
- Most game graphics are drawn in a macOS sandbox. Portwyn checks its Linux
  system against a signed list on every start.

Not yet available: microphone input, controller vibration, input methods for
languages such as Chinese or Japanese, and languages other than English.
Online games with anti-cheat usually don't work.
