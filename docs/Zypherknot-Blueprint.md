# Blueprint: Zypherknot — Linux Host + Android 7.0+ Client

**Version:** 1.3 (project renamed: Zypherknot)
**Date:** 2025-11-30
**Revision history:** v1.0 initial blueprint → v1.1 locked stack (Qt6/QML), scope (all 24 features, degraded where honest), distribution (personal APK + Flatpak/deb) per stakeholder review → v1.2 added §14: F12/F16 full-functionality upgrade paths (libei/evdev, `xrandr --setmonitor`/virtual head/evdi) → v1.3 project renamed to **Zypherknot**.
**Scope:** Re-create the full feature set on a **Linux host** with an **Android 7.0 (API 24)+ client**, using only native Linux mechanisms (X11/Wayland, D-Bus, PipeWire, logind, v4l2loopback).
**Status:** For implementation.

### Locked decisions (stakeholder review, v1.1)

| Decision | Choice | Impact |
|---|---|---|
| Linux UI framework | **Qt6/QML** (Tauri/GTK4 rejected — see §4) | single Rust backend daemon + C++/QML shell; tray, notifications, GPU media overlays |
| v1 scope | **All 24 features**, degraded where the platform honestly requires it | no feature cuts; capability matrix + degraded labels are mandatory UI |
| Distribution | **Personal APK + Flatpak/deb** (no store review gates) | own signing keys, no Play policy constraints; `zypherknot://` URI scheme reserved |

---

## 0. How to read this document

Every feature gets a feature ID (**F1–F24**) and is traced through:

`Feature` → **Linux mechanism** → **Android mechanism** → **protocol messages** → **platform risk**.

The single most important structural fact about this port: *almost nothing maps 1:1 from Windows.* Windows provides virtual cam and mic drivers, an injection API that needs no permission, and a familiar extended-display model. Linux replaces each of those with a different stack (PipeWire, v4l2loopback, X11 XTest / Wayland libei, headless compositors) that has different capability ceilings. Section 8 states exactly where those ceilings are — design against reality first, then code.

---

## 1. Product scope

### 1.1 Goal

A **local-first, P2P, zero-cloud** cross-device utility: a Linux PC and one or more Android devices (7.0+) behave as one connected hardware environment. All traffic stays on the LAN; no accounts, no servers, no telemetry.

### 1.2 Feature ledger

| ID | Feature | Android 7+ | Linux |
|----|------------------------------|:----------:|:-----:|
| F1 | Universal clipboard (text+images, 50-item history) | ✅ | ✅ |
| F2 | Notification mirroring + reply from other device | ✅ | ✅ |
| F3 | Bi-directional file transfer (share sheet, drag-drop, expiring guest links) | ✅ | ✅ |
| F4 | Browser handoff (URL + scroll position) | ✅ | ✅ |
| F5 | Virtual touchpad & keyboard (Android → PC) | ✅ | ✅ (X11 full; Wayland full via libei — §14) |
| F6 | Presentation remote | ✅ | ✅ |
| F7 | Smart context buttons (foreground app on PC) | ✅ | ✅ (X11 full / Wayland partial) |
| F8 | Power & state management (approve-gated) | ✅ | ✅ (logind + polkit) |
| F9 | Remote task manager (browse FS, kill apps) | ✅ | ✅ (/proc + D-Bus) |
| F10 | Call interception (incl. VoIP: WhatsApp/IG/Snap/Messenger) | ✅ | ✅ (with limits, §8.5) |
| F11 | Screen mirroring (both directions) | ✅ | ✅ (PipeWire/portal) |
| F12 | Extended display (phone/tablet = 2nd Windows display) | ⚠️ tiered | ⚠️ tiered — real virtual monitor on X11 + wlroots, headless-compositor fallback elsewhere (§14) |
| F13 | Virtual webcam (Android cam → PC) | ✅ | ✅ (v4l2loopback) |
| F14 | Virtual microphone (Android mic → PC) | ✅ | ✅ (PipeWire/PipeWire-Pulse bridge) |
| F15 | Wireless speaker (PC audio → Android) | ✅ | ✅ |
| F16 | Cross-device cursor + unified interaction (KVM) | ✅ | ✅ X11 full; Wayland full via libei; evdev fallback (§14) |
| F17 | Media control (playback + volume, any device) | ✅ | ✅ (MPRIS/`wpctl`) |
| F18 | Smart Scan (camera → multi-page OCR PDF) | ✅ | — (device-side only) |
| F19 | Find My Device | ✅ | ✅ (reverse: trigger from Linux) |
| F20 | Battery dashboard (all devices) | ✅ | ✅ |
| F21 | Automations engine (triggers → actions) | ✅ | ✅ (daemon-side engine) |
| F22 | Quick actions (tiles, widgets, notification buttons, CLI/tray) | ✅ | ✅ |
| F23 | Web portal (browser on LAN, incl. iOS, no app) | ✅ | ✅ (either peer can serve) |
| F24 | Theming (4 styles, light/dark, accent) | ✅ | ✅ (Material 3 / libadwaita) |

**v1 scope (locked):** all 24 features ship in v1. The ⚠️ rows above are *degraded* releases, not cuts — each must ship with a visible capability flag and an explanatory empty-state (see §2 consequence rule). No feature is silently dropped.

### 1.3 Explicit non-goals (v1)

- **No cloud relay.** (Remote-network features stay off by default.)
- No Play Store / Flathub submission in v1 (personal APK + Flatpak/deb only, §12).
- No iOS native app (web portal only).
- No Windows re-implementation.
- No root required on either side.
- No support for Android < 7.0 (API 24).

---

## 2. Platform reality matrix — what changes vs Windows

