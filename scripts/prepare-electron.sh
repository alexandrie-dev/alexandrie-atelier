#!/usr/bin/env bash
# Stage just the unmodified Linux Electron runtime. Never copy a donor app or profile.
set -euo pipefail
: "${HOH_BUILD_DIR:?Set an absolute build directory}"
dest=$HOH_BUILD_DIR/runtime
ELECTRON_BIN=${ELECTRON_BIN:-$dest/atelier-electron}
[[ $HOH_BUILD_DIR == /* && -x $ELECTRON_BIN ]] || {
    echo 'Set ELECTRON_BIN to the Linux Electron executable for the target.' >&2
    exit 1
}
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)
src=$(dirname -- "$(realpath -- "$ELECTRON_BIN")")
# Cross builds must use the runtime for the target, not for the build host.
python3 - "$ELECTRON_BIN" "${HOH_ELECTRON_ARCH:-$(uname -m)}" <<'CHECK'
import sys
with open(sys.argv[1], 'rb') as binary:
    header = binary.read(20)
machine = {'x86_64': 62, 'aarch64': 183}.get(sys.argv[2])
if not machine or header[:6] != b'\x7fELF\x02\x01' or int.from_bytes(header[18:20], 'little') != machine:
    sys.exit('Expected a Linux Electron executable for ' + sys.argv[2])
CHECK
if [[ $ELECTRON_BIN -ef $dest/atelier-electron ]]; then
    ln -sfnT "$here/apps/atelier-electron" "$dest/resources/app"
    exit 0
fi
mkdir -p "$dest/resources"
install -m 755 "$ELECTRON_BIN" "$dest/atelier-electron"
for f in chrome_100_percent.pak chrome_200_percent.pak chrome_crashpad_handler icudtl.dat \
  version locales resources.pak v8_context_snapshot.bin snapshot_blob.bin vk_swiftshader_icd.json \
  'lib*.so*' 'LICENSE*'; do
  for source in "$src"/$f; do
    if [[ -e $source ]]; then cp -a -- "$source" "$dest/"; fi
  done
done
ln -sfnT "$here/apps/atelier-electron" "$dest/resources/app"
