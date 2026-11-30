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

## Build & run (M0 skeleton)

Prerequisite for the Rust workspace: `protoc` (protobuf-compiler, used by
`prost-build` to codegen `proto/control.proto`). On Debian/Ubuntu:
`sudo apt install protobuf-compiler`, or point prost-build at a downloaded
binary with `PROTOC=/path/to/bin/protoc cargo build`.

```sh
cargo build                     # workspace: zk-core, zkd, zypherknot
cargo test                      # unit tests (bounded types, cap bits)
cargo run -p zkd                # banner for now; mDNS announce lands in M0.4
cargo run -p zypherknot version
```

Release profile (used for packaging): `lto = true`, `codegen-units = 1`,
`panic = "abort"`, `strip = true`.

## Roadmap (milestones from the blueprint)

| Phase | Focus | Status |
|---|---|---|
| M0 | Skeleton: repo, proto schema, identity, mDNS discovery, TLS control plane, QR pairing + SAS confirm | **in progress** |
| M1 | Core sync: clipboard, notification mirroring, find-device, battery | planned |
| M2 | Files + browser handoff + quick actions | planned |
| M3 | Control: touchpad/keyboard, presentation, smart buttons, power, tasks, calls | planned |
| M4 | Media: webcam, virtual mic, wireless speaker, screen mirroring | planned |
| M5 | Advanced: extended display, KVM cursor, automations, portal, theming | planned |
| M6 | Hardening + packaging (.deb local, APK via CI) | planned |

## License

MIT — see [LICENSE](LICENSE).