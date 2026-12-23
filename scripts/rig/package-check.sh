#!/bin/bash
# Runs on the rig (Ubuntu 24.04), from a synced worktree root: builds the
# release packages (scripts/package/build.sh), lints the .deb, installs it
# with apt, validates the installed freedesktop files, runs
# `/usr/bin/cad-studio --version`, removes it and checks none of its files
# remain; then unpacks the AppImage and runs its binary's --version, and
# checks the tarball and the AUR PKGBUILD.
# Needs: cargo, cargo-deb, ImageMagick identify, appimagetool, lintian, desktop-file-validate,
# appstreamcli, sudo apt. Packages apt pulled in as dependencies are purged
# again, so the rig ends as it began.
#
# The Flatpak is built and checked by its own group (scripts/package/flatpak.sh):
# its files, its permissions, `--version` from the build tree, and an install of
# the bundle into a throwaway installation. Needs flatpak, flatpak-builder (or
# the org.flatpak.Builder app), desktop-file-validate, appstreamcli, identify,
# and the runtime, SDK and base app installed or installable from flathub.
#   package-check.sh [core|flatpak|all]    (default all)
set -u
root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"
group=${1:-all}
case $group in
    all|core|flatpak) ;;
    *) echo "usage: package-check.sh [core|flatpak|all]" >&2; exit 2 ;;
esac
want() { [ "$group" = all ] || [ "$group" = "$1" ]; }
app_id=net.brownhouse.CadStudio
pkg=cad-studio-cosmic
fail=0
log() { echo "$(date +%H:%M:%S.%3N) $*"; }
bad() { log "FAIL $*"; fail=1; }
ok() { log "ok   $*"; }
has_license() { grep -q 'MIT License' "$1" && grep -q 'Filippo Finke' "$1" && grep -q 'Preston Brown' "$1"; }

if want core; then
for tool in cargo cargo-deb lintian desktop-file-validate appstreamcli identify; do
    command -v "$tool" >/dev/null || { bad "missing tool: $tool"; exit 1; }
done
[ -x scripts/package/build.sh ] || { bad "scripts/package/build.sh is missing"; exit 1; }

scripts/package/build.sh || { bad "build.sh"; exit 1; }
version=$(cargo pkgid -p app | sed 's/.*[@#]//')
deb=$(ls dist/${pkg}_*.deb 2>/dev/null | head -n1)
[ -n "$deb" ] || { bad "no .deb in dist/"; exit 1; }

# --- .deb ---
if lintian --fail-on error "$deb"; then ok "lintian: no errors"; else bad "lintian"; fi
dpkg-deb -f "$deb" Depends | grep -q 'zip' && dpkg-deb -f "$deb" Depends | grep -q 'xdg-utils' \
    && ok "Depends carry zip and xdg-utils" || bad "Depends lack zip/xdg-utils"

before=$(mktemp); after=$(mktemp); files=$(mktemp)
trap 'rm -f "$before" "$after" "$files"' EXIT
dpkg-query -W -f '${Package}\n' | sort > "$before"
if sudo apt-get install -y "./$deb" >/dev/null; then ok "apt install"; else bad "apt install"; fi
dpkg -L "$pkg" | while read -r f; do [ -f "$f" ] && echo "$f"; done > "$files"

desktop=/usr/share/applications/$app_id.desktop
metainfo=/usr/share/metainfo/$app_id.metainfo.xml
if desktop-file-validate "$desktop"; then ok "desktop-file-validate"; else bad "desktop-file-validate"; fi
if appstreamcli validate --no-net "$metainfo"; then ok "appstreamcli validate"; else bad "appstreamcli validate"; fi
[ "$(sed -n 's/^Exec=//p' "$desktop")" = /usr/bin/cad-studio ] && ok "Exec=/usr/bin/cad-studio" || bad "Exec line"
grep -q "release version=\"$version\"" "$metainfo" && ok "metainfo release $version" || bad "metainfo release version"
for size in 128 256 512; do
    icon=/usr/share/icons/hicolor/${size}x${size}/apps/$app_id.png
    if [ -f "$icon" ] && [ "$(identify -format '%w' "$icon" 2>/dev/null)" = "$size" ]; then ok "icon ${size}px"; else bad "icon ${size}px"; fi
