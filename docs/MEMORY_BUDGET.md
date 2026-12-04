# Zypherknot Memory Budget

Zypherknot is an **always-on** daemon plus a phone client. RAM is a first-class
constraint: the daemon sits in memory all day and the phone app competes with
everything else on the device. This document is the budget every milestone is
checked against.

## RSS budgets

| Component | Scenario | Budget |
|---|---|---|
| `zkd` daemon | idle, one paired device | **≤ 12 MB** |
| `zkd` daemon | F11 1080p60 mirror + F15 audio, hw encode/decode | **≤ 60 MB** |
| Android app | all services bound, idle | **≤ 90 MB** |
| Android app | F11 mirroring 1080p active | **≤ 180 MB** |
| Web portal | serving one drop | **≤ 25 MB** |

Budgets are ceilings, not targets. CI reports RSS (`VmHWM`) and fails on regressions.

## Hard rules (why these numbers are reachable)

1. **No VM runtimes.** No JVM, .NET, Electron/Chromium anywhere in the product.
   Rust daemon + Qt6/QML UI + Kotlin/Compose Android app.
2. **One thread when idle.** `tokio` current-thread runtime; no worker pools
   spawned "just in case". Threads are created for media pipelines only, and
   torn down when the feature stops.
3. **Bounded everything.** Every queue, buffer, and history is capacity-capped:
   - frame pool (reused buffers, never malloc-per-frame),
   - `tokio::sync::mpsc::channel(N)` with explicit N, never unbounded,
   - clipboard history: 50 items, each entry capped at 2 MiB (`CLIP_IMAGE_MAX_BYTES`) and the whole history capped at 8 MiB (`HISTORY_TOTAL_BYTES`), oldest evicted first,
   - file transfer: streaming chunked I/O, never whole-file buffers.
4. **Streaming media, never frame-stash.** Capture → encode → send as a
   pipeline with bounded buffers in between; no accumulation queues.
5. **Dependency discipline.** Each new crate is justified in review and measured.
   `rustls` + `ring` over OpenSSL bindings; `prost` (serde-free) for protobuf;
   `hyper` for the portal only; `rusqlite` bundled for M1+.
6. **Feature-gated compilation.** Flags off by default compile to nothing;
   the deb ships a lean base install.
7. **No busy polling.** Timers ≥ 250 ms; the Wayland clipboard-watch fallback
   uses 250 ms polling by design (documented), never tighter.
8. **Release profile:** `lto = true`, `codegen-units = 1`, `panic = "abort"`,
   `strip = true` — smaller binaries, fewer mapped pages, faster cold start.
9. **Lazy module init.** Sensors, cameras, displays and audio sinks open only
   when a feature is activated, and close on teardown.
10. **Android specifics.** No Play-services binaries; ML Kit OCR (Smart Scan)
    ships as an optional on-demand download, not a base dependency.

## Measurement

- Linux: `/proc/self/status` (`VmRSS`, `VmHWM`) sampled by a `zkd` `status`
  subcommand; `systemd-cgtop` for field checks.
- Android: `dumpsys meminfo <pkg>` + `Debug.getPss()` in the about screen.
- Both are wired into the M6 perf-budget milestone of the blueprint (§9).