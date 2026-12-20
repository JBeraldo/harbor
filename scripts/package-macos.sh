#!/bin/sh
set -eu

if [ "$(uname -s)" != "Darwin" ]; then
    echo "This script requires macOS." >&2
    exit 1
fi

cd "$(dirname "$0")/.."
cargo build --release --locked -p harbor-gpui
version=$(sed -n 's/^version = "\([^"]*\)"/\1/p' crates/harbor-gpui/Cargo.toml | head -n 1)
bundle_version=${version%%-*}
arch=$(uname -m)
app="target/Harbor.app"
dmg="target/Harbor-${version}-macos-${arch}.dmg"
staging=$(mktemp -d "${TMPDIR:-/tmp}/harbor-dmg.XXXXXX")
trap 'rm -rf "$staging"' EXIT HUP INT TERM

mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/release/harbor-gpui "$app/Contents/MacOS/harbor-gpui"
cp packaging/icons/harbor.icns "$app/Contents/Resources/harbor.icns"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleExecutable</key><string>harbor-gpui</string>
  <key>CFBundleIdentifier</key><string>io.jberaldo.harbor</string>
  <key>CFBundleName</key><string>Harbor</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${bundle_version}</string>
  <key>CFBundleVersion</key><string>${bundle_version}</string>
  <key>CFBundleIconFile</key><string>harbor</string>
  <key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
cp -R "$app" "$staging/Harbor.app"
ln -s /Applications "$staging/Applications"
# hdiutil refuses to overwrite an existing image.
rm -f "$dmg"
hdiutil create -volname Harbor -srcfolder "$staging" -format UDZO "$dmg"
printf 'Created %s and %s\n' "$app" "$dmg"
