#!/usr/bin/env bash
set -euo pipefail

if [[ ${1:-} == --help ]]; then
    printf '%s\n' 'Usage: HOH_BUILD_DIR=/absolute/build/dir bash scripts/run-dev-window.sh'
    printf '%s\n' 'Launch the Linux development window with its own home and application data.'
    exit 0
fi
if (( $# != 0 )); then
    printf '%s\n' 'run-dev-window: use --help for usage' >&2
    exit 2
fi

: "${HOH_BUILD_DIR:?Set HOH_BUILD_DIR to the build directory for this worktree}"
if [[ $HOH_BUILD_DIR != /* ]]; then
    printf '%s\n' 'run-dev-window: HOH_BUILD_DIR must be an absolute path' >&2
    exit 2
fi

cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
engine="$HOH_BUILD_DIR/Atelier/hoh"
desktop="$HOH_BUILD_DIR/Atelier/hoh-desktop"
if [[ ! -x $desktop ]]; then
    engine="$HOH_BUILD_DIR/engine/debug/hoh"
    desktop="$PWD/scripts/run-electron.sh"
fi
for binary in "$engine" "$desktop"; do
    if [[ ! -f $binary || ! -x $binary ]]; then
        printf 'run-dev-window: build the missing executable %s first\n' "$binary" >&2
        exit 1
    fi
done

umask 077
profile="$HOH_BUILD_DIR/dev"
mkdir -p -- "$profile"/{home,config,cache,data,state}
exec 9>"$profile/window.lock"
if ! flock -n 9; then
    printf 'run-dev-window: a window already uses %s\n' "$profile" >&2
    exit 1
fi

runtime=$(mktemp -d /tmp/atelier-dev.XXXXXXXX)
trap 'rm -rf -- "$runtime"' EXIT
cat > "$runtime/dbus.conf" <<EOF
<busconfig>
  <type>session</type>
  <listen>unix:dir=$runtime</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*"/>
    <allow receive_sender="*"/>
    <allow own="*"/>
  </policy>
</busconfig>
EOF

# Keep access to the current display when HOME and XDG_RUNTIME_DIR change.
display_environment=()
if [[ -n ${WAYLAND_DISPLAY:-} && $WAYLAND_DISPLAY != /* && -n ${XDG_RUNTIME_DIR:-} ]]; then
    display_environment+=("WAYLAND_DISPLAY=$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY")
fi
if [[ -n ${DISPLAY:-} && -z ${XAUTHORITY:-} && -n ${HOME:-} && -r $HOME/.Xauthority ]]; then
    display_environment+=("XAUTHORITY=$HOME/.Xauthority")
fi

env -u DBUS_SESSION_BUS_ADDRESS -u HOH_TEST_ENGINE -u DSH_AGENTS_HOME \
    -u CODEX_HOME -u CLAUDE_CONFIG_DIR -u PI_CODING_AGENT_DIR -u KIMI_CODE_HOME -u KIMI_SHARE_DIR -u HOH_WINDOW_HOME \
    "ATELIER_ELECTRON_PROFILE=$profile" "HOME=$profile/home" "XDG_CONFIG_HOME=$profile/config" "XDG_CACHE_HOME=$profile/cache" \
    "XDG_DATA_HOME=$profile/data" "XDG_STATE_HOME=$profile/state" "XDG_RUNTIME_DIR=$runtime" \
    "HOH_ENGINE_PATH=$engine" PULSE_SERVER=unix:/nonexistent PIPEWIRE_REMOTE=/nonexistent \
    ALSA_CONFIG_PATH=/dev/null GTK_USE_PORTAL=0 GIO_USE_VFS=local NO_AT_BRIDGE=1 \
    "${display_environment[@]}" dbus-run-session --config-file="$runtime/dbus.conf" -- "$desktop" 9>&-