| Area | Windows baseline | Linux replacement | Verdict |
|---|---|---|---|
| Clipboard watch | Win32 API | X11 **XFIXES** selection events; Wayland: `wlr-data-control` (wlroots only) + opportunistic `CLIPBOARD_MANAGER` ownership | X11 ✅ / GNOME-Wayland ⚠️ (poll fallback) |
| Input injection | Win32 SendInput | X11 **XTest**; Wayland: **libei** + `xdg-desktop-portal` RemoteDesktop (GNOME 45+/KDE approx) | X11 ✅ / Wayland ⚠️ |
| Virtual camera | 3rd-party driver install | **`v4l2loopback`** kernel module (DKMS) + MJPEG | ✅ standard |
| Virtual microphone | VB-Cable driver | **PipeWire/PipeWire-Pulse virtual source** (`null-sink` + `remap-source`) | ✅ native, no 3rd party |
| Screen capture (host) | Desktop Duplication API | **`xdg-desktop-portal` ScreenCast** (PipeWire) + X11 `x11grab`-class fallback | ✅ |
| Extra monitor | Wireless Display (Miracast-class) | No equivalent API — headless compositor session streamed to tablet (Xvfb + WM, or cage) | ⚠️ degraded, §8.4 |
| Power mgmt | Win32 shutdown API | **logind** D-Bus (`org.freedesktop.login1`) + polkit rules | ✅ |
| Foreground app detection | UIAutomation | X11 `_NET_ACTIVE_WINDOW`/`WM_CLASS`; KWin scripting D-Bus for Wayland | X11 ✅ / Wayland ⚠️ |
| Notifications (host→phone) | WinRT toast UWP | Implement `org.freedesktop.Notifications` (acquire name if free) else degraded | ✅/⚠️ |
| Extra monitor (F12) | Wireless Display (Miracast-class) | `xrandr --setmonitor` virtual monitor (X11), wlroots virtual head, or `evdi` kernel module; else headless compositor | X11/wlroots ✅ / GNOME-KDE-Wayland ⚠️ (§14) |
| Cursor position read (F16) | (implicit in SendInput) | XQueryPointer; portal-forwarded absolute pointer motion (libei); evdev delta tracking | X11 ✅ / Wayland modern ✅ (§14) |

**Consequence:** the daemon must expose a **capability matrix** (`Caps` bitmask + degraded flags) so the UI on both sides can gray out and explain missing features instead of failing. This is a first-class design requirement, not an afterthought.

---

## 3. System architecture

### 3.1 Component map

```
                         LAN (same subnet required)
  ┌──────────────────────────────┐        ┌──────────────────────────────┐
  │  LINUX HOST                  │        │  ANDROID CLIENT (7.0+/24+)   │
  │                              │        │                              │
  │  zypherknotd (Rust daemon,   │        │  ZypherknotService           │
  │   systemd --user unit)       │◀──────▶│   (foreground) + modules     │
  │   ├ transport (TLS/mDNS)     │  TLS   │   ├ NotificationListener     │
  │   ├ clipboard  (X11/Wayland) │  1.3   │   ├ AccessibilityService     │
  │   ├ notifier   (D-Bus)       │        │   ├ projection (MediaProj.)  │
  │   ├ input      (XTest/libei) │        │   ├ audio (Oboe)             │
  │   ├ media      (PipeWire,    │        │   └ CallScreeningService     │
  │   │             v4l2loopback)│        │  UI: Jetpack Compose         │
  │   ├ power/fs (logind,/proc)  │        │  Room DB                     │
  │   └ http portal (hyper)      │        │  OkHttp + protobuf-lite      │
  │  UI: Qt6/QML app (UDS)       │        │                              │
  │  CLI: zypherknot ctl …       │        │                              │
  └──────────────────────────────┘        └──────────────────────────────┘
```

### 3.2 Process model & state

- **`zypherknotd`** is the only privileged-ish component. Always-on, headless, no UI dependency → works over SSH and in tray-only setups.
- UI ↔ daemon: **Unix domain socket** at `$XDG_RUNTIME_DIR/zypherknot.sock`, JSON-lines local API (read: status/caps; write: user commands). Never expose this socket over TCP.
- All persistent state:
  - `~/.config/zypherknot/config.toml`
  - `~/.local/state/zypherknot/zypherknot.db` (SQLite: paired devices, clipboard history ring (50), transfer log, automation rules)
  - keys: `~/.local/state/zypherknot/identity/` — X25519 self-signed certs + private key, mode 0600.
- Android: Room DB (`clips`, `devices`, `rules`, `transferLog`) + certs in app-private storage (no external storage writes).

---

## 4. Tech stack decisions

| Layer | Choice | Why | Alternative rejected |
|---|---|---|---|
| Linux daemon | **Rust** (tokio, `rustls`, `rusqlite`, `zbus`, `ashpd`, `x11-dl`/`x11rb`) | memory-safe, no runtime, easy systemd, strong TLS/crypto ecosystem | C++ Qt daemon (heavier, less safe), Python (latency & packaging pain) |
| Linux UI | **Qt6/QML** (libadwaita-flavored, C++ shell) *(locked v1.1)* | native tray + notifications + GPU-accelerated media overlays; single Rust backend shared with daemon | ~~Tauri~~ rejected: faster to ship but weaker native hooks (tray edge cases, privileged local-socket integration, media surface overlays). ~~GTK4~~ rejected: acceptable, but Qt's tray/media/notifier stack is stronger for this feature set |
| Android app | **Kotlin**, Jetpack Compose, Material 3, minSdk 24, targetSdk 35 | ecosystem parity with the Android 7.0+ baseline; `MediaProjection`, `Camera2`, `Oboe` | Flutter (poorer access to NotificationListener/MediaProjection quirks) |
| Wire protocol | **Protocol Buffers (proto3)** over TLS 1.3 (control) + RTP/UDP AES-GCM (media) | explicit schema, easy dual impl, forward-compatible; media needs UDP not TCP | JSON-only (message size/perf), full WebRTC (heavy, brings STUN/cloud assumptions) |
| Discovery | **mDNS/Bonjour** `_zypherknot._tcp.local` (`avahi` on Linux, `NsdManager`/jmDNS on Android) + QR deep link fallback | zero-config, LAN-local, standard | UDP broadcast (blocked/less standard) |
| Audio codec | **Opus** 48 kHz, mono 24–64 kbps (mic/speaker); PCM fallback | low latency, great on Android, tiny | AAC (licensing), FLAC (bandwidth) |
| Video codec | **H.264** baseline profile (screen), MJPEG → H.264 for webcam | universal HW encode/decode on both sides | H.265 (licensing), AV1 (immature HW support in 2016-era Android 7 devices) |

