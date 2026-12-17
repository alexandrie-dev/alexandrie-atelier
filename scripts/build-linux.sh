#!/bin/bash -p
set -euo pipefail
unset CDPATH
cd -- "${BASH_SOURCE[0]%/*}/.."

case "${1:-build}" in
  prepare)
    [[ $# == 1 ]] || exit 2
    tools="$PWD/ui/.supply-cache/bin"
    mkdir -p -- "$tools"
    for tool in node pnpm; do
      override="HOH_${tool^^}"
      executable=${!override:-$(command -v "$tool" || true)}
      if [[ -z "$executable" || ! -f "$executable" || ! -x "$executable" ]]; then
        printf 'Install %s or set %s to its executable.\n' "$tool" "$override" >&2
        exit 1
      fi
      if [[ ! "$executable" -ef "$tools/$tool" ]]; then
        ln -sfnT -- "$(realpath -e -- "$executable")" "$tools/$tool"
      fi
    done
    bash -p ui/scripts/acquire.sh
    cargo fetch --locked --target host-tuple
    cargo fetch --locked --target host-tuple --manifest-path apps/hoh-desktop/Cargo.toml
    ;;
  build|check|tauri)
    [[ $# -le 1 ]] || exit 2
    HOH_BUILD_DIR=$(realpath -m -- "${HOH_BUILD_DIR:-target}")
    export HOH_BUILD_DIR
    ui_args=()
    [[ ${1:-build} != check ]] || ui_args+=(--check)
    if [[ ${1:-build} != tauri ]]; then
      bash scripts/prepare-electron.sh
    fi
    bash scripts/with-build-limits.sh bash -p ui/scripts/build.sh "${ui_args[@]}"
    bash scripts/with-build-limits.sh cargo build --frozen --release -p hoh --bin hoh --target-dir "$HOH_BUILD_DIR/engine"
    engine="$HOH_BUILD_DIR/engine/release/hoh"
    desktop=(cargo build --frozen --release --manifest-path apps/hoh-desktop/Cargo.toml --target-dir "$HOH_BUILD_DIR/desktop")
    if [[ ${1:-build} == tauri ]]; then
      HOH_ENGINE_PATH="$engine" bash scripts/with-build-limits.sh "${desktop[@]}"
    else
      bash scripts/with-build-limits.sh "${desktop[@]}" --no-default-features --features electron --bin atelier-server
      stage=$(mktemp -d "$HOH_BUILD_DIR/stage.XXXXXXXX")
      trap 'rm -rf -- "$stage"' EXIT
      bash scripts/stage-electron.sh "$stage/Atelier" "$engine" "$HOH_BUILD_DIR/desktop/release/atelier-server" \
        "$HOH_BUILD_DIR/runtime" ui/dist
      if [[ -d $HOH_BUILD_DIR/Atelier ]]; then mv "$HOH_BUILD_DIR/Atelier" "$stage/previous"; fi
      mv "$stage/Atelier" "$HOH_BUILD_DIR/Atelier"
      printf 'Run %s/Atelier/hoh-desktop\n' "$HOH_BUILD_DIR"
    fi
    ;;
  *)
    printf 'Usage: %s [prepare|build|check|tauri]\n' "$0" >&2
    exit 2
    ;;
esac
