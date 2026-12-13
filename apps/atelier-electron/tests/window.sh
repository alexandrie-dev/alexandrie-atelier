#!/usr/bin/env bash
# A separate main entry point runs the same shell without a debug port.
set -euo pipefail
umask 077
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../../.."
export HOH_BUILD_DIR="${HOH_BUILD_DIR:-$HOME/.cache/hoh-build/atelier-electron}"
b=$HOH_BUILD_DIR
exec 9>"$HOME/.cache/hoh-build/xvfb.lock"
flock -w 120 9
qa=$(mktemp -d "$b/qa.XXXXXXXX")
trap 'rm -rf -- "$qa"' EXIT
cp -al "$b/runtime" "$qa/runtime"
unlink "$qa/runtime/resources/app"
mkdir "$qa/runtime/resources/app"
echo '{"name":"atelier-window-qa","main":"index.cjs"}' > "$qa/runtime/resources/app/package.json"
echo "require(process.env.ATELIER_TEST_MODULE);" > "$qa/runtime/resources/app/index.cjs"
export ATELIER_TEST_MODULE="$PWD/apps/atelier-electron/tests/window.cjs"
export HOME="$qa/home"
mkdir -p "$HOME"/{config,cache,data,state,agents,run,Documents}
printf 'isolated' > "$HOME/.atelier-window-test"
export XDG_RUNTIME_DIR="$HOME/run" XDG_CONFIG_HOME="$HOME/config" XDG_CACHE_HOME="$HOME/cache"
export XDG_DATA_HOME="$HOME/data" XDG_STATE_HOME="$HOME/state" DSH_AGENTS_HOME="$HOME/agents"
export HOH_ENGINE_PATH="$b/engine/debug/hoh" HOH_WINDOW_HOME="$HOME"
unset WAYLAND_DISPLAY CODEX_HOME CLAUDE_CONFIG_DIR KIMI_CODE_HOME PI_CODING_AGENT_DIR DBUS_SESSION_BUS_ADDRESS
unset ELECTRON_RUN_AS_NODE NODE_OPTIONS NODE_PATH HOH_SERVER_PATH HOH_TEST_ENGINE
export GDK_BACKEND=x11 LIBGL_ALWAYS_SOFTWARE=1
cat > "$qa/bus.conf" <<'BUS'
<busconfig>
  <type>session</type><listen>unix:tmpdir=/tmp</listen><auth>EXTERNAL</auth>
  <policy context="default"><allow send_destination="*"/><allow receive_sender="*"/><allow own="*"/></policy>
</busconfig>
BUS
for restart in no yes; do
    export TEST_RESTART=$restart
    timeout -k 2 45 xvfb-run -a -s '-screen 0 1280x860x24' dbus-run-session --config-file="$qa/bus.conf" \
        -- "$qa/runtime/atelier-electron" --ozone-platform=x11 9>&- 2>&1 | tee "$qa/test.log"
    rg -q '^PASS isolated plugin' "$qa/test.log"
done
