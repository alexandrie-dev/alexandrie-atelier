#!/usr/bin/env bash
# Install an independent development snapshot. The existing Atelier launcher
# and all user profiles are outside this tree.
set -euo pipefail
umask 077
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
build="${HOH_BUILD_DIR:-$HOME/.cache/hoh-build/atelier-electron}"
prefix="$HOME/.local/opt/atelier-electron"
applications="$HOME/.local/share/applications"
[[ "$build" == /* && -x "$build/desktop/debug/atelier-server" && -x "$build/engine/debug/hoh" ]]
[[ -s "$build/ui/dist/index.html" && -x "$build/runtime/atelier-electron" ]]
mkdir -p "$prefix" "$applications"
target=$(mktemp -d "$prefix/build.XXXXXXXX")
mkdir -p "$target"/{apps/atelier-electron,apps/hoh-desktop/{icons,capabilities},bin,ui,scripts}
# On a shared filesystem hard links keep the snapshot alive through Cargo
# cache eviction. Builds publish new files by rename, never edit in place.
stage() {
    if [[ $(stat -c %d "$1") == $(stat -c %d "$target") ]]; then
        cp -al -- "$1" "$2"
    else
        cp -a -- "$1" "$2"
    fi
}
stage "$build/runtime" "$target/runtime"
ln -sfnT ../../apps/atelier-electron "$target/runtime/resources/app"
stage "$build/ui/dist" "$target/ui/dist"
stage "$build/desktop/debug/atelier-server" "$target/bin/atelier-server"
stage "$build/engine/debug/hoh" "$target/bin/hoh"
cp apps/atelier-electron/{*.cjs,adapter.js,package.json} "$target/apps/atelier-electron/"
cp apps/hoh-desktop/icons/icon.png "$target/apps/hoh-desktop/icons/"
cp apps/hoh-desktop/capabilities/{main,lan-client}.json "$target/apps/hoh-desktop/capabilities/"
install -m 755 scripts/run-electron.sh "$target/scripts/"
ln -sT "$(basename "$target")" "$target/current"
mv -Tf "$target/current" "$prefix/current"
entry="$applications/local.hoh.atelier-electron.desktop"
cat > "$target/launcher.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Atelier Electron
Exec="$prefix/current/scripts/run-electron.sh"
Icon=$prefix/current/apps/hoh-desktop/icons/icon.png
Terminal=false
Categories=Development;
StartupWMClass=atelier-electron
DESKTOP
desktop-file-validate "$target/launcher.desktop"
install -m 644 "$target/launcher.desktop" "$entry"
printf 'Installed %s\n' "$entry"
