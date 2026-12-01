#!/usr/bin/env bash
# Build the goat-herdr-gui Debian package (.deb) for the host architecture.
#
# The GUI is a separate package from goat-herdr and depends on it: it runs the
# installed /usr/bin/goat-herdr as its bridge to every server.
#
# Run on the Debian machine you are packaging for (amd64 or arm64):
#   packaging/debian/build-gui-deb.sh            # npm ci + build, then .deb
#   SKIP_BUILD=1 packaging/debian/build-gui-deb.sh   # reuse gui/dist and gui/node_modules
#
# Optional environment:
#   DEB_REVISION    Debian revision (default 1)
#   DEB_MAINTAINER  "Name <email>" (default: git user.name/user.email)
#
# Output: target/debian/goat-herdr-gui_<version>-<revision>_<arch>.deb
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$root"

need() { command -v "$1" >/dev/null || { echo "missing required tool: $1" >&2; exit 1; }; }
need dpkg-deb
need dpkg
need objdump
need gzip

arch="$(dpkg --print-architecture)"
# Versioned with goat-herdr so both packages from one checkout match.
version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
revision="${DEB_REVISION:-1}"
maintainer="${DEB_MAINTAINER:-$(git config user.name 2>/dev/null || echo goat-herdr) <$(git config user.email 2>/dev/null || echo "root@$(hostname -f)")>}"
name="goat-herdr-gui"
pkg="${name}_${version}-${revision}_${arch}"

if [ -z "${SKIP_BUILD:-}" ]; then
    need npm
    (cd gui && npm ci --no-audit --no-fund && npm run build)
fi
electron_dist="gui/node_modules/electron/dist"
if [ ! -x "$electron_dist/electron" ]; then
    # npm may skip electron's install script, so fetch the runtime here. Not via
    # electron/install.js: its native unzip binding needs x86-64-v3 (BMI2) and
    # dies with SIGILL on older CPUs. @electron/get is plain JavaScript and
    # checks the zip against electron's pinned checksums.json.
    need node
    need python3
    zip_path="$(cd gui && node -e '
        const { downloadArtifact } = require("@electron/get");
        const { version } = require("electron/package.json");
        downloadArtifact({
            version, artifactName: "electron", platform: "linux", arch: process.arch,
            checksums: require("electron/checksums.json"),
        }).then((p) => console.log(p), (e) => { console.error(e.stack); process.exit(1); });
    ')"
    rm -rf -- "$electron_dist"
    python3 -I - "$zip_path" "$electron_dist" <<'PY'
import os, sys, zipfile
src, dest = sys.argv[1], sys.argv[2]
with zipfile.ZipFile(src) as z:
    for info in z.infolist():
        path = os.path.realpath(os.path.join(dest, info.filename))
        if not path.startswith(os.path.realpath(dest) + os.sep):
            sys.exit(f"unsafe path in {src}: {info.filename}")
        z.extract(info, dest)
        mode = info.external_attr >> 16 & 0o777
        if mode:
            os.chmod(path, mode)
PY
    printf electron > gui/node_modules/electron/path.txt
fi
[ -x "$electron_dist/electron" ] || { echo "no Electron runtime at $electron_dist" >&2; exit 1; }
[ -f gui/dist/main/main/main.js ] && [ -f gui/dist/renderer/index.html ] \
    || { echo "gui/dist is missing; run without SKIP_BUILD" >&2; exit 1; }

case "$arch" in
    amd64) electron_arch=x86-64 ;;
    arm64) electron_arch=aarch64 ;;
    *) electron_arch="" ;;
esac
if [ -n "$electron_arch" ] && command -v file >/dev/null \
    && ! file -b "$electron_dist/electron" | grep -qi "$electron_arch"; then
    echo "the Electron runtime in $electron_dist is not built for $arch; run npm ci on this machine" >&2
    exit 1
fi

stage="target/debian/$pkg"
rm -rf -- "$stage"
mkdir -p "$stage/DEBIAN"

# Electron runtime, renamed so the process and window class are goat-herdr-gui
lib="$stage/usr/lib/$name"
install -d "$lib"
cp -a "$electron_dist/." "$lib/"
mv "$lib/electron" "$lib/$name"
rm -f "$lib/resources/default_app.asar"
# Chromium's setuid sandbox helper, used where unprivileged user namespaces are off
chmod 4755 "$lib/chrome-sandbox"

# The app itself, unpacked: built output plus a minimal manifest
app="$lib/resources/app"
install -d "$app"
cp -a gui/dist "$app/dist"
cat > "$app/package.json" <<EOF
{
  "name": "$name",
  "productName": "$name",
  "version": "$version",
  "description": "Desktop GUI for goat-herdr servers",
  "license": "Apache-2.0",
  "main": "dist/main/main/main.js"
}
EOF

install -d "$stage/usr/bin"
ln -s "../lib/$name/$name" "$stage/usr/bin/$name"

# Desktop integration
install -Dm644 assets/logo.png "$stage/usr/share/icons/hicolor/512x512/apps/$name.png"
install -d "$stage/usr/share/applications"
cat > "$stage/usr/share/applications/$name.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=goat-herdr
GenericName=Agent workspace
Comment=Coding agents on local and remote goat-herdr servers in one window
Exec=$name %U
Icon=$name
Terminal=false
Categories=Development;
Keywords=terminal;agents;ssh;herdr;
StartupWMClass=$name
EOF
chmod 644 "$stage/usr/share/applications/$name.desktop"

