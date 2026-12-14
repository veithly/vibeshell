#!/usr/bin/env bash
# Real GPUI + synthetic pointer input in a disposable X11 desktop, never $DISPLAY.
set -euo pipefail
umask 077

if [[ $# != 1 ]]; then
  echo "usage: $0 /path/to/vibeshell-gpui | --preflight" >&2
  exit 2
fi
for tool in python3 xvfb-run Xvfb xauth dbus-run-session openbox xdotool xprop xwininfo import identify; do
  command -v "$tool" >/dev/null || { echo "Missing dependency: $tool" >&2; exit 2; }
done

binary=$1
if [[ "$binary" != --preflight ]]; then
  [[ -x "$binary" && -f "$binary" ]] || { echo "No executable: $binary" >&2; exit 2; }
  binary=$(realpath "$binary")
fi

runner=$(realpath "$(dirname "$0")/x11_checks.py")
mkdir -p test-results
out=$(mktemp -d "$(realpath test-results)/gpui-x11.XXXXXXXX")
echo "X11 evidence: $out"
profile=$(mktemp -d)
trap 'rm -rf -- "$profile"' EXIT
mkdir "$profile"/{home,config,data,cache,runtime}
# Don't expose the developer's config, session bus, SSH agent, tokens or real display.
keep=()
for key in LD_LIBRARY_PATH FONTCONFIG_FILE VK_DRIVER_FILES XDG_CONFIG_DIRS XDG_DATA_DIRS; do
  if [[ -n "${!key:-}" ]]; then keep+=("$key=${!key}"); fi
done
(
  cd "$profile"
  env -i PATH="$PATH" LC_ALL=C.UTF-8 HOME="$profile/home" TMPDIR="$profile" \
    XDG_CONFIG_HOME="$profile/config" XDG_DATA_HOME="$profile/data" \
    XDG_CACHE_HOME="$profile/cache" XDG_RUNTIME_DIR="$profile/runtime" \
    XDG_SESSION_TYPE=x11 "${keep[@]}" \
    xvfb-run -a -e "$out/xvfb.log" -s '-screen 0 1680x1050x24 -nolisten tcp' \
    dbus-run-session -- python3 -I "$runner" "$binary" "$out"
)
