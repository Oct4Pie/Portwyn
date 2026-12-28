# Portwyn branding

The Portwyn icon is a P made of nested arches around a lit doorway. The
Arcade wallpaper uses three arches and leaves space for desktop icons. Both are original vector
artwork with no embedded third-party artwork or fonts.

Edit the icon in `Portwyn.svg` and the wallpaper in `portwyn-wallpaper.svg`.
`portwyn-social.svg` is the website's 1200x630 link preview; `portwyn-social.jpg`
is a browser rendering of it.
Render the icon with `python3 tools/release/render_branding.py` on macOS (the ARM64 guest
Docker image's librsvg, ImageMagick for raster resizing, and iconutil).
The generated ICNS includes native 1x/2x representations from 16 to 1024 pixels.

Keep both supplied wallpaper exports in `guest/runtime`. The Linux desktop
uses `portwyn-wallpaper.png` (3840×2160) or `portwyn-wallpaper-16-10.png`
(3840×2400) according to its aspect ratio at startup. Rendering the app
icon leaves both files alone.