---

## 5. Networking, discovery & security design

### 5.1 Ports (defaults, configurable, advertised via mDNS so collisions are tolerated)

| Service | Transport | Default port | Notes |
|---|---|---|---|
| Control plane | TLS 1.3 over TCP | 47891 | length-prefixed protobuf frames, request/response + push events |
| Media plane | RTP over UDP, AES-GCM | 47892–47893 | VP8/H.264 video, Opus audio |
| HTTP portal | TLS (self-signed, accept-in-browser) | 47880 | file drop + clipboard push for guests/iOS |

### 5.2 Discovery & pairing (zero-trust, stateless)

1. Both daemons register `_zypherknot._tcp.local` with TXT fields: `name`, `platform=linux/android`, `ver`, `port`, `caps=<bitmask>`.
2. Host opens pairing UI → renders QR containing `zypherknot://pair?h=<ip>&p=<port>&fp=<sha256(cert)>&c=<6-digit code>`.
3. Android app scans (or manual IP entry for QR-wedge cases). It connects, pins the fingerprint, and completes the TLS handshake.
4. **Both sides display a 4-emoji short authentication string** derived from both certs; the human must tap "match" on the phone **and** click approve on the host *unless* the QR code matched (then the 6-digit code acts as the out-of-band check).
5. Only after approval does the peer appear in the device list and gain access. Pairing records are revocable per-device (`RevokeDevice`).
6. **No persistent cloud identity; deletion of `identity/` = fresh device.**

### 5.3 Trust model

- **Encryption:** all links TLS 1.3. No plaintext fallback. Media: AES-128-GCM, keys delivered inside the control channel.
- **Zero-trust pairing:** manual approval required per device (above).
- **No telemetry. Opt-in crash reports only, and v1 ships with the code compiled out entirely.**
- **Local retention:** clipboard history/transfers live only in the local DB of each device (no cloud).
- **Permission granularity:** every invasive capability (notification access, accessibility, camera, mic, projection) is a separately toggleable permission on Android, and a separately toggleable module + polkit rule on Linux.

### 5.4 Control-plane message catalog (extract)

```
Envelope { v, msg_id, kind req|resp|event, Msg oneof }

Pairing:    PairRequest, PairChallenge, PairApprove, PairReject, DeviceList, RevokeDevice
Capability: CapsExchange  (bitmask + degraded flags + app version)
Clipboard:  ClipPush{text|image_ref,rev}, ClipPull, ClipHistory
Notif:      NotifPush(pkg,title,text,actions[],ts,icon), NotifAction(idx), NotifReply(text)
File:       FileOffer(mime,size,name,ttl), FileAccept/Reject, FileChunk(seq,bytes), FileDone
           GuestLink {token,url,expires_at}  (portal-issued)
Input:      InputKey/Modifiers, InputChar, InputPointer{rel|abs}, InputScroll, InputBtn
           InputGesture(points[10],duration)   // Android→PC touchpad / PC→Android tap
Screen:     ScreenStart{o=landscape|portrait,fps}, ScreenFrame(id,ts,keyframe,payload), ScreenStop
Audio:      MicStart/Rate, MicFrame(opus), SpkStart, SpkFrame(opus)
Webcam:     CamStart{w,h,fps,fmt}, CamFrame(jpeg|h264), CamStop
Power:      PowerAction{off|reboot|sleep|hibernate|lock}, PowerApprove
Tasks:      FsList(path), ProcList, ProcKill(pid)
Media:      MprisCmd{play,pause,next,prev,seek}, Volume{device,vol}
Device:     Battery(level,charging,ts), FindDevice{start,stop}, ScreenControl(keep_awake)
```

---

## 6. Feature specifications (the meat)

### F1 — Universal clipboard

- **Android→PC:** app is foreground OR user uses "Send to PC" share action → `ClipPush`. Android ≥10 forbids background clipboard reads (a platform restriction that stays true on Linux); mitigations implemented: persistent-foreground watch while app visible, share-sheet entry, and optional "clipboard IME" mode for power users.
- **PC→Android:** daemon watches XFIXES selection events (X11) / `wlr-data-control` (wlroots Wayland) / 250 ms poll fallback elsewhere → `ClipPush` → Android copies to `ClipboardManager`.
- Images: PNG/JPEG, capped at 8 MB, checksummed; larger → file-transfer fallback prompt.
- History: 50 entries ring buffer in SQLite, searchable UI on both sides.

### F2 — Notification mirroring + reply

- **Android→Linux:** `NotificationListenerService` → `NotifPush` (package, title, text, actions incl. `RemoteInput` replies, icon, timestamp). Daemon posts via `org.freedesktop.Notifications`; action clicks and replies are proxied back through the control channel (reply text → `RemoteInput` on device).
- **Linux→Android:** daemon attempts to acquire `org.freedesktop.Notifications` (only when no other server owns it, e.g. GNOME already uses it). If acquired: mirror notifications + actions to phone. If not: feature marked degraded and UI explains (no hijacking of an existing server).
- Privacy: per-package allow/deny list, sensitive content (FLAG_SECRET / "hidden contents") never mirrored.

### F3 — File transfer

