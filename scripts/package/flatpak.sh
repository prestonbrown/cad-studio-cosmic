#!/bin/bash
# Builds the Flatpak into dist/CAD_Studio-<version>-x86_64.flatpak (one file)
# from flatpak/net.brownhouse.CadStudio.yml, offline against
# flatpak/cargo-sources.json. The build tree stays in flatpak/build-dir for
# package-check.sh. The runtime, SDK, rust-stable extension and base app named
# in the manifest must already be installed in the user installation
# (`flatpak install --user flathub ...`); nothing is installed here.
# Needs: flatpak, and flatpak-builder or the org.flatpak.Builder app.
#   flatpak.sh
set -eu
root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"
log() { echo "$(date +%H:%M:%S.%3N) $*"; }
app_id=net.brownhouse.CadStudio
manifest=flatpak/$app_id.yml
version=$(sed -n '/^\[workspace.package\]/,/^$/s/^version = "\(.*\)"/\1/p' Cargo.toml)
[ -n "$version" ] || { echo "no workspace version in Cargo.toml" >&2; exit 1; }

command -v flatpak >/dev/null || { echo "missing tool: flatpak" >&2; exit 1; }
if command -v flatpak-builder >/dev/null; then
    builder=(flatpak-builder)
elif flatpak info --user org.flatpak.Builder >/dev/null 2>&1; then
    builder=(flatpak run --user org.flatpak.Builder)
else
    echo "missing tool: flatpak-builder (or the org.flatpak.Builder app)" >&2
    exit 1
fi

mkdir -p dist
bundle=dist/CAD_Studio-$version-x86_64.flatpak
rm -f "$bundle"
log "flatpak-builder"
"${builder[@]}" --user --force-clean --disable-rofiles-fuse \
    --repo=flatpak/repo flatpak/build-dir "$manifest"
log "build-bundle"
flatpak build-bundle --runtime-repo=https://dl.flathub.org/repo/flathub.flatpakrepo \
    flatpak/repo "$bundle" "$app_id"
log "built: $bundle"
