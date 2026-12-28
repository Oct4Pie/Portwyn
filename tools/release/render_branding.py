"""Render Portwyn's app icon from Portwyn.svg during development.

Requires the built ARM64 guest image, Docker, ImageMagick and macOS iconutil.
Use the guest's librsvg for the SVG and ImageMagick for the icon sizes.
Leave the two supplied guest wallpaper exports intact.
"""
from __future__ import annotations

from pathlib import Path
import os
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]


def main() -> None:
    magick = shutil.which("magick")
    iconutil = shutil.which("iconutil")
    docker = shutil.which("docker")
    if not magick or not iconutil or not docker:
        raise SystemExit("Rendering branding requires Docker, ImageMagick and macOS iconutil")
    # Colima shares /Users, not macOS's per-process /var/folders temp tree.
    cache_root = Path.home() / "Library/Caches/Portwyn"
    cache_root.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="branding-", dir=cache_root) as directory:
        temporary = Path(directory)
        master = temporary / "Portwyn.png"
        subprocess.run([docker, "run", "--rm", "--network", "none",
                        "-v", f"{ROOT / 'assets/branding'}:/source:ro",
                        "-v", f"{temporary}:/output",
                        "portwyn-runtime-arm64:debian-trixie",
                        "gdk-pixbuf-thumbnailer", "-s", "1024",
                        "/source/Portwyn.svg", f"/output/{master.name}"], check=True)
        iconset = temporary / "Portwyn.iconset"
        iconset.mkdir()
        for size in (16, 32, 128, 256, 512):
            for scale in (1, 2):
                suffix = "@2x" if scale == 2 else ""
                subprocess.run([magick, str(master), "-resize", f"{size * scale}x{size * scale}",
                                str(iconset / f"icon_{size}x{size}{suffix}.png")], check=True)
        icon = temporary / "Portwyn.icns"
        subprocess.run([iconutil, "-c", "icns", str(iconset), "-o", str(icon)], check=True)
        for source, destination in ((master, ROOT / "assets/branding/Portwyn.png"),
                                    (icon, ROOT / "config/macos/Portwyn.icns")):
            staging = destination.with_suffix(destination.suffix + ".rendering")
            shutil.copyfile(source, staging)
            os.replace(staging, destination)
            print(f"Rendered {destination.relative_to(ROOT)} ({destination.stat().st_size} bytes)")


if __name__ == "__main__":
    main()
