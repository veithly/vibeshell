"""Synthetic gate tests: no compositor, credential, live desktop or human input."""

from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
import os
from pathlib import Path
import stat
from types import SimpleNamespace
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import wayland_preflight as probe


REGISTRY = """\
interface: 'wl_compositor', version:  3, name:  1
interface: 'wl_shm', version:  1, name:  2
interface: 'xdg_wm_base', version:  1, name:  3
interface: 'wl_output', version:  2, name:  4
        model: 'private-model'
interface: 'wl_seat', version:  5, name:  5
        name: private-seat
        capabilities: pointer keyboard
"""


class RegistryTests(unittest.TestCase):
    def test_optional_capabilities(self):
        self.assertEqual(probe.check_registry(REGISTRY), (1, False))
        second = "interface: 'wl_output', version:  4, name:  6\n"
        ime = "interface: 'zwp_text_input_manager_v3', version:  1, name:  7\n"
        self.assertEqual(probe.check_registry(REGISTRY + second + ime), (2, True))

    def test_incompatible_or_ambiguous(self):
        for report in (
            "", REGISTRY.replace("wl_shm", "unused"),
            REGISTRY.replace("version:  3", "version:  2"),
            REGISTRY.replace("version:  5", "version:  4"),
            REGISTRY + "interface: 'wl_output', version:  1, name:  6",
            REGISTRY + "interface: 'wl_seat', version:  8, name:  6",
            REGISTRY.replace("pointer keyboard", "keyboard"),
            REGISTRY.replace("pointer keyboard", "pointer"),
            REGISTRY.replace("capabilities:", "name:"),
            REGISTRY + "interface: unexpected",
        ):
            with self.subTest(report=report), self.assertRaises(probe.Blocked):
                probe.check_registry(report)


@unittest.skipUnless(sys.platform == "linux" and os.geteuid() != 0, "non-root Linux only")
class PreflightTests(unittest.TestCase):
    def start(self, patcher):
        self.addCleanup(patcher.stop)
        return patcher.start()

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.runtime = Path(temp.name).resolve()
        self.path = self.runtime / "wayland-88"
        self.info = SimpleNamespace(st_mode=stat.S_IFSOCK, st_uid=os.geteuid(),
                                    st_dev=1, st_ino=42)
        original = Path.lstat
        self.start(patch.object(Path, "lstat", lambda p: self.info if p == self.path else original(p)))
        self.start(patch.dict(os.environ, clear=True, XDG_RUNTIME_DIR=str(self.runtime),
                              WAYLAND_DISPLAY=self.path.name, XDG_SESSION_TYPE="wayland",
                              SSH_AUTH_SOCK="private-agent"))
        self.which = self.start(patch.object(probe.shutil, "which", return_value="/usr/bin/wayland-info"))
        self.run_info = self.start(patch.object(probe.subprocess, "run"))
        self.run_info.return_value.stdout = REGISTRY.encode()

    def check(self, code=2, path=None):
        output = StringIO()
        with redirect_stdout(output), redirect_stderr(output):
            self.assertEqual(probe.main(["--disposable-socket", str(path or self.path)]), code)
        self.assertIn("BLOCKED" if code else "NOT RUN", output.getvalue())
        self.assertNotIn("private-", output.getvalue())

    def test_only_minimal_environment_reaches_probe(self):
        self.check(0)
        self.run_info.assert_called_once()
        options = self.run_info.call_args.kwargs
        self.assertEqual(set(options["env"]), {"WAYLAND_DISPLAY", "XDG_RUNTIME_DIR", "LC_ALL"})
        self.assertTrue(options["check"])
        self.assertEqual(options["timeout"], 5)

    def test_ambiguous_environment_never_probes(self):
        for invalid in ({"DISPLAY": ":1"}, {"GPUI_HEADLESS": ""}, {"WAYLAND_SOCKET": "9"},
                        {"WAYLAND_DISPLAY": "../wayland-88"}, {"XDG_SESSION_TYPE": "x11"},
                        {"WAYLAND_DISPLAY": ""}, {"XDG_RUNTIME_DIR": "."}, {"SSH_TTY": "x"}):
            with self.subTest(invalid=invalid), patch.dict(os.environ, invalid):
                self.check()
        self.check(path=self.runtime / "wayland-2")
        self.runtime.chmod(0o755)
        self.check()
        self.run_info.assert_not_called()

    def test_foreign_socket_never_probes(self):
        self.info.st_uid += 1
        self.check()
        self.run_info.assert_not_called()

    def test_links_files_and_missing_sockets_never_probe(self):
        link = self.runtime / "wayland-77"
        with patch.dict(os.environ, WAYLAND_DISPLAY=link.name):
            self.check(path=link)
            link.touch()
            self.check(path=link)
            link.unlink()
            link.symlink_to(self.path)
            self.check(path=link)
        self.run_info.assert_not_called()

    def test_no_registry_is_blocked(self):
        self.which.return_value = None
        self.check()
        self.run_info.assert_not_called()
        self.which.return_value = "/usr/bin/wayland-info"
        for error in (subprocess.TimeoutExpired("private-command", 5),
                      subprocess.CalledProcessError(1, "private-command"), OSError()):
            self.run_info.side_effect = error
            self.check()

    def test_changed_socket_is_blocked(self):
        def replace(*args, **kwargs):
            self.info.st_ino += 1
            return subprocess.CompletedProcess(args, 0, REGISTRY.encode())

        self.run_info.side_effect = replace
        self.check()


if __name__ == "__main__":
    unittest.main()
