#!/bin/sh
# Build a preview package from a Linux release executable.
set -eu
root=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
binary=${1:-"$root/target/release/nextcloud-tasks-desktop"}
output=${2:-"$root/target/installer"}
[ -f "$binary" ] || { echo "Missing Linux executable: $binary" >&2; exit 1; }
version=$(sed -n 's/^version = "\([^"]*\)"/\1/p' "$root/crates/app/Cargo.toml" | head -n 1)
case "$version" in ''|*[!0-9A-Za-z.+~-]*) echo 'Invalid package version' >&2; exit 1;; esac
arch=$(dpkg --print-architecture)
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT HUP INT TERM
mkdir -p "$stage/debian/nextcloud-tasks-desktop/DEBIAN" "$stage/debian/nextcloud-tasks-desktop/usr/bin" "$stage/debian/nextcloud-tasks-desktop/usr/share/applications" "$stage/debian/nextcloud-tasks-desktop/usr/share/icons/hicolor/scalable/apps" "$stage/debian" "$output"
install -m 755 "$binary" "$stage/debian/nextcloud-tasks-desktop/usr/bin/nextcloud-tasks-desktop"
install -m 644 "$root/packaging/linux/org.nextcloudtasks.desktop.desktop" "$stage/debian/nextcloud-tasks-desktop/usr/share/applications/"
install -m 644 "$root/packaging/linux/org.nextcloudtasks.desktop.svg" "$stage/debian/nextcloud-tasks-desktop/usr/share/icons/hicolor/scalable/apps/"
docs="$stage/debian/nextcloud-tasks-desktop/usr/share/doc/nextcloud-tasks-desktop"
mkdir -p "$docs"
install -m 644 "$root/LICENSE" "$docs/copyright"
python3 "$root/scripts/third-party.py"
install -m 644 "$root/target/THIRD-PARTY.txt" "$docs/"
printf 'Source: nextcloud-tasks-desktop\nSection: misc\nPriority: optional\nMaintainer: Nextcloud Tasks Desktop contributors\n\nPackage: nextcloud-tasks-desktop\nArchitecture: any\nDescription: Nextcloud Tasks desktop preview\n' > "$stage/debian/control"
printf 'Package: nextcloud-tasks-desktop\nVersion: %s\nArchitecture: %s\n' "$version" "$arch" > "$stage/debian/nextcloud-tasks-desktop/DEBIAN/control"
dependency_output=$(cd "$stage" && dpkg-shlibdeps -O -edebian/nextcloud-tasks-desktop/usr/bin/nextcloud-tasks-desktop)
deps=$(printf '%s\n' "$dependency_output" | sed -n 's/^shlibs:Depends=//p')
[ -n "$deps" ] || { echo 'Could not determine runtime dependencies' >&2; exit 1; }
cat > "$stage/debian/nextcloud-tasks-desktop/DEBIAN/control" <<EOF
Package: nextcloud-tasks-desktop
Version: $version
Architecture: $arch
Maintainer: Nextcloud Tasks Desktop contributors
Section: misc
Priority: optional
Depends: $deps, libfontconfig1, libwayland-client0, libwayland-cursor0, libvulkan1
Description: Nextcloud Tasks desktop preview
 A desktop client for locally cached and synchronized Nextcloud tasks.
EOF
export SOURCE_DATE_EPOCH=${SOURCE_DATE_EPOCH:-0}
dpkg-deb --root-owner-group -Zgzip --build "$stage/debian/nextcloud-tasks-desktop" "$output/nextcloud-tasks-desktop_${version}_${arch}.deb"