- Receiver serves TLS HTTP (`hyper`) with **one-time bearer tokens** per transfer; resumable via HTTP Range; parallel streams saturate LAN.
- Android → share-sheet intent-filter (`ACTION_SEND`, `ACTION_SEND_MULTIPLE`); drag-and-drop from desktop UI; QR-free large-file flow (progress, checksum verify, open-with).
- **Guest links:** `GET /g/<token>` serves a short-lived (default 24 h, configurable, revocable) download from the sender's local storage. Token = 128-bit random, URL stored in DB with expiry sweep job.

### F4 — Browser handoff

- Companion browser extension (Chrome/Firefox/Edge) publishes active URL + `scrollY/datasetPos` to daemon over the local socket/control bus.
- No-extension fallback: Android accessibility reads the URL bar text; desktop reads the clipboard URL. Scroll position is approximate without the extension (stated in UI).
- Android side receives → opens URL via intent with the payload (position applied by extension or "open at top").

### F5 — Android as touchpad/keyboard for Linux

- Android: a `ComposeView` + custom pointer-event harness; latency ≤ 40 ms target. Gestures → `InputPointer{rel}` + `InputBtn` + `InputScroll`.
- Haptic/context layer: two-finger tap = right click, three-finger = middle click, pinch = ctrl+scroll (zoom).
- Keyboard: a real on-screen IME (`InputMethodService`) with media keys, function row, and modifier state.
- Linux delivery: X11 `XTest`/`XSendEvent` when available; otherwise `libei` via RemoteDesktop portal. If neither: module disabled with explanation.

### F6 — Presentation remote

- Mode switcher in the remote UI: PowerPoint/LibreOffice/PDF (←→, PgUp/Dn, F5, B), Google Slides (space/j/k), Keynote-on-Zoom (Alt+PgDn). Lock-screen-aware: keeps device awake with `FLAG_KEEP_SCREEN_ON`.

### F7 — Smart context buttons

- Linux daemon publishes active-app signal: X11 `_NET_ACTIVE_WINDOW` + `WM_CLASS`/`WM_NAME`; KWin scripting for Plasma/Wayland; fallback = user-defined rules `class-match → button set`.
- Bundled rule packs: VS Code (build, debug, terminal), JetBrains (run/debug), browsers (new tab, close, next tab), Terminal (clear, kill), media players (play/pause). Rules are JSON, user-editable, pushed to the phone, rendered as a dynamic button row.

### F8 — Power & state management

- `org.freedesktop.login1.Manager` D-Bus methods: `PowerOff`, `Reboot`, `Suspend`, `Hibernate`; session object `Lock()` for lock. Uses `SuspendThenHibernate` when kernel advertises it.
- **Every action requires explicit tap-to-approve on the phone.**
- polkit `.rules` file shipped in `packaging/` granting the `zypherknotd` user-service `org.freedesktop.login1.{power-off,reboot,suspend,hibernate,lock-sessions}` so the phone can drive a headless or locked machine (e.g. late downloads).

### F9 — Remote task manager

- `ProcList` from `/proc` (pid, comm, cmdline, uid, cpu%, mem%, cwd), mapped to app icons via `.desktop` lookup.
- `FsList(path)` with safe root-jailed browsing (no symlink escape outside user-allowed roots); thumbnails for images; open-through-share for downloads.
- `ProcKill`: SIGTERM then SIGKILL after 3 s; permission check against session uid.

### F10 — Call interception

- Incoming call → two paths depending on granted role:
  1. **Default-dialer path (best):** `InCallService` gives answer/reject/mute/hold/speaker.
  2. **Non-default path (recommended for v1):** `CallScreeningService` (API 24+ — exact floor for Android 7) can **view, silence, and reject**, plus `NotificationListener` decline actions and an `AccessibilityService` "answer" gesture fallback. Answer is not permitted to a non-privileged app by the platform; UI states this honestly.
- **VoIP** (WhatsApp/Instagram/Snapchat/Messenger): notification mirroring + action buttons + `RemoteInput` reply; no true call control by platform design.
- All states mirrored to Linux UI with answer/reject/mute buttons.

### F11 — Screen mirroring

- **Linux→Android:** `xdg-desktop-portal` ScreenCast (user consent dialog once; `restore_token` cached for re-consent-free sessions when portal supports it), PipeWire stream → decode (VA-API hw, else software) → H.264 6 Mbps/60 fps (bitrate auto by content) → RTP to phone → `MediaCodec` decode → overlay window. X11 sessions can alternatively use direct capture without the portal.
- **Android→Linux:** `MediaProjection` + `VirtualDisplay` → `ImageReader`/surface → H.264 via `MediaCodec` → RTP → daemon decodes (ffmpeg) → overlay widget + optional "pin" always-on-top window. Re-consent rules of Android 10–14 handled with re-prompt flow.
- Full-screen virtual display (tablet/phone): orientation lock, 90/60/30 fps, audio forward toggle.

### F12 — Extended display (tiered; full paths in §14)

v1 ships the **nested-workspace** tier below; **§14 upgrades F12 to a true second monitor** on X11 (`xrandr --setmonitor`), wlroots (virtual head), and GNOME/KDE with the optional `evdi` module. All tiers share the F11 display-engine, so the upgrade is a new *monitor backend*, not a rewrite.

- **Tier 1 (degraded, v1 default):** daemon runs a **headless compositor session** (Xvfb + lightweight WM, or `cage`/`sway --headless`). Desktop UI "Send app to tablet" launches into that session (via `DISPLAY=:N` launch, or `wmctrl -i -a` + `xdotool` for existing windows), streams the framebuffer to the tablet (same pipeline as F11) with input relay back (F16 inverse). Moving *arbitrary existing* windows across X displays is not possible (X11 limitation) — the UI guides users to "open on tablet".
- **Tier 2+ (full, §14):** real virtual monitors — existing windows move/maximize onto the tablet monitor exactly like a physical display, with `input-engine` coordinate remapping into the monitor rectangle.
- UX in both tiers: the tablet shows a "monitor" affordance (taskbar hint, edge glow), not just a passive video view.

### F13 — Virtual webcam

