#!/usr/bin/env python3
"""Regenerates Rondine's logo, app icon and tray icons.

Needs rsvg-convert and python-fonttools. Run from the project root.
"""

import subprocess
from pathlib import Path

from fontTools.pens.svgPathPen import SVGPathPen
from fontTools.pens.transformPen import TransformPen
from fontTools.ttLib import TTFont
from fontTools.varLib.instancer import instantiateVariableFont

ASSETS = Path("assets")

# A swallow flying up, centred on the origin, about 62 units wide and 58 tall.
BIRD = (
    "M0-26C2-23.500 4.500-21.500 4.800-16.500C16-19 27.500-9 31 13"
    "C23 2.500 14-2 5.200-0.500C5.200 4 4.600 7.500 4 10.500C5.500 18 8 25 12 32"
    "C6.500 27.500 2.500 22 0 16C-2.500 22-6.500 27.500-12 32C-8 25-5.500 18-4 10.500"
    "C-4.600 7.500-5.200 4-5.200-0.500C-14-2-23 2.500-31 13C-27.500-9-16-19-4.800-16.500"
    "C-4.500-21.500-2-23.500 0-26Z"
)
THROAT = "M0-26C2-23.500 4.500-21.500 4.800-16.500C3-13.500-3-13.500-4.800-16.500C-4.500-21.500-2-23.500 0-26Z"
TILT = 40
ORANGE = "#F68330"


def bird(x, y, scale, body, throat=None):
    paths = f'<path d="{BIRD}" fill="{body}"/>'
    if throat:
        paths += f'<path d="{THROAT}" fill="{throat}"/>'
    return f'<g transform="translate({x} {y}) rotate({TILT}) scale({scale})">{paths}</g>'


def svg(width, height, content):
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" '
        f'viewBox="0 0 {width} {height}" fill="none">{content}</svg>\n'
    )


def png(source, path, size):
    subprocess.run(
        ["rsvg-convert", "-w", str(size), "-h", str(size), "-o", str(path)],
        input=source.encode(),
        check=True,
    )


def wordmark(text, x, baseline, size, color):
    font = TTFont(ASSETS / "fonts/inter-variable.ttf")
    axes = {a.axisTag: a.defaultValue for a in font["fvar"].axes} | {"wght": 600}
    font = instantiateVariableFont(font, axes)
    glyphs, cmap = font.getGlyphSet(), font.getBestCmap()
    scale = size / font["head"].unitsPerEm
    pen = SVGPathPen(glyphs, ntos=lambda v: f"{v:.2f}".rstrip("0").rstrip("."))
    for char in text:
        glyph = glyphs[cmap[ord(char)]]
        glyph.draw(TransformPen(pen, (scale, 0, 0, -scale, x, baseline)))
        x += glyph.width * scale - size * 0.02
    return f'<path d="{pen.getCommands()}" fill="{color}"/>', x


BADGES = {
    "connected": ("M29 38l5 5 10-11", None),
    "connecting": (None, [(27, 41), (35, 41), (43, 41)]),
    "disconnected": (None, None),
    "error": ("M31 31l12 12M43 31l-12 12", None),
    "needs-login": ("M37 27v9", [(37, 43)]),
}


def tray(state, color):
    stroke, dots = BADGES[state]

    def badge(fill, grow):
        out = ""
        if stroke:
            out += (
                f'<path d="{stroke}" stroke="{fill}" stroke-width="{5 + grow}" '
                'stroke-linecap="round" stroke-linejoin="round"/>'
            )
        for x, y in dots or []:
            out += f'<circle cx="{x}" cy="{y}" r="{3 + grow / 2}" fill="{fill}"/>'
        return out

    # The bird is cut away around the badge, so both stay legible when small.
    mask = f'<mask id="m" maskUnits="userSpaceOnUse" x="0" y="0" width="48" height="48"><rect width="48" height="48" fill="#fff"/>{badge("#000", 6)}</mask>'
    return svg(48, 48, f'{mask}<g mask="url(#m)">{bird(25, 21.5, 0.7, color)}</g>{badge(color, 0)}')


def main():
    for name, body, text in [
        ("rondine-full", "#6C9BFF", "#FFFFFF"),
        ("rondine-full-light", "#2B5BD7", "#181A1D"),
    ]:
        path, end = wordmark("rondine", 39, 25.5, 28, text)
        content = bird(19.5, 15, 0.52, body, ORANGE) + path
        (ASSETS / f"logos/{name}.svg").write_text(svg(round(end + 1), 34, content))

    icon = svg(
        256,
        256,
        '<defs><linearGradient id="g" x1="0" y1="0" x2="0" y2="256" gradientUnits="userSpaceOnUse">'
        '<stop stop-color="#3D73F2"/><stop offset="1" stop-color="#1B3A9C"/></linearGradient></defs>'
        '<rect x="12" y="12" width="232" height="232" rx="52" fill="url(#g)"/>'
        + bird(141, 118, 2.9, "#FFFFFF", ORANGE),
    )
    (ASSETS / "desktop/rondine.svg").write_text(icon)
    png(icon, ASSETS / "desktop/rondine.png", 256)

    for state in BADGES:
        png(tray(state, "#000"), ASSETS / f"tray/{state}-mono.png", 48)
        png(tray(state, "#fff"), ASSETS / f"tray/{state}-mono-dark.png", 48)


if __name__ == "__main__":
    main()
