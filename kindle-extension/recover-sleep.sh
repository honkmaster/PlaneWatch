#!/bin/sh
cd /mnt/us/extensions/PlaneWatch || exit 1
./stop.sh || exit 1
./restore-sleep.sh