# Documentation
doc="$stage/usr/share/doc/$name"
install -d "$doc"
cat > "$doc/copyright" <<EOF
Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: goat-herdr
Source: https://github.com/gluffis/goat-herdr
Comment: Desktop GUI for goat-herdr, a fork of herdr (https://github.com/herdrdev/herdr).

Files: *
Copyright: herdr and goat-herdr contributors
License: Apache-2.0
 On Debian systems, the full text of the Apache License 2.0 can be found in
 /usr/share/common-licenses/Apache-2.0.

Files: usr/lib/$name/*
Copyright: GitHub Inc., the Electron contributors, and the Chromium authors
License: MIT and others
 Electron is MIT licensed; see /usr/lib/$name/LICENSE. Bundled Chromium and
 third-party components are listed in /usr/lib/$name/LICENSES.chromium.html.
 .
 The app bundles React and React DOM (MIT, Meta Platforms, Inc.).
EOF
chmod 644 "$doc/copyright"
printf '%s (%s-%s) unstable; urgency=medium\n\n  * Binary package of the goat-herdr desktop GUI.\n\n -- %s  %s\n' \
    "$name" "$version" "$revision" "$maintainer" "$(date -R)" | gzip -9n > "$doc/changelog.Debian.gz"
chmod 644 "$doc/changelog.Debian.gz"

# Dependencies: the Debian 13 (trixie) package for every library the Electron
# runtime links, except the ones Electron ships itself. The table is fixed
# rather than looked up with dpkg, so a headless build machine without GTK
# produces the same Depends as a desktop. A library missing from the table
# (a new Electron release linking something new) stops the build.
declare -A soname_package=(
    [libc.so.6]=libc6 [libm.so.6]=libc6 [libdl.so.2]=libc6 [libpthread.so.0]=libc6
    [ld-linux-x86-64.so.2]=libc6 [ld-linux-aarch64.so.1]=libc6
    [libgcc_s.so.1]=libgcc-s1
    [libglib-2.0.so.0]=libglib2.0-0t64 [libgobject-2.0.so.0]=libglib2.0-0t64
    [libgio-2.0.so.0]=libglib2.0-0t64
    [libnspr4.so]=libnspr4
    [libnss3.so]=libnss3 [libnssutil3.so]=libnss3 [libsmime3.so]=libnss3
    [libatk-1.0.so.0]=libatk1.0-0t64 [libatk-bridge-2.0.so.0]=libatk-bridge2.0-0t64
    [libatspi.so.0]=libatspi2.0-0t64
    [libcups.so.2]=libcups2t64
    [libdbus-1.so.3]=libdbus-1-3
    [libcairo.so.2]=libcairo2
    [libgtk-3.so.0]=libgtk-3-0t64
    [libpango-1.0.so.0]=libpango-1.0-0
    [libX11.so.6]=libx11-6 [libXcomposite.so.1]=libxcomposite1
    [libXdamage.so.1]=libxdamage1 [libXext.so.6]=libxext6 [libXfixes.so.3]=libxfixes3
    [libXrandr.so.2]=libxrandr2 [libxcb.so.1]=libxcb1 [libxkbcommon.so.0]=libxkbcommon0
    [libgbm.so.1]=libgbm1
    [libexpat.so.1]=libexpat1
    [libudev.so.1]=libudev1
    [libasound.so.2]=libasound2t64
)
packages=()
missing=()
while read -r soname; do
    [ -e "$electron_dist/$soname" ] && continue
    if [ -n "${soname_package[$soname]:-}" ]; then
        packages+=("${soname_package[$soname]}")
    else
        missing+=("$soname")
    fi
done < <(objdump -p "$electron_dist/electron" | awk '/NEEDED/ { print $2 }')
if [ "${#missing[@]}" -gt 0 ]; then
    echo "no Debian package known for ${missing[*]}; add it to soname_package in $0" >&2
    exit 1
fi
glibc="$(objdump -T "$electron_dist/electron" | grep -o 'GLIBC_[0-9.]*' | sed 's/GLIBC_//' | sort -uV | tail -1)"
depends="goat-herdr, libc6 (>= ${glibc}), libnotify4"
for dep in $(printf '%s\n' "${packages[@]}" | grep -vx libc6 | sort -u); do
    depends="$depends, $dep"
done

installed_size="$(du -sk --exclude=DEBIAN "$stage" | cut -f1)"

cat > "$stage/DEBIAN/control" <<EOF
Package: ${name}
Version: ${version}-${revision}
Architecture: ${arch}
Maintainer: ${maintainer}
Installed-Size: ${installed_size}
Depends: ${depends}
Recommends: xdg-utils
Section: devel
Priority: optional
Homepage: https://github.com/gluffis/goat-herdr
Description: desktop GUI for goat-herdr agent workspaces
 goat-herdr-gui shows the local goat-herdr server and saved SSH machines in
 one window: workspaces, tabs, panes and agent status for every server, with
 each connection reconnecting independently.
 .
 It is a client of the installed goat-herdr binary, which renders the
 terminals; servers need no changes. Saved machines are shared with the
 goat-herdr terminal client.
EOF

# Ownership root:root, deterministic permissions regardless of the build umask
find "$stage" -type d -exec chmod 755 {} +
find "$stage" -type f -perm /111 ! -name chrome-sandbox -exec chmod 755 {} +
find "$stage" -type f ! -perm /111 -exec chmod 644 {} +
dpkg-deb --root-owner-group -Zxz --build "$stage" "target/debian/${pkg}.deb" >/dev/null

echo "built target/debian/${pkg}.deb"
dpkg-deb --info "target/debian/${pkg}.deb" | sed -n '/Package:/,/Description:/p'
if command -v lintian >/dev/null; then
    lintian --no-tag-display-limit "target/debian/${pkg}.deb" || true
fi
