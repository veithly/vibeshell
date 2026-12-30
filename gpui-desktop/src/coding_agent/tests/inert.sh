#!/bin/sh
set -eu
test -t 0 && test -t 1 || exit 2
[ "$PWD" = "$VS_AGENT_REPO" ] || exit 3
[ "${0##*/}" = "$VIBESHELL_AGENT_ID" ] || exit 4
{ printf '%s\t%s' "$VIBESHELL_AGENT_ID" "$PWD"; for arg do printf '\t%s' "$arg"; done; printf '\n'; } >> "$VS_AGENT_RECEIPT"
