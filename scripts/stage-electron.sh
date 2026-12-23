#!/usr/bin/env bash
# Stage a relocatable Linux application for installation or release.
set -euo pipefail
[[ $# == 5 ]] || { echo 'Usage: stage-electron.sh DEST ENGINE SERVER RUNTIME DIST' >&2; exit 2; }
target=$1
[[ -x $2 && -x $3 && -x $4/atelier-electron && -s $5/index.html ]]
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)
mkdir "$target"
mkdir -p "$target"/{apps/atelier-electron,apps/hoh-desktop/{icons,capabilities},bin,ui/dist,scripts}
# An installed runtime must survive a fresh build in the same directory.
cp -a --reflink=auto -- "$4" "$target/runtime"
ln -sfnT ../../apps/atelier-electron "$target/runtime/resources/app"
cp -a --reflink=auto -- "$5"/{index.html,boot-theme.js,hoh-defaults.js,t3-assets} "$target/ui/dist/"
install -m 755 "$2" "$target/bin/hoh"
install -m 755 "$3" "$target/bin/atelier-server"
cp "$root"/apps/atelier-electron/{*.cjs,adapter.js,package.json} "$target/apps/atelier-electron/"
cp "$root"/apps/hoh-desktop/icons/icon.png "$target/apps/hoh-desktop/icons/"
cp "$root"/apps/hoh-desktop/capabilities/{main,lan-client}.json "$target/apps/hoh-desktop/capabilities/"
install -m 755 "$root/scripts/run-electron.sh" "$target/scripts/"
cp "$root"/{LICENSE,NOTICE} "$target/"
ln -s scripts/run-electron.sh "$target/hoh-desktop"
ln -s hoh-desktop "$target/atelier-electron"
ln -s bin/hoh "$target/hoh"
install -m 644 "$root/scripts/update-electron.py" "$target/scripts/"
python3 -I "$root/scripts/update-electron.py" stamp "$target"
