#!/bin/sh
PIDFILE=/tmp/planewatch.pid
[ -f "$PIDFILE" ] || exit 0
pid=$(cat "$PIDFILE")
case "$pid" in
    ''|*[!0-9]*) echo "Invalid PlaneWatch PID" >&2; exit 1 ;;
esac
if [ -r "/proc/$pid/cmdline" ]; then
    cmd=$(tr '\000' ' ' < "/proc/$pid/cmdline")
    case "$cmd" in
        *PlaneWatch/supervisor.sh*|*./supervisor.sh*|*planewatch*"--run"*)
            kill "$pid" || exit 1
            count=0
            while kill -0 "$pid" 2>/dev/null && [ "$count" -lt 10 ]; do
                sleep 1
                count=$((count + 1))
            done
            if kill -0 "$pid" 2>/dev/null; then
                echo "PlaneWatch did not stop; retry recovery later" >&2
                exit 1
            fi
            ;;
        *) echo "PID does not belong to PlaneWatch; refusing to stop it" >&2; exit 1 ;;
    esac
fi
rm -f "$PIDFILE"
