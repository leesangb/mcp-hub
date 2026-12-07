#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
cargo build --release --locked
mkdir -p dist
stage=$(mktemp -d "dist/.bundle.XXXXXX")
trap 'rm -rf "$stage"' EXIT
app="$stage/MCP Hub.app"
mkdir -p "$app/Contents/MacOS"
install -m 755 target/release/mcp-hub "$app/Contents/MacOS/mcp-hub"
cat > "$app/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>local.mcp-hub.desktop</string>
<key>CFBundleExecutable</key><string>mcp-hub</string>
<key>CFBundleName</key><string>MCP Hub</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>0.1.0</string>
<key>CFBundleVersion</key><string>1</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
/usr/bin/codesign --force --sign - "$app"
/usr/bin/codesign --verify --strict "$app"
if [ -e "dist/MCP Hub.app" ]; then mv "dist/MCP Hub.app" "$stage/previous.app"; fi
if ! mv "$app" dist/; then
    if [ -e "$stage/previous.app" ]; then mv "$stage/previous.app" "dist/MCP Hub.app"; fi
    exit 1
fi
