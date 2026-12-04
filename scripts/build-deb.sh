#!/usr/bin/env bash
# Build the local .deb package (plain dpkg-deb - no debhelper dependencies).
#
# Usage:  scripts/build-deb.sh
# Output: dist/zypherknot_v<version>_amd64.deb
# A git tag (v1.0.1) publishes both the .deb and the APKs: see
# .github/workflows/release.yml
#
# Environment overrides:
#   PROTOC            path to protoc (prost codegen; apt: protobuf-compiler)
#   ZKD_DEB_VERSION   package version (default: 1.0.1)
#   ZKD_DEB_EMAIL     maintainer email (default: git config user.email)
#
# Signing keys never enter this script or the repo (see packaging/README.md).

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PKG="zypherknot"
VERSION="${ZKD_DEB_VERSION:-1.0.1}"
ARCH="amd64"
EMAIL="${ZKD_DEB_EMAIL:-$(git -C "$ROOT" config user.email 2>/dev/null || echo "maintainer@zypherknot.local")}"
DIST="$ROOT/dist"
STAGE="$DIST/stage"
DEB="$DIST/zypherknot_v${VERSION}_${ARCH}.deb"

say() { printf '\033[1m==>\033[0m %s\n' "$*"; }
die() { printf '\033[31merror:\033[0m %s\n' "$*" >&2; exit 1; }

# --- toolchain ---------------------------------------------------------------
command -v cargo >/dev/null || die "cargo not found (install the Rust toolchain)"
command -v dpkg-deb >/dev/null || die "dpkg-deb not found (Debian/Ubuntu host required)"
if [ -n "${PROTOC:-}" ]; then
  [ -x "$PROTOC" ] || die "PROTOC=$PROTOC is not executable"
elif command -v protoc >/dev/null; then
  PROTOC="$(command -v protoc)"
else
  die "protoc is required for proto codegen: 'sudo apt install protobuf-compiler' or set PROTOC=/path/to/protoc"
fi
export PROTOC

# --- build (release profile: lto, strip, panic=abort) ------------------------
# The GNOME UI needs the GTK4 dev packages; the daemon and CLI do not. Build
# what this machine can, and stage the UI only when it was actually built --
# a missing dev package must never ship a stale binary.
UI_AVAILABLE=0
if pkg-config --exists gtk4 2>/dev/null && pkg-config --exists libadwaita-1 2>/dev/null; then
    UI_AVAILABLE=1
    say "building release binaries + GNOME UI (protocol codegen via $PROTOC)"
    ( cd "$ROOT" && cargo build --release --workspace )
    [ -x "$ROOT/target/release/zypherknot-ui" ] || die "UI expected after a successful build"
else
    say "GTK4 dev packages not found: building daemon + CLI only"
    say "  (for the UI: sudo apt install libgtk-4-dev libadwaita-1-dev)"
    ( cd "$ROOT" && cargo build --release -p zkd )
fi

[ -x "$ROOT/target/release/zkd" ] || die "zkd binary missing after build"
# The CLI crate is gone (the GNOME UI is the only desktop interface); a
# stale zypherknot binary from an older tree must never satisfy a check.
if [ "$UI_AVAILABLE" = "1" ]; then
    [ -x "$ROOT/target/release/zypherknot-ui" ] || die "zypherknot-ui binary missing after build"
fi

# --- staging tree ------------------------------------------------------------
say "staging package tree"
rm -rf "$STAGE" "$DEB"
mkdir -p "$STAGE/DEBIAN" "$STAGE/usr/bin" \
         "$STAGE/usr/lib/systemd/user" \
         "$STAGE/usr/share/polkit-1/rules.d" \
         "$STAGE/usr/share/doc/$PKG" \
         "$STAGE/etc/xdg/autostart"

install -Dm755 "$ROOT/target/release/zkd"          "$STAGE/usr/bin/zkd"
if [ "$UI_AVAILABLE" = "1" ]; then
    install -Dm755 "$ROOT/target/release/zypherknot-ui" "$STAGE/usr/bin/zypherknot-ui"
    install -Dm644 "$ROOT/packaging/desktop/zypherknot-ui.desktop" \
                     "$STAGE/usr/share/applications/zypherknot-ui.desktop"
    # The brand mark, in the hicolor theme (so the .desktop Icon=zypherknot
    # resolves everywhere a theme is installed, not just GNOME).
    for size in 48 128 256; do
        install -Dm644 "$ROOT/assets/logo/zypherknot-mark-${size}.png" \
            "$STAGE/usr/share/icons/hicolor/${size}x${size}/apps/zypherknot.png"
    done
    install -Dm644 "$ROOT/assets/logo/zypherknot-mark.svg" \
        "$STAGE/usr/share/icons/hicolor/scalable/apps/zypherknot.svg"
fi
install -Dm644 "$ROOT/packaging/systemd/zypherknotd.service" \
                 "$STAGE/usr/lib/systemd/user/zypherknotd.service"
# XDG autostart: GNOME Sessions honour this even where systemd --user enable
# could not run (e.g. no active user session at install time).
install -Dm644 "$ROOT/packaging/autostart/zypherknotd.desktop" \
                 "$STAGE/etc/xdg/autostart/zypherknotd.desktop"
install -Dm644 "$ROOT/packaging/polkit/org.freedesktop.login1.rules" \
                 "$STAGE/usr/share/polkit-1/rules.d/org.freedesktop.login1.rules"
