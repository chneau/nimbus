#!/usr/bin/env bash
set -euo pipefail

REPO="chneau/nimbus"
ASSET="macos-arm64.dmg"
[[ "$(uname -m)" == "arm64" ]] || { echo "Nimbus requires Apple Silicon." >&2; exit 1; }

TMP=$(mktemp -d)
MOUNT="$TMP/mount"
trap 'hdiutil detach "$MOUNT" >/dev/null 2>&1 || true; rm -rf "$TMP"' EXIT

RELEASES=$(curl -fsSL "https://api.github.com/repos/$REPO/releases?per_page=30") || {
    echo "Could not read GitHub releases." >&2
    exit 1
}
URL=$(printf '%s' "$RELEASES" | python3 -c '
import json, sys
for release in json.load(sys.stdin):
    if release.get("draft") or release.get("prerelease"):
        continue
    for asset in release.get("assets", []):
        name = asset.get("name", "")
        if name.startswith("Nimbus-") and name.endswith("-macos-arm64.dmg"):
            print(asset["browser_download_url"])
            raise SystemExit(0)
') || true
[[ -n "$URL" ]] || { echo "No macOS release found." >&2; exit 1; }

BASE=${URL%/*}
NAME=${URL##*/}
SUMS="$BASE/SHA256SUMS"
curl -fL --retry 3 -o "$TMP/$NAME" "$URL"
curl -fL --retry 3 -o "$TMP/SHA256SUMS" "$SUMS"
EXPECTED_SUM=$(python3 - "$TMP/SHA256SUMS" "$NAME" <<'PY'
import sys

path, asset = sys.argv[1:3]
with open(path, encoding="utf-8") as f:
    for line in f:
        parts = line.strip().split(None, 1)
        if len(parts) == 2 and parts[1].lstrip("*") == asset:
            print(parts[0].lower())
            break
PY
)
[[ -n "$EXPECTED_SUM" ]] || { echo "SHA256SUMS has no entry for $NAME." >&2; exit 1; }
ACTUAL_SUM=$(shasum -a 256 "$TMP/$NAME" | awk '{print $1}' | tr 'A-F' 'a-f')
[[ "$ACTUAL_SUM" == "$EXPECTED_SUM" ]] || { echo "Checksum mismatch for $NAME." >&2; exit 1; }

mkdir -p "$MOUNT"
hdiutil attach -nobrowse -readonly -mountpoint "$MOUNT" "$TMP/$NAME" >/dev/null
if [ -w /Applications ]; then
    DEST="/Applications/Nimbus.app"
else
    mkdir -p "$HOME/Applications"
    DEST="$HOME/Applications/Nimbus.app"
fi
rm -rf "$DEST"
ditto "$MOUNT/Nimbus.app" "$DEST"
xattr -dr com.apple.quarantine "$DEST" 2>/dev/null || true
printf 'Installed %s\n' "$DEST"
