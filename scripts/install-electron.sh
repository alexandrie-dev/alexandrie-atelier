#!/usr/bin/env bash
# Publish one complete snapshot, preserving the previous user launchers.
set -euo pipefail
umask 077
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
prefix="$HOME/.local/opt/atelier-electron"
applications="$HOME/.local/share/applications"
bin="$HOME/.local/bin"
mkdir -p "$prefix" "$applications" "$bin"
target=$(mktemp -d "$prefix/build.XXXXXXXX")
trap 'rm -rf -- "$target"' EXIT
case "${1:-}" in
    --dev)
        build="${HOH_BUILD_DIR:-$HOME/.cache/hoh-build/atelier-electron}"
        bash scripts/stage-electron.sh "$target/app" "$build/engine/debug/hoh" \
            "$build/desktop/debug/atelier-server" "$build/runtime" "$build/ui/dist"
        ;;
    '')
        build="${HOH_BUILD_DIR:-target}"
        if [[ -x $build/Atelier/hoh-desktop ]]; then
            cp -a --reflink=auto "$build/Atelier" "$target/app"
        else
            echo 'Run scripts/build-linux.sh build first, or use --dev for scripts/build-electron.sh.' >&2
            exit 1
        fi
        ;;
    *) echo 'Usage: install-electron.sh [--dev]' >&2; exit 2 ;;
esac
for binary in hoh-desktop hoh bin/atelier-server runtime/atelier-electron; do
    [[ -x "$target/app/$binary" ]] || { echo "Missing Atelier executable: $binary" >&2; exit 1; }
done
[[ -s $target/app/runtime/resources/app/main.cjs && -s $target/app/ui/dist/index.html ]]
cat > "$target/launcher.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Atelier
Exec="$bin/hoh-desktop"
Icon=$prefix/current/apps/hoh-desktop/icons/icon.png
Terminal=false
Categories=Development;
StartupWMClass=atelier
DESKTOP
cp "$target/launcher.desktop" "$target/alias.desktop"
echo 'NoDisplay=true' >> "$target/alias.desktop"
desktop-file-validate "$target/"{launcher,alias}.desktop
mkdir "$target/previous"
for file in "$bin"/{hoh-desktop,hoh} "$applications"/local.hoh.{desktop.atelier,desktop,atelier-electron}.desktop "$prefix/current"; do
    if [[ -e $file || -L $file ]]; then cp -a -- "$file" "$target/previous/"; fi
done
ln -sT "$(basename "$target")/app" "$target/current"
# Keep the snapshot and the launcher backup once publishing starts.
trap - EXIT
mv -Tf "$target/current" "$prefix/current"
for cmd in hoh hoh-desktop; do
    ln -sT "$prefix/current/$cmd" "$target/$cmd"
    mv -Tf "$target/$cmd" "$bin/$cmd"
done
install -m 644 "$target/launcher.desktop" "$applications/local.hoh.desktop.atelier.desktop"
for name in desktop atelier-electron; do
    entry="$applications/local.hoh.$name.desktop"
    if [[ -f $entry ]]; then install -m 644 "$target/alias.desktop" "$entry"; fi
done
printf 'Installed Atelier at %s. Previous launchers: %s\n' "$prefix/current" "$target/previous"
