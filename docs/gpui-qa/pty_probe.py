"""Run in a disposable POSIX test terminal, locally or over loopback SSH only.

No server, shell commands, global input hooks or files. IME modes read only
their own foreground test PTY, discard input immediately and report counts.
"""

import argparse
import os
import secrets
import select
import sys
import termios
import time
import tty


def stream(seconds):
    token = secrets.token_hex(4)
    for n in range(seconds * 5):
        cols, rows = os.get_terminal_size()
        if not cols or not rows:
            raise SystemExit("invalid test PTY dimensions")
        print(f"{token} {n:04} {cols}x{rows}", flush=True)
        time.sleep(0.2)
    print(f"{token} end {seconds * 5}")


def ime(seconds, expected):
    fd = sys.stdin.fileno()
    state = termios.tcgetattr(fd)
    count = 0
    matched = True
    try:
        tty.setcbreak(fd)
        print(f"READY for {seconds}s; no Enter. Ctrl+C aborts.", flush=True)
        deadline = time.monotonic() + seconds
        while (remaining := deadline - time.monotonic()) > 0:
            if not select.select([fd], [], [], remaining)[0]:
                break
            chunk = os.read(fd, 64)
            if not chunk:
                raise EOFError("test PTY closed")
            matched &= chunk == expected[count:count + len(chunk)]
            count += len(chunk)
    finally:
        termios.tcsetattr(fd, termios.TCSANOW, state)
    exact = matched and count == len(expected)
    print(f"received={count} expected={len(expected)} exact={exact}")
    return exact


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("stream", "ime-cancel", "ime-commit"))
    parser.add_argument("--seconds", type=int, default=20)
    args = parser.parse_args()
    if not 1 <= args.seconds <= 120:
        parser.error("use a 1–120 second interval")
    if not os.isatty(0) or not os.isatty(1) or os.tcgetpgrp(0) != os.getpgrp():
        parser.error("requires a foreground, disposable POSIX PTY")
    if args.mode == "stream":
        stream(args.seconds)
        return 0
    expected = b"" if args.mode == "ime-cancel" else "你X".encode()
    return 0 if ime(args.seconds, expected) else 1


if __name__ == "__main__":
    raise SystemExit(main())
