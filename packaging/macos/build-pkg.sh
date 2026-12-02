#!/usr/bin/env bash
# Build the goat-herdr macOS installer (.pkg). Run on a Mac.
#
#   packaging/macos/build-pkg.sh            # for this Mac's architecture
#   packaging/macos/build-pkg.sh x86_64     # Intel build on Apple Silicon (or arm64)
#
# The installer has two parts:
#   goat-herdr      the command, installed to /usr/local/bin (always installed)
#   goat-herdr.app  the desktop GUI, installed to /Applications (optional)
# The GUI runs the installed goat-herdr as its bridge to every server.
#
# Optional environment:
#   SKIP_GUI_BUILD=1   reuse gui/dist and gui/node_modules
#   CARGO_TARGET_DIR   honoured like cargo does
#
# The app is signed ad hoc, which Apple Silicon requires to run; nothing is
# signed with a Developer ID or notarized.
#
# Output: target/macos/goat-herdr-<version>-macos-<arch>.pkg
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$root"

[ "$(uname -s)" = Darwin ] || { echo "build-pkg.sh runs on macOS" >&2; exit 1; }
need() { command -v "$1" >/dev/null || { echo "missing required tool: $1" >&2; exit 1; }; }
for tool in cargo node pkgbuild productbuild codesign ditto iconutil sips plutil lipo; do
    need "$tool"
done

arch="${1:-$(uname -m)}"
case "$arch" in
    arm64) triple=aarch64-apple-darwin electron_arch=arm64 ;;
    x86_64) triple=x86_64-apple-darwin electron_arch=x64 ;;
    *) echo "unsupported architecture: $arch (use arm64 or x86_64)" >&2; exit 1 ;;
esac

version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
bundle_id="io.github.gluffis.goat-herdr"
# Electron 45 supports macOS 12 and later.
min_macos="12.0"
out="target/macos"
work="$out/work-$arch"
rm -rf -- "$work"
mkdir -p "$work/pkgs"

# 1. The goat-herdr command
cargo build --release --locked --target "$triple"
cli="${CARGO_TARGET_DIR:-$root/target}/$triple/release/goat-herdr"
[ "$(lipo -archs "$cli")" = "$arch" ] || { echo "$cli is not a $arch binary" >&2; exit 1; }

# 2. The GUI's JavaScript, the same for every platform
if [ -z "${SKIP_GUI_BUILD:-}" ]; then
    need npm
    (cd gui && npm ci --no-audit --no-fund && npm run build)
fi
[ -f gui/dist/main/main/main.js ] && [ -f gui/dist/renderer/index.html ] \
    || { echo "gui/dist is missing; run without SKIP_GUI_BUILD" >&2; exit 1; }

# 3. Electron's macOS runtime for this architecture, checked against the
#    checksums pinned in the electron npm package. ditto keeps the framework
#    symlinks that a plain unzip would break.
zip="$(cd gui && node -e '
    const { downloadArtifact } = require("@electron/get");
    const { version } = require("electron/package.json");
    downloadArtifact({
        version, artifactName: "electron", platform: "darwin", arch: process.argv[1],
        checksums: require("electron/checksums.json"),
    }).then((p) => console.log(p), (e) => { console.error(e.stack); process.exit(1); });
' "$electron_arch")"
ditto -x -k "$zip" "$work/electron"

# 4. goat-herdr.app: the Electron app bundle with our app, name and icon. The
#    executable keeps Electron's name, because Electron finds its helper apps
#    by it; Finder, the Dock and the menu bar show CFBundleName.
mkdir -p "$work/app-root"
app="$work/app-root/goat-herdr.app"
mv "$work/electron/Electron.app" "$app"
resources="$app/Contents/Resources"
rm -f "$resources/default_app.asar" "$resources/electron.icns"
# Electron's licence and Chromium's third-party notices sit next to
# Electron.app in the zip; keep them inside the app (before signing).
cp "$work/electron/LICENSE" "$resources/LICENSE.electron"
cp "$work/electron/LICENSES.chromium.html" "$resources/LICENSES.chromium.html"
mkdir "$resources/app"
cp -R gui/dist "$resources/app/dist"
cat > "$resources/app/package.json" <<EOF
{
  "name": "goat-herdr-gui",
  "productName": "goat-herdr-gui",
  "version": "$version",
  "description": "Desktop GUI for goat-herdr servers",
  "license": "Apache-2.0",
  "main": "dist/main/main/main.js"
}
EOF

