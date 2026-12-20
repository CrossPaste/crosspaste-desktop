#!/bin/sh
# Post-exit relaunch helper for CrossPaste on Linux (matching Kotlin linux_start.sh).
# Usage: start.sh [WAIT_PID] [EXTRA_ARGS...]
set -eu

SCRIPT_DIR="$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)"
APP_BIN="${SCRIPT_DIR}/crosspaste-linux"

if [ "$#" -ge 1 ]; then
    case "$1" in
        ''|*[!0-9]*)
            ;;
        *)
            WAIT_PID="$1"
            shift
            i=0
            while kill -0 "${WAIT_PID}" 2>/dev/null && [ "${i}" -lt 75 ]; do
                sleep 0.2
                i=$((i + 1))
            done
            if kill -0 "${WAIT_PID}" 2>/dev/null; then
                exit 1
            fi
            ;;
    esac
fi

exec "${APP_BIN}" "$@"
