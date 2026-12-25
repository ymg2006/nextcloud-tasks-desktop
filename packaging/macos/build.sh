#!/bin/bash
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$root"
[[ "$(uname -s)" == Darwin ]] || { echo "macOS is required" >&2; exit 1; }
binary="$root/target/release/nextcloud-tasks-desktop"
[[ -x "$binary" ]] || { echo "Build the release executable first" >&2; exit 1; }
version="$(cargo metadata --no-deps --format-version 1 --locked | python3 -c 'import json,sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"] == "nextcloud-tasks-desktop"))')"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "A numeric three-part version is required" >&2; exit 1; }
work="$(mktemp -d "${TMPDIR:-/tmp}/nextcloud-tasks-package.XXXXXXXX")"
trap 'rm -rf -- "$work"' EXIT
app="$work/Nextcloud Tasks.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$work/tasks.iconset" "$root/target/installer"
cp "$binary" "$app/Contents/MacOS/nextcloud-tasks-desktop"
python3 scripts/third-party.py
cp LICENSE target/THIRD-PARTY.txt "$app/Contents/Resources/"
cp packaging/macos/Info.plist "$app/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $version" "$app/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleVersion $version" "$app/Contents/Info.plist"
for size in 16 32 128 256 512; do
    sips -z "$size" "$size" packaging/macos/tasks.png --out "$work/tasks.iconset/icon_${size}x${size}.png" >/dev/null
    double=$((size * 2))
    sips -z "$double" "$double" packaging/macos/tasks.png --out "$work/tasks.iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$work/tasks.iconset" -o "$app/Contents/Resources/tasks.icns"
if [[ -n "${MACOS_SIGNING_IDENTITY:-}" ]]; then
    codesign --force --options runtime --timestamp --sign "$MACOS_SIGNING_IDENTITY" "$app"
    codesign --verify --strict --verbose=2 "$app"
fi
plutil -lint "$app/Contents/Info.plist"
lipo "$app/Contents/MacOS/nextcloud-tasks-desktop" -verify_arch "$(uname -m)"
base="$root/target/installer/nextcloud-tasks-desktop-$version-macos-${RUNNER_ARCH:-$(uname -m)}"
output="$base.zip"
ditto -c -k --sequesterRsrc --keepParent "$app" "$output"
mkdir "$work/verify"
ditto -x -k "$output" "$work/verify"
test -x "$work/verify/Nextcloud Tasks.app/Contents/MacOS/nextcloud-tasks-desktop"
test -s "$work/verify/Nextcloud Tasks.app/Contents/Resources/tasks.icns"
plutil -lint "$work/verify/Nextcloud Tasks.app/Contents/Info.plist"
if [[ -n "${MACOS_SIGNING_IDENTITY:-}" ]]; then
    codesign --verify --strict --verbose=2 "$work/verify/Nextcloud Tasks.app"
fi
shasum -a 256 "$output"

# Install to the same application path used by previous ZIP releases. Replace the
# bundle as a unit so obsolete resources are removed when updating.
mkdir "$work/payload"
ditto "$app" "$work/payload/Nextcloud Tasks.app"
components="$work/components.plist"
pkgbuild --analyze --root "$work/payload" "$components"
/usr/libexec/PlistBuddy -c 'Set :0:BundleIsRelocatable false' "$components"
/usr/libexec/PlistBuddy -c 'Set :0:BundleIsVersionChecked true' "$components"
/usr/libexec/PlistBuddy -c 'Set :0:BundleOverwriteAction upgrade' "$components"
pkgbuild --root "$work/payload" --component-plist "$components" \
    --identifier org.nextcloudtasks.desktop --version "$version" \
    --install-location /Applications --ownership recommended "$base.pkg"
pkgutil --expand "$base.pkg" "$work/expanded"
grep -Fq "version=\"$version\"" "$work/expanded/PackageInfo"
