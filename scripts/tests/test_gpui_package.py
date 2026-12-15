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
