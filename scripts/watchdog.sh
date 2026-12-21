#!/usr/bin/env bash
set -u
root=$(cd "$(dirname "$0")/.." && pwd)
start=$(date +%s)
while [ ! -f "$root/.feather.stop" ]; do
  sleep 60
  now=$(date +%s)
  last=$(stat -c %Y "$root/PROGRESS.md" 2>/dev/null || echo "$start")
  idle=$(( now - last ))
  if [ "$idle" -ge 300 ]; then
    "$root/scripts/notify.sh" STUCK "no PROGRESS.md update for ${idle}s" 1
  else
    "$root/scripts/notify.sh" HEARTBEAT "alive, last update ${idle}s ago" 1
  fi
done
