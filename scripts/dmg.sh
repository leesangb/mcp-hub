#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
base=
if [ "$#" -gt 0 ]; then
    [ "$#" -eq 1 ] && [ "$1" = --release ] || { echo "Usage: $0 [--release]" >&2; exit 2; }
    [ "$(uname -m)" = arm64 ] || { echo "The public cask requires an Apple Silicon build." >&2; exit 1; }
    package_id=$(cargo pkgid --locked)
    version=${package_id##*[#@]}
    export MCP_HUB_DIST_DIR="dist/releases/v$version"
    base="https://github.com/leesangb/mcp-hub/releases/download/v$version"
fi
if [ -n "${MCP_HUB_NOTARY_PROFILE:-}" ] && [ -z "${MCP_HUB_SIGN_IDENTITY:-}" ]; then
    echo "Set MCP_HUB_SIGN_IDENTITY to the Developer ID Application identity for notarization." >&2
    exit 1
fi
output=${MCP_HUB_DIST_DIR:-dist}
./scripts/bundle.sh

stage=$(mktemp -d "$output/.dmg.XXXXXX")
trap 'rm -rf "$stage"' EXIT
mkdir "$stage/contents"
ditto "$output/mcp-hub.app" "$stage/contents/mcp-hub.app"
ln -s /Applications "$stage/contents/Applications"

arch=$(lipo -archs "$stage/contents/mcp-hub.app/Contents/MacOS/mcp-hub" | tr ' ' '-')
[ -z "$base" ] || [ "$arch" = arm64 ] || { echo "Expected an arm64 release executable." >&2; exit 1; }
name="MCP-Hub-macOS-$arch.dmg"
hdiutil create -volname "mcp-hub" -srcfolder "$stage/contents" \
    -fs HFS+ -format UDZO "$stage/$name"
if [ -n "${MCP_HUB_SIGN_IDENTITY:-}" ]; then
    codesign --timestamp --sign "$MCP_HUB_SIGN_IDENTITY" "$stage/$name"
fi
if [ -n "${MCP_HUB_NOTARY_PROFILE:-}" ]; then
    xcrun notarytool submit "$stage/$name" --keychain-profile "$MCP_HUB_NOTARY_PROFILE" --wait --output-format plist > "$stage/notary.plist"
    [ "$(plutil -extract status raw "$stage/notary.plist")" = Accepted ] || { cat "$stage/notary.plist" >&2; exit 1; }
    xcrun stapler staple "$stage/$name"
    xcrun stapler validate "$stage/$name"
fi
hdiutil verify "$stage/$name"
digest=$(/usr/bin/shasum -a 256 < "$stage/$name")
{
    echo '#!/bin/sh'
    printf "release_arch='%s'\nrelease_sha256='%s'\n" "$arch" "${digest%% *}"
    if [ -n "$base" ]; then printf "release_url='%s/%s'\n" "${base%/}" "$name"; fi
    cat scripts/install.sh
} > "$stage/install.sh"
chmod 755 "$stage/install.sh"
mv -f "$stage/$name" "$output/$name"
mv -f "$stage/install.sh" "$output/install.sh"
echo "$output/$name"
