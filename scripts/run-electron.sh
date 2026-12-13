#!/usr/bin/env bash
# The parallel desktop must never open the original WebKit profile.
set -euo pipefail
umask 077
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)
if [[ -x $here/bin/atelier-server ]]; then
    export HOH_BUILD_DIR=$here
    export HOH_ENGINE_PATH=$here/bin/hoh
    export HOH_SERVER_PATH=$here/bin/atelier-server
else
    export HOH_BUILD_DIR="${HOH_BUILD_DIR:-$HOME/.cache/hoh-build/atelier-electron}"
    export HOH_ENGINE_PATH="${HOH_ENGINE_PATH:-$HOH_BUILD_DIR/engine/debug/hoh}"
    export HOH_SERVER_PATH="$HOH_BUILD_DIR/desktop/debug/atelier-server"
fi
export HOH_WINDOW_HOME="${HOH_WINDOW_HOME:-$HOME}"
profile="${ATELIER_ELECTRON_PROFILE:-$HOME/.local/share/hoh/electron-pilot}"
[[ $profile == /* && $HOH_BUILD_DIR == /* ]]
for file in "$HOH_ENGINE_PATH" "$HOH_SERVER_PATH" "$HOH_BUILD_DIR/runtime/atelier-electron"; do
    if [[ ! -x $file ]]; then printf 'Missing executable %s\n' "$file" >&2; exit 1; fi
done
mkdir -p "$profile"/{config,cache,data,state,agents}
export XDG_CONFIG_HOME="$profile/config" XDG_CACHE_HOME="$profile/cache"
export XDG_DATA_HOME="$profile/data" XDG_STATE_HOME="$profile/state"
export DSH_AGENTS_HOME="$profile/agents"
export PATH="$(dirname "$HOH_ENGINE_PATH"):$HOME/.local/bin:$PATH"
unset ELECTRON_RUN_AS_NODE NODE_OPTIONS NODE_PATH HOH_TEST_ENGINE
exec "$HOH_BUILD_DIR/runtime/atelier-electron" "$@"
