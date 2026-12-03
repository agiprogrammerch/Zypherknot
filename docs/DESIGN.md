# Zypherknot design language

One product, two clients. The GNOME client (GTK4 + libadwaita, Rust) and the
Android client (Jetpack Compose, Kotlin) are built from the same numbers and
the same page set, so a user who learns one learns the other.

This file pins that language down; new UI work follows it.

## Canvas

| | |
|---|---|
| Background | soft diagonal gradient, warm peach → blush → mint |
| Cards | near-white surface, 24 dp corner radius, one soft shadow |
| Accent | **teal `#0E9F8A`** — the only accent in the product |
| Ink | `#1F2937` for headings, `#6B7280` for descriptions |
| Tiles | 18 dp corners, glyph above a short label |
| Status | green `#10B981` for connected, grey `#9CA3AF` for offline |

Both clients always run **light**: the canvas gradient and the ink values are
drawn for it, so a system dark preference would put muted ink on the wrong
surface. Linux forces `ColorScheme::ForceLight`; Android passes
`darkTheme = false` into `ZypherknotTheme`.

## Navigation: the same five destinations, in the same order

`Devices` · `Media` · `Clipboard` · `Files` · `Notifications`

- Linux: a narrow rail on the left of an `AdwOverlaySplitView`
  (`crates/ui/src/main.rs`, `pages::NAV_LABELS`).
- Android: a `NavigationRail` when the window is ≥ 600 dp wide, a
  `NavigationBar` otherwise (`ui/ZypherknotApp.kt`), one `enum class ZkPage`
  driving both.

## Pages and what they show

| Page | Contents | Daemon data |
|---|---|---|
| Devices | this-PC card, connected devices, battery, pairing approvals, "Pair a new device" | `status`, `pending`, `battery` |
| Media | transport controls, volume, speaker-group, player list, wireless audio devices | `players` (with `audio.sinks` / `audio.sources`) |
| Clipboard | send box + clipboard history (newest first) | `clip history` |
| Files | action-tile grid (Send File / Speaker / Second Screen / Microphone / Find this PC / Sync Clipboard) + live transfers | `transfers` |
| Notifications | relay explanation, listener state, test notification, connected devices | `caps` |

### Composition rule (Linux)

`crates/ui/src/pages/mod.rs` gives each page a **fixed** area (chrome the user
interacts with: entries, buttons, sliders) and one or more **slots**
(daemon-driven boxes). The 2-second poll only rebuilds slots, so a send box or
volume slider never disappears under the user's cursor. Widgets render from the
pure functions in `crates/ui/src/state.rs`; callbacks hold no logic — each
action is exactly one daemon call followed by a refresh.

### Honesty rule (both platforms)

