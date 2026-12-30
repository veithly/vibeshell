#!/bin/sh
[ "$1" = -lc ] || exit 1
printf '__VIBESHELL_PATH__%s' "$PATH"
