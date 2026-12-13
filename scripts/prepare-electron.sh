#!/usr/bin/env bash
# Stage just the unmodified Linux Electron runtime. Never copy a donor app or profile.
set -euo pipefail
: "${HOH_BUILD_DIR:?Set an absolute build directory}"
: "${ELECTRON_BIN:?Path to an installed Linux Electron executable}"
[[ $HOH_BUILD_DIR == /* && -x $ELECTRON_BIN ]]
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)
src=$(dirname -- "$(realpath -- "$ELECTRON_BIN")")
dest=$HOH_BUILD_DIR/runtime
mkdir -p "$dest/resources"
install -m 755 "$ELECTRON_BIN" "$dest/atelier-electron"
for f in chrome_100_percent.pak chrome_200_percent.pak chrome_crashpad_handler icudtl.dat \
  locales resources.pak v8_context_snapshot.bin snapshot_blob.bin vk_swiftshader_icd.json \
  'lib*.so*' 'LICENSE*'; do
  for source in "$src"/$f; do
    if [[ -e $source ]]; then cp -a -- "$source" "$dest/"; fi
  done
done
ln -sfnT "$here/apps/atelier-electron" "$dest/resources/app"
