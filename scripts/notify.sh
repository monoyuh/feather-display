#!/usr/bin/env bash
# usage: notify.sh EVENT "message" [priority 0|1]
set -u
ev=${1:?event}; msg=${2:-}; prio=${3:-0}
root=$(cd "$(dirname "$0")/.." && pwd)
spool="$root/.events.spool"; stamp="$root/.events.stamp"
ts=$(date -Is)
printf '%s\n' "[FEATHER] $ts $ev — $msg" >> "$root/.events.log"

case "$ev" in
  *FAIL*|*ERROR*|*PANIC*|BLOCKED|STUCK|REGRESSION|SAFETY_NEAR_MISS) color=15158332 ;;
  *OK*|*DONE*|BOOT|RESUME|HEARTBEAT|COMMIT|UNBLOCKED|*REMOVE*) color=3066993 ;;
  *) color=3447003 ;;
esac
title="FEATHER · $ev"
desc=$(printf '%s' "$msg" | head -c 1500)
task=$(grep -m1 '^NEXT:' "$root/PROGRESS.md" 2>/dev/null | cut -c6- | head -c 150 || true)
[ -n "$task" ] || task="—"
jq -cn --arg title "$title" --arg desc "$desc" --arg ts "$ts" --arg task "$task" \
  --arg ev "$ev" --arg prio "P$prio" --argjson color "$color" \
  '{content:"<@847539593892855859> <@831889768466874448>",
    embeds:[{title:$title, description:$desc, color:$color, timestamp:$ts,
      fields:[{name:"Event", value:$ev, inline:true},
              {name:"Priority", value:$prio, inline:true},
              {name:"Next task", value:$task, inline:false}],
      footer:{text:"Feather · autonomous display server"}}],
    allowed_mentions:{parse:[], users:["847539593892855859","831889768466874448"]}}' >> "$spool"
if [ "$(wc -l < "$spool")" -gt 1000 ]; then
  tail -n 1000 "$spool" > "$spool.t" && mv "$spool.t" "$spool"
fi
[ -n "${WEBHOOK_URL:-}" ] || exit 0
now=$(date +%s%N); last=$(cat "$stamp" 2>/dev/null || echo 0)
if [ "$prio" != 1 ] && [ $(( (now - last) / 1000000 )) -lt 2200 ]; then exit 0; fi
if [ "$prio" = 1 ]; then
  line=$(tail -n 1 "$spool")
  head -n -1 "$spool" > "$spool.t" && mv "$spool.t" "$spool"
else
  line=$(head -n 1 "$spool")
  tail -n +2 "$spool" > "$spool.t" && mv "$spool.t" "$spool"
fi
[ -n "$line" ] || exit 0
date +%s%N > "$stamp"
( curl -sS -m 5 -o /dev/null -X POST -H 'Content-Type: application/json' \
    --data-binary "$line" "$WEBHOOK_URL" >/dev/null 2>&1 || true ) &