- Host side: ensure/load `v4l2loopback` (DKMS pkg, `modprobe v4l2loopback video_nr=9 card_label="Zypherknot Cam" exclusive_caps=1`). Daemon writes MJPEG (preferred; universal app support) frames; H.264 advertised if the receiving app tolerates it.
- Android side: `Camera2` at configurable resolution (default 1080p30, 720p30/60, portrait crop), torch control, front/back switch, framing grid, background blur optional (RenderScript→`RenderEffect` fallback on API 24 — degrade gracefully on old devices).
- Auto-start with Zoom/Teams/Discord via rule matching active window (F7 signal) is optional v2.

### F14 — Virtual microphone

- Host side (native — no VB-Cable needed): create `module-null-sink sink_name=zypherknot_audio` + `module-remap-source master=<monitor> source_name=Zypherknot_Mic` through the PipeWire-Pulse compat layer at daemon start (or with `pw-metadata`/`wpctl` on pure-PipeWire systems); show a first-run setup card with verification tone.
- Android: `AudioRecord`/Oboe capture → Opus 24–64 kbps mono → daemon decodes to the virtual source.
- Verification button plays back locally on both ends.

### F15 — Wireless speaker

- Host: capture the **monitor of the default sink** (PipeWire) at 48 kHz stereo; Opus 96–128 kbps → Android `AudioTrack`/Oboe playback with jitter buffer (~80 ms).
- Reverse of F14, same audio pipeline module. Latency badge in UI; "low latency mode" drops to 20 ms jitter with resend-on-loss.

### F16 — Cross-device cursor (KVM) — full on X11; Wayland via libei (§14)

- **X11 host (full):** daemon polls cursor position (XQueryPointer) at 60 Hz; when the pointer crosses a left/right/top/bottom edge → sends `InputPointer{abs}` to Android → touch injection on the phone via `AccessibilityService.dispatchGesture` (API 24+ floor). Moving back off the phone's edge re-enters the host. Drag-and-drop of files across the boundary: pointer-down on host with file → hover tablet → release triggers F3 transfer.
- **Wayland host (full, §14):** **libei via the RemoteDesktop portal** provides both injection *and* absolute pointer-motion events back to the daemon; **evdev** (`/dev/input` grab + `/dev/uinput`) is the root-capable fallback. The old "relative-only" mode survives as `KVM_TRACKPAD` for compositors offering neither.
- **Android side needs no OS API** (app-drawn cursor overlay + touch relay) — already complete; only the host's *position read + injection* was ever in question.
- Both sides show an "edge glow" affordance so the boundary is discoverable.

### F17 — Media control

- Host: **MPRIS2** over D-Bus (players discovered via `org.mpris.MediaPlayer2.*` namespaces), commands forwarded to whichever player has focus; volume via `wpctl`/PulseAudio core; per-device volume mixing.
- Android: `MediaSessionManager` listeners, `Notification.MediaStyle` controls, works with Spotify/YT Music/local players.

### F18 — Smart Scan (device-only feature, listed for completeness)

- CameraX document scanner (edge detection, perspective correction) → multi-page → ML Kit on-device OCR → searchable PDF export via `PdfDocument` + text layer. OCR language packs selected in settings; everything local.

### F19 — Find My Device

- From Linux tray/CLI: `zypherknot ctl find --device Pixel` → Android plays escalating alarm at max volume overriding DND/silent (uses `AudioManager.STREAM_ALARM` + `setRingerMode` under the granted permission; play-services-free). Reverse: "find my PC" beeps host audio via `pw-play`.
- Auto-stop after 60 s or on-device cancel.

### F20 — Battery dashboard

- Both peers broadcast `Battery` (level, charging, temperature, ts) every 60 s and on `ACTION_BATTERY_CHANGED`.
- Aggregate widget: per-device %, low-battery alert (≤15%) as a notification on the *other* device, and an automation hook (F21).

### F21 — Automations engine

- JSON rule file (DB-backed, editable on both UIs):
  ```json
  { "id": "rule-7", "name": "Sync on dock",
    "when":  { "type": "peer_online", "peer": "Pixel-8" },
    "then": [
      { "type": "send_clipboard" },
      { "type": "forward_notifications", "pkgs": ["com.whatsapp"] }
    ], "enabled": true }
  ```
- Trigger types: `peer_online`, `peer_offline`, `notification{package,title_contains}`, `clipboard_nonempty`, `battery_below{value}`, `foreground_app{class}`, `time{at|between}`, `media_state{playing}`.
- Action types: `send_clipboard`, `send_file`, `find_device`, `power_action`, `media_cmd`, `start_mirroring`, `start_webcam`, `set_brightness`(phone), `open_url`.
- Engine evaluates on the daemon event bus with 250 ms debounce + per-rule cooldown; rules are validated (JSON-schema-ish) before save; dry-run mode shows a log preview.

### F22 — Quick actions

- Android: AppWidget (device/battery/quick toggles), Quick Settings tile (`TileService`, API 24+), notification action row (find device, send clipboard, mirror, lock PC).
- Linux: tray icon menu, `zypherknot` CLI (`zypherknot ctl devices|clip|send|find|lock|sleep|mirror|webcam|audio`), GNOME/KDE notification actions.

### F23 — Web portal

