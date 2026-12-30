#!/usr/bin/env python3
"""Build and verify local GPUI preview or updater archives. Never install or publish."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import plistlib
import shutil
import subprocess as sp
import sys
import tarfile
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[1]
DESKTOP = ROOT / "gpui-desktop"
BIN = "vibeshell-gpui"
COMPANION = "vibeshell-session"
CLI = "vibeshell-gpui-cli"
DISPLAY_NAME = "VibeShell GPUI Preview"
RELEASE_DISPLAY_NAME = "VibeShell GPUI"
UPDATER_PRODUCT = "vibeshell-gpui"
NOTICES = ("LICENSE", "NOTICE", "licenses/legacy-MIT.txt")
# Only the baseline formats with a matching native editor or image viewer.
# SVG is editable source in GPUI, not an image preview. Do not claim it,
# unsupported codecs, wildcard document types or any URL scheme.
OPEN_WITH_TYPES = (
    ("Markdown document", "Editor", ["md", "markdown", "mdx"]),
    ("Text document", "Editor", [
        "txt", "log", "csv", "json", "yaml", "yml", "toml", "css", "xml", "ini", "conf",
    ]),
    ("Image", "Viewer", ["png", "jpg", "jpeg", "gif", "webp", "bmp"]),
)
HOSTS = {
    "x86_64-unknown-linux-gnu": ("linux", "x64"),
    "aarch64-unknown-linux-gnu": ("linux", "arm64"),
    "x86_64-apple-darwin": ("macos", "x64"),
    "aarch64-apple-darwin": ("macos", "arm64"),
    "x86_64-pc-windows-msvc": ("windows", "x64"),
    "aarch64-pc-windows-msvc": ("windows", "arm64"),
}


def output(*args):
    return sp.check_output(args, cwd=ROOT, text=True, encoding="utf-8").strip()


def clean_revision():
    if output("git", "status", "--porcelain", "--untracked-files=normal"):
        raise RuntimeError("Use a clean checkout to build a package tied to a revision")
    return output("git", "rev-parse", "--verify", "HEAD")


def digest(path):
    hasher = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            hasher.update(chunk)
    return hasher.hexdigest()


def release_artifact_name(version, platform, arch):
    suffix = ".zip" if platform == "windows" else ".tar.gz"
    return f"VibeShell-GPUI-{version}-{platform}-{arch}{suffix}"


def build(platform, profile, with_session=False, with_cli=False):
    targets = [(BIN, BIN)]
    if with_session:
        targets.append(("vibeshell-native-core", COMPANION))
    binaries, version = build_workspace(platform, profile, "gpui-desktop/Cargo.toml", targets)
    if with_cli:
        cli, _ = build_workspace(platform, profile, "Cargo.toml", [("vshell", CLI)])
        binaries.update(cli)
    return binaries, version


def build_workspace(platform, profile, manifest, names):
    # The CLI lives in a separate workspace. Resolve package IDs and target
    # paths independently; never search target/ for previously built tools.
    locked = ["--manifest-path", manifest, "--locked"]
    metadata = json.loads(output("cargo", "metadata", *locked, "--no-deps", "--format-version=1"))
    targets = []
    flags = ["--release"] if profile == "release" else []
    for name, binary in names:
        package, = [p for p in metadata["packages"] if p["name"] == name]
        targets.append((package, binary))
        flags.extend(["-p", name, "--bin", binary])
    log = output("cargo", "build", *locked, *flags, "--message-format=json-render-diagnostics")
    artifacts = [m for m in map(json.loads, log.splitlines())
                 if m["reason"] == "compiler-artifact" and m.get("executable")]
    binaries = {}
    for package, binary in targets:
        paths = [Path(m["executable"]) for m in artifacts if m["package_id"] == package["id"]
                 and m["target"]["kind"] == ["bin"] and m["target"]["name"] == binary]
        name = binary + (".exe" if platform == "windows" else "")
        expected = Path(metadata["target_directory"]) / profile / name
        if (paths != [expected] or not expected.is_file()
                or expected.is_symlink() or not expected.stat().st_size):
            raise RuntimeError(f"Expected exactly one native GPUI build of {binary}")
        binaries[binary] = expected
    return binaries, targets[0][0]["version"]


def stage(folder, executable, platform, version, cli=None, release=False, *, open_with=False):
    if open_with and (platform != "macos" or release):
        raise ValueError("--open-with requires a local macOS preview")
    suffix = ".exe" if platform == "windows" else ""
    if release and (executable.name != BIN + suffix or cli is None or cli.name != CLI + suffix):
        raise ValueError("A native GPUI release requires the desktop and its dedicated CLI")
    display_name = RELEASE_DISPLAY_NAME if release else DISPLAY_NAME
    resources = folder
    entry = folder / executable.name
    if platform == "macos":
        app = folder / (display_name + ".app")
        contents = app / "Contents"
        resources = contents / "Resources"
        resources.mkdir(parents=True)
        entry = contents / "MacOS" / BIN
        entry.parent.mkdir()
        shutil.copyfile(ROOT / "src-tauri/icons/icon.icns", resources / "icon.icns")
        info = {
            "CFBundleName": display_name,
            "CFBundleDisplayName": display_name,
            "CFBundleExecutable": BIN,
            "CFBundleIconFile": "icon.icns",
            "CFBundleIdentifier": "com.vibeshell.gpui",
            "CFBundlePackageType": "APPL",
            "CFBundleVersion": version,
            "CFBundleShortVersionString": version,
            "NSHighResolutionCapable": True,
        }
        if open_with:
            info["CFBundleDocumentTypes"] = [
                {"CFBundleTypeName": name, "CFBundleTypeRole": role,
                 "CFBundleTypeExtensions": extensions, "LSHandlerRank": "Alternate"}
                for name, role, extensions in OPEN_WITH_TYPES
            ]
        (contents / "Info.plist").write_bytes(plistlib.dumps(info))
    for name in NOTICES:
        (resources / name).parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(ROOT / name, resources / name)
    shutil.copyfile(executable, entry)
    if platform != "windows":
        entry.chmod(0o755)
    if cli is not None:
        # Sign nested code before the bundle, without modifying or installing
        # the user's existing CLI. The desktop resolves only this sibling.
        stage_companion(entry.parent, cli, platform)
    if platform == "macos":
        # Ad hoc only. The dash is deliberate: never access a signing identity.
        sp.run(["codesign", "--force", "--sign", "-", "--timestamp=none", app], check=True)
    return entry.relative_to(folder)


def stage_release(folder, binaries, host, version):
    """Stage the native pair and inventory the signed files before packing."""
    platform, arch = HOSTS[host]
    entry = stage(folder, binaries[BIN], platform, version, binaries.get(CLI), release=True)
    cli = entry.parent / binaries[CLI].name
    manifest = {"schema": 1, "product": UPDATER_PRODUCT,
                "version": version, "platform": platform, "arch": arch,
                "target": host, "format": "zip" if platform == "windows" else "tar.gz",
                "entry": entry.as_posix(), "install": "manual-archive",
                "desktop_cli": cli.as_posix(), "desktop_cli_version": version,
                "sha256": inventory(folder)}
    (folder / "gpui-package.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    return entry, cli, manifest


def stage_companion(folder, binary, platform):
    # The read-only companion is outside the app. The CLI sits next to the desktop executable.
    helper = folder / binary.name
    shutil.copyfile(binary, helper)
    if platform != "windows":
        helper.chmod(0o755)
    if platform == "macos":
        sp.run(["codesign", "--force", "--sign", "-", "--timestamp=none", helper], check=True)
    return helper.relative_to(folder)


def verify_companion(helper, platform):
    """Inspect the extracted helper's tool list; never pair or send a tool call."""
    if not helper.is_file() or (platform != "windows" and not os.access(helper, os.X_OK)):
        raise RuntimeError("Missing executable preview companion")
    if platform == "macos":
        sp.run(["codesign", "--verify", "--strict", helper], check=True)
    requests = [
        {"jsonrpc": "2.0", "id": 1, "method": "initialize",
         "params": {"protocolVersion": "2024-11-05", "capabilities": {},
                    "clientInfo": {"name": "package-check", "version": "1"}}},
        {"jsonrpc": "2.0", "method": "notifications/initialized"},
        {"jsonrpc": "2.0", "id": 2, "method": "tools/list"},
    ]
    with tempfile.TemporaryDirectory() as profile:
        result = sp.run([helper, "mcp", "00000000-0000-4000-8000-000000000000"],
                        env={**os.environ, "VIBESHELL_GPUI_DATA_DIR": str(Path(profile).resolve())},
                        input="".join(json.dumps(r) + "\n" for r in requests),
                        capture_output=True, text=True, encoding="utf-8", timeout=15, check=True)
        if any(Path(profile).iterdir()):
            raise RuntimeError("Companion discovery modified the empty preview profile")
    init, listing = map(json.loads, result.stdout.splitlines())
    tools = listing["result"]["tools"]
    if (init["id"] != 1 or init["result"]["serverInfo"]["name"] != "vibeshell-gpui-session"
            or listing["id"] != 2 or [tool["name"] for tool in tools] != ["session_read"]):
        raise RuntimeError("Unexpected preview companion or tool list")