done
if has_license "/usr/share/doc/$pkg/copyright"; then ok ".deb copyright carries MIT License and both holders"; else bad ".deb copyright lacks MIT License or a holder"; fi
dpkg-deb -c "$deb" > "$files.contents"
grep -q " ./usr/share/doc/$pkg/THIRD-PARTY-LICENSES.md$" "$files.contents" && ok ".deb ships the third-party licenses" || bad ".deb lacks the third-party licenses"
rm -f "$files.contents"
out=$(env -u DISPLAY -u WAYLAND_DISPLAY /usr/bin/cad-studio --version)
[ "$out" = "cad-studio $version" ] && ok "--version: $out" || bad "--version printed: $out"

sudo apt-get remove -y "$pkg" >/dev/null || bad "apt remove"
left=$(while read -r f; do [ -e "$f" ] && echo "$f"; done < "$files")
if [ -z "$left" ] && [ -s "$files" ]; then ok "apt remove leaves none of $(wc -l < "$files") files"; else bad "files left after remove: $left"; fi
dpkg-query -W -f '${Package}\n' | sort > "$after"
extra=$(comm -13 "$before" "$after")
# purge exactly the packages the install added: --autoremove would also take
# packages the host already had marked as automatic, leaving a smaller set
[ -z "$extra" ] || sudo apt-get purge -y $extra >/dev/null
if dpkg-query -W -f '${Package}\n' | sort | diff "$before" - > "$after.diff"; then
  ok "host package set restored"
else
  bad "host package set differs: $(tr '\n' ' ' < "$after.diff")"
fi

# --- AppImage ---
appimage=dist/CAD_Studio-$version-x86_64.AppImage
work=$(mktemp -d)
if [ -x "$appimage" ] && (cd "$work" && "$root/$appimage" --appimage-extract >/dev/null); then
    ok "AppImage extracts"
    out=$(env -u DISPLAY -u WAYLAND_DISPLAY "$work/squashfs-root/AppRun" --version)
    [ "$out" = "cad-studio $version" ] && ok "AppImage --version: $out" || bad "AppImage --version printed: $out"
    desktop-file-validate "$work/squashfs-root/$app_id.desktop" && ok "AppImage desktop entry validates" || bad "AppImage desktop entry"
    has_license "$work/squashfs-root/LICENSE" && ok "AppImage ships LICENSE with both holders" || bad "AppImage LICENSE"
    cmp -s THIRD-PARTY-LICENSES.md "$work/squashfs-root/usr/share/licenses/$pkg/THIRD-PARTY-LICENSES.md" && ok "AppImage ships the third-party licenses" || bad "AppImage third-party licenses"
    [ -f "$work/squashfs-root/$app_id.png" ] && ok "AppImage icon embedded" || bad "AppImage icon"
else
    bad "AppImage missing or does not extract: $appimage"
fi
rm -rf "$work"

# --- tarball and PKGBUILD ---
tarball=dist/$pkg-$version-x86_64.tar.gz
tar -tzf "$tarball" | grep -qx 'usr/bin/cad-studio' && ok "tarball carries usr/bin/cad-studio" || bad "tarball content"
tar -xzOf "$tarball" usr/share/licenses/cad-studio-cosmic/LICENSE > "$files"
has_license "$files" && ok "tarball ships LICENSE with both holders" || bad "tarball LICENSE"
tar -xzOf "$tarball" usr/share/licenses/$pkg/THIRD-PARTY-LICENSES.md | cmp -s THIRD-PARTY-LICENSES.md - && ok "tarball ships the third-party licenses" || bad "tarball third-party licenses"
pkgbuild=packaging/aur/PKGBUILD
if [ -f "$pkgbuild" ]; then
    bash -n "$pkgbuild" && ok "PKGBUILD parses" || bad "PKGBUILD syntax"
    if command -v namcap >/dev/null; then namcap "$pkgbuild" && ok "namcap PKGBUILD" || bad "namcap"; else log "note namcap not installed; PKGBUILD lint skipped"; fi
else
    bad "packaging/aur/PKGBUILD missing"
fi

fi

if want flatpak; then
for tool in flatpak desktop-file-validate appstreamcli identify; do
    command -v "$tool" >/dev/null || { bad "missing tool: $tool"; exit 1; }