- `hyper`-based TLS HTTP server, default port 47880. Serves a small static bundle (vanilla JS, no build chain):
  - drop files (multipart) → routed to the receiving peer (QR shows the portal URL + the host's local mDNS name);
  - clipboard push/pull;
  - device battery list (read-only).
- Guest link issuance UI on the phone/desktop; tokens revocable, expiring.
- Access is gated by the LAN boundary + optional PIN per portal.

### F24 — Theming

- Android: Material 3 dynamic color (API 31+) with 4 static fallback styles, light/dark, custom wallpapers and accent colors.
- Linux: follow system dark/light + 4 accent themes, custom background image on main window and screen-mirror overlay; settings synced between peers (theme sync message, user-confirmable).

---

## 7. Permissions & system integration checklists

### 7.1 Android (`AndroidManifest` excerpt)

```
INTERNET, ACCESS_NETWORK_STATE, ACCESS_WIFI_STATE, CHANGE_WIFI_MULTICAST_STATE,
FOREGROUND_SERVICE, FOREGROUND_SERVICE_MEDIA_PROJECTION, FOREGROUND_SERVICE_MICROPHONE,
FOREGROUND_SERVICE_CONNECTED_DEVICE, POST_NOTIFICATIONS,
CAMERA, RECORD_AUDIO,
BIND_NOTIFICATION_LISTENER_SERVICE, BIND_ACCESSIBILITY_SERVICE,
BLUETOOTH_CONNECT (optional auto-pair), VIBRATE,
MANAGE_OWN_CALLS, READ_CALL_LOG (default-dialer path only)
```
Runtime-request grid per feature; missing permission surfaces an inline "grant" card, never a crash.

### 7.2 Linux packaging side-cars

- `polkit/org.freedesktop.login1.rules` → zypherknotd power actions.
- `udev/...v4l2loopback.rules` (optional) for stable `/dev/video` numbering.
- `modprobe.d/v4l2loopback.conf` created by first-run wizard (`sudo` prompt once) — v4l2loopback required only for F13; everything else root-free.
- systemd user unit `zypherknotd.service` with `Restart=on-failure`, `WantedBy=default.target`.

---

## 8. Known limitations & honest engineering notes

1. **Wayland is the main capability gap** (F5/F7/F16) — but it is **closable** (§14): XTest (X11) is full today; `libei` via the RemoteDesktop portal brings full injection *plus* absolute cursor tracking to GNOME ≥46 / Plasma ≥6; evdev is the root-capable fallback. The daemon must detect and report caps (`KVM_FULL` / `KVM_TRACKPAD`), never pretend.
2. **GNOME/Wayland clipboard watch** lacks a standard event hook → 250 ms polling fallback; wlroots compositors get `wlr-data-control`.
3. **Extended display** (F12) has no native virtual-monitor API on GNOME/KDE Wayland, but full paths exist (§14.2): `xrandr --setmonitor` virtual monitors on X11, virtual heads on wlroots compositors, and the `evdi` kernel module as an opt-in path for GNOME/KDE. Without a module it ships as the degraded virtual workspace.
4. **Answering a phone call** from a non-default-dialer app is not possible on Android — reject/silence/reply only, unless the user grants default-dialer status.
5. **VoIP call control** (WhatsApp et al.) is limited to notification actions + reply by platform design.
6. **Android background clipboard read** stays impossible ≥API 29 (as documented for the Windows product already). Foreground/share-sheet flow is the answer; IME mode is the power-user escape hatch.
7. **Vendor Android skins** (MIUI/EM ColorOS/Oxygen) aggressively kill foreground services — ship a battery-optimization whitelist guide + an in-app health check.
8. **Codec floor:** H.264 hardware encode on 2016-era Android 7 devices is fine; H.265/AV1 not assumed anywhere.
9. **Same-subnet requirement** is hard; WAN/relay remains out of scope for v1.

---

## 9. Milestone plan

| Phase | Deliverables | Exit criteria |
|---|---|---|
| **M0 — Skeleton** (2 wk) | repo, proto schema, `zypherknotd` systemd unit, Android app shell, mDNS discovery, pairing + SAS confirm, caps exchange | two devices pair on a clean LAN; devices list on both UIs |
| **M1 — Core sync** (3 wk) | F1 clipboard (both dirs, images, 50-history), F2 notifications + reply (both dirs), F19 find device, F20 battery | clipboard round-trip < 200 ms; WhatsApp reply from Linux UI |
| **M2 — Data & context** (3 wk) | F3 transfer + resume + guest links, F4 browser handoff, F22 quick actions (tile/widget/CLI), tray main window | 500 MB file verified end-to-end; tile toggles from lock screen |
| **M3 — Control** (4 wk) | F5 touchpad/keyboard, F6 presentation, F7 smart buttons, F8 power + polkit, F9 task manager, F10 call interception | sleep PC from phone with approval; kill process from phone |
| **M4 — Media** (5 wk) | F13 webcam, F14 mic, F15 speaker, F11 mirroring both directions, F17 media control | Zoom sees "Zypherknot Cam"; mic tone loopback; mirroring 60 fps at ≤150 ms |
| **M5 — Advanced** (5 wk) | F12 virtual workspace **+ full monitor backends** (`xrandr --setmonitor`, wlroots virtual head, evdi option), F16 KVM cursor via libei/evdev + edge manager, F21 automations, F23 web portal, F24 theming | file dragged across screen boundary lands on tablet (X11 full; Wayland full on GNOME ≥46 / Plasma ≥6 via §14); portal drops file from iOS |
| **M6 — Hardening & release** (3 wk) | security review (TLS config, token entropy), perf budgets, packaging (§12: Flatpak + deb, APK), docs & first-run wizard | reproducible builds on 3 distros; clean cold-start UX |

**Total estimate:** ~27–30 developer-weeks for one experienced dev working both stacks (parallelizable: Android lead + Rust lead → ~16–18 calendar weeks), **including** the §14 upgrade paths for F12/F16. No cloud costs, no account systems — matches the product's zero-cloud premise. Scope is fixed at all 24 features; time is absorbed by the capability matrix and the §14 backends, not by cutting features.

---

## 10. Testing matrix

| Axis | Cases |
|---|---|
| Host session | X11 GNOME, X11 KDE, X11 XFCE, Wayland GNOME, Wayland KDE, Sway (wlroots), headless |
| Wayland/X11 tier probes (§14) | libei cursor injection on GNOME ≥46 + Plasma ≥6; Sway virtual head; `xrandr --setmonitor` on X11 (Nouveau/AMD/i915); evdi hotplug when installable |
| Distros | Ubuntu 24.04 LTS, Fedora 40, Arch, Debian 12 (PipeWire + PipeWire-Pulse on all) |
| Android | API 24 emulator, API 26, API 29, API 33, API 35; Pixel + one vendor-skin device (MIUI/OneUI) |
| Network | 2.4/5 GHz same-SSID, guest-network isolation (must fail gracefully + explain), AP-isolation, 1 GbE |
| Stress | 2 h mirroring soak, clipboard spam (100/s), 100 paired-file watchers, huge file (2 GB) resume mid-transfer |
| Security | MITM attempt with wrong cert (must reject), expired guest token replay (must 410), revoked device reconnect (must refuse) |

---

## 11. Risk register

| Risk | Impact | Mitigation |
|---|---|---|
| Wayland feature gaps stall M3/M5 | High | caps design from M0 (`KVM_FULL` / `KVM_TRACKPAD`); libei path (§14) covers modern compositors; XTest covers X11; clear UI labeling |
| evdi module fails to build (Secure Boot, DKMS breakage) | Medium (F12 Tier-2) | evdi is opt-in, never a hard dependency; detect at first-run and fall back to Tier-1 virtual workspace |
| v4l2loopback not packaged/secure-boot blocks DKMS | Medium (F13) | detect at first-run; offer `apt`/`dnf` path + manual instructions; feature gracefully disabled |
| Vendor skins kill the Android service | High (all Android features) | persistent-foreground + whitelist onboarding + health-check card |
| H.264 decode perf on old GPU | Medium | software fallback `ffmpeg`, adaptive bitrate/fps |
| Scope creep into relay/cloud | High | non-goals are contractual; WAN explicitly out of v1 |
| Portal ScreenCast consent fatigue | Medium | `restore_token` + cached session reattach UX |

---

## 12. Distribution & packaging (locked: personal APK + Flatpak/deb)

### 12.1 Android

- **Artifact:** universal APK (`minSdk 24`), signed with the maintainer's own upload key (no Play App Signing, no store metadata).
- **Format:** split-less APK (simplest sideload); APK size budget ≤ 45 MB (ML Kit/OCR models are Play-services optional → bundled only if the user enables Smart Scan).
- **Volley-equivalent update path:** in-app updater checks a static `version.json` served alongside the APK over plain HTTP + signature verification against the embedded signing cert (no cloud account; GitHub Releases is the distribution surface).
- Manifest must remain compatible with API 24 (no API 26+ calls without runtime guards; Oboe provides the audio abstraction).

### 12.2 Linux

- **deb** for Debian/Ubuntu (dpkg-deb in CI): ships `zypherknotd`, `zypherknot-ui`, `zypherknot-cli` (`/usr/bin/zypherknot`), systemd user unit, polkit rules, `.desktop` entries, hicolor icons, and the v4l2loopback setup wizard hook.
- **Flatpak** for distro-agnostic installs: runtime `org.freedesktop.Platform` 24.08 / `org.kde.Platform/Qt` base; portals are Flatpak-native (ScreenCast/RemoteDesktop come free inside the sandbox); pipewire + libei exposed via `--socket=wayland --socket=fallback-x11 --device=dri --filesystem=xdg-run/pipewire-0`.
- **Not shipped:** AppImage (portal + v4l2loopback interaction is messier outside a package manager), Snap (confinement friction).
- CI: `cargo build --release` + `cargo test`, DebCheck (`lintian`) for deb, `flatpak-builder --run` smoke tests on Fedora + Ubuntu runners.

### 12.3 v4l2loopback (F13 only) delivery

- Flatpak: bundled runtime extension or `flatpak install flathub org.freedesktop.Platform.VulkanLayer...`-style helper — realistically **out-of-sandbox**, so the wizard instructs `sudo apt install v4l2loopback-dkms` / `sudo dnf install v4l2loopback`, verifies with `modinfo`, then `modprobe` with the config snippet. If the module can't be installed (Secure Boot, no DKMS), F13 is marked degraded with an explanation — never a crash.

---

## 13. Decisions & remaining implementation-time choices

### Locked (v1.1, from stakeholder review)

1. Linux UI = **Qt6/QML** (Tauri/GTK4 rejected, §4).
2. v1 scope = **all 24 features**, degraded where the platform honestly requires it (§1.2).
3. Distribution = **personal APK + Flatpak/deb**, no store submissions (§12).
4. Name/URI = **"Zypherknot" branding** with `zypherknot://` URI scheme; keep the feature IDs F1–F24 as stable identifiers in code comments and docs.

### Still to be resolved during implementation (do not block M0)

| Choice | Default recommendation |
|---|---|
| Wayland libei deadline for F5/F16 | XTest at M3 (X11); libei path in M5 behind caps detection; evdev fallback last (§14.1) |
| Extended-display backend order | Tier-1 nested compositor first (Xvfb + WM); Tier-2 `xrandr --setmonitor` on X11, virtual head on wlroots, evdi as opt-in power-user path (§14.2) |
| Browser extension needed for F4 | ship extension in M2; accessibility fallback is acceptable for v1 |
| OCR engine for Smart Scan | ML Kit bundled-lite; Tesseract fallback for API 24-only devices |
| Multi-browser portal auth | PIN-per-portal default ON; LAN-boundary only by default |

The immediate next artifact (when you greenlight code) is **M0**: repo scaffold, proto schema, `zypherknotd` crate + systemd unit, Android app skeleton, mDNS discovery, QR pairing + SAS confirm.

---

## 14. Making F12 & F16 fully working (upgrade path)

**Answer: yes — both can reach full functionality.** The unifying insight: they stop being special cases once we build two shared engines. After that, "degraded" applies only to genuinely capability-limited compositors, and each remaining gap has a concrete closing mechanism.

### 14.0 Two shared engines change the economics

- **`display-engine`** — capture → damage tracking → H.264 (VA-API hw, ffmpeg sw fallback) → RTP transport → tablet decode, plus coordinate mapping for input routed back into the captured region. Consumers: **F11** (mirroring) and **F12** (extended).
- **`input-engine`** — pointer/keyboard/touch injection **+ absolute cursor tracking + edge manager**. Consumers: **F5** (touchpad/keyboard), **F16** (KVM), and tablet-side input for F12.

F12 becomes "display-engine + a monitor backend"; F16 becomes "input-engine + a cursor backend". Neither is a bespoke subsystem.

### 14.1 F16 — cross-device cursor (KVM): full on X11, full on modern Wayland, fallback everywhere

| Host session | Injection | Cursor-position source | Result |
|---|---|---|---|
| X11 (any driver) | XTest / XSendEvent | `XQueryPointer` (60 Hz poll) | **FULL** (already) |
| Wayland: GNOME >=46, KDE Plasma >=6.x | **libei** via `xdg-desktop-portal` RemoteDesktop | portal forwards **absolute pointer-motion events back to the app** (the same channel rustdesk / gnome-remote-desktop use) | **FULL** |
| Wayland: wlroots (Sway, Wayfire, labwc) | libei when the compositor exposes an EI server | output geometry + injected-motion echo | PARTIAL -> **FULL** if libei |
| Any session, root / `input` group | evdev grab of `/dev/input/eventN` + writes to `/dev/uinput` | our own delta tracking | **FULL**, degraded feel (no libinput accel; assumes a single physical mouse) |

Mechanics that make edge-crossing work:

1. **Edge detection** needs only screen geometry — already available from XRandR outputs or the ScreenCast stream metadata. Cursor at the right edge crossing right -> routing flips to Android; crossing back off the phone's left edge -> returns to host. An "edge glow" affordance makes the boundary discoverable.
2. **The Android half needs no OS API at all** — our app draws the cursor overlay, receives `InputPointer{abs}`, and sends its touches back. The Android side of F16 is already complete; only the host's *position read + injection* was ever in question.
3. **One backend serves two features:** the libei path also gives F5 (touchpad/keyboard) a Wayland story, so F16 and F5 are built once.
4. Caps advertise `KVM_FULL` vs `KVM_TRACKPAD`, so the UI never over-promises.
5. **Prior art (design references, not dependencies):** Barrier/Synergy — same architecture, and its Wayland support is exactly "libei or bust"; rustdesk / gnome-remote-desktop — proof the portal forwards pointer events; weylus — proof the tablet-as-input half works.

**Effort:** ~1.5 dev-weeks (libei path + edge manager) + ~1 dev-week (evdev fallback).

### 14.2 F12 — extended display: full via virtual monitors on X11/wlroots; evdi path for GNOME/KDE

| Host session | Virtual-monitor mechanism | Capture | Input | Result |
|---|---|---|---|---|
| X11 (RandR 1.5+) | `xrandr --newmode/--addmode` on a driver or dummy output + **`xrandr --setmonitor`** -> a *real* monitor the WM places windows on (drag/maximize work normally) | region capture covering the virtual monitor | XTest absolute in that region | **FULL** |
| X11 without setmonitor support (restrictive drivers) | **evdi kernel module** (open-source DisplayLink driver, Dkms) -> genuine connector + hotplug output | capture that output's region | XTest absolute | **FULL**, module needed |
| Wayland wlroots (Sway, Wayfire, labwc) | **virtual head** via the wlroots virtual-output protocol (the wayvnc approach) | dmabuf export / `ext-image-copy-capture` | libei absolute | **FULL** |
| GNOME / KDE Wayland | **evdi** output hotplug (compositors handle KMS hotplug; the ScreenCast portal's monitor picker may capture it - validate) | capture region | libei absolute | **FULL** with module |
| GNOME / KDE Wayland, no module | nested headless compositor (cage / sway `--headless`) as a launchable workspace | stream compositor | inject into that compositor | DEGRADED (current v1) |

Mechanics:

1. F12 = display-engine + **monitor backend**. Mirroring and extending share the encoder/transport; the incremental cost is monitor management and input-coordinate remapping into the monitor rectangle.
2. Damage tracking keeps a mostly-idle virtual monitor nearly free to stream; software cursor rendered on the tablet, hardware cursor overlay via VAAPI when available.
3. **Packaging:** evdi is an out-of-tree Dkms module — opt-in only, never a hard dependency. Secure Boot builds may refuse to load it; that's documented and falls back to the degraded tier.
4. **Prior art:** `xrandr --setmonitor` + x11vnc region-capture setups (the classic "fake monitor over VNC" pattern), Deskreen (virtual screen streamed to a browser sink), wayvnc (virtual head + streaming on wlroots), rustdesk / gnome-remote-desktop (portal input forwarding).

**Effort:** ~3-4 dev-weeks (setmonitor path + capture/inject + UX), +2 dev-weeks (evdi build/package path).

### 14.3 Version gates to validate at implementation time (M3/M5)

These are the hypotheses the tables above encode — they become the test matrix, not assumptions:

- libei + RemoteDesktop pointer-event forwarding: GNOME 46+, Plasma 6.x (exact floor to verify on hardware).
- `xrandr --setmonitor` requires xorg-server RandR 1.5 (1.20+); NVIDIA proprietary RandR-1.5 emulation varies — verify per driver.
- evdi module + compositor hotplug behaviour on GNOME/KDE, and whether the ScreenCast portal can target a newly hotplugged output.

### 14.4 Estimate impact

| Item | Before | After |
|---|---|---|
| F16 full (libei + evdev) | X11-only | +2.5 dev-weeks |
| F12 full (setmonitor / virtual head / evdi) | degraded | +5 dev-weeks |
| **Total** | **~24 dev-weeks** | **~27-30 dev-weeks** |

The no-module GNOME/KDE-Wayland case keeps the v1 degraded tier, so nothing is lost by trying — the tiers are additive.
