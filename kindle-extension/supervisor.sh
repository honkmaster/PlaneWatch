#!/bin/sh
cd /mnt/us/extensions/PlaneWatch || exit 1
PATH=/usr/bin:/usr/sbin:/bin:/sbin:$PATH
export PATH

# Never overwrite a saved setting from an interrupted previous run.
if [ -f /tmp/planewatch-sleep-before ]; then
    ./restore-sleep.sh || exit 1
fi

child=
prior=$(lipc-get-prop -i com.lab126.powerd preventScreenSaver 2>/dev/null)
case "$prior" in
    0|1)
        if printf '%s\n' "$prior" > /tmp/planewatch-sleep-before; then
            if ! lipc-set-prop -i com.lab126.powerd preventScreenSaver 1; then
                echo "Could not prevent the screensaver" >&2
                # Keep the saved state for recovery, even if the request failed.
            fi
        else
            echo "Could not save the screensaver setting; leaving it unchanged" >&2
        fi
        ;;
    *) echo "Could not read the previous screensaver setting; leaving it unchanged" >&2 ;;
esac

cleanup() {
    trap - EXIT INT TERM
    if [ -n "$child" ]; then
        kill "$child" 2>/dev/null || true
        wait "$child" 2>/dev/null || true
    fi
    ./restore-sleep.sh || echo "Screensaver recovery may be needed" >&2
    if [ -f /tmp/planewatch.pid ] && [ "$(cat /tmp/planewatch.pid)" = "$$" ]; then
        rm -f /tmp/planewatch.pid
    fi
}
trap cleanup EXIT
trap 'exit 0' INT TERM

./planewatch --run /tmp/planewatch-screen.png /mnt/us/documents/planewatch.json &
child=$!
wait "$child"
