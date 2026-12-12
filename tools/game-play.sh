#!/bin/sh
# Sends one command to a running game-play session and prints its answer.
# Usage: game-play.sh SESSION_DIRECTORY COMMAND [ARGUMENTS...]   (see mobile/examples/game-play.rs)
set -eu
session="$1"; shift
id="$(date +%s)$$"
printf '%s %s\n' "$id" "$*" > "$session/commands"
waited=0
until grep -q "^$id " "$session/done" 2>/dev/null; do
    sleep 0.2
    waited=$((waited + 1))
    [ "$waited" -lt 900 ] || { echo "no answer from the session" >&2; exit 1; }
done
cut -d' ' -f2- "$session/done"
