#!/usr/bin/env bash
# Shows the end of a log as an error annotation on the workflow run, so a
# failure can be read without opening (or downloading) the full log.
f="$1"
[ -f "$f" ] || exit 0
msg=$(tail -n 45 "$f" | cut -c1-220 | sed 's/%/%25/g; s/\r//g' | awk '{printf "%s%%0A", $0}')
echo "::error title=$(basename "$f")::$msg"
