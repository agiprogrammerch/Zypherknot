Packaging notes.

- **deb (built locally):** `scripts/build-deb.sh` → `dist/zypherknot_<ver>_amd64.deb`
  via plain `dpkg-deb` (no debhelper). Ships: `zkd`, `zypherknot` CLI,
  systemd user unit (`zypherknotd.service`), polkit power rules, docs.
  Verified locally: metadata, md5sums, postinst/prerm all check out.
- `systemd/zypherknotd.service` — user unit (Type=simple, Restart=on-failure,
  OOMScoreAdjust, log rate limits).
- `polkit/org.freedesktop.login1.rules` — power actions (F8) for local,
  active sessions; the pairing approval gate lives inside zkd, not in polkit.
- `udev/` — stable v4l2loopback numbering for F13 (arrives with M4).
- **APK (built via GitHub Actions):** see `.github/workflows/`.

Signing keys are never committed (see root `.gitignore`).

Package ownership: **Arush Shakya** is the canonical owner/developer identity for
all package metadata (this is the single source of truth; use it in the deb
`Maintainer:` field, Flatpak maintainer, and app about screens).