done
if ! command -v flatpak-builder >/dev/null && ! flatpak info --user org.flatpak.Builder >/dev/null 2>&1; then
    bad "missing tool: flatpak-builder (or the org.flatpak.Builder app)"
    exit 1
fi
[ -x scripts/package/flatpak.sh ] || { bad "scripts/package/flatpak.sh is missing"; exit 1; }
version=$(sed -n '/^\[workspace.package\]/,/^$/s/^version = "\(.*\)"/\1/p' Cargo.toml)

scripts/package/flatpak.sh || { bad "flatpak.sh"; exit 1; }
bundle=dist/CAD_Studio-$version-x86_64.flatpak
[ -s "$bundle" ] && [ "$(ls dist/*.flatpak | wc -l)" = 1 ] && ok "one bundle: $bundle" || bad "bundle missing or not alone in dist/"

tree=flatpak/build-dir/files
desktop=$tree/share/applications/$app_id.desktop
metainfo=$tree/share/metainfo/$app_id.metainfo.xml
if desktop-file-validate "$desktop"; then ok "flatpak desktop-file-validate"; else bad "flatpak desktop-file-validate"; fi
if appstreamcli validate --no-net "$metainfo"; then ok "flatpak appstreamcli validate"; else bad "flatpak appstreamcli validate"; fi
[ "$(sed -n 's/^Exec=//p' "$desktop")" = cad-studio ] && ok "flatpak Exec=cad-studio" || bad "flatpak Exec line"
grep -q "release version=\"$version\"" "$metainfo" && ok "flatpak metainfo release $version" || bad "flatpak metainfo release version"
for size in 128 256 512; do
    icon=$tree/share/icons/hicolor/${size}x${size}/apps/$app_id.png
    if [ -f "$icon" ] && [ "$(identify -format '%w' "$icon" 2>/dev/null)" = "$size" ]; then ok "flatpak icon ${size}px"; else bad "flatpak icon ${size}px"; fi
done
has_license "$tree/share/licenses/$app_id/LICENSE" && ok "flatpak ships LICENSE with both holders" || bad "flatpak LICENSE"
cmp -s THIRD-PARTY-LICENSES.md "$tree/share/licenses/$app_id/THIRD-PARTY-LICENSES.md" && ok "flatpak ships the third-party licenses" || bad "flatpak third-party licenses"

# the sandbox is exactly what the manifest says: no network, no device but
# the GPU, the host helper for the user's agent, the home folder for projects
meta=flatpak/build-dir/metadata
for want_line in 'shared=ipc;' 'sockets=fallback-x11;wayland;' 'devices=dri;' 'org.freedesktop.Flatpak=talk'; do
    grep -qxF "$want_line" "$meta" && ok "flatpak permission $want_line" || bad "flatpak permission $want_line missing"
done
grep -q '^filesystems=.*\bhome\b' "$meta" && ok "flatpak permission filesystems home" || bad "flatpak permission filesystems home missing"
if grep -Eq '^(shared=.*network|sockets=.*(session-bus|system-bus|ssh-auth)|devices=.*all)' "$meta"; then bad "flatpak asks for more than the manifest names"; else ok "flatpak asks for nothing beyond the manifest"; fi

out=$(env -u DISPLAY -u WAYLAND_DISPLAY flatpak build flatpak/build-dir cad-studio --version)
[ "$out" = "cad-studio $version" ] && ok "flatpak --version: $out" || bad "flatpak --version printed: $out"

# the single file installs into an installation of its own, and leaves it empty
throwaway=$(mktemp -d)
if FLATPAK_USER_DIR=$throwaway flatpak install --user --bundle --no-deps --noninteractive -y "$bundle" >/dev/null 2>&1 \
    && FLATPAK_USER_DIR=$throwaway flatpak info --user "$app_id" >/dev/null 2>&1; then ok "bundle installs into a throwaway installation"; else bad "bundle install"; fi
if FLATPAK_USER_DIR=$throwaway flatpak uninstall --user --noninteractive -y "$app_id" >/dev/null 2>&1 \
    && ! FLATPAK_USER_DIR=$throwaway flatpak info --user "$app_id" >/dev/null 2>&1; then ok "bundle uninstalls"; else bad "bundle uninstall"; fi
rm -rf "$throwaway"
fi

[ "$fail" = 0 ] && log "package-check PASS" || log "package-check FAILED"
exit "$fail"
