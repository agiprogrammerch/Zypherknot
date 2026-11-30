Packaging notes.

- **deb (built locally):** plain `dpkg-deb` pipeline, no debhelper runtime
  dependencies. Build via `scripts/build-deb.sh` (landing with M6).
  Ships: `zkd`, `zypherknot`, `zypherknot-ui`, systemd user unit,
  polkit rules, `.desktop` entries, icons.
- **APK (built via GitHub Actions):** see `.github/workflows/`.

Signing keys are never committed (see root `.gitignore`).