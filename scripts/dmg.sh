#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
./scripts/bundle.sh

stage=$(mktemp -d "dist/.dmg.XXXXXX")
trap 'rm -rf "$stage"' EXIT
mkdir "$stage/contents"
ditto "dist/MCP Hub.app" "$stage/contents/MCP Hub.app"
ln -s /Applications "$stage/contents/Applications"

arch=$(lipo -archs "$stage/contents/MCP Hub.app/Contents/MacOS/mcp-hub" | tr ' ' '-')
name="MCP-Hub-macOS-$arch.dmg"
hdiutil create -volname "MCP Hub" -srcfolder "$stage/contents" \
    -fs HFS+ -format UDZO "$stage/$name"
hdiutil verify "$stage/$name"
mv -f "$stage/$name" "dist/$name"
echo "dist/$name"
