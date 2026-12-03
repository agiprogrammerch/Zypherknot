#!/usr/bin/env python3
"""Generate the Zypherknot logo from one geometry.

One source of truth for every platform:

  zypherknot-mark.svg   the scalable mark (Linux icon, docs, header)
  zypherknot.svg        the mark plus wordmark
  *.png                 raster renders at 48/96/128/256/512 px
  zypherknot-mark-96.rgba   the raw RGBA pixels the GTK header embeds
  android-foreground-paths.txt   the same arcs as Android vector pathData

The mark is two interlocking rings -- the "knot" in Zypherknot, i.e. two
devices linked -- with a node where they cross, drawn in the brand teal.

  python3 assets/logo/render.py
"""

from __future__ import annotations

import math
import os
from PIL import Image, ImageDraw

OUT = os.path.dirname(os.path.abspath(__file__))

# --- brand ------------------------------------------------------------------
TEAL = "#0E9F8A"
TEAL_LIGHT = "#12B39A"
TEAL_DARK = "#0B7F6E"

# --- geometry (a 100x100 box; the art sits between 12 and 88) ---------------
RING_R = 19.0
STROKE = 7.0
LEFT = (38.0, 50.0)
RIGHT = (62.0, 50.0)
NODE_R = 4.6

_CROSS_Y = 50.0 - math.sqrt(RING_R ** 2 - 12.0 ** 2)


def _angle(center, point):
    """Image-space degrees (0 = east, positive = clockwise/south)."""
    dx = point[0] - center[0]
    dy = point[1] - center[1]
    return math.degrees(math.atan2(dy, dx))


# Ring A (left) is drawn first, then ring B (right) over it; a short arc of A
# near the lower crossing is redrawn on top so the two read as interlocked.
A_ARC = (_angle(LEFT, (50.0, _CROSS_Y)) - 30.0, _angle(LEFT, (50.0, _CROSS_Y)) + 30.0)


def draw_mark(size: int, scale: int = 4) -> Image.Image:
    """The mark, RGBA, `size` px (rendered at 4x and downsampled)."""
    canvas = size * scale
    img = Image.new("RGBA", (canvas, canvas), (0, 0, 0, 0))
    pen = ImageDraw.Draw(img)

    def s(value: float) -> float:
        return value * canvas / 100.0

    left = tuple(s(v) for v in LEFT)
    right = tuple(s(v) for v in RIGHT)
    width = max(1, int(s(STROKE)))
    radius = s(RING_R)

    def ring(center, color):
        cx, cy = center
        pen.ellipse(
            (cx - radius, cy - radius, cx + radius, cy + radius),
            outline=color,
            width=width,
        )

    ring(left, TEAL)
    ring(right, TEAL_LIGHT)
    a0, a1 = (a * scale for a in A_ARC)
    cx, cy = left
    pen.arc(
        (cx - radius, cy - radius, cx + radius, cy + radius),
        start=a0,
        end=a1,
        fill=TEAL,
        width=width,
    )
    node = s(NODE_R)
    pen.ellipse(
        (s(50.0) - node, s(50.0) - node, s(50.0) + node, s(50.0) + node),
        fill=TEAL_DARK,
    )
    return img.resize((size, size), Image.LANCZOS)


def draw_tile(px: int, scale: int = 4) -> Image.Image:
    """The mark on the app canvas: a warm-to-mint rounded square."""
    big = px * scale
    img = Image.new("RGBA", (big, big), (0, 0, 0, 0))
    tile = Image.new("RGBA", (big, big), (0, 0, 0, 0))
    painter = ImageDraw.Draw(tile)
    radius = int(big * 0.22)
    painter.rounded_rectangle((0, 0, big - 1, big - 1), radius=radius, fill=(255, 255, 255, 255))
    top = (0xFB, 0xE3, 0xCE)
    mid = (0xF6, 0xE4, 0xDB)
    bottom = (0xD2, 0xEF, 0xE6)
    for y in range(big):
        t = y / max(1, big - 1)
        if t < 0.45:
            k = t / 0.45
            color = tuple(int(top[i] + (mid[i] - top[i]) * k) for i in range(3))
        else:
            k = (t - 0.45) / 0.55
            color = tuple(int(mid[i] + (bottom[i] - mid[i]) * k) for i in range(3))
        painter.line([(0, y), (big, y)], fill=color + (255,))
    img.alpha_composite(tile)
    mark = draw_mark(int(px * 0.62), scale=scale)
    img.alpha_composite(mark, (int((big - mark.width) / 2), int((big - mark.height) / 2)))
    return img.resize((px, px), Image.LANCZOS)


def _arc_path(center, start, end):
    def point(angle):
        rad = math.radians(angle)
        return (center[0] + RING_R * math.cos(rad), center[1] + RING_R * math.sin(rad))

    sx, sy = point(start)
    ex, ey = point(end)
    large = 1 if (end - start) > 180 else 0
    return f"M {sx:.2f} {sy:.2f} A {RING_R} {RING_R} 0 {large} 1 {ex:.2f} {ey:.2f}"


