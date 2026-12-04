# Changelog

All notable changes to Zypherknot. Dates are `YYYY-MM-DD`.

## 1.0.1 — 2026-12-04

### Added
- **QR pairing, end to end.** The GNOME client renders the pairing URI as a QR
  (`crates/ui/src/qr.rs`, pure-Rust `qrcode` encoder → RGBA → `gdk::MemoryTexture`);
  the Android client has an in-app camera scanner (**Scan QR**, bundled zxing) and
  accepts `zypherknot://pair?...` links from any scanner.
- **Every LAN address is offered when pairing** (`lan_addresses()` in the daemon):
  a host with two Wi-Fi adapters has one address per network, and the phone is on
  only one of them. The client shows the primary code plus the other networks
  behind an expander.
- **A working control-plane client on Android** (`core/Wire.kt` + `ControlClient.kt`):
  TLS with the certificate pinned to the QR's fingerprint, the
  `PairRequest`/`PairChallenge`/`PairResult` handshake, and a keepalive.
- **A logo**, generated from one geometry (`assets/logo/render.py`): two
  interlocking rings with a node, in the brand teal. Shipped as hicolor icons in
  the `.deb` (what `Icon=zypherknot` resolves to) and as an Android adaptive icon.
- A `ufw` profile in the `.deb` (`/etc/ufw/applications.d/zypherknot`) so a host
  firewall can be opened with one command; the installer says so when `ufw` is
  active.
- A measured `Installed-Size`, `conffiles` for the ufw profile, a shipped
  `changelog`, and an icon-cache refresh in `postinst`.

### Fixed
- The release APK was **unsigned** (`signingConfigs.findByName("release")` matched
  nothing) — Android refused to install it. It is now always signed: a CI keystore
  when the secrets exist, the debug key otherwise.
- A stale `.github/README.md` was what GitHub rendered as the repository README.
- `build-deb.sh` required the removed CLI binary; a leftover one could satisfy it.
- The daemon's pairing offer carried only the default-route address.
- The Revoke and Send-file buttons addressed devices by the *shortened*
  fingerprint, so the daemon answered "no such device" and nothing happened.
- `docs/DESIGN.md` and `README.md` documented the actual pairing steps, the
  release flow and the logo pipeline.

## 1.0.0 — earlier

M0-M5: protocol schema, device identity, mDNS discovery, TLS transport, pairing,
daemon (input, power, tasks, calls), media (virtual display, cross-device input,
screen mirroring, wireless audio, mic routing, media control), automations and
theming, CI packaging (APK workflow + local .deb), the GNOME client, and the
Android client skeleton. See `git log` for the full history.
