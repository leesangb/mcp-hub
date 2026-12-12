#!/bin/sh
# A packaged copy also has the URL, checksum and architecture of its release.
set -eu

fail() { echo "mcp-hub: $*" >&2; exit 1; }
bundle_value() {
    /usr/bin/plutil -extract "$2" raw "$1/Contents/Info.plist"
}
check_app() {
    [ -d "$1" ] && [ ! -L "$1" ] &&
        [ "$(bundle_value "$1" CFBundleIdentifier)" = local.mcp-hub.desktop ] &&
        [ "$(bundle_value "$1" CFBundleExecutable)" = mcp-hub ] &&
        [ -x "$1/Contents/MacOS/mcp-hub" ] &&
        /usr/bin/codesign --verify --strict "$1"
}

install_mcp_hub() {
    [ "$(/usr/bin/uname -s)" = Darwin ] || fail "This installer requires macOS."
    open_after_install=0
    case "${1:-}" in
        --open) open_after_install=1; shift ;;
        --no-open) shift ;;
    esac
    [ "$#" -le 1 ] || fail "Usage: sh install.sh [--open] [release.dmg]"
    if [ "${release_arch:-}" = arm64 ]; then
        [ "$(/usr/sbin/sysctl -n hw.optional.arm64 2>/dev/null || true)" = 1 ] ||
            fail "This release requires an Apple Silicon Mac."
    fi
    image=${1:-${release_url:-}}
    [ -n "$image" ] || fail "Pass the path to a release DMG."

    tmp=$(/usr/bin/mktemp -d "${TMPDIR:-/tmp}/mcp-hub-install.XXXXXXXX")
    mounted=0; stage=; locked=0
    use_diskutil=0
    if /usr/sbin/diskutil image attach --help >/dev/null 2>&1; then use_diskutil=1; fi
    cleanup() {
        if [ -n "$stage" ]; then
            if [ -e "$stage/previous.app" ] && [ ! -e "$dest" ]; then
                /bin/mv "$stage/previous.app" "$dest" || {
                    echo "Previous app retained at $stage/previous.app" >&2
                    stage=
                }
            fi
            [ -z "$stage" ] || /bin/rm -rf "$stage"
        fi
        [ "$locked" = 0 ] || /bin/rm -f "$lock"
        if [ "$mounted" = 1 ]; then
            if [ "$use_diskutil" = 1 ]; then
                /usr/sbin/diskutil eject "$tmp/volume" >/dev/null || return
            else
                /usr/bin/hdiutil detach "$tmp/volume" >/dev/null || return
            fi
        fi
        /bin/rm -rf "$tmp"
    }
    trap cleanup EXIT
    trap 'exit 129' HUP
    trap 'exit 130' INT
    trap 'exit 143' TERM
    case "$image" in
        https://*)
            [ -n "${release_sha256:-}" ] || fail "Use the release installer for an HTTPS download."
            /usr/bin/curl -fsSL --proto '=https' --proto-redir '=https' --retry 2 -o "$tmp/release.dmg" "$image"
            image="$tmp/release.dmg" ;;
        /*) ;;
        *) image="$PWD/$image" ;;
    esac
    [ -f "$image" ] || fail "DMG not found: $image"
    if [ -n "${release_sha256:-}" ]; then
        digest=$(/usr/bin/shasum -a 256 < "$image")
        [ "${digest%% *}" = "$release_sha256" ] || fail "Downloaded DMG checksum does not match this release."
    fi
    /bin/mkdir "$tmp/volume"
    if [ "$use_diskutil" = 1 ]; then
        /usr/sbin/diskutil image attach --readOnly --mountOptions nobrowse --mountPoint "$tmp/volume" "$image" >/dev/null
    else
        /usr/bin/hdiutil attach -readonly -nobrowse -mountpoint "$tmp/volume" "$image" >/dev/null
    fi
    mounted=1
    source_app="$tmp/volume/mcp-hub.app"
    check_app "$source_app" || fail "Invalid mcp-hub app in the DMG."
    apps="$HOME/Applications"
    if [ ! -e "$apps/mcp-hub.app" ] && [ -d /Applications/mcp-hub.app ]; then apps=/Applications; fi
    dest="$apps/mcp-hub.app"
    /bin/mkdir -p "$apps"
    lock="$apps/.mcp-hub-install.lock"
    /usr/bin/shlock -p "$$" -f "$lock" || fail "Could not lock $apps for installation. Check permissions or retry in a moment."
    locked=1
    new_build=$(bundle_value "$source_app" CFBundleVersion)
    case "$new_build" in ''|*[!0-9]*) fail "Invalid release build number." ;; esac
    upgrade=1
    if [ -e "$dest" ] || [ -L "$dest" ]; then
        check_app "$dest" || fail "Another or damaged app already exists at $dest."
        old_build=$(bundle_value "$dest" CFBundleVersion)
        case "$old_build" in ''|*[!0-9]*) fail "Unknown installed build number." ;; esac
        new_version=$(bundle_value "$source_app" CFBundleShortVersionString)
        old_version=$(bundle_value "$dest" CFBundleShortVersionString)
        upgrade=$(/usr/bin/awk -v new="$new_version" -v old="$old_version" \
            -v new_build="$new_build" -v old_build="$old_build" 'BEGIN {
            version = "^[0-9]+([.][0-9]+){0,2}$"
            if (new !~ version || old !~ version) exit 1
            split(new, a, "[.]"); split(old, b, "[.]")
            for (i = 1; i <= 3; i++) {
                if (a[i]+0 != b[i]+0) { print (a[i]+0 > b[i]+0); exit }
            }
            print (new_build+0 > old_build+0)
        }') || fail "Invalid app version."
    fi
    if [ "$upgrade" = 1 ]; then
        if [ -e "$dest" ] && /usr/sbin/lsof -t "$dest/Contents/MacOS/mcp-hub" >/dev/null 2>&1; then
            fail "Quit MCP Hub from the menu bar. If the gateway is running, use the installed CLI stop command, then rerun to update."
        fi
        stage=$(/usr/bin/mktemp -d "$apps/.mcp-hub-stage.XXXXXXXX")
        /usr/bin/ditto "$source_app" "$stage/mcp-hub.app"
        check_app "$stage/mcp-hub.app" || fail "The copied app did not pass verification."
        if [ -e "$dest" ]; then /bin/mv "$dest" "$stage/previous.app"; fi
        /bin/mv "$stage/mcp-hub.app" "$apps/"
    fi
    "$dest/Contents/MacOS/mcp-hub" install-cli
    if [ "$open_after_install" = 1 ]; then
        "$dest/Contents/MacOS/mcp-hub" app
        echo "Opened $dest"
    else
        echo "Installed $dest"
    fi
}

install_mcp_hub "$@"