def _ring_arcs(center):
    """A full ring as four quarter arcs (never a degenerate arc)."""
    return [(center, a, a + 90.0) for a in (0.0, 90.0, 180.0, 270.0)]


def svg_mark() -> str:
    a0, a1 = (round(a, 2) for a in A_ARC)
    body = "\n  ".join(
        f'<path d="{_arc_path(c, a, b)}" stroke="{color}" stroke-width="{STROKE}"/>'
        for c, color in ((LEFT, TEAL), (RIGHT, TEAL_LIGHT))
        for (a, b) in ((0.0, 90.0), (90.0, 180.0), (180.0, 270.0), (270.0, 360.0))
    )
    body += f'\n  <path d="{_arc_path(LEFT, a0, a1)}" stroke="{TEAL}" stroke-width="{STROKE}"/>'
    return f'''<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100" width="512" height="512">
  <title>Zypherknot</title>
  <g fill="none" stroke-linecap="round">
  {body}
  <circle cx="50" cy="50" r="{NODE_R}" fill="{TEAL_DARK}" stroke="none"/>
  </g>
</svg>
'''


def svg_lockup() -> str:
    return svg_mark().replace(
        '</svg>',
        '''  <g font-family="DejaVu Sans, Helvetica, Arial, sans-serif">
    <text x="50" y="94" font-size="14" font-weight="700" fill="#1F2937" text-anchor="middle">Zypherknot</text>
  </g>
</svg>''',
    )


def android_foreground() -> str:
    s = 1.08  # 100-unit art box -> 108dp viewport

    def p(x, y):
        return f"{x * s:.2f},{y * s:.2f}"

    def arc_path(center, start, end):
        def point(angle):
            rad = math.radians(angle)
            return (center[0] + RING_R * math.cos(rad), center[1] + RING_R * math.sin(rad))

        sx, sy = point(start)
        ex, ey = point(end)
        large = 1 if (end - start) > 180 else 0
        return f"M {p(sx, sy)} A {RING_R * s:.2f},{RING_R * s:.2f} 0 {large} 1 {p(ex, ey)}"

    node_x, node_y = 50.0 * s, 50.0 * s
    node_r = NODE_R * s
    a0, a1 = A_ARC

    def stroke(color):
        return f'android:strokeColor="#{color[1:]}" android:strokeWidth="{STROKE * s:.2f}" android:fillColor="#00000000"\n        android:pathData='

    arcs = []
    for center, color in ((LEFT, TEAL), (RIGHT, TEAL_LIGHT)):
        for start in (0.0, 90.0, 180.0, 270.0):
            arcs.append((f'<path {stroke(color)}"{arc_path(center, start, start + 90.0)}" />\n    '))
    arcs.append(f'<path {stroke(TEAL)}"{arc_path(LEFT, a0, a1)}" />\n    ')
    arcs.append(
        f'<path android:fillColor="#{TEAL_DARK[1:]}"\n'
        f'        android:pathData="M {node_x - node_r:.2f} {node_y:.2f} '
        f'a {node_r:.2f} {node_r:.2f} 0 1,0 {node_r * 2:.2f} 0 '
        f'a {node_r:.2f} {node_r:.2f} 0 1,0 {-node_r * 2:.2f} 0 Z" />'
    )
    return "".join(arcs)


def write(name, text):
    path = os.path.join(OUT, name)
    with open(path, "w", encoding="utf-8") as handle:
        handle.write(text)
    print(f"wrote {name}")


def main():
    write("zypherknot-mark.svg", svg_mark())
    write("zypherknot.svg", svg_lockup())
    for px in (48, 96, 128, 256, 512):
        draw_mark(px).save(os.path.join(OUT, f"zypherknot-mark-{px}.png"))
        print(f"wrote zypherknot-mark-{px}.png")
    for px in (48, 96, 192, 512):
        draw_tile(px).save(os.path.join(OUT, f"zypherknot-tile-{px}.png"))
        print(f"wrote zypherknot-tile-{px}.png")
    # Raw RGBA (96x96, 384-byte stride) for gdk::MemoryTexture::new, which
    # wants pixels — not a PNG container. Compiled into the binary.
    raw = draw_mark(96)
    with open(os.path.join(OUT, "zypherknot-mark-96.rgba"), "wb") as handle:
        for y in range(raw.height):
            for x in range(raw.width):
                handle.write(bytes(raw.getpixel((x, y))))
    print("wrote zypherknot-mark-96.rgba")
    write("android-foreground-paths.txt",
          "# Android vector pathData for the mark (ic_launcher_foreground.xml)\n" + android_foreground() + "\n")


if __name__ == "__main__":
    main()
