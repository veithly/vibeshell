#!/usr/bin/env python3
"""Check prerequisites, never launch VibeShell or generate input. Linux QA only."""

import argparse
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys


class Blocked(Exception):
    pass


def check_socket(expected):
    # Deliberately narrower than GPUI: no fallback, inherited fd or nested path.
    for key in ("GPUI_HEADLESS", "WAYLAND_SOCKET", "DISPLAY"):
        if key in os.environ:
            raise Blocked(f"{key} must be unset for this check")
    if any(k in os.environ for k in ("SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY",
                                     "XRDP_SESSION", "X2GO_SESSION", "VNCDESKTOP")):
        raise Blocked("remote session markers; use a local disposable desktop")
    if os.environ.get("XDG_SESSION_TYPE") != "wayland":
        raise Blocked("need a native Wayland session")
    display = os.environ.get("WAYLAND_DISPLAY", "")
    runtime = Path(os.environ.get("XDG_RUNTIME_DIR", ""))
    if not re.fullmatch(r"wayland-[0-9]+", display) or not runtime.is_absolute():
        raise Blocked("need a numbered WAYLAND_DISPLAY and absolute XDG_RUNTIME_DIR")
    path = runtime / display
    if expected != str(path) or runtime.resolve(strict=True) != runtime:
        raise Blocked("display path does not match the designated disposable socket")
    directory = runtime.stat()
    if directory.st_uid != os.geteuid() or stat.S_IMODE(directory.st_mode) != 0o700:
        raise Blocked("need an owned, private runtime directory")
    info = path.lstat()
    if info.st_uid != os.geteuid() or not stat.S_ISSOCK(info.st_mode):
        raise Blocked("need an owned Wayland socket, not a link or file")
    return info.st_dev, info.st_ino


def check_registry(report):
    # Minimum bindings in gpui_platform_linux 0.3.0, linux/wayland/client.rs.
    minimum = {"wl_compositor": 3, "wl_shm": 1, "xdg_wm_base": 1,
               "wl_output": 2, "wl_seat": 5}
    counts = {}
    current = None
    seats = []
    for line in report.splitlines():
        line = line.strip()
        if line.startswith("interface:"):
            match = re.match(r"interface:\s*'(\w+)',\s*version:\s*(\d+),", line)
            if not match:
                raise Blocked("unrecognized wayland-info format")
            current, version = match.groups()
            if current in minimum and int(version) < minimum[current]:
                raise Blocked(f"{current} version below {minimum[current]}")
            counts[current] = counts.get(current, 0) + 1
        elif current == "wl_seat" and line.startswith("capabilities:"):
            seats.append(set(line.split(":", 1)[1].replace(",", " ").split()))
    for name in minimum:
        if name not in counts:
            raise Blocked(f"missing {name}")
    # No multi-seat inference; GPUI does not combine capabilities across seats.
    if counts["wl_seat"] != 1 or len(seats) != 1 or not {"pointer", "keyboard"} <= seats[0]:
        raise Blocked("need one unambiguous seat with pointer and keyboard")
    return counts["wl_output"], "zwp_text_input_manager_v3" in counts


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--disposable-socket", required=True, metavar="ABSOLUTE_PATH",
                        help="only for a known disposable account/VM, never a personal session")
    args = parser.parse_args(argv)
    try:
        if sys.platform != "linux" or os.geteuid() == 0:
            raise Blocked("need a non-root Linux fixture")
        before = check_socket(args.disposable_socket)
        tool = shutil.which("wayland-info", path=os.defpath)
        if not tool:
            raise Blocked("system wayland-info unavailable")
        # Do not forward agents, bus addresses, loaders or unrelated environment.
        result = subprocess.run(
            [tool], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
            timeout=5, check=True, env={"LC_ALL": "C", "XDG_RUNTIME_DIR": os.environ["XDG_RUNTIME_DIR"],
                                        "WAYLAND_DISPLAY": os.environ["WAYLAND_DISPLAY"]},
        )
        if check_socket(args.disposable_socket) != before:
            raise Blocked("display socket changed during check")
        outputs, text_input = check_registry(result.stdout.decode("utf-8", "replace"))
    except Blocked as error:
        print(f"BLOCKED: {error}", file=sys.stderr)
        return 2
    except (OSError, RuntimeError, subprocess.SubprocessError, ValueError):
        print("BLOCKED: cannot verify display or registry", file=sys.stderr)
        return 2
    if outputs > 1:
        print("Multiple outputs: confirm target bounds and scaling separately on each")
    print(f"Preflight only: outputs={outputs} text_input_v3={text_input}; app and gestures NOT RUN")
    return 0


if __name__ == "__main__":
    sys.exit(main())