# A ufw application profile, so a host with ufw active can open exactly the
# three ports Zypherknot needs with one command:
#     sudo ufw allow zypherknot
# The rule is *not* enabled at install time: opening firewall ports is the
# user's decision, and the clients say so when they cannot connect.
install -Dm644 "$ROOT/packaging/ufw/zypherknot" \
                 "$STAGE/etc/ufw/applications.d/zypherknot"
install -Dm644 "$ROOT/README.md"  "$STAGE/usr/share/doc/$PKG/README.md"
install -Dm644 "$ROOT/LICENSE"    "$STAGE/usr/share/doc/$PKG/copyright"
if [ -f "$ROOT/docs/CHANGELOG.md" ]; then
    install -Dm644 "$ROOT/docs/CHANGELOG.md" "$STAGE/usr/share/doc/$PKG/changelog"
fi

if [ "$UI_AVAILABLE" = "1" ]; then
    DEPENDS_UI=", libgtk-4-1 (>= 4.14), libadwaita-1-0 (>= 1.6)"
else
    DEPENDS_UI=""
fi

if [ "$UI_AVAILABLE" = "1" ]; then
    UI_DESC=", and the GNOME UI (GTK4 + libadwaita)"
else
    UI_DESC=""
fi

# The ufw profile is configuration a user may edit: dpkg should ask before
# overwriting it on upgrade, never silently.
cat > "$STAGE/DEBIAN/conffiles" <<EOF
/etc/ufw/applications.d/zypherknot
EOF

# Installed-Size: measured from the staged tree (KiB), not guessed.
INSTALLED_SIZE="$(du -k -s "$STAGE" | cut -f1)"

cat > "$STAGE/DEBIAN/control" <<EOF
Package: $PKG
Version: $VERSION
Architecture: $ARCH
Maintainer: Arush Shakya <$EMAIL>
Homepage: https://github.com/zypherknot/zypherknot
Section: net
Priority: optional
Installed-Size: ${INSTALLED_SIZE}
Depends: libc6 (>= 2.35)$DEPENDS_UI
Description: Local-first cross-device ecosystem (Linux host daemon)
 Zypherknot connects Android devices to this machine over the local
 network: TLS 1.3 control plane, zero-cloud, zero-account pairing via
 QR + short authentication string. This package ships the host daemon
 (zkd, a systemd user service)$UI_DESC
EOF

cat > "$STAGE/DEBIAN/postinst" <<'EOF'
#!/bin/sh
set -e
if [ "$1" = "configure" ]; then
  systemctl daemon-reload >/dev/null 2>&1 || true
  if [ -n "${SUDO_UID:-}" ]; then RUID="$SUDO_UID"; else RUID="$(id -u)"; fi
  if [ -d "/run/user/$RUID" ]; then
    XDG_RUNTIME_DIR="/run/user/$RUID" systemctl --user daemon-reload >/dev/null 2>&1 || true
    XDG_RUNTIME_DIR="/run/user/$RUID" systemctl --user enable zypherknotd.service >/dev/null 2>&1 || true
    echo "zypherknot installed; zypherknotd user service enabled."
  else
    echo "zypherknot installed. Enable the daemon with: systemctl --user enable --now zypherknotd"
  fi
  # GNOME Sessions also honour /etc/xdg/autostart on the next login.
  echo "  (XDG autostart entry installed for GNOME Sessions)"
  # The launcher icon ships in hicolor: refresh its cache, or desktops keep
  # showing the previous (or no) icon until something else rebuilds it.
  for cache_tool in gtk4-update-icon-cache gtk-update-icon-cache update-icon-caches; do
    if command -v "$cache_tool" >/dev/null 2>&1; then
      "$cache_tool" -q -t -f /usr/share/icons/hicolor >/dev/null 2>&1 || true
      break
    fi
  done
  # If the host runs ufw, phones cannot reach the control plane until the
  # profile is allowed. Say so once, with the one command that fixes it.
  if command -v ufw >/dev/null 2>&1 && ufw status 2>/dev/null | grep -q "^Status: active"; then
    echo "  ufw is active on this machine. To let phones connect, run:"
    echo "    sudo ufw allow zypherknot"
  fi
fi
EOF

cat > "$STAGE/DEBIAN/prerm" <<'EOF'
#!/bin/sh
set -e
if [ "$1" = "remove" ]; then
  if [ -n "${SUDO_UID:-}" ]; then RUID="$SUDO_UID"; else RUID="$(id -u)"; fi
  if [ -d "/run/user/$RUID" ]; then
    XDG_RUNTIME_DIR="/run/user/$RUID" systemctl --user stop zypherknotd.service >/dev/null 2>&1 || true
    XDG_RUNTIME_DIR="/run/user/$RUID" systemctl --user disable zypherknotd.service >/dev/null 2>&1 || true
  fi
fi
EOF

chmod 755 "$STAGE/DEBIAN/postinst" "$STAGE/DEBIAN/prerm"

# --- checksums (dpkg-compliant: './'-prefix stripped) ------------------------
( cd "$STAGE" && find . -type f ! -path "./DEBIAN/*" -exec md5sum {} + ) \
  | sed 's| \./| |' > "$STAGE/DEBIAN/md5sums"

# --- build + verify ----------------------------------------------------------
say "building $DEB"
dpkg-deb --build --root-owner-group "$STAGE" "$DEB" >/dev/null

say "package metadata"
dpkg-deb --info "$DEB" | sed -n '1,12p'
say "package contents"
dpkg-deb --contents "$DEB"

say "done: $DEB"