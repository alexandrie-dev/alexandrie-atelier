#!/usr/bin/env bash
set -euo pipefail

if (($# == 0)); then
    printf 'Usage: %s COMMAND [ARGUMENTS...]\n' "$0" >&2
    exit 2
fi

# Share a single host admission queue even from a service with a reduced PATH.
planner=$(type -P local-build-queue) || planner="$HOME/.local/bin/local-build-queue"
if [[ ! -x $planner ]]; then
    printf '%s\n' 'with-build-limits: local-build-queue is required for local builds' >&2
    exit 75
fi

queue_args=(run --min-disk "${HOH_BUILD_MIN_DISK_GIB:-12}")
if [[ -n ${HOH_BUILD_MEMORY_GIB:-} ]]; then
    case $HOH_BUILD_MEMORY_GIB in
        2|3|4) queue_args+=(--memory-gib "$HOH_BUILD_MEMORY_GIB") ;;
        *) printf '%s\n' 'with-build-limits: HOH_BUILD_MEMORY_GIB must be 2, 3 or 4' >&2; exit 2 ;;
    esac
fi
exec "$planner" "${queue_args[@]}" -- "$@"