def verify_cli(helper, platform, version):
    if not helper.is_file() or (platform != "windows" and not os.access(helper, os.X_OK)):
        raise RuntimeError("Missing executable GPUI CLI")
    if platform == "macos":
        sp.run(["codesign", "--verify", "--strict", helper], check=True)
    with tempfile.TemporaryDirectory() as home:
        root = Path(home).resolve()
        profile = root / "missing profile"
        other = root / "explicit profile"
        other.mkdir()
        env = {**os.environ, **{name: str(root) for name in (
            "HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "XDG_DATA_HOME", "XDG_RUNTIME_DIR",
            "TMPDIR", "TEMP", "TMP")},
            "VIBESHELL_GPUI_DATA_DIR": str(profile), "VIBESHELL_SKIP_SKILL_AUTO_INSTALL": "1",
            "VIBESHELL_IPC_NAME": "unused-" + root.name,
            "VIBESHELL_SESSION_STORE": str(root / "legacy-aliases.json")}
        # The Cargo package vshell follows the Tauri version. Check the actual
        # unpacked GPUI binary against the desktop, not that package version.
        for flag in ("--version", "version"):
            result = sp.run([helper, flag], env=env, capture_output=True, text=True,
                            timeout=15, check=True)
            if result.stdout.strip() != f"{CLI} {version}":
                raise RuntimeError("Unexpected GPUI CLI version; refusing to contact a legacy daemon")
        for args in ([], ["--gpui-home", other]):
            result = sp.run([helper, *args, "sessions"], env=env, capture_output=True,
                            text=True, timeout=15)
            if (result.returncode == 0 or "GPUI is unavailable" not in result.stderr
                    or profile.exists() or any(other.iterdir()) or (root / "legacy-aliases.json").exists()):
                raise RuntimeError("Bundled CLI must require an enabled desktop without creating a profile")


def verify_cli_owner(helper):
    # A misspelled --exact filter succeeds with zero tests. Require evidence
    # from inside the branch that invoked this run's extracted CLI.
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp).resolve()
        receipt = root / "owner.receipt"
        env = {**os.environ, "XDG_RUNTIME_DIR": str(root),
               "VIBESHELL_GPUI_DATA_DIR": str(root / "unused profile"),
               "VIBESHELL_SKIP_SKILL_AUTO_INSTALL": "1",
               "VIBESHELL_TEST_GPUI_CLI": str(helper.resolve()),
               "VIBESHELL_TEST_GPUI_RECEIPT": str(receipt)}
        sp.run(["cargo", "test", "--locked", "--manifest-path", "gpui-desktop/Cargo.toml",
                "--features", "ui-tests", "--bin", "vibeshell-gpui", "--",
                "agent_services::tests::desktop_reviews_one_request_and_reattaches_the_same_shell", "--exact"],
               cwd=ROOT, env=env, check=True)
        if not receipt.is_file() or receipt.read_bytes() != b"owner-session-matched":
            raise RuntimeError("No CLI owner handshake recorded for this build")


def inventory(folder):
    return {p.relative_to(folder).as_posix(): digest(p)
            for p in sorted(folder.rglob("*")) if p.is_file()}


