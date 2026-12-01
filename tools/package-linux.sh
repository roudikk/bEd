#!/usr/bin/env bash
# Build bEd for Linux: a folder and its tarball; --appimage also makes an
# AppImage; --install installs it for this user (~/.local), with a desktop
# entry.
set -euo pipefail
usage() {
    cat <<'EOF'
Usage: tools/package-linux.sh [--skip-build] [--appimage] [--install]

Builds the release `bed`, then makes target/dist/bed/ and
target/dist/bed-<version>-linux-<arch>.tar.gz, laid out as a prefix
(bin/, share/applications/, share/icons/). --appimage also makes
target/dist/bEd-<version>-<arch>.AppImage: one file to run (chmod +x, then
open it), with appimagetool (on PATH, or APPIMAGETOOL names it; from
https://github.com/AppImage/appimagetool/releases). --install copies the
prefix into ~/.local (BED_INSTALL_PREFIX changes that). --skip-build
packages the existing target/release/bed.

Needs Rust, Python 3 and the build packages in the README. At run time bed
needs a Vulkan or OpenGL driver; video uses GStreamer and its plugins, and
the web panel WebKitGTK 4.1 under X11 (or XWayland). BED_DIST_DIR changes
the output folder.
EOF
}
skip_build=false
appimage=false
install=false
for argument in "$@"; do
    case "$argument" in
        --skip-build) skip_build=true ;;
        --appimage) appimage=true ;;
        --install) install=true ;;
        -h|--help) usage; exit 0 ;;
        *) usage >&2; exit 2 ;;
    esac
done
test "$(uname -s)" = Linux || { echo 'Package the Linux build on Linux.' >&2; exit 1; }
root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
version=$(awk '$1 == "version" {gsub(/"/, "", $3); print $3; exit}' Cargo.toml)
icon=src/bed/assets/bEd-iOS-Default-1024@1x.png
target_dir=${CARGO_TARGET_DIR:-target}
binary=$target_dir/release/bed
if [ "$skip_build" = false ]; then
    cargo build --locked --release -p bed --bin bed
fi
test -f "$binary" || { echo "Missing $binary: run without --skip-build." >&2; exit 1; }

dist=${BED_DIST_DIR:-target/dist}
mkdir -p "$dist"
dist=$(cd "$dist" && pwd)
stage=$(mktemp -d "$dist/.package.XXXXXX")
trap 'rm -rf "$stage"' EXIT
prefix="$stage/bed"
mkdir -p "$prefix/bin" "$prefix/share/applications" \
    "$prefix/share/icons/hicolor/1024x1024/apps" "$prefix/share/doc/bed"
install -m 755 "$binary" "$prefix/bin/bed"
install -m 644 "$icon" "$prefix/share/icons/hicolor/1024x1024/apps/bed.png"

# Notices: bEd's license, then every dependency's and embedded asset's.
cp LICENSE "$prefix/share/doc/bed/"
python3 tools/collect-licenses.py "$prefix/share/doc/bed" \
    --target "$(rustc -vV | awk '$1 == "host:" {print $2}')"
test -s "$prefix/share/doc/bed/NOTICE"

cat > "$prefix/share/applications/bed.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=bEd
GenericName=Code Editor
Comment=A workbench for code, terminals, git and files
Exec=bed %F
Icon=bed
Terminal=false
Categories=Development;IDE;TextEditor;
StartupWMClass=bed
EOF

archive="$dist/bed-$version-linux-$(uname -m).tar.gz"
tar -C "$stage" -czf "$stage/archive.tar.gz" bed
mv -f "$stage/archive.tar.gz" "$archive"
rm -rf "$dist/bed"
mv "$prefix" "$dist/bed"
rm -rf "$stage"
trap - EXIT
echo "$dist/bed"
echo "$archive"

if [ "$appimage" = true ]; then
    tool=${APPIMAGETOOL:-$(command -v appimagetool || command -v appimagetool-$(uname -m).AppImage || true)}
    test -n "$tool" || { echo 'appimagetool not found: put it on PATH or set APPIMAGETOOL.' >&2; exit 1; }
    appdir=$(mktemp -d "$dist/.appdir.XXXXXX")
    trap 'rm -rf "$appdir"' EXIT
    # The prefix as usr/, with the desktop entry and icon at the top and an
    # AppRun that starts bed with what it was given (a folder or a file).
    mkdir -p "$appdir/usr"
    cp -R "$dist/bed/." "$appdir/usr/"
    cp "$appdir/usr/share/applications/bed.desktop" "$appdir/bed.desktop"
    cp "$icon" "$appdir/bed.png"
    ln -s bed.png "$appdir/.DirIcon"
    cat > "$appdir/AppRun" <<'EOF'
#!/bin/sh
here=$(dirname "$(readlink -f "$0")")
exec "$here/usr/bin/bed" "$@"
EOF
    chmod 755 "$appdir/AppRun"
    image="$dist/bEd-$version-$(uname -m).AppImage"
    ARCH=$(uname -m) "$tool" --no-appstream "$appdir" "$image"
    rm -rf "$appdir"
    trap - EXIT
    echo "$image"
fi

if [ "$install" = true ]; then
    destination=${BED_INSTALL_PREFIX:-$HOME/.local}
    mkdir -p "$destination"
    cp -R "$dist/bed/." "$destination/"
    command -v update-desktop-database >/dev/null &&
        update-desktop-database "$destination/share/applications" 2>/dev/null || true
    echo "Installed $destination/bin/bed"
    case ":$PATH:" in
        *":$destination/bin:"*) ;;
        *) echo "Add $destination/bin to PATH to run bed from a terminal." ;;
    esac
fi
