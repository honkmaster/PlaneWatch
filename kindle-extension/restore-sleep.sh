#!/bin/sh
PATH=/usr/bin:/usr/sbin:/bin:/sbin:$PATH
export PATH
state=/tmp/planewatch-sleep-before
if [ -f "$state" ]; then
    prior=$(cat "$state")
    case "$prior" in
        0|1)
            if lipc-set-prop -i com.lab126.powerd preventScreenSaver "$prior"; then
                rm -f "$state"
            else
                echo "Could not restore the screensaver setting" >&2
                exit 1
            fi
            ;;
        *) echo "Invalid saved screensaver setting" >&2; exit 1 ;;
    esac
fi
