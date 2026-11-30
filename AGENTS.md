# Zypherknot — environment facts (authoritative for every session)

## Device identity

- The Linux username on this device is exactly **`agi_programmer`**
  (a-g-i-_-p-r-o-g-r-a-**m**-**m**-e-r). Home: `$HOME = /home/agi_programmer`.
- Known misspellings that must never appear in a path, command, or file:
  - `agi_programer` (missing the second `m` in "programmer")
  - `agi_prgrammer` (missing the `o` in "programmer")
- Always resolve dynamically — `$HOME`, `~`, `$(whoami)` — never hardcode.

## Project facts

- Owner / developer / maintainer: **Arush Shakya** (see `README.md` — the
  canonical identity record; git email `agiprogrammer@protonmail.com`).
- Repo root: `/home/agi_programmer/Zypherknot` (git repo, `main` branch).
- Project name: **Zypherknot**; daemon `zkd`, CLI `zypherknot`,
  URI scheme `zypherknot://`.

## Local build expectations (durable facts)

- Rust workspace needs `protoc` for prost codegen (`sudo apt install
  protobuf-compiler`, or `PROTOC=/path/to/protoc cargo build`).
- Android builds need a JDK 17+ (CI uses temurin 17) and an Android SDK;
  locally the sandbox provides JDK 21 at `/usr/lib/jvm/java-21-openjdk-amd64`
  and a provisioned SDK under `/tmp/opencode/android-sdk` — **`/tmp` is
  ephemeral** (wiped by restarts); re-provision rather than assume it exists.
- APK is built by GitHub Actions; the `.deb` is built locally with
  `scripts/build-deb.sh`.
- Bash/JS/cargo commands should `cd` into paths derived from `$PWD`/`$HOME`;
  if path resolution by name starts failing, fall back to the inherited cwd or
  `$(whoami)`-derived paths rather than retyping the username by hand.