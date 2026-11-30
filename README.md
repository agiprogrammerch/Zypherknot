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
crates/cli/      zypherknot — CLI (/usr/bin/zypherknot)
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
cargo build                     # workspace: zk-core, zkd, zypherknot
cargo test                      # unit tests (bounded types, cap bits, daemon e2e)
cargo run -p zkd                # host daemon: mDNS announce + TLS listener + pairing
cargo run -p zypherknot version # CLI (talks to zkd over the local UDS)
```

Local `.deb` (packages `zkd` + `zypherknot` + systemd unit + polkit rules):

```sh
scripts/build-deb.sh            # -> dist/zypherknot_0.1.0_amd64.deb
sudo dpkg -i dist/zypherknot_0.1.0_amd64.deb
systemctl --user enable --now zypherknotd
```

Linux UI — GNOME client (GTK4 + libadwaita, Rust):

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

```sh
systemctl --user start zypherknotd     # or: zkd
zypherknot pair                        # prints the pairing URI + 6-digit code
# open zypherknot://pair?... on the phone (scan QR / paste link)
zypherknot status                      # daemon, session, paired devices
zypherknot pending                     # pairings awaiting your approval
zypherknot approve <fingerprint>       # approve after comparing code + authenticator
zypherknot devices                     # list paired devices
zypherknot revoke <fingerprint>        # durable revocation
    zypherknot clip send <text>            # set the host clipboard (+ push to devices)
    zypherknot clip history                # recent clipboard entries
    zypherknot send <path>             # offer a file to a paired device (F3)
    zypherknot transfers               # live file transfers
    zypherknot url <link>              # hand a web page to paired devices (F4)
```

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