def extract_archive(archive, destination):
    """Extract our archive with path/link checks on Python versions without tar filters."""
    with tarfile.open(archive) as t:
        root = destination.resolve()
        for member in t.getmembers():
            target = (destination / member.name).resolve()
            if root not in target.parents and target != root:
                raise RuntimeError("Archive contains a path outside its destination")
            if member.issym() or member.islnk():
                raise RuntimeError("Archive contains an unexpected link")
        try:
            t.extractall(destination, filter="data")
        except TypeError:  # Python 3.11; the checks above provide the same boundary here.
            t.extractall(destination)


def archive_and_verify(folder, destination, platform, entry, companion=None, cli=None,
                       app_name=DISPLAY_NAME, *, cli_version=None):
    """Unpack our own archive and validate the actual client, not target/debug."""
    expected = inventory(folder)
    if platform == "windows":
        archive = destination / (folder.name + ".zip")
        with zipfile.ZipFile(archive, "x", zipfile.ZIP_DEFLATED) as z:
            for name in expected:
                z.write(folder / name, folder.name + "/" + name)
        with zipfile.ZipFile(archive) as z:
            z.extractall(destination)
    else:
        def anonymous(info):
            info.uid = info.gid = 0
            info.uname = info.gname = ""
            return info

        archive = destination / (folder.name + ".tar.gz")
        with tarfile.open(archive, "x:gz", compresslevel=3) as t:
            t.add(folder, arcname=folder.name, filter=anonymous)
        extract_archive(archive, destination)
    unpacked = destination / folder.name
    if inventory(unpacked) != expected or not (unpacked / entry).is_file():
        raise RuntimeError("GPUI archive does not match staged files")
    if platform != "windows" and not os.access(unpacked / entry, os.X_OK):
        raise RuntimeError("GPUI desktop lost its executable bit")
    if platform == "macos":
        sp.run(["codesign", "--verify", "--strict", unpacked / (app_name + ".app")],
               check=True)
    if companion is not None:
        verify_companion(unpacked / companion, platform)
    if cli is not None:
        verify_cli(unpacked / cli, platform, cli_version)
    (destination / "SHA256SUMS.txt").write_text(
        f"{digest(archive)}  {archive.name}\n", encoding="ascii")
    return archive, unpacked / entry