A page never claims a state it does not have. When the daemon or the host is
unreachable, the page says so once ("zkd is not running — start it with:
`systemctl --user start zypherknotd`") instead of filling with `?`. On Android,
where the control client is still to come (M1), actions read as disabled with an
explanation rather than pretending to work.

## Actions → daemon commands

| UI action | Request |
|---|---|
| Send clipboard text | `{"cmd":"clip","action":"set","text":...}` |
| Clipboard history | `{"cmd":"clip","action":"history"}` |
| Send a file | `{"cmd":"send","path":...}` (`fingerprint` empty = every paired device) |
| Transport | `{"cmd":"media","action":"previous\|play-pause\|next\|stop"}` |
| Volume | `{"cmd":"volume","percent":N}` |
| Second screen | `{"cmd":"vdisplay","action":"create\|destroy"}` |
| Find this PC | `{"cmd":"ring","seconds":N}` (host-side beep) |
| Test notification | `{"cmd":"notify","title":...}` |
| Pairing | `{"cmd":"offer"}` / `{"cmd":"approve","fp":...}` / `{"cmd":"reject","fp":...}` / `{"cmd":"revoke","fp":...}` |
| Dashboards | `{"cmd":"status"}`, `{"cmd":"pending"}`, `{"cmd":"battery"}`, `{"cmd":"players"}`, `{"cmd":"transfers"}`, `{"cmd":"caps"}` |

`crates/daemon/src/services/localapi.rs` documents the full list.

## Header controls (Linux)

The header carries six icon buttons and a daemon badge, in the reference's
order — and every one of them is a real action, not decoration:

| Icon | Meaning | What it does |
|---|---|---|
| ⟳ | Refresh | re-reads every page |
| ⌨ | Capabilities | toasts this session + the platform's caps (`caps`) |
| 🖥 | Second screen | adds/removes the virtual display (`vdisplay`) |
| 📱 | Devices | switches to the Devices page |
| 🔗 | Pairing link | mints an offer and copies the URI to the host clipboard |
| ⚙ | Settings | theme popover (auto / light / dark), applied live |
| ● Running | Daemon badge | green while `zkd` answers, grey when it does not; click for version · protocol · port · session |

## Logo

One mark, generated from one geometry by `assets/logo/render.py` (Pillow): two
interlocking rings — the "knot", i.e. two devices linked — with a node where
they cross, in the brand teal.

- Linux: shipped in the `.deb` as `hicolor` icons (48/128/256 + scalable SVG),
  which is what the `.desktop` `Icon=zypherknot` resolves to; the GTK sidebar
  header draws the same artwork compiled into the binary.
- Android: `ic_launcher_foreground.xml` (the mark) over
  `ic_launcher_background.xml` (the canvas gradient) as an adaptive icon, with
  a legacy vector icon for API 24–25.

See `assets/logo/README.md` for the full list.

## QR pairing

`zkd` mints the pairing URI (`{"cmd":"offer"}` → `code`, `uri`, `expires_in_s`)
and the GNOME client draws it as a QR:

- `crates/ui/src/qr.rs` renders it with the pure-Rust `qrcode` encoder into an
  RGBA buffer, shown as a `gdk::MemoryTexture` — no system QR library, no extra
  shared object in the package.
- The Android app has an in-app camera scanner (**Scan QR** on the pairing
  card: `zxing-android-embedded`, bundled, no Play Services, works from API 24)
  and it also accepts a pasted link or a `zypherknot://pair` deep link, all
  through one path (`MainActivity` owns the pairing state).
- A host with more than one LAN address (two Wi-Fi adapters, or Wi-Fi plus
  Ethernet) offers **one link per address** — the daemon enumerates addresses
  from `/proc/net/route` + `/proc/net/fib_trie`, keeps only private ranges on
  interfaces that are up (so Docker/LXC/libvirt bridge addresses never leak),
  and the client shows the primary code plus the other networks behind an
  expander. That is what fixes the timeout a phone sees when the QR carried
  the default-route address of the network the phone is not on.
- Verified optically: the rendered QR decodes back to the exact URI
  (`ZK_QR_DUMP=/tmp/pair.bmp cargo test -p zypherknot-ui qr::`, then any QR
  decoder; OpenCV's `QRCodeDetector` confirms it).

## The control plane, on the phone

`android/app/src/main/java/app/zypherknot/core/` speaks the real protocol
(`proto/control.proto`), so a scanned QR becomes a paired device:

- `Wire.kt` — the only protobuf the client needs: varints, tags, length
  delimited fields, `u32_be length || payload` frames, and the pairing
  messages (`PairRequest`, `PairResult`, `PairChallenge`, `ErrorInfo`).
  Pure functions, so the encoding is pinned by unit tests.
- `PairingIdentity.kt` — the phone's stable identity: a persistent random
  32-byte fingerprint (what the host stores to recognise an approved device)
  plus a stable 64-bit device id.
- `ControlClient.kt` — one thread: TLS to `host:port` with the certificate
  **pinned** (its SHA-256 must equal the fingerprint from the QR), then
  `PairRequest` with the 6-digit code. The host either pairs immediately
  (QR is the out-of-band check), asks a human to approve (`PairChallenge` →
  "approve on <host>", re-asked every 3 s), or refuses with a reason. Once
  paired, a ping keeps the link alive and the GNOME client shows the device
  as connected.

Client capabilities are sent as `0` on purpose: no clipboard/notification
relay exists on the phone yet, and claiming a capability the host would push
to would be a lie.

## Memory posture

The UI is one process with one 2-second timer and background socket calls
(`docs/MEMORY_BUDGET.md`): no per-action threads, no polling per widget, and
the Android client renders from immutable snapshots.