"""Worker for x11-smoke.sh. Only run in its private Xvfb process tree."""

from contextlib import contextmanager
from pathlib import Path
import os
import re
import subprocess as sp
import sys
import time


def run(*args, check=True):
    result = sp.run(args, text=True, stdout=sp.PIPE, check=check, timeout=8)
    return result.stdout.strip()


@contextmanager
def launch(log, *args):
    with log.open("w") as output:
        process = sp.Popen(args, stdout=output, stderr=sp.STDOUT)
        try:
            yield process
        finally:
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=5)
                except sp.TimeoutExpired:
                    process.kill()
                    process.wait()


def wait_for(description, process, probe, seconds=20):
    until = time.monotonic() + seconds
    while time.monotonic() < until:
        if process.poll() is not None:
            raise RuntimeError(f"{description}: process exited ({process.returncode})")
        value = probe()
        if value:
            return value
        time.sleep(0.1)
    raise TimeoutError(description)


def geometry(wid):
    # Openbox reparents windows. Use the client's absolute origin, not its
    # parent's coordinates or the location of the pointer.
    info = run("xwininfo", "-id", wid)
    fields = ("Absolute upper-left X", "Absolute upper-left Y", "Width", "Height")
    return tuple(int(re.search(field + r":\s*(-?\d+)", info)[1]) for field in fields)


def pointer(*args):
    run("xdotool", *map(str, args))


def capture(wid, out, label):
    image = out / f"{label}.png"
    run("import", "-silent", "-window", wid, image)
    colors = int(run("identify", "-format", "%k", image))
    if colors < 8:
        raise RuntimeError(f"{label}: likely blank surface ({colors} colors)")
    bounds = geometry(wid)
    print(f"{label}: x,y,w,h={bounds}, colors={colors}", flush=True)
    return bounds


def drag(wid, out, label, start_y, dx, dy, moving):
    x, y, w, h = geometry(wid)
    # Window-local test point on the empty gutter or on content. Use absolute
    # XTEST coordinates throughout so movement doesn't chase the moving window.
    px, py = x + 550, y + start_y
    pointer("mousemove", px, py, "sleep", "0.10", "mousedown", 1)
    try:
        for step in range(1, 13):
            pointer("mousemove", px + dx * step // 12, py + dy * step // 12)
            time.sleep(0.06)
    finally:
        pointer("mouseup", 1)
    time.sleep(0.5)
    left, top, width, height = capture(wid, out, label)
    if (w, h) != (width, height):
        raise RuntimeError(f"{label}: drag resized the window")
    if moving:
        # The app arms the native gesture only after leaving its click slop.
        if abs(left - x - dx) > 20 or abs(top - y - dy) > 15:
            raise RuntimeError(f"{label}: expected movement near {dx},{dy}")
    elif (left, top) != (x, y):
        raise RuntimeError(f"{label}: unexpected window movement")


def check_window(app, out):
    def visible():
        return run("xdotool", "search", "--onlyvisible", "--name", "^VibeShell$", check=False)

    wid = wait_for("one visible VibeShell window", app, visible, seconds=45)
    if not wid.isdigit():
        raise RuntimeError("ambiguous window match")
    pointer("windowactivate", wid)
    time.sleep(1)
    if run("xdotool", "getactivewindow") != wid:
        raise RuntimeError("VibeShell did not receive focus")
    _, _, width, height = capture(wid, out, "initial")
    if (width, height) != (1200, 800):
        raise RuntimeError("expected 1200×800 at 1x on a fresh profile")
    drag(wid, out, "body", 300, 120, 60, False)
    drag(wid, out, "slop", 20, 2, 1, False)
    drag(wid, out, "move-forward", 20, 120, 60, True)
    drag(wid, out, "move-back", 20, -120, -60, True)
    for zoomed in (True, False):
        x, y, _, _ = geometry(wid)
        pointer("mousemove", x + 550, y + 20, "click", "--repeat", 2, "--delay", 100, 1)
        time.sleep(0.8)
        _, _, w, h = capture(wid, out, "maximized" if zoomed else "restored")
        if zoomed and not (w > width and h > height):
            raise RuntimeError("double-click did not maximize")
        if not zoomed and (w, h) != (width, height):
            raise RuntimeError("double-click did not restore the original size")
    if app.poll() is not None or run("xdotool", "getactivewindow") != wid:
        raise RuntimeError("app exited or lost focus during the gestures")
    print("PASS: X11 startup, focus, content exclusion, click slop, moves and zoom/restore")


def main(binary, out):
    profile = Path.cwd()
    if (not re.fullmatch(r":\d+", os.environ.get("DISPLAY", ""))
            or not Path(os.environ["XAUTHORITY"]).resolve().is_relative_to(profile)
            or Path.home() != profile / "home"):
        raise RuntimeError("use x11-smoke.sh; an isolated Xvfb display is required")
    with launch(out / "openbox.log", "openbox", "--sm-disable") as wm:
        wait_for("Openbox startup", wm, lambda: "window id #" in run(
            "xprop", "-root", "_NET_SUPPORTING_WM_CHECK", check=False
        ))
        if run("xdotool", "getdisplaygeometry") != "1680 1050":
            raise RuntimeError("unexpected display geometry")
        if binary == "--preflight":
            print("PASS: Xvfb and Openbox only; no GPUI tests requested")
            return
        with launch(out / "app.log", binary) as app:
            check_window(app, out)


if __name__ == "__main__":
    main(sys.argv[1], Path(sys.argv[2]))
