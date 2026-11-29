#!/bin/sh
# Publish a build of fclaude for Pult to install: the binary goes to a GitHub release of this repository, and
# fclaude.json on the gh-pages branch (https://pult.hitkey.io/fclaude.json) points to the latest one.
#   FCLAUDE_SRC=<fclaude checkout> sh ./scripts/publish-fclaude.sh [notes-file]
# The build is made from the checkout's last commit, never from its working files.
# The version is fclaude's own (`fclaude --version`) and the number of its commits: 2.1.332-418.
set -eu
cd "$(dirname "$0")/.."
REPO=hitkey-io/pult
SRC=${FCLAUDE_SRC:?set FCLAUDE_SRC to the fclaude checkout}
NOTES=${1:-}
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

COMMIT=$(git -C "$SRC" rev-parse HEAD)
BUILD=$(git -C "$SRC" rev-list --count HEAD)
git -C "$SRC" archive "$COMMIT" | tar -x -C "$WORK"
# Build paths must not carry the builder's home folder into a public binary.
REMAP="--remap-path-prefix=$WORK=/fclaude --remap-path-prefix=$HOME=/home"
(cd "$WORK" && RUSTFLAGS="${RUSTFLAGS:-} $REMAP" CARGO_TARGET_DIR="$WORK/target" cargo build --release --quiet)
BIN="$WORK/target/release/fclaude"
# Refuse to publish a binary that still names the builder (user name, home folder, git author).
printf '%s\n' "$HOME" "$(id -un)" "$(id -F 2>/dev/null)" "$(git config user.name)" | grep -v '^$' > "$WORK/private"
LEAKS=$(strings -n 6 "$BIN" | grep -i -F -f "$WORK/private" | sort -u || true)
if [ -n "$LEAKS" ]; then
    echo "refusing to publish: the binary contains private strings:" >&2
    echo "$LEAKS" | cut -c1-160 >&2
    exit 1
fi
codesign --force -s - "$BIN" 2>/dev/null || true
BASE=$("$BIN" --version | awk '{print $1}')
VERSION="$BASE-$BUILD"
TAG="fclaude-$VERSION"

mkdir -p "$WORK/out"
cp "$BIN" "$WORK/out/fclaude"
(cd "$WORK/out" && ditto -c -k --norsrc --noextattr fclaude fclaude-macos.zip)
ZIP="$WORK/out/fclaude-macos.zip"
SHA=$(shasum -a 256 "$ZIP" | cut -d' ' -f1)
SIZE=$(stat -f %z "$ZIP")

if [ -n "$NOTES" ]; then
    gh release create "$TAG" "$ZIP" --repo "$REPO" --title "fclaude $VERSION" --notes-file "$NOTES" --prerelease --latest=false
else
    gh release create "$TAG" "$ZIP" --repo "$REPO" --title "fclaude $VERSION" --notes "fclaude $VERSION" --prerelease --latest=false
fi

PAGES="$WORK/pages"
git clone --quiet --depth 1 --branch gh-pages "https://github.com/$REPO.git" "$PAGES"
python3 -I - "$PAGES/fclaude.json" "$VERSION" "$SHA" "$SIZE" "https://github.com/$REPO/releases/download/$TAG/fclaude-macos.zip" "$NOTES" <<'PY'
import json, sys
out, version, sha256, size, url, notes = sys.argv[1:]
lines = [line.strip() for line in open(notes, encoding="utf-8") if line.strip()] if notes else []
json.dump({"version": version, "sha256": sha256, "size": int(size), "url": url, "arch": "arm64", "notes": lines},
          open(out, "w", encoding="utf-8"), ensure_ascii=False, indent=2)
PY
git -C "$PAGES" add fclaude.json
git -C "$PAGES" -c user.name="$(git config user.name)" -c user.email="$(git config user.email)" commit --quiet -m "chore(release): publish fclaude $VERSION"
git -C "$PAGES" push --quiet origin gh-pages
echo "published fclaude $VERSION"