def parse_options(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--debug", action="store_true", help="use Cargo's faster dev profile")
    parser.add_argument("--smoke-x11", action="store_true",
                        help="test the unpacked Linux binary inside a fresh Xvfb display")
    parser.add_argument("--with-session", action="store_true",
                        help="include and check the optional read-only session companion")
    parser.add_argument("--with-cli", action="store_true",
                        help="include the desktop-only CLI in a preview (always included with --release)")
    parser.add_argument("--open-with", action="store_true",
                        help="declare alternate document types in a local macOS preview only")
    parser.add_argument("--release", action="store_true",
                        help="create a versioned native GPUI updater archive; never signs or publishes it")
    parser.add_argument("--release-assets", type=Path,
                        help="directory receiving the --release archive and package metadata")
    parser.add_argument("--test-cli-owner", action="store_true",
                        help="exercise the unpacked CLI against a disposable native workspace owner")
    args = parser.parse_args(argv)
    args.with_cli = args.with_cli or args.release
    if args.test_cli_owner and not args.with_cli:
        parser.error("--test-cli-owner requires --with-cli or --release")
    if args.release and (args.debug or args.with_session or args.smoke_x11 or args.open_with):
        parser.error("--release only creates the optimized desktop and CLI archive")
    return parser, args


def main():
    parser, args = parse_options()
    revision = clean_revision()
    rustc = output("rustc", "-vV").splitlines()
    host, = [line.removeprefix("host: ") for line in rustc if line.startswith("host: ")]
    if host not in HOSTS:
        parser.error(f"unsupported Rust host: {host}")
    platform, arch = HOSTS[host]
    if args.open_with and platform != "macos":
        parser.error("--open-with requires a local macOS preview")
    if args.smoke_x11 and platform != "linux":
        parser.error("X11 smoke requires Linux")
    profile = "debug" if args.debug else "release"
    binaries, version = build(platform, profile, args.with_session, args.with_cli)
    name = (f"VibeShell-GPUI-{version}-{platform}-{arch}"
            if args.release else
            f"VibeShell-GPUI-Preview-{platform}-{arch}-{profile}-{revision[:12]}")
    if args.with_session:
        name += "-session"
    if args.with_cli and not args.release:
        name += "-cli"
    if args.open_with:
        name += "-open-with"
    base = DESKTOP / "target/preview"
    base.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=base) as work:
        folder = Path(work) / name
        folder.mkdir()
        companion = None
        if args.release:
            entry, cli, manifest = stage_release(folder, binaries, host, version)
        else:
            entry = stage(folder, binaries[BIN], platform, version, binaries.get(CLI),
                          open_with=args.open_with)
            cli = entry.parent / binaries[CLI].name if args.with_cli else None
            if args.with_session:
                companion = stage_companion(folder, binaries[COMPANION], platform)
            manifest = {"channel": "local-preview", "commit": revision,
                        "version": version, "rustc": rustc[0], "target": host,
                        "profile": profile, "entry": entry.as_posix(),
                        "sha256": inventory(folder)}
            if cli is not None:
                manifest["desktop_cli"] = cli.as_posix()
            if companion is not None:
                manifest["session_companion"] = companion.as_posix()
            (folder / "preview.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
        if clean_revision() != revision:
            raise RuntimeError("Checkout changed during build; refusing to package")
        destination = Path(tempfile.mkdtemp(prefix="run-", dir=base))
        archive, client = archive_and_verify(
            folder, destination, platform, entry, companion, cli,
            app_name=RELEASE_DISPLAY_NAME if args.release else DISPLAY_NAME, cli_version=version)
        if args.test_cli_owner:
            verify_cli_owner(destination / name / cli)
        if args.release:
            if clean_revision() != revision:
                raise RuntimeError("Checkout changed during verification; refusing to export")
            release_assets = (args.release_assets or (DESKTOP / "target/release-assets")).resolve()
            release_assets.mkdir(parents=True, exist_ok=True)
            release_archive = release_assets / release_artifact_name(version, platform, arch)
            shutil.copyfile(archive, release_archive)
            metadata = release_assets / f"{release_archive.name}.gpui.json"
            metadata.write_text(json.dumps({**manifest, "artifact": release_archive.name}, indent=2) + "\n",
                                 encoding="utf-8")
    if args.release:
        print(f"Unsigned GPUI updater archive: {release_archive}\nPackage metadata: {metadata}", flush=True)
    else:
        print(f"Local preview: {archive}\nUnpacked executable: {client}", flush=True)
    if companion is not None:
        print(f"Checked companion: {destination / name / companion}", flush=True)
    if cli is not None:
        helper = destination / name / cli
        print(f"Checked desktop CLI: {helper}", flush=True)
    if args.smoke_x11:
        sp.run([ROOT / "docs/gpui-qa/x11-smoke.sh", client], cwd=ROOT, check=True)


if __name__ == "__main__":
    if sys.version_info < (3, 12):
        raise SystemExit("Python 3.12 or newer is required")
    main()
