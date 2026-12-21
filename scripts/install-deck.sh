#!/usr/bin/env bash
set -euo pipefail

REPO="chneau/nimbus"
case "$(uname -m)" in
    aarch64 | arm64) ASSET="nimbus-linux-aarch64.tar.gz" ;;
    x86_64 | amd64) ASSET="nimbus-linux-x86_64.tar.gz" ;;
    *) ASSET="" ;;
esac
VERSION=""
PREFIX="${HOME}/Applications"
NO_SHORTCUT=0
STOP_STEAM=0

usage() {
    cat <<'USAGE'
Install the latest Nimbus Steam Deck / Linux build.

Usage: install-deck.sh [options]

Options:
  --version TAG   install a specific release tag (e.g. v1.0.0)
  --no-shortcut   install the binary, icon and desktop entry only
  --stop-steam    stop Steam before updating shortcuts.vdf
  --prefix DIR    install directory (default: ~/Applications)
  -h, --help      show this help
USAGE
}

die() {
    printf 'error: %s\n' "$*" >&2
    exit 1
}

while (($#)); do
    case "$1" in
        --version)
            (($# >= 2)) || die "--version needs a tag"
            VERSION="$2"
            shift 2
            ;;
        --no-shortcut)
            NO_SHORTCUT=1
            shift
            ;;
        --stop-steam)
            STOP_STEAM=1
            shift
            ;;
        --prefix)
            (($# >= 2)) || die "--prefix needs a directory"
            PREFIX="$2"
            shift 2
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            die "unknown argument: $1"
            ;;
    esac
done

[[ -n "$ASSET" ]] || die "unsupported architecture: $(uname -m)"
PREFIX=$(python3 -c 'import os,sys; print(os.path.abspath(os.path.expanduser(sys.argv[1])))' "$PREFIX")
HOME=$(python3 -c 'import os; print(os.path.abspath(os.path.expanduser("~")))')
BIN="$PREFIX/nimbus"
ICON="$HOME/.local/share/icons/nimbus.png"
ICON_THEME="$HOME/.local/share/icons/hicolor/256x256/apps/nimbus.png"
DESKTOP="$HOME/.local/share/applications/nimbus.desktop"

steam_running() {
    pgrep -x steam >/dev/null 2>&1
}

find_shortcuts() {
    local root candidate
    for root in \
        "$HOME/.steam/steam/userdata" \
        "$HOME/.steam/root/userdata" \
        "$HOME/.local/share/Steam/userdata"; do
        [[ -d "$root" ]] || continue
        candidate="$root/56154729/config/shortcuts.vdf"
        if [[ -f "$candidate" ]]; then
            printf '%s\n' "$candidate"
            return 0
        fi
        candidate=$(find "$root" -mindepth 3 -maxdepth 3 -path '*/config/shortcuts.vdf' -type f 2>/dev/null | head -n 1 || true)
        if [[ -n "$candidate" ]]; then
            printf '%s\n' "$candidate"
            return 0
        fi
    done
    return 1
}

ensure_steam_stopped() {
    steam_running || return 0
    if ((STOP_STEAM == 0)); then
        cat >&2 <<'MSG'
error: Steam is running. Writing shortcuts.vdf while Steam is open can be
overwritten when Steam exits. Close Steam and run the installer again, or use:

  curl -fsSL https://cdn.jsdelivr.net/gh/chneau/nimbus@main/scripts/install-deck.sh | bash -s -- --stop-steam
MSG
        exit 1
    fi
    command -v steam >/dev/null 2>&1 || die "Steam is running but the steam command was not found"
    printf 'Stopping Steam...\n'
    steam -shutdown >/dev/null 2>&1 || true
    for _ in $(seq 1 30); do
        steam_running || break
        sleep 1
    done
    steam_running && die "Steam did not exit; close it manually and rerun"
}

if ((NO_SHORTCUT == 0)); then
    ensure_steam_stopped
fi

TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT

if [[ -n "$VERSION" ]]; then
    RELEASE_URL="https://api.github.com/repos/$REPO/releases/tags/$VERSION"
    RELEASE_JSON=$(curl -fsSL "$RELEASE_URL") || die "could not read release metadata; check your network"
else
    RELEASE_JSON=$(curl -fsSL "https://api.github.com/repos/$REPO/releases?per_page=30" | python3 -c 'import json,sys; asset=sys.argv[1]; releases=json.load(sys.stdin); print(json.dumps(next(r for r in releases if not r.get("draft") and not r.get("prerelease") and any(a["name"]==asset for a in r["assets"]))))' "$ASSET") || die "could not find a release with $ASSET"
fi
TAG=$(printf '%s' "$RELEASE_JSON" | python3 -c 'import json,sys; print(json.load(sys.stdin)["tag_name"])') || die "could not read release tag"
TARBALL_URL=$(printf '%s' "$RELEASE_JSON" | python3 -c 'import json,sys; r=json.load(sys.stdin); print(next(a["browser_download_url"] for a in r["assets"] if a["name"]==sys.argv[1]))' "$ASSET") || die "release $TAG has no $ASSET"
SUMS_URL=$(printf '%s' "$RELEASE_JSON" | python3 -c 'import json,sys; r=json.load(sys.stdin); print(next(a["browser_download_url"] for a in r["assets"] if a["name"]=="SHA256SUMS"))') || die "release $TAG has no SHA256SUMS"

curl -fL --retry 3 -o "$TMP/$ASSET" "$TARBALL_URL"
curl -fL --retry 3 -o "$TMP/SHA256SUMS" "$SUMS_URL"
EXPECTED_SUM=$(python3 - "$TMP/SHA256SUMS" "$ASSET" <<'PY'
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
[[ -n "$EXPECTED_SUM" ]] || die "SHA256SUMS has no entry for $ASSET"
ACTUAL_SUM=$(sha256sum "$TMP/$ASSET" | awk '{print $1}' | tr 'A-F' 'a-f')
[[ "$ACTUAL_SUM" == "$EXPECTED_SUM" ]] || die "checksum mismatch for $ASSET"

tar -xzf "$TMP/$ASSET" -C "$TMP"
[[ -f "$TMP/nimbus" ]] || die "archive did not contain nimbus"

mkdir -p "$PREFIX" "$HOME/.local/share/icons" "$HOME/.local/share/icons/hicolor/256x256/apps" "$HOME/.local/share/applications"
if [[ -f "$BIN" ]]; then
    BACKUP="$BIN.bak-$(date +%Y%m%d-%H%M%S)"
    suffix=1
    while [[ -e "$BACKUP" ]]; do
        BACKUP="$BIN.bak-$(date +%Y%m%d-%H%M%S)-$suffix"
        suffix=$((suffix + 1))
    done
    cp -p "$BIN" "$BACKUP"
    printf '  backup: %s\n' "$BACKUP"
    BACKUPS=()
    for backup_candidate in "$PREFIX"/nimbus.bak-*; do
        if [[ -f "$backup_candidate" ]]; then
            BACKUPS+=("$backup_candidate")
        fi
    done
    if ((${#BACKUPS[@]} > 3)); then
        mapfile -t BACKUPS < <(printf '%s\n' "${BACKUPS[@]}" | LC_ALL=C sort)
        for ((i = 0; i < ${#BACKUPS[@]} - 3; i++)); do
            printf 'Pruned old backup: %s\n' "${BACKUPS[$i]}"
            rm -f -- "${BACKUPS[$i]}"
        done
    fi
fi
install -m 755 "$TMP/nimbus" "$BIN"
curl -fL --retry 3 -o "$TMP/nimbus.png" "https://raw.githubusercontent.com/$REPO/$TAG/packaging/linux/nimbus.png"
install -m 644 "$TMP/nimbus.png" "$ICON"
install -m 644 "$TMP/nimbus.png" "$ICON_THEME"

python3 - "$DESKTOP" "$BIN" "$ICON" <<'PY'
import sys
path, binary, icon = sys.argv[1:4]
with open(path, "w", encoding="utf-8") as f:
    f.write("[Desktop Entry]\n")
    f.write("Type=Application\n")
    f.write("Name=Nimbus\n")
    f.write("Comment=Xbox Remote Play & Cloud Gaming\n")
    f.write('Exec="%s"\n' % binary.replace('"', '\\"'))
    f.write("Icon=%s\n" % icon)
    f.write("Categories=Game;\n")
    f.write("Terminal=false\n")
PY
chmod 644 "$DESKTOP"

printf '\nInstalled Nimbus %s\n' "$TAG"
printf '  binary: %s\n' "$BIN"
printf '  icon:   %s\n' "$ICON"
printf '  desktop: %s\n' "$DESKTOP"
printf 'SHA256SUMS OK\n'

if ((NO_SHORTCUT == 0)); then
    ensure_steam_stopped
    SHORTCUTS=$(find_shortcuts || true)
    if [[ -z "$SHORTCUTS" ]]; then
        printf 'Shortcut skipped: no Steam shortcuts.vdf found. Start Steam once, then rerun.\n'
    else
        APPID_FILE="$TMP/shortcut-appid"
        SHORTCUT_RESULT=$(python3 - "$SHORTCUTS" "$BIN" "$PREFIX" "$ICON" "$DESKTOP" "$APPID_FILE" <<'PY'
import os
import shutil
import stat
import struct
import sys
import zlib

vdf, binary, start_dir, icon, desktop, appid_path = sys.argv[1:7]
exe = '"%s"' % binary
start = '"%s"' % start_dir
name = "Nimbus"

def fail(message):
    print("error: " + message, file=sys.stderr)
    raise SystemExit(1)

def read_string(data, pos):
    end = data.find(b"\0", pos)
    if end < 0:
        fail("unterminated string in shortcuts.vdf")
    return data[pos:end].decode("utf-8", "surrogateescape"), end + 1

def parse_object(data, pos):
    start = pos
    if pos >= len(data) or data[pos] != 0:
        fail("invalid shortcuts.vdf object")
    obj_name, pos = read_string(data, pos + 1)
    children = []
    while True:
        if pos >= len(data):
            fail("truncated shortcuts.vdf")
        kind = data[pos]
        if kind == 8:
            return {"name": obj_name, "kind": "obj", "children": children, "end": pos + 1}, pos + 1
        if kind == 0:
            child, pos = parse_object(data, pos)
            children.append(child)
            continue
        field_name, pos = read_string(data, pos + 1)
        if kind == 1:
            value, pos = read_string(data, pos)
            value_type = "str"
        elif kind == 2:
            if pos + 4 > len(data):
                fail("truncated int field")
            value = struct.unpack_from("<i", data, pos)[0]
            pos += 4
            value_type = "int"
        elif kind == 3:
            if pos + 4 > len(data):
                fail("truncated float field")
            value = struct.unpack_from("<f", data, pos)[0]
            pos += 4
            value_type = "float"
        elif kind == 7:
            if pos + 8 > len(data):
                fail("truncated uint64 field")
            value = struct.unpack_from("<Q", data, pos)[0]
            pos += 8
            value_type = "uint64"
        else:
            fail("unsupported VDF type 0x%02x at byte %d" % (kind, pos))
        children.append({"name": field_name, "kind": value_type, "value": value})

def field_value(obj, name):
    for child in obj["children"]:
        if child.get("name") == name and "kind" in child:
            return child["value"]
    return None

def str_field(name, value):
    return b"\x01" + name.encode() + b"\0" + value.encode("utf-8", "surrogateescape") + b"\0"

def int_field(name, value):
    return b"\x02" + name.encode() + b"\0" + struct.pack("<i", value)

data = open(vdf, "rb").read()
root, end = parse_object(data, 0)
for child in root["children"]:
    if child.get("kind") == "obj" and (
        field_value(child, "AppName") == name or field_value(child, "Exe") == exe
    ):
        existing_appid = field_value(child, "appid")
        if not isinstance(existing_appid, int):
            existing_appid = (zlib.crc32((exe + name).encode("utf-8", "surrogateescape")) | 0x80000000) & 0xFFFFFFFF
        with open(appid_path, "w", encoding="utf-8") as f:
            f.write(str(existing_appid & 0xFFFFFFFF))
        print("Shortcut already present; unchanged.")
        raise SystemExit(0)

numbers = [int(c["name"]) for c in root["children"] if c.get("kind") == "obj" and str(c.get("name", "")).isdigit()]
index = max(numbers, default=-1) + 1
crc = zlib.crc32((exe + name).encode("utf-8", "surrogateescape"))
appid = (crc | 0x80000000) & 0xFFFFFFFF
if appid >= 0x80000000:
    appid -= 0x100000000

entry = b"\x00" + str(index).encode() + b"\0"
entry += int_field("appid", appid)
entry += str_field("AppName", name)
entry += str_field("Exe", exe)
entry += str_field("StartDir", start)
entry += str_field("icon", icon)
entry += str_field("ShortcutPath", desktop)
entry += str_field("LaunchOptions", "")
entry += b"\x08"
insert_at = root["end"] - 1
updated = data[:insert_at] + entry + data[insert_at:]

backup = vdf + ".bak"
shutil.copy2(vdf, backup)
tmp = vdf + ".tmp"
with open(tmp, "wb") as f:
    f.write(updated)
os.chmod(tmp, stat.S_IMODE(os.stat(vdf).st_mode))
os.replace(tmp, vdf)

again, _ = parse_object(open(vdf, "rb").read(), 0)
found = False
for child in again["children"]:
    if child.get("kind") == "obj" and field_value(child, "AppName") == name:
        found = True
if not found:
    shutil.copy2(backup, vdf)
    fail("shortcut write did not persist; restored backup")
with open(appid_path, "w", encoding="utf-8") as f:
    f.write(str(appid & 0xFFFFFFFF))
print("Shortcut added (index %d, appid %d)." % (index, appid))
PY
        )
        printf '%s\n' "$SHORTCUT_RESULT"
        if [[ "$SHORTCUT_RESULT" == Shortcut\ added* ]]; then
            printf 'Backup: %s.bak\n' "$SHORTCUTS"
        fi
        APPID=$(cat "$APPID_FILE")
        GRID_DIR="$(dirname "$SHORTCUTS")/grid"
        mkdir -p "$GRID_DIR"
        curl -fL --retry 3 -o "$TMP/steam-hero.jpg" "https://raw.githubusercontent.com/$REPO/$TAG/packaging/steam/hero.jpg"
        curl -fL --retry 3 -o "$TMP/steam-header.jpg" "https://raw.githubusercontent.com/$REPO/$TAG/packaging/steam/header.jpg"
        curl -fL --retry 3 -o "$TMP/steam-poster.jpg" "https://raw.githubusercontent.com/$REPO/$TAG/packaging/steam/poster.jpg"
        curl -fL --retry 3 -o "$TMP/steam-logo.png" "https://raw.githubusercontent.com/$REPO/$TAG/packaging/steam/logo.png"
        install -m 644 "$TMP/steam-hero.jpg" "$GRID_DIR/${APPID}_hero.jpg"
        install -m 644 "$TMP/steam-header.jpg" "$GRID_DIR/${APPID}.jpg"
        install -m 644 "$TMP/steam-poster.jpg" "$GRID_DIR/${APPID}p.jpg"
        install -m 644 "$TMP/steam-logo.png" "$GRID_DIR/${APPID}_logo.png"
        printf '  grid art: %s\n' "$GRID_DIR"
    fi
fi

if ((NO_SHORTCUT == 0)) && steam_running; then
    printf 'Start Steam (or reboot for Game Mode) to load the Nimbus shortcut.\n'
elif ((STOP_STEAM == 1)); then
    printf 'Start Steam (or reboot for Game Mode) to load the Nimbus shortcut.\n'
else
    printf 'Start Steam and launch Nimbus from your library.\n'
fi
