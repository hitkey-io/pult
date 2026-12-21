#!/bin/sh
# Add the Linux packages to the version's GitHub release and point latest-linux.json on the gh-pages branch to it —
# what Pult on Linux reads to find updates.
#   ./scripts/publish-linux.sh <folder with the .deb and .tar.gz of both architectures>
# The release v<version> must exist (scripts/publish-update.sh makes it).
set -eu
DIR=$(cd "${1:?folder with the packages}" && pwd)
cd "$(dirname "$0")/.."
REPO=hitkey-io/pult
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
NOTES="scripts/notes/$VERSION.txt"
[ -f "$NOTES" ] || { echo "no $NOTES — release notes, one line per item"; exit 1; }
set --
for ARCH in amd64 arm64; do
  for FILE in "$DIR/pult_${VERSION}_$ARCH.deb" "$DIR/pult-$VERSION-$ARCH.tar.gz"; do
    [ -f "$FILE" ] || { echo "no $FILE"; exit 1; }
    set -- "$@" "$FILE"
  done
done
SUMS=$(mktemp -d)
PAGES=$(mktemp -d)
trap 'rm -rf "$SUMS" "$PAGES"' EXIT
(cd "$DIR" && for FILE in "$@"; do sha256sum "$(basename "$FILE")"; done) > "$SUMS/SHA256SUMS-linux.txt"
gh release upload "v$VERSION" "$@" "$SUMS/SHA256SUMS-linux.txt" --repo "$REPO"
git clone --quiet --depth 1 --branch gh-pages "https://github.com/$REPO.git" "$PAGES"
python3 -I - "$PAGES/latest-linux.json" "$VERSION" "https://github.com/$REPO/releases/tag/v$VERSION" "$NOTES" <<'PY'
import json, sys
out, version, url, notes = sys.argv[1:]
lines = [line.strip() for line in open(notes, encoding="utf-8") if line.strip()]
json.dump({"version": version, "sha256": "", "size": 0, "url": url, "notes": lines}, open(out, "w", encoding="utf-8"), ensure_ascii=False, indent=2)
PY
git -C "$PAGES" add latest-linux.json
git -C "$PAGES" -c user.name="$(git config user.name)" -c user.email="$(git config user.email)" commit --quiet -m "chore(release): publish $VERSION for Linux"
git -C "$PAGES" push --quiet origin gh-pages
echo "published $VERSION for Linux"
