# Zypherknot

**Local-first, peer-to-peer, zero-cloud** cross-device utility: a Linux PC and
one or more Android 7.0+ devices behave as a single connected hardware
environment — clipboard, notifications, files, remote control, screen
mirroring, virtual devices, and a seamless cross-device cursor.

> **Status: M0 (skeleton).** Pairing and discovery land first; features follow
> the milestone plan in [`docs/Zypherknot-Blueprint.md`](docs/Zypherknot-Blueprint.md).
> Nothing here is production-ready yet — no releases, no signed keys.

## Ground rules

- **No cloud, no accounts, no telemetry.** All traffic stays on the LAN, encrypted
  with TLS 1.3. Pairing is zero-trust: manual approval on both devices.

**Owner / developer / maintainer:** Arush Shakya — this identity is authoritative
for the MIT license, crate metadata, and every future package manifest (deb
`Maintainer:`, Flatpak maintainer, Android about screen).
- **Minimum RAM is a design constraint, not an afterthought.** Always-on daemon
  budget: ≤ 12 MB idle. See [`docs/MEMORY_BUDGET.md`](docs/MEMORY_BUDGET.md).
- **Honest degradation.** Features that the platform genuinely limits (Wayland
  input, extended display) ship with visible capability flags, never fake support.

## Repository layout

```
crates/core/     zk-core  — protocol, identity, discovery, transport primitives
crates/daemon/   zkd      — Linux host daemon (systemd --user unit)
crates/cli/      (removed — the GNOME UI is the only desktop interface)
android/         Kotlin app (gradle) — APKs built via GitHub Actions
proto/           control-plane protobuf schema (codegen, no hand-rolled frames)
packaging/       local .deb build (debhelper-free, plain dpkg-deb)
scripts/         dev + build helpers
docs/            blueprint, memory budget
.github/         APK + release CI
```

## Build & run

Prerequisite for the Rust workspace: `protoc` (protobuf-compiler, used by
`prost-build` to codegen `proto/control.proto`). On Debian/Ubuntu:
`sudo apt install protobuf-compiler`, or point prost-build at a downloaded
binary with `PROTOC=/path/to/bin/protoc cargo build`.

```sh
cargo build                     # workspace: zk-core, zkd, zypherknot-ui
cargo test                      # unit tests (bounded types, cap bits, daemon e2e)
cargo run -p zkd                # host daemon: mDNS announce + TLS listener + pairing
```

Local `.deb` (packages `zkd` + the GNOME client + systemd unit + polkit rules):

```sh
scripts/build-deb.sh            # -> dist/zypherknot_1.0.1_amd64.deb
sudo dpkg -i dist/zypherknot_1.0.1_amd64.deb
systemctl --user enable --now zypherknotd
```

## Releases

Tag a commit and push the tag; GitHub Actions builds both artifacts and
publishes the release (`.github/workflows/release.yml`):

```sh
git tag v1.0.1 && git push origin v1.0.1
```

- `zypherknot_<version>_amd64.deb` — daemon + GNOME client (GTK4/libadwaita)
- `app-release-unsigned.apk` — the Android client, release build (unsigned until signing secrets are added; the debug APK stays a workflow artifact)

The design language both clients share is pinned in `docs/DESIGN.md`; what
changed in each release is in `docs/CHANGELOG.md`; pairing
is QR-first (the host shows the QR, the phone app scans it).

The logo is generated, not hand-copied: `assets/logo/render.py` renders the
same mark for Linux (`hicolor` icons in the `.deb`, the GTK sidebar header) and
Android (adaptive icon). See `assets/logo/README.md`.

Linux UI — the GNOME client (GTK4 + libadwaita, Rust) is the only desktop
interface; all commands are reachable from it:

```sh
cargo run -p zypherknot-ui      # talks to zkd over the local Unix socket
```

Building it needs the GTK4 dev packages (`libgtk-4-dev libadwaita-1-dev`
and their dependencies); the resulting binary only needs the runtime libs
every GNOME desktop already ships. GNOME is the target — X11 sessions work
through GTK but are untested.

Android APK — built by GitHub Actions (`.github/workflows/android.yml`);
locally, with an Android SDK present:

```sh
cd android && ./gradlew assembleDebug test
```

Release profile (used for packaging): `lto = true`, `codegen-units = 1`,
`panic = "abort"`, `strip = true`.

## Pairing (M0)

1. `systemctl --user start zypherknotd` (or run `zkd` directly).
2. Open the GNOME client → **Devices** → **Pair a new device**. A QR and a
   6-digit code appear, valid for 120 seconds.
3. On the phone, open the Zypherknot app → **Devices** → **Scan QR**, or paste
   the `zypherknot://pair?...` link.
4. Compare the code and the words on both sides, then approve in the client.

The Android app accepts the link from any scanner (the `zypherknot://pair`
scheme is registered in its manifest), so nothing depends on a specific
scanner being installed.

The QR code doubles as the out-of-band check: a client presenting the matching
6-digit code pairs automatically; without it, the code + short authentication
string must be compared and approved from the CLI. Every command accepts
`--json` for scripting, and `zkd` announces itself over mDNS — cooperatively
sharing `:5353` with avahi/systemd-resolved/kdeconnectd (`SO_REUSEADDR` +
`SO_REUSEPORT` with fallback).

Clipboard (F1) is live: `zkd` watches the X11 clipboard (XFIXES) and pushes
changes to paired devices, and accepts device pushes by taking selection
ownership so ordinary apps can read them (`ZKD_CLIP_TRACE=1` traces the
handshake). Wayland sessions without XWayland report `unavailable` honestly
rather than pretending (wlroots data-control lands later).

File transfer keeps two planes on purpose: the control plane negotiates
(offer, digest, accept) and a separate TLS data plane (`:47892`) streams
64 KiB chunks with `FileChannelHello` + resume offsets; received files are
digest-verified and promoted out of a `.part` file into
`~/Downloads/zypherknot`. Browser handoff opens device-sent URLs with
`xdg-open` (http(s) only — a LAN peer cannot make the desktop open local
files).

M1 completes the core-sync set: notification mirroring posts device
notifications to the desktop (with reply actions wired back), battery is a
live dashboard (host `/sys` + device reports), and find-my-device beeps the
host on request.

## Roadmap (milestones from the blueprint)

| Phase | Focus | Status |
|---|---|---|
| M0 | Skeleton: repo, proto schema, identity, mDNS discovery, TLS control plane, QR pairing + SAS confirm | **done** |
| M1 | Core sync: clipboard **(F1)**, notifications **(F2)**, find-device **(F19)**, battery **(F20)** | **done** |
| M2 | File transfer **(F3)**, browser handoff **(F4)**, quick actions (F22) | **in progress** |
| M3 | Control: touchpad/keyboard, presentation, smart buttons, power, tasks, calls | planned |
| M4 | Media: webcam, virtual mic, wireless speaker, screen mirroring | planned |
| M5 | Advanced: extended display, KVM cursor, automations, portal, theming | planned |
| M6 | Hardening + packaging (.deb local, APK via CI) | planned |

## License

MIT — see [LICENSE](LICENSE).