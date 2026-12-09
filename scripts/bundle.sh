#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
cargo build --release --locked
output=${MCP_HUB_DIST_DIR:-dist}
package_id=$(cargo pkgid --locked)
version=${package_id##*[#@]}
mkdir -p "$output"
stage=$(mktemp -d "$output/.bundle.XXXXXX")
trap 'rm -rf "$stage"' EXIT
app="$stage/mcp-hub.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$stage/AppIcon.iconset"
cp -R native/en.lproj native/ko.lproj "$app/Contents/Resources/"
for size in 16 32 128 256 512; do
    for scale in 1 2; do
        pixels=$((size * scale))
        suffix=""
        if [ "$scale" = 2 ]; then suffix="@2x"; fi
        sips -z "$pixels" "$pixels" assets/AppIcon.png --out "$stage/AppIcon.iconset/icon_${size}x${size}$suffix.png" >/dev/null
    done
done
iconutil -c icns "$stage/AppIcon.iconset" -o "$app/Contents/Resources/AppIcon.icns"
install -m 755 target/release/mcp-hub "$app/Contents/MacOS/mcp-hub"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleDevelopmentRegion</key><string>en</string>
<key>CFBundleIdentifier</key><string>local.mcp-hub.desktop</string>
<key>CFBundleExecutable</key><string>mcp-hub</string>
<key>CFBundleIconFile</key><string>AppIcon.icns</string>
<key>CFBundleDisplayName</key><string>MCP Hub</string>
<key>CFBundleName</key><string>MCP Hub</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>CFBundleVersion</key><string>24</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
if [ -n "${MCP_HUB_SIGN_IDENTITY:-}" ]; then
    /usr/bin/codesign --force --options runtime --timestamp --sign "$MCP_HUB_SIGN_IDENTITY" "$app"
else
    /usr/bin/codesign --force --sign - "$app"
fi
/usr/bin/codesign --verify --strict "$app"
if [ -e "$output/mcp-hub.app" ]; then mv "$output/mcp-hub.app" "$stage/previous.app"; fi
if ! mv "$app" "$output/"; then
    if [ -e "$stage/previous.app" ]; then mv "$stage/previous.app" "$output/mcp-hub.app"; fi
    exit 1
fi
