#!/usr/bin/env bash
# Local, offline Linux development build. Uses the pinned UI install and Cargo cache.
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
export HOH_BUILD_DIR="${HOH_BUILD_DIR:-$HOME/.cache/hoh-build/atelier-electron}"
[[ $HOH_BUILD_DIR == /* ]]
mkdir -p -- "$HOH_BUILD_DIR"
if [[ -n ${ELECTRON_BIN:-} ]]; then
    bash scripts/prepare-electron.sh
elif [[ ! -x $HOH_BUILD_DIR/runtime/atelier-electron ]]; then
    printf '%s\n' 'Set ELECTRON_BIN to the Linux Electron executable.' >&2
    exit 1
fi
CARGO_PROFILE_DEV_DEBUG=0 CARGO_TARGET_DIR="$HOH_BUILD_DIR/engine" \
    bash scripts/with-build-limits.sh cargo build --locked --offline -p hoh --bin hoh
CARGO_TARGET_DIR="$HOH_BUILD_DIR/desktop" bash scripts/with-build-limits.sh \
    cargo build --offline --locked --manifest-path apps/hoh-desktop/Cargo.toml \
    --no-default-features --features electron --bin atelier-server
# Keep the Tauri output independent. Build and verify from a clean directory.
stage=$(mktemp -d "$HOH_BUILD_DIR/ui-build.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT
bash scripts/with-build-limits.sh bash -ec '
    cd ui
    python3 -I scripts/offline.py /usr/bin/env MALLOC_ARENA_MAX=2 TOKIO_WORKER_THREADS=1 \
        RAYON_NUM_THREADS=1 node scripts/build-electron.mjs "$1/dist"
' _ "$stage"
mkdir -p "$stage/src/t3-entry" "$HOH_BUILD_DIR/ui"
cp ui/src/t3-entry/dist-urls.txt "$stage/src/t3-entry/"
root=$PWD
(cd "$stage" && python3 -I "$root/ui/scripts/offline.py" node "$root/ui/scripts/check-dist.mjs")
if [[ -d $HOH_BUILD_DIR/ui/dist ]]; then mv "$HOH_BUILD_DIR/ui/dist" "$stage/previous"; fi
mv "$stage/dist" "$HOH_BUILD_DIR/ui/dist"
