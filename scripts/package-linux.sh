#!/bin/sh
set -eu

if [ "$(uname -s)" != "Linux" ]; then
    echo "This script requires Linux." >&2
    exit 1
fi

cd "$(dirname "$0")/.."
root=$(pwd)
linuxdeploy=${LINUXDEPLOY:-linuxdeploy}
if ! command -v "$linuxdeploy" >/dev/null 2>&1; then
    echo "Install linuxdeploy or set LINUXDEPLOY to its executable path." >&2
    exit 1
fi
# Resolve relative executable paths before changing directory.
linuxdeploy=$(command -v "$linuxdeploy")
case "$linuxdeploy" in /*) ;; *) linuxdeploy="$root/$linuxdeploy" ;; esac

cargo build --release --locked -p harbor-gpui
version=$(sed -n 's/^version = "\([^"]*\)"/\1/p' crates/harbor-gpui/Cargo.toml | head -n 1)
arch=$(uname -m)
appdir=$(mktemp -d "${TMPDIR:-/tmp}/harbor-appdir.XXXXXX")
trap 'rm -rf "$appdir"' EXIT HUP INT TERM

cp "$root/packaging/icons/harbor.svg" "$appdir/com.example.harbor.svg"

cd "$root/target"
OUTPUT="Harbor-${version}-linux-${arch}.AppImage" \
    "$linuxdeploy" --appdir "$appdir" \
    --executable "$root/target/release/harbor-gpui" \
    --desktop-file "$root/packaging/com.example.harbor.desktop" \
    --icon-file "$appdir/com.example.harbor.svg" \
    --output appimage
printf 'Created %s/target/Harbor-%s-linux-%s.AppImage\n' "$root" "$version" "$arch"
