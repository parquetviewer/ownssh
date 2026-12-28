#!/usr/bin/env bash
# Build OwnSSH in release mode, wrap it in OwnSSH.app and install it into /Applications,
# so the Dock icon / Launchpad open the fresh build.
#
#   scripts/install-macos.sh            build + install + launch
#   scripts/install-macos.sh --no-open  build + install only
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
APP_NAME="OwnSSH"
DEST="/Applications/${APP_NAME}.app"
BUNDLE="$ROOT/target/${APP_NAME}.app"
OPEN=1
[[ "${1:-}" == "--no-open" ]] && OPEN=0

cd "$ROOT"
VERSION="$(sed -n 's/^version *= *"\(.*\)"/\1/p' Cargo.toml | head -1)"

echo "==> cargo build --release"
cargo build --release

echo "==> bundle ${APP_NAME}.app (v${VERSION})"
rm -rf "$BUNDLE"
mkdir -p "$BUNDLE/Contents/MacOS" "$BUNDLE/Contents/Resources"
cp target/release/ownssh "$BUNDLE/Contents/MacOS/${APP_NAME}"

# Icon: build an .icns from assets/icon.png
ICONSET="$(mktemp -d)/icon.iconset"
mkdir -p "$ICONSET"
for s in 16 32 128 256 512; do
  sips -z $s $s assets/icon.png --out "$ICONSET/icon_${s}x${s}.png" >/dev/null
  sips -z $((s * 2)) $((s * 2)) assets/icon.png --out "$ICONSET/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET" -o "$BUNDLE/Contents/Resources/icon.icns"

cat > "$BUNDLE/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>${APP_NAME}</string>
  <key>CFBundleDisplayName</key><string>${APP_NAME}</string>
  <key>CFBundleExecutable</key><string>${APP_NAME}</string>
  <key>CFBundleIdentifier</key><string>com.ownssh.app</string>
  <key>CFBundleIconFile</key><string>icon.icns</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${VERSION}</string>
  <key>CFBundleVersion</key><string>${VERSION}</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSLocalNetworkUsageDescription</key><string>OwnSSH connects to your other computers and to servers on this network.</string>
</dict>
</plist>
EOF

codesign --force --deep -s - "$BUNDLE"

echo "==> install to ${DEST}"
osascript -e "tell application \"${APP_NAME}\" to quit" >/dev/null 2>&1 || true
sleep 1
rm -rf "$DEST"
cp -R "$BUNDLE" "$DEST"
xattr -cr "$DEST"
touch "$DEST"

if [[ $OPEN -eq 1 ]]; then
  open "$DEST"
fi
echo "done: ${DEST}"
