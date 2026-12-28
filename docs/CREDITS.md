# Credits and licences

Portwyn's own code is available under [MIT or Apache-2.0](../LICENSE), your
choice. Portwyn builds on many other projects, which keep their own licences;
their notices and source requirements apply separately.

## Projects Portwyn builds on

Steam games run with Valve's [Proton](https://github.com/ValveSoftware/Proton)
and [Wine](https://www.winehq.org), and [FEX](https://fex-emu.com) runs their
x86 code on Apple silicon. Graphics go through
[DXVK](https://github.com/doitsujin/dxvk),
[VKD3D-Proton](https://github.com/HansKristian-Work/vkd3d-proton),
[DXMT](https://github.com/3Shain/dxmt) and
[Mesa](https://mesa3d.org) (KosmicKrisp, Venus and Zink),
[virglrenderer](https://gitlab.freedesktop.org/virgl/virglrenderer) (Venus,
VirGL and Neptune on the Mac side) and
[MoltenVK](https://github.com/KhronosGroup/MoltenVK) with
[SPIRV-Cross](https://github.com/KhronosGroup/SPIRV-Cross).
virglrenderer, DXMT, MoltenVK and libepoxy are built from
[UTM](https://github.com/utmapp)'s versions. Epic, GOG and Amazon games are
installed through the [Heroic Games Launcher](https://heroicgameslauncher.com).

The desktop runs on [Linux](https://www.kernel.org) and
[Debian](https://www.debian.org), with
[labwc](https://labwc.github.io) and
[wlroots](https://gitlab.freedesktop.org/wlroots/wlroots) for its windows and
[Chromium](https://www.chromium.org) as its browser.
[GStreamer](https://gstreamer.freedesktop.org) and
[FFmpeg](https://ffmpeg.org) play video,
[Fossilize](https://github.com/ValveSoftware/Fossilize) prepares shaders, and
[winetricks](https://github.com/Winetricks/winetricks) installs Windows
components.

[How it works](HOW_IT_WORKS.md) explains how they fit together.

## Third-party notices

Bundled graphics drivers, tools and Linux programs keep their own licences.
To read them, Control–click Portwyn in Finder, choose **Show Package
Contents**, and open
`Contents/Resources/third-party/notices/THIRD_PARTY_NOTICES.md`. In the
desktop, the same file is
`/usr/local/share/portwyn/third-party/THIRD_PARTY_NOTICES.md`.

## steamac

[fxgl/steamac](https://github.com/fxgl/steamac) at
`6ef3992d869e41291bb2841bef2e71ae318d2a02`, copyright 2026 FX GAMES FZ LLC
and the patch authors recorded in each patch, contributed the
sparse-residency, large query-pool and diagnostic work adapted for Portwyn's
KosmicKrisp, Venus and MoltenVK graphics, and the kernel-based host
file-descriptor limit policy. Portwyn uses selected steamac driver patches and
does not package SteamOS. Every adopted patch keeps its original author lines
and file notices and names the pinned source.

- Apache-2.0 applies to the adapted launcher policy. Modified Mesa and
  virglrenderer files keep MIT; MoltenVK and SPIRV-Cross patches 0039–0048
  keep Apache-2.0.
- KosmicKrisp patch 0148 adapts steamac 0054's complete graphics state hashing
  from `aa0588dea6f96ae69b0e63a2d1ba428bf9a40168` (original patch
  `c0bb4812e91415e07323d7c98a9a9602a24adbdd`) and keeps Mesa's MIT licence.
  Portwyn's shader compile scheduler is its own implementation and doesn't
  copy steamac's compile pool.

Unmodified copies of steamac's [notice](third-party/steamac/NOTICE),
[Apache licence](third-party/steamac/Apache-2.0.txt) and
[MIT licence](third-party/steamac/MIT.txt) are kept with Portwyn's source.
