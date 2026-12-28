#!/usr/bin/env python3
"""Stage Portwyn's 1x/2x Openbox decorations from one pinned source theme."""

from __future__ import annotations

import argparse
from pathlib import Path


def xbm(name: str, pixels: set[tuple[int, int]], size: int = 24) -> str:
    rows = []
    for y in range(size):
        for byte_start in range(0, size, 8):
            bits = sum(1 << bit for bit in range(8) if (byte_start + bit, y) in pixels)
            rows.append(f"0x{bits:02x}")
    data = "\n".join("    " + ", ".join(rows[offset:offset + 12]) + ","
                     for offset in range(0, len(rows), 12))
    return (f"#define {name}_width {size}\n#define {name}_height {size}\n"
            f"static unsigned char {name}_bits[] = {{\n{data}\n}};\n")


def controls(size: int) -> dict[str, set[tuple[int, int]]]:
    if size not in (12, 24):
        raise ValueError("Window controls support only 1x and 2x")
    margin = size // 12
    stroke = margin
    lo, hi = margin, size - margin - 1
    close = {(x, y) for x in range(lo, hi + 1) for y in range(lo, hi + 1)
             if abs(x - y) < stroke or abs(x + y - (size - 1)) < stroke}
    maximize = {(x, y) for x in range(lo, hi + 1) for y in range(lo, hi + 1)
                if x < lo + stroke or x > hi - stroke
                or y < lo + stroke or y > hi - stroke}
    minimize = {(x, y) for x in range(lo, hi + 1)
                for y in range(hi - stroke + 1, hi + 1)}
    return {"close": close, "max": maximize, "iconify": minimize}


# labwc prefers these to the XBMs and scales them with the output. The close
# button keeps a filled circle, as in Yaru; the others only get labwc's
# circular hover.
GLYPHS = {
    "close": '<path d="M8.5 8.5l7 7M15.5 8.5l-7 7" stroke="{c}" stroke-width="1.6" stroke-linecap="round"/>',
    "iconify": '<path d="M8 15.5h8" stroke="{c}" stroke-width="1.6" stroke-linecap="round"/>',
    "max": '<rect x="8" y="8" width="8" height="8" rx="1.5" fill="none" stroke="{c}" stroke-width="1.5"/>',
    "max_toggled": '<rect x="7.5" y="9.5" width="7" height="7" rx="1.5" fill="none" stroke="{c}" stroke-width="1.4"/>'
                   '<path d="M10 7.5h5a1.5 1.5 0 0 1 1.5 1.5v5" fill="none" stroke="{c}" stroke-width="1.4"/>',
}
CLOSE_FILL = {"active": "#4a4a4a", "inactive": "#363636", "hover": "#5c5c5c"}
GLYPH_COLOR = {"active": "#f2f2f2", "inactive": "#8a8a8a"}


def svg(body: str) -> str:
    return ('<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" '
            f'viewBox="0 0 24 24">{body}</svg>\n')


def svg_buttons() -> dict[str, str]:
    files = {}
    for name, glyph in GLYPHS.items():
        for state in ("active", "inactive"):
            body = glyph.format(c=GLYPH_COLOR[state])
            if name == "close":
                circle = '<circle cx="12" cy="12" r="11" fill="{}"/>'
                files[f"close-{state}.svg"] = svg(circle.format(CLOSE_FILL[state]) + body)
                files[f"close_hover-{state}.svg"] = svg(circle.format(CLOSE_FILL["hover"]) + body)
            else:
                files[f"{name}-{state}.svg"] = svg(body)
    return files


def stage(template: Path, destination: Path) -> None:
    source = template.read_text(encoding="utf-8")
    normal = destination / "Portwyn" / "openbox-3"
    retina = destination / "Portwyn-Retina" / "openbox-3"
    normal.mkdir(parents=True, exist_ok=True)
    retina.mkdir(parents=True, exist_ok=True)
    (normal / "themerc").write_text(source, encoding="utf-8")
    scaled = source.replace("padding.width: 7", "padding.width: 12")
    scaled = scaled.replace("padding.height: 5", "padding.height: 10")
    scaled = scaled.replace("border.width: 1", "border.width: 2")
    (retina / "themerc").write_text(scaled, encoding="utf-8")
    for size, theme in ((12, normal), (24, retina)):
        for name, pixels in controls(size).items():
            (theme / f"{name}.xbm").write_text(xbm(name, pixels, size), encoding="ascii")
        for name, text in svg_buttons().items():
            (theme / name).write_text(text, encoding="utf-8")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("template", type=Path)
    parser.add_argument("destination", type=Path)
    args = parser.parse_args()
    stage(args.template, args.destination)
