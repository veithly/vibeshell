#!/usr/bin/env python3
"""Check standard SFTP v3 RENAME against a local OpenSSH sftp-server binary.

Tests the server operation used for publication, independently of the GPUI
transport tests. No SSH listener, network, user files or shell credentials.
"""
import argparse
import os
import selectors
from pathlib import Path
import struct
import subprocess
import tempfile
import time


def u32(number):
    return struct.pack(">I", number)


def string(value):
    return u32(len(value)) + value


def request(payload):
    return u32(len(payload)) + payload


def read_packet(stream):
    end = time.monotonic() + 3
    with selectors.DefaultSelector() as ready:
        ready.register(stream, selectors.EVENT_READ)

        def take(length):
            data = b""
            while len(data) < length:
                if not ready.select(max(0, end - time.monotonic())):
                    raise TimeoutError("No reply from local sftp-server")
                chunk = os.read(stream.fileno(), length - len(data))
                if not chunk:
                    raise ValueError("Short packet")
                data += chunk
            return data

        size, = struct.unpack(">I", take(4))
        if not 1 <= size <= 65536:
            raise ValueError("Invalid packet length")
        return take(size)


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("sftp_server", type=Path, help="Absolute OpenSSH sftp-server binary")
    args = cli.parse_args()
    if not args.sftp_server.is_absolute() or not os.access(args.sftp_server, os.X_OK):
        cli.error("Pass the absolute path to the installed sftp-server binary")

    with tempfile.TemporaryDirectory(prefix="vibeshell-sftp-probe-") as base:
        root = Path(base)
        initial_file = root / "existing"
        staged_file = root / ".staged.part"
        initial = b"keep existing fixture bytes"
        incoming = b"new bytes from the staged fixture"
        initial_file.write_bytes(initial)
        staged_file.write_bytes(incoming)
        staged_file.chmod(0o600)

        def rename(identifier, filename):
            return request(bytes([18]) + u32(identifier) + string(b".staged.part") + string(filename))

        init = request(bytes([1]) + u32(3))
        with subprocess.Popen([args.sftp_server], stdin=subprocess.PIPE,
                              stdout=subprocess.PIPE, cwd=root) as client:
            try:
                def roundtrip(packet):
                    client.stdin.write(packet)
                    client.stdin.flush()
                    return read_packet(client.stdout)

                version = roundtrip(init)
                denied = roundtrip(rename(1, b"existing"))
                allowed = roundtrip(rename(2, b"new"))
            finally:
                client.stdin.close()
                try:
                    client.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    client.kill()
                    client.wait()
        if version[0] != 2 or struct.unpack(">I", version[1:5]) != (3,):
            raise RuntimeError("Server did not negotiate SFTP v3")
        for packet, identifier, expected_success in [(denied, 1, False), (allowed, 2, True)]:
            if packet[0] != 101:
                raise RuntimeError("Expected an SFTP status packet")
            actual_id, code = struct.unpack(">II", packet[1:9])
            if actual_id != identifier or (code == 0) != expected_success:
                raise RuntimeError(f"Unexpected RENAME result: id={actual_id}, status={code}")
        if (initial_file.read_bytes() != initial or (root / "new").read_bytes() != incoming
                or staged_file.exists()):
            raise RuntimeError("Unexpected bytes after staged publication")
        print("OpenSSH SFTP v3 RENAME: existing destination intact; absent destination published.")


if __name__ == "__main__":
    main()
