"""Offline checks for GPUI packaging; no publisher keys or live desktop."""
import importlib.util
import io
from pathlib import Path
import json
import plistlib
import subprocess
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch


spec = importlib.util.spec_from_file_location("preview", Path(__file__).resolve().parents[1] / "package-gpui.py")
preview = importlib.util.module_from_spec(spec)
spec.loader.exec_module(preview)


class PreviewTests(unittest.TestCase):
    def test_cli_is_mandatory_for_release_and_opt_in_for_preview(self):
        for flags in (["--release"], ["--release", "--test-cli-owner"], ["--release", "--with-cli"]):
            _, args = preview.parse_options(flags)
            self.assertTrue(args.with_cli)
            self.assertFalse(args.with_session)
        _, plain = preview.parse_options([])
        self.assertFalse(plain.with_cli)
        _, both = preview.parse_options(["--debug", "--with-cli", "--with-session", "--test-cli-owner"])
        self.assertTrue(both.with_cli and both.with_session)
        for flags in (["--test-cli-owner"], ["--release", "--debug"], ["--release", "--open-with"],
                      ["--release", "--with-session"], ["--release", "--smoke-x11"]):
            with self.subTest(flags=flags), patch("sys.stderr", new=io.StringIO()), self.assertRaises(SystemExit):
                preview.parse_options(flags)

    def test_release_artifact_names_are_native_gpui_archives(self):
        self.assertEqual(
            preview.release_artifact_name("0.1.0", "linux", "x64"),
            "VibeShell-GPUI-0.1.0-linux-x64.tar.gz",
        )
        self.assertEqual(
            preview.release_artifact_name("0.1.0", "windows", "x64"),
            "VibeShell-GPUI-0.1.0-windows-x64.zip",
        )

    def test_gpui_manifest_is_separate_from_tauri_assets(self):
        script = Path(__file__).resolve().parents[1] / "generate-gpui-latest-json.js"
        signature = "untrusted comment: fixture\nAAAA\ntrusted comment: fixture\nAAAA\n"
        names = [
            "VibeShell-GPUI-0.1.0-windows-x64.zip",
            "VibeShell-GPUI-0.1.0-macos-arm64.tar.gz",
            "VibeShell-GPUI-0.1.0-macos-x64.tar.gz",
            "VibeShell-GPUI-0.1.0-linux-x64.tar.gz",
        ]
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            for name in names:
                (root / name).write_bytes(b"native fixture")
                (root / (name + ".minisig")).write_text(
                    signature.replace("\ntrusted comment: fixture", "\ntrusted comment: timestamp:1\tfile:" + name + "\thashed")
                )
            (root / "VibeShell-1.2.4-linux-x64.AppImage").write_bytes(b"tauri fixture")
            (root / "VibeShell-1.2.4-linux-x64.AppImage.sig").write_text(signature)
            subprocess.run(
                ["node", str(script), str(root), "0.1.0", "v0.1.0", "owner/repo"],
                check=True,
                capture_output=True,
                text=True,
            )
            manifest = json.loads((root / "gpui-latest.json").read_text())
            self.assertEqual(manifest["schema"], 1)
            self.assertEqual(manifest["product"], "vibeshell-gpui")
            self.assertEqual(set(manifest["platforms"]), {
                "windows-x86_64", "darwin-aarch64", "darwin-x86_64", "linux-x86_64",
            })
            self.assertEqual(
                {entry["name"] for entry in manifest["platforms"].values()}, set(names)
            )
            self.assertTrue(all(entry["signature"].startswith("untrusted comment:")
                                for entry in manifest["platforms"].values()))

    def test_gpui_manifest_rejects_a_tauri_only_release(self):
        script = Path(__file__).resolve().parents[1] / "generate-gpui-latest-json.js"
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            artifact = root / "VibeShell-1.2.4-linux-x64.AppImage"
            artifact.write_bytes(b"tauri fixture")
            (root / (artifact.name + ".sig")).write_text(
                "untrusted comment: fixture\nAAAA\ntrusted comment: fixture\nAAAA\n"
            )
            result = subprocess.run(
                ["node", str(script), str(root), "0.1.0", "v0.1.0", "owner/repo"],
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("Missing GPUI updater signatures", result.stderr)

    def test_owner_handshake_cannot_pass_with_zero_tests_or_a_stale_receipt(self):
        with TemporaryDirectory() as tmp, patch.object(preview.sp, "run") as run:
            helper = Path(tmp).resolve() / "unpacked CLI"
            run.return_value.stdout = "running 0 tests"
            with self.assertRaisesRegex(RuntimeError, "No CLI owner handshake"):
                preview.verify_cli_owner(helper)
            stale = Path(run.call_args.kwargs["env"]["VIBESHELL_TEST_GPUI_RECEIPT"])

            def record(command, *, env, **kwargs):
                self.assertIn("--exact", command)
                self.assertEqual(env["VIBESHELL_TEST_GPUI_CLI"], str(helper))
                receipt = Path(env["VIBESHELL_TEST_GPUI_RECEIPT"])
                self.assertEqual(Path(env["XDG_RUNTIME_DIR"]), receipt.parent)
                self.assertEqual(Path(env["VIBESHELL_GPUI_DATA_DIR"]).parent, receipt.parent)
                self.assertNotEqual(stale, receipt)
                self.assertFalse(receipt.exists())
                receipt.write_bytes(b"owner-session-matched")

            run.side_effect = record
            preview.verify_cli_owner(helper)
            self.assertFalse(Path(run.call_args.kwargs["env"]["VIBESHELL_TEST_GPUI_RECEIPT"]).exists())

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

    def test_open_with_is_a_local_macos_opt_in(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            folder, dest = root / "preview", root / "extracted"
            folder.mkdir()
            dest.mkdir()
            binary = root / preview.BIN
            binary.write_bytes(b"desktop fixture")
            for platform, release in (("windows", False), ("linux", False), ("macos", True)):
                with self.assertRaisesRegex(ValueError, "local macOS preview"):
                    preview.stage(folder, binary, platform, "0.1.0", release=release, open_with=True)
            with patch.object(preview.sp, "run") as run:
                entry = preview.stage(folder, binary, "macos", "0.1.0", open_with=True)
                _, client = preview.archive_and_verify(folder, dest, "macos", entry)
            self.assertEqual([call.args[0][0] for call in run.call_args_list], ["codesign", "codesign"])
            info = plistlib.loads((client.parents[1] / "Info.plist").read_bytes())
            self.assertEqual(info["CFBundleIdentifier"], "com.vibeshell.gpui")
            self.assertNotIn("CFBundleURLTypes", info)
            types = info["CFBundleDocumentTypes"]
            self.assertEqual(len(types), 3)
            self.assertTrue(all(t["LSHandlerRank"] == "Alternate" for t in types))
            self.assertEqual([(t["CFBundleTypeRole"], t["CFBundleTypeExtensions"]) for t in types], [
                ("Editor", ["md", "markdown", "mdx"]),
                ("Editor", ["txt", "log", "csv", "json", "yaml", "yml", "toml", "css",
                            "xml", "ini", "conf"]),
                ("Viewer", ["png", "jpg", "jpeg", "gif", "webp", "bmp"]),
            ])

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

    def test_desktop_cli_uses_root_artifact_not_legacy_binary(self):
        with TemporaryDirectory() as tmp:
            records = []
            for workspace, package, binary in [("app", preview.BIN, preview.BIN), ("cli", "vshell", preview.CLI)]:
                target = Path(tmp) / workspace
                executable = target / "debug" / binary
                executable.parent.mkdir(parents=True)
                executable.write_bytes(b"fixture")
                records.extend([json.dumps({"packages": [{"name": package, "version": "1", "id": workspace}],
                                            "target_directory": str(target)}),
                                json.dumps({"reason": "compiler-artifact", "package_id": workspace,
                                            "target": {"name": binary, "kind": ["bin"]}, "executable": str(executable)})])
            with patch.object(preview, "output", side_effect=records) as cargo:
                binaries, _ = preview.build("linux", "debug", with_cli=True)
                self.assertEqual(binaries[preview.CLI], executable)
                self.assertIn("Cargo.toml", cargo.call_args_list[-1].args)
                self.assertIn("gpui-desktop/Cargo.toml", cargo.call_args_list[1].args)
                self.assertTrue(all("--locked" in call.args for call in cargo.call_args_list))
            records[-1] = records[-1].replace(preview.CLI, "vibeshell")
            with patch.object(preview, "output", side_effect=records):
                with self.assertRaisesRegex(RuntimeError, preview.CLI):
                    preview.build("linux", "debug", with_cli=True)

    def test_cli_is_sibling_checked_after_unpack_and_signed_before_mac_app(self):
        for platform in ("linux", "windows", "macos"):
            with self.subTest(platform=platform), TemporaryDirectory() as tmp:
                root = Path(tmp)
                folder, dest = root / "preview", root / "dest"
                folder.mkdir()
                dest.mkdir()
                ext = ".exe" if platform == "windows" else ""
                binary, cli = [root / (name + ext) for name in (preview.BIN, preview.CLI)]
                binary.write_bytes(b"desktop")
                cli.write_bytes(b"desktop CLI")
                with patch.object(preview.sp, "run") as sign, patch.object(preview, "verify_cli") as check:
                    entry = preview.stage(folder, binary, platform, "0.1.0", cli)
                    relative = entry.parent / cli.name
                    _, client = preview.archive_and_verify(folder, dest, platform, entry, cli=relative,
                                                           cli_version="0.1.0")
                    check.assert_called_once_with(client.parent / cli.name, platform, "0.1.0")
                    self.assertEqual((client.parent / cli.name).read_bytes(), b"desktop CLI")
                    if platform == "macos":
                        self.assertEqual(sign.call_args_list[0].args[0][-1], folder / relative)
                        self.assertEqual(sign.call_args_list[1].args[0][-1].suffix, ".app")

    def test_release_roundtrip_includes_only_the_native_pair_and_licensed_resources(self):
        for host, (platform, arch) in preview.HOSTS.items():
            with self.subTest(host=host), TemporaryDirectory() as tmp:
                root = Path(tmp)
                folder = root / f"VibeShell-GPUI-0.1.0-{platform}-{arch}"
                dest = root / "unpacked"
                folder.mkdir()
                dest.mkdir()
                ext = ".exe" if platform == "windows" else ""
                binaries = {}
                for name in (preview.BIN, preview.CLI, preview.COMPANION, "vibeshell"):
                    binaries[name] = root / (name + ext)
                    binaries[name].write_text(name)
                with patch.object(preview.sp, "run"), patch.object(preview, "verify_cli") as check:
                    entry, cli, manifest = preview.stage_release(folder, binaries, host, "0.1.0")
                    archive, client = preview.archive_and_verify(
                        folder, dest, platform, entry, cli=cli,
                        app_name=preview.RELEASE_DISPLAY_NAME, cli_version="0.1.0")
                unpacked = dest / folder.name
                self.assertEqual(archive.name, preview.release_artifact_name("0.1.0", platform, arch))
                self.assertEqual(manifest, json.loads((unpacked / "gpui-package.json").read_text()))
                self.assertEqual(manifest["target"], host)
                self.assertEqual(manifest["format"], "zip" if platform == "windows" else "tar.gz")
                self.assertEqual(manifest["entry"], entry.as_posix())
                self.assertEqual(manifest["desktop_cli"], cli.as_posix())
                self.assertEqual(manifest["desktop_cli_version"], manifest["version"])
                self.assertNotIn("session_companion", manifest)
                self.assertEqual(client.name, preview.BIN + ext)
                helper = client.parent / (preview.CLI + ext)
                self.assertEqual(helper, unpacked / cli)
                check.assert_called_once_with(helper, platform, manifest["version"])
                allowed = {client, helper}
                resources = client.parent
                if platform == "macos":
                    self.assertEqual(entry.parent, Path("VibeShell GPUI.app/Contents/MacOS"))
                    resources = client.parents[1] / "Resources"
                    plist = client.parents[1] / "Info.plist"
                    info = plistlib.loads(plist.read_bytes())
                    self.assertEqual(info["CFBundleShortVersionString"], manifest["version"])
                    self.assertNotIn("CFBundleDocumentTypes", info)
                    allowed.update((plist, resources / "icon.icns"))
                else:
                    self.assertEqual(client.parent, unpacked)
                for notice in ("LICENSE", "NOTICE", "licenses/legacy-MIT.txt"):
                    self.assertEqual((resources / notice).read_bytes(), (preview.ROOT / notice).read_bytes())
                    allowed.add(resources / notice)
                self.assertEqual({unpacked / name for name in manifest["sha256"]}, allowed)
                self.assertEqual({p for p in unpacked.rglob("*") if p.is_file()},
                                 allowed | {unpacked / "gpui-package.json"})

    def test_release_requires_the_dedicated_cli_not_the_session_helper_or_tauri(self):
        for wrong in (None, Path(preview.COMPANION), Path("vibeshell")):
            with self.subTest(cli=wrong), self.assertRaisesRegex(ValueError, "dedicated CLI"):
                preview.stage(Path("unused"), Path(preview.BIN), "linux", "0.1.0", wrong, release=True)

    def test_cli_must_report_desktop_version_before_any_ipc(self):
        correct = f"{preview.CLI} 0.1.0\n"
        for reports in ([f"{preview.CLI} 0.1.1"], ["vibeshell 0.1.0"],
                        [correct, "vibeshell 1.2.4"], [correct, correct + "unexpected"]):
            with self.subTest(reports=reports), TemporaryDirectory() as tmp:
                helper = Path(tmp) / (preview.CLI + ".exe")
                helper.write_bytes(b"fixture")
                replies = [subprocess.CompletedProcess([], 0, stdout=report) for report in reports]
                with patch.object(preview.sp, "run", side_effect=replies) as run:
                    with self.assertRaisesRegex(RuntimeError, "CLI version"):
                        preview.verify_cli(helper, "windows", "0.1.0")
                    self.assertEqual([c.args[0][1] for c in run.call_args_list],
                                     ["--version", "version"][:len(reports)])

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
