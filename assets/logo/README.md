# Zypherknot logo

One geometry, every platform. `render.py` generates all of it:

```
python3 assets/logo/render.py
```

| Output | Used by |
|---|---|
| `zypherknot-mark.svg` | the scalable mark: `.deb` (`hicolor/scalable/apps/zypherknot.svg`), docs |
| `zypherknot.svg` | mark + wordmark, for docs/README |
| `zypherknot-mark-{48,128,256}.png` | `.deb` (`hicolor/{48x48,128x128,256x256}/apps/zypherknot.png`) |
| `zypherknot-mark-96.rgba` | the GTK client's sidebar header (`include_bytes!` in `crates/ui/src/main.rs`, drawn as a `gdk::MemoryTexture`) |
| `zypherknot-tile-{48,96,192,512}.png` | the mark on the canvas gradient, for any use that needs a filled tile |
| `android-foreground-paths.txt` | the same arcs as Android vector `pathData` (already baked into `res/drawable/ic_launcher_foreground.xml`) |

## The mark

Two interlocking rings — the "knot" in Zypherknot, i.e. two devices linked —
with a node where they cross, in the brand teal the GNOME stylesheet uses
(`#0E9F8A` / `#12B39A`, node `#0B7F6E`). Ring A is drawn, then ring B over it,
then a short arc of A over B at the lower crossing: that is what makes the two
read as *interlocked* rather than overlapping.

Rings are always drawn as four quarter arcs: a single arc whose start equals
its end is degenerate and Android's vector renderer refuses it.

## Android

- `res/drawable/ic_launcher_foreground.xml` — the mark (adaptive-icon foreground, inside the 66dp safe zone)
- `res/drawable/ic_launcher_background.xml` — the warm→mint canvas gradient
- `res/mipmap-anydpi-v26/{ic_launcher,ic_launcher_round}.xml` — the adaptive icon (API 26+)
- `res/drawable/ic_launcher.xml` — the legacy icon for API 24–25 (mark on the canvas tile)

Requires: Python 3 + Pillow. Everything else is generated.
