#!/bin/sh
# Linux packages of the computer's own architecture from a release build:
#   target/release/pult_<version>_<arch>.deb       — Debian, Ubuntu and their relatives
#   target/release/pult-<version>-<arch>.tar.gz    — any other distribution: unpack into /usr/local or ~/.local
# The binary needs the glibc of the system it is built on or newer, so releases are built on an old one
# (.github/workflows/linux.yml).
set -eu
cd "$(dirname "$0")/.."
export RUSTFLAGS="--remap-path-prefix=$HOME=/build --remap-path-prefix=$PWD=/pult"
export CFLAGS="-ffile-prefix-map=$HOME=/build -ffile-prefix-map=$PWD=/pult"
export CXXFLAGS="$CFLAGS"
cargo build --release --locked
BIN=target/release/pult
if grep -a -q -F "$HOME/" "$BIN"; then echo "the binary still holds paths from this computer"; exit 1; fi
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
case "$(uname -m)" in
  x86_64) ARCH=amd64 ;;
  aarch64) ARCH=arm64 ;;
  *) echo "no packages for $(uname -m)"; exit 1 ;;
esac
# The newest glibc symbol the binary asks for is the oldest glibc it runs on.
GLIBC=$(grep -a -o 'GLIBC_2\.[0-9]*' "$BIN" | sort -t. -k2 -n -u | tail -1 | sed 's/GLIBC_//')

STAGE=$(mktemp -d)
trap 'rm -rf "$STAGE"' EXIT
tree() { # <prefix>
  install -Dm755 "$BIN" "$1/bin/pult"
  install -Dm644 assets/linux/io.hitkey.pult.desktop "$1/share/applications/io.hitkey.pult.desktop"
  install -Dm644 assets/linux/pult.svg "$1/share/icons/hicolor/scalable/apps/io.hitkey.pult.svg"
}

tree "$STAGE/deb/usr"
mkdir -p "$STAGE/deb/DEBIAN"
cat > "$STAGE/deb/DEBIAN/control" <<CONTROL
Package: pult
Version: $VERSION
Architecture: $ARCH
Maintainer: Pult <https://github.com/hitkey-io/pult>
Section: devel
Priority: optional
Installed-Size: $(du -sk "$STAGE/deb/usr" | cut -f1)
Depends: libc6 (>= $GLIBC), libgcc-s1, libstdc++6, libfontconfig1, libfreetype6, libwayland-client0, libxkbcommon0, libxkbcommon-x11-0, libxcb1, libvulkan1, fonts-dejavu-core, xdg-utils
Recommends: mesa-vulkan-drivers, git, xdg-desktop-portal
Homepage: https://github.com/hitkey-io/pult
Description: One window for your Claude Code sessions
 Keeps several projects going in Claude Code at once: one window, one session
 per project, all of them running side by side. Needs Claude Code.
CONTROL
DEB="target/release/pult_${VERSION}_$ARCH.deb"
dpkg-deb --root-owner-group --build "$STAGE/deb" "$DEB" >/dev/null

NAME="pult-$VERSION-$ARCH"
tree "$STAGE/$NAME"
TAR="target/release/$NAME.tar.gz"
tar -C "$STAGE" --owner=0 --group=0 --numeric-owner -czf "$TAR" "$NAME"
echo "$DEB"
echo "$TAR"