iconset="$work/goat-herdr.iconset"
mkdir "$iconset"
for size in 16 32 128 256 512; do
    sips -s format png -z "$size" "$size" assets/logo.png --out "$iconset/icon_${size}x${size}.png" >/dev/null
    double=$((size * 2))
    sips -s format png -z "$double" "$double" assets/logo.png --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$iconset" -o "$resources/goat-herdr.icns"

plist="$app/Contents/Info.plist"
plutil -replace CFBundleName -string goat-herdr "$plist"
plutil -replace CFBundleDisplayName -string goat-herdr "$plist"
plutil -replace CFBundleIdentifier -string "$bundle_id.gui" "$plist"
plutil -replace CFBundleShortVersionString -string "$version" "$plist"
plutil -replace CFBundleVersion -string "$version" "$plist"
plutil -replace CFBundleIconFile -string goat-herdr.icns "$plist"
plutil -replace LSMinimumSystemVersion -string "$min_macos" "$plist"

# Changing the bundle broke Electron's signature; Apple Silicon refuses to run
# unsigned code, so sign the whole bundle again, ad hoc.
codesign --force --deep --sign - "$app"
codesign --verify --deep --strict "$app"

# 5. Component packages
mkdir -p "$work/cli-root/usr/local/bin"
install -m 755 "$cli" "$work/cli-root/usr/local/bin/goat-herdr"
pkgbuild --quiet --root "$work/cli-root" --install-location / \
    --identifier "$bundle_id.cli" --version "$version" "$work/pkgs/goat-herdr-cli.pkg"

# Not relocatable: otherwise Installer "updates" any copy of the app it finds
# with the same bundle id (this build directory, a copy in Downloads) instead
# of installing to /Applications.
pkgbuild --analyze --root "$work/app-root" "$work/app.plist" >/dev/null
plutil -replace 0.BundleIsRelocatable -bool NO "$work/app.plist"
pkgbuild --quiet --root "$work/app-root" --component-plist "$work/app.plist" \
    --install-location /Applications \
    --identifier "$bundle_id.gui" --version "$version" "$work/pkgs/goat-herdr-gui.pkg"

# 6. The installer: the command is required, the app can be deselected
cat > "$work/distribution.xml" <<EOF
<?xml version="1.0" encoding="utf-8"?>
<installer-gui-script minSpecVersion="2">
    <title>goat-herdr $version</title>
    <options customize="allow" require-scripts="false" hostArchitectures="$arch"/>
    <volume-check>
        <allowed-os-versions><os-version min="$min_macos"/></allowed-os-versions>
    </volume-check>
    <domains enable_localSystem="true"/>
    <choices-outline>
        <line choice="cli"/>
        <line choice="gui"/>
    </choices-outline>
    <choice id="cli" title="goat-herdr command" enabled="false" selected="true"
        description="The goat-herdr command and server, installed to /usr/local/bin.">
        <pkg-ref id="$bundle_id.cli"/>
    </choice>
    <choice id="gui" title="goat-herdr desktop app"
        description="The desktop GUI for local and remote goat-herdr servers, installed to /Applications.">
        <pkg-ref id="$bundle_id.gui"/>
    </choice>
    <pkg-ref id="$bundle_id.cli" version="$version" onConclusion="none">goat-herdr-cli.pkg</pkg-ref>
    <pkg-ref id="$bundle_id.gui" version="$version" onConclusion="none">goat-herdr-gui.pkg</pkg-ref>
</installer-gui-script>
EOF
pkg="$out/goat-herdr-$version-macos-$arch.pkg"
productbuild --quiet --distribution "$work/distribution.xml" --package-path "$work/pkgs" "$pkg"

echo "built $pkg"
