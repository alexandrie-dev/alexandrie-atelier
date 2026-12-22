#!/usr/bin/env bash
set -euo pipefail
umask 077
here=$(cd -- "$(dirname -- "$(realpath -e -- "${BASH_SOURCE[0]}")")/.." && pwd -P)
if [[ -x $here/bin/atelier-server ]]; then
    if [[ -f $here/.atelier-release.json && -z ${ATELIER_UPDATE_TRIAL:-} &&
          -f ${here%/*}/.${here##*/}.update/pending ]]; then
        /usr/bin/python3 -I "$here/scripts/update-electron.py" recover
        export ATELIER_UPDATE_ROLLBACK=1
        exec "$here/hoh-desktop" "$@"
    fi
    export HOH_BUILD_DIR=$here
    export HOH_ENGINE_PATH=$here/bin/hoh
    export HOH_SERVER_PATH=$here/bin/atelier-server
else
    export HOH_BUILD_DIR="${HOH_BUILD_DIR:-$HOME/.cache/hoh-build/atelier-electron}"
    export HOH_ENGINE_PATH="${HOH_ENGINE_PATH:-$HOH_BUILD_DIR/engine/debug/hoh}"
    export HOH_SERVER_PATH="$HOH_BUILD_DIR/desktop/debug/atelier-server"
fi
export HOH_WINDOW_HOME="${HOH_WINDOW_HOME:-$HOME}"
# Use the same profile as the installed Linux launcher. Standalone archives
# without a pilot installation use the standard XDG paths, just like Tauri.
profile="${ATELIER_ELECTRON_PROFILE:-${HOH_PILOT_HOME:-}}"
if [[ -z $profile && -d $HOME/.local/share/hoh/codex-pilot/data/local.hoh.desktop &&
      ${XDG_DATA_HOME:-$HOME/.local/share} == "$HOME/.local/share" &&
      ${XDG_CONFIG_HOME:-$HOME/.config} == "$HOME/.config" &&
      ! -d $HOME/.local/share/local.hoh.desktop ]]; then
    profile="$HOME/.local/share/hoh/codex-pilot"
fi
if [[ -n $profile ]]; then
    [[ $profile == /* ]] || { echo 'Expected an absolute Atelier profile path.' >&2; exit 1; }
    export XDG_CONFIG_HOME="$profile/config" XDG_CACHE_HOME="$profile/cache"
    export XDG_DATA_HOME="$profile/data" XDG_STATE_HOME="$profile/state"
    export DSH_AGENTS_HOME="$profile/agents"
    mkdir -p "$DSH_AGENTS_HOME"
else
    export XDG_CONFIG_HOME="${XDG_CONFIG_HOME:-$HOME/.config}" XDG_CACHE_HOME="${XDG_CACHE_HOME:-$HOME/.cache}"
    export XDG_DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}" XDG_STATE_HOME="${XDG_STATE_HOME:-$HOME/.local/state}"
fi
for dir in "$HOH_BUILD_DIR" "$XDG_CONFIG_HOME" "$XDG_DATA_HOME" "$XDG_CACHE_HOME" "$XDG_STATE_HOME"; do
    [[ $dir == /* ]] || { echo 'Expected absolute Atelier directories.' >&2; exit 1; }
done
for file in "$HOH_ENGINE_PATH" "$HOH_SERVER_PATH" "$HOH_BUILD_DIR/runtime/atelier-electron"; do
    if [[ ! -x $file ]]; then printf 'Missing executable %s\n' "$file" >&2; exit 1; fi
done
mkdir -p "$XDG_CONFIG_HOME" "$XDG_DATA_HOME" "$XDG_CACHE_HOME" "$XDG_STATE_HOME"
export PATH="$(dirname "$HOH_ENGINE_PATH"):$HOME/.local/bin:$PATH"
unset ELECTRON_RUN_AS_NODE NODE_OPTIONS NODE_PATH HOH_TEST_ENGINE
if [[ -f $here/.atelier-release.json ]]; then
    # Keep the lease out of Chromium, the detached updater and terminal children.
    exec /usr/bin/flock -sno "$here/.atelier-release.json" "$HOH_BUILD_DIR/runtime/atelier-electron" "$@"
fi
exec "$HOH_BUILD_DIR/runtime/atelier-electron" "$@"
