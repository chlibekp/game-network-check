#!/usr/bin/env bash
# Package a built binary: package.sh <target> <tar.gz|zip>
# Produces dist/gnc-<version>-<target>.<ext> and a .sha256 next to it.
set -euo pipefail
TARGET="$1"
ARCHIVE="$2"
BIN=gnc

VERSION="${GITHUB_REF_NAME#v}"
if [[ "${GITHUB_REF:-}" != refs/tags/v* ]]; then VERSION="$(git rev-parse --short HEAD)"; fi
NAME="${BIN}-${VERSION}-${TARGET}"
EXT=""
if [[ "$TARGET" == *windows* ]]; then EXT=".exe"; fi

mkdir -p "dist/$NAME"
cp "target/$TARGET/release/${BIN}${EXT}" "dist/$NAME/"
cp README.md LICENSE "dist/$NAME/"
cd dist
if [ "$ARCHIVE" = "zip" ]; then
  7z a -tzip "$NAME.zip" "$NAME" > /dev/null
  FILE="$NAME.zip"
else
  tar -czf "$NAME.tar.gz" "$NAME"
  FILE="$NAME.tar.gz"
fi
if command -v sha256sum > /dev/null; then sha256sum "$FILE" > "$FILE.sha256"; else shasum -a 256 "$FILE" > "$FILE.sha256"; fi
rm -rf "$NAME"
echo "Packaged dist/$FILE"
