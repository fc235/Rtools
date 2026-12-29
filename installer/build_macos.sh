#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "This packaging script must run on macOS." >&2
  exit 1
fi

export PATH="$HOME/.cargo/bin:$PATH"

VERSION="$(python3 - <<'PY'
import re
text = open("Cargo.toml", encoding="utf-8").read()
m = re.search(r'^version\s*=\s*"([^"]+)"', text, re.M)
assert m, "version not found in Cargo.toml"
print(m.group(1))
PY
)"

echo "Building rtools v${VERSION} for macOS ($(uname -m))..."
cargo build --locked --release

DIST_DIR="$ROOT_DIR/target/dist"
APP_DIR="$DIST_DIR/Rtools.app"
CONTENTS="$APP_DIR/Contents"
MACOS_DIR="$CONTENTS/MacOS"
RES_DIR="$CONTENTS/Resources"

rm -rf "$APP_DIR"
mkdir -p "$MACOS_DIR" "$RES_DIR"

cp "$ROOT_DIR/target/release/rtools" "$MACOS_DIR/rtools"
chmod +x "$MACOS_DIR/rtools"

# Build .icns from assets/rtools.png using built-in sips + iconutil
ICONSET_DIR="$(mktemp -d)/rtools.iconset"
mkdir -p "$ICONSET_DIR"
trap 'rm -rf "$(dirname "$ICONSET_DIR")"' EXIT

for size in 16 32 128 256 512; do
  sips -z "$size" "$size" "$ROOT_DIR/assets/rtools.png" --out "$ICONSET_DIR/icon_${size}x${size}.png" >/dev/null
  double=$((size * 2))
  sips -z "$double" "$double" "$ROOT_DIR/assets/rtools.png" --out "$ICONSET_DIR/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET_DIR" -o "$RES_DIR/rtools.icns"

cat > "$CONTENTS/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>zh_CN</string>
    <key>CFBundleDisplayName</key>
    <string>Rtools</string>
    <key>CFBundleExecutable</key>
    <string>rtools</string>
    <key>CFBundleIconFile</key>
    <string>rtools</string>
    <key>CFBundleIdentifier</key>
    <string>com.rtools.launcher</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>Rtools</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>${VERSION}</string>
    <key>CFBundleVersion</key>
    <string>${VERSION}</string>
    <key>LSMinimumSystemVersion</key>
    <string>12.0</string>
    <key>LSUIElement</key>
    <true/>
    <key>NSHighResolutionCapable</key>
    <true/>
</dict>
</plist>
EOF

# Ad-hoc sign so macOS Gatekeeper / Accessibility permissions track the app bundle cleanly.
codesign --force --deep --sign - "$APP_DIR"

echo "Packaged: $APP_DIR"
