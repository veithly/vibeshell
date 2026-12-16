"""Offline checks for private GPUI packaging; no publisher keys or live desktop."""
import importlib.util
from pathlib import Path
import json
import plistlib
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch


spec = importlib.util.spec_from_file_location("preview", Path(__file__).resolve().parents[1] / "package-gpui.py")
preview = importlib.util.module_from_spec(spec)
spec.loader.exec_module(preview)


class PreviewTests(unittest.TestCase):
    def test_dirty_checkout_cannot_claim_revision(self):
        with patch.object(preview, "output", return_value="?? uncommitted.rs"):
            with self.assertRaisesRegex(RuntimeError, "clean checkout"):
                preview.clean_revision()

    def test_no_fallback_to_stale_or_wrong_binary(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            stale = root / "debug" / preview.BIN
            stale.parent.mkdir()
            stale.write_bytes(b"old binary")
            metadata = json.dumps({"packages": [{"name": preview.BIN, "version": "0.1.0",
                                                 "id": "expected"}], "target_directory": tmp})
            for package_id, path in [("other", stale), ("expected", root / "release" / preview.BIN)]:
                artifact = json.dumps({"reason": "compiler-artifact", "package_id": package_id,
                                       "target": {"name": preview.BIN, "kind": ["bin"]},
                                       "executable": str(path)})
                with patch.object(preview, "output", side_effect=[metadata, artifact]):
                    with self.assertRaisesRegex(RuntimeError, "native GPUI"):
                        preview.build("linux", "debug")

    def test_roundtrip_only_desktop_and_notices(self):
        for platform in ("linux", "windows", "macos"):
            with self.subTest(platform=platform), TemporaryDirectory() as tmp:
                root = Path(tmp)
                folder = root / "preview"
                folder.mkdir()
                dest = root / "extracted"
                dest.mkdir()
                binary = root / (preview.BIN + (".exe" if platform == "windows" else ""))
                binary.write_bytes(b"binary fixture")
                (root / "vibeshell").write_bytes(b"wrong sidecar")
                (root / "credentials.db").write_bytes(b"must never be copied")
                with patch.object(preview.sp, "run") as sign:
                    entry = preview.stage(folder, binary, platform, "0.1.0")
                    archive, client = preview.archive_and_verify(folder, dest, platform, entry)
                self.assertEqual(client.read_bytes(), binary.read_bytes())
                self.assertEqual((dest / "SHA256SUMS.txt").read_text().split()[0], preview.digest(archive))
                resources = client.parent
                expected = {client}
                if platform == "macos":
                    self.assertEqual(sign.call_args_list[0].args[0][:5],
                                     ["codesign", "--force", "--sign", "-", "--timestamp=none"])
                    self.assertEqual(sign.call_args_list[1].args[0][:3], ["codesign", "--verify", "--strict"])
                    plist = client.parents[1] / "Info.plist"
                    info = plistlib.loads(plist.read_bytes())
                    self.assertEqual(info["CFBundleIdentifier"], "com.vibeshell.gpui")
                    self.assertEqual(info["CFBundleExecutable"], client.name)
                    self.assertNotIn("CFBundleDocumentTypes", info)
                    resources = client.parents[1] / "Resources"
                    expected.update((plist, resources / info["CFBundleIconFile"]))
                else:
                    sign.assert_not_called()
                expected.update(resources / name for name in preview.NOTICES)
                self.assertEqual({p for p in (dest / "preview").rglob("*") if p.is_file()}, expected)

    def test_unpacked_content_drift_fails(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            folder = root / "preview"
            folder.mkdir()
            (folder / "app").write_bytes(b"fixture")
            dest = root / "output"
            dest.mkdir()
            with patch.object(preview, "inventory", side_effect=[{"app": "old"}, {"app": "different"}]):
                with self.assertRaisesRegex(RuntimeError, "does not match"):
                    preview.archive_and_verify(folder, dest, "windows", Path("app"))

    def test_opt_in_companion_must_be_current_cargo_artifact(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            folder = root / "debug"
            folder.mkdir()
            packages = [{"name": name, "version": "0.1.0", "id": name}
                        for name in (preview.BIN, "vibeshell-native-core")]
            metadata = json.dumps({"packages": packages, "target_directory": tmp})
            artifacts = []
            for package, binary in zip(packages, (preview.BIN, preview.COMPANION)):
                exe = folder / binary
                exe.write_bytes(b"fixture")
                artifacts.append(json.dumps({
                    "reason": "compiler-artifact", "package_id": package["id"],
                    "target": {"name": binary, "kind": ["bin"]}, "executable": str(exe),
                }))
            with patch.object(preview, "output", side_effect=[metadata, artifacts[0]]):
                with self.assertRaisesRegex(RuntimeError, "vibeshell-session"):
                    preview.build("linux", "debug", True)
            with patch.object(preview, "output", side_effect=[metadata, "\n".join(artifacts)]):
                binaries, _ = preview.build("linux", "debug", True)
                self.assertEqual(binaries[preview.COMPANION], folder / preview.COMPANION)
            with patch.object(preview, "output", side_effect=[metadata, "\n".join(artifacts)]):
                binaries, _ = preview.build("linux", "debug")
                self.assertEqual(list(binaries), [preview.BIN])

    def test_opt_in_roundtrip_checks_unpacked_helper_only(self):
        for platform in ("linux", "windows", "macos"):
            with self.subTest(platform=platform), TemporaryDirectory() as tmp:
                root = Path(tmp)
                folder, dest = root / "preview", root / "dest"
                folder.mkdir()
                dest.mkdir()
                ext = ".exe" if platform == "windows" else ""
                binary, helper = [root / (name + ext) for name in (preview.BIN, preview.COMPANION)]
                binary.write_bytes(b"desktop")
                helper.write_bytes(b"companion")
                with patch.object(preview.sp, "run"), patch.object(preview, "verify_companion") as check:
                    entry = preview.stage(folder, binary, platform, "0.1.0")
                    relative = preview.stage_companion(folder, helper, platform)
                    preview.archive_and_verify(folder, dest, platform, entry, relative)
                extracted = dest / folder.name / helper.name
                check.assert_called_once_with(extracted, platform)
                self.assertEqual(extracted.read_bytes(), b"companion")

    def test_discovery_never_calls_tools_and_rejects_extra_tools(self):
        with TemporaryDirectory() as tmp, patch.object(preview.sp, "run") as run:
            helper = Path(tmp) / "companion.exe"
            helper.write_bytes(b"fixture")
            init = {"id": 1, "result": {"serverInfo": {"name": "vibeshell-gpui-session"}}}
            tools = [{"name": "session_read"}]
            listing = {"id": 2, "result": {"tools": tools}}
            run.return_value.stdout = "\n".join(map(json.dumps, [init, listing]))
            preview.verify_companion(helper, "windows")
            options = run.call_args.kwargs
            calls = [json.loads(line)["method"] for line in options["input"].splitlines()]
            self.assertEqual(calls, ["initialize", "notifications/initialized", "tools/list"])
            self.assertFalse(Path(options["env"]["VIBESHELL_GPUI_DATA_DIR"]).exists())
            tools.append({"name": "unexpected"})
            run.return_value.stdout = "\n".join(map(json.dumps, [init, listing]))
            with self.assertRaisesRegex(RuntimeError, "tool list"):
                preview.verify_companion(helper, "windows")
