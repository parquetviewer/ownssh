#!/bin/bash
# Builds OwnSSH for macOS. Counterpart of build.bat.
#
#   ./build.sh            build and package; the .dmg and .zip land in release/
#   ./build.sh --install  same, then replace /Applications/OwnSSH.app with the
#                         fresh build. The Dock icon points at that path, so it
#                         keeps working and launches the new version.
#
# If node_modules was installed on Windows (this checkout may sit in a folder
# that is mirrored to a Windows machine, node_modules included), it cannot run
# here, and reinstalling it in place would push macOS binaries back to the
# other side. In that case the sources are copied to a build directory outside
# the checkout and everything happens there; only the finished .dmg and .zip
# come back into release/. Override the location with OWNSSH_BUILD_DIR.
set -euo pipefail

APP_NAME="OwnSSH"
INSTALLED="/Applications/$APP_NAME.app"
SRC="$(cd "$(dirname "$0")" && pwd)"
INSTALL=0
[ "${1:-}" = "--install" ] && INSTALL=1

echo
echo " ================================"
echo "  Building $APP_NAME for macOS"
echo " ================================"
echo

WORK="$SRC"
if ls "$SRC"/node_modules/.bin/*.cmd >/dev/null 2>&1; then
    WORK="${OWNSSH_BUILD_DIR:-$HOME/Library/Caches/ownssh-build}"
    echo "node_modules here was installed on Windows; building in"
    echo "  $WORK"
    echo "so this checkout stays untouched."
    echo
    mkdir -p "$WORK"
    rsync -a --delete \
        --exclude=/node_modules --exclude=/dist --exclude=/release \
        --exclude=/.git --exclude=/.claude \
        "$SRC/" "$WORK/"
fi
cd "$WORK"

if [ ! -d node_modules ] || [ package-lock.json -nt node_modules/.package-lock.json ]; then
    echo "[1/3] Installing dependencies..."
    npm install
else
    echo "[1/3] Dependencies OK"
fi

echo "[2/3] Compiling..."
npm run build

echo "[3/3] Packaging..."
# The identity in package.json is "-" (ad-hoc): no certificate lookup, no
# keychain prompts. Auto-discovery is off so a stray certificate in the
# keychain is never picked up by accident.
export CSC_IDENTITY_AUTO_DISCOVERY=false
npx electron-builder --mac

BUILT_APP="$(find release -maxdepth 2 -name "$APP_NAME.app" -type d | head -n 1)"
if [ -z "$BUILT_APP" ]; then
    echo "ERROR: packaged app not found under $WORK/release/" >&2
    exit 1
fi
BUILT_APP="$WORK/$BUILT_APP"

if [ "$WORK" != "$SRC" ]; then
    mkdir -p "$SRC/release"
    cp release/*.dmg release/*-mac.zip "$SRC/release/"
fi

echo
echo " ================================"
echo "  Done! Files are in: release/"
for f in "$SRC"/release/*.dmg "$SRC"/release/*-mac.zip; do
    [ -e "$f" ] && echo "  - $(basename "$f")"
done
echo "  App bundle: $BUILT_APP"
echo " ================================"
echo

if [ "$INSTALL" = 0 ]; then
    if [ -t 1 ]; then open "$SRC/release"; fi
    exit 0
fi

echo "Installing to $INSTALLED..."

# Ask a running copy to quit, then insist.
if pgrep -x "$APP_NAME" >/dev/null; then
    osascript -e "tell application \"$APP_NAME\" to quit" >/dev/null 2>&1 || true
    for _ in $(seq 1 50); do
        pgrep -x "$APP_NAME" >/dev/null || break
        sleep 0.2
    done
    if pgrep -x "$APP_NAME" >/dev/null; then
        pkill -x "$APP_NAME" || true
        sleep 1
    fi
fi

# Copy in next to the old bundle first, so the swap itself is a single mv and
# the path the Dock points at is never missing for more than an instant.
STAGED="$(dirname "$INSTALLED")/.$APP_NAME.app.new"
rm -rf "$STAGED"
ditto "$BUILT_APP" "$STAGED"

if [ -d "$INSTALLED" ]; then
    # Keep the previous build in the Trash rather than deleting it outright.
    BACKUP="$HOME/.Trash/$APP_NAME $(date +%Y-%m-%d\ %H.%M.%S).app"
    mv "$INSTALLED" "$BACKUP" 2>/dev/null || rm -rf "$INSTALLED"
fi
mv "$STAGED" "$INSTALLED"

# The Dock caches app icons; restart it so a changed icon shows up right away.
killall Dock 2>/dev/null || true

echo "Installed. The Dock icon now launches the new build."
