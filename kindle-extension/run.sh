#!/bin/sh
cd /mnt/us/extensions/PlaneWatch || exit 1
LOG=/mnt/us/extensions/PlaneWatch/planewatch.log
./stop.sh || exit 1
./supervisor.sh >"$LOG" 2>&1 &
echo "$!" > /tmp/planewatch.pid
