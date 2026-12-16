#!/usr/bin/env python3
"""Build and verify a private, side-by-side GPUI preview. Never install or publish."""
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
DISPLAY_NAME = "VibeShell GPUI Preview"
NOTICES = ("LICENSE", "NOTICE", "licenses/legacy-MIT.txt")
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
        raise RuntimeError("Use a clean checkout to build a preview tied to a revision")
    return output("git", "rev-parse", "--verify", "HEAD")


def digest(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def build(platform, profile, with_session=False):
    # Select only the executables Cargo actually produced. Do not scan target/
    # for an old build, sidecar or a test binary. Only native builds for now.
    locked = ["--manifest-path", "gpui-desktop/Cargo.toml", "--locked"]
    metadata = json.loads(output("cargo", "metadata", *locked, "--no-deps", "--format-version=1"))
    desktop, = [p for p in metadata["packages"] if p["name"] == BIN]
    targets = [(desktop, BIN)]
    flags = ["--release"] if profile == "release" else []
    if with_session:
        core, = [p for p in metadata["packages"] if p["name"] == "vibeshell-native-core"]
        targets.append((core, COMPANION))
        flags.extend(["-p", BIN, "-p", core["name"], "--bin", COMPANION])
    log = output("cargo", "build", *locked, *flags, "--bin", BIN,
                 "--message-format=json-render-diagnostics")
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
    return binaries, desktop["version"]


def stage(folder, executable, platform, version):
    resources = folder
    entry = folder / executable.name
    if platform == "macos":
        app = folder / (DISPLAY_NAME + ".app")
        contents = app / "Contents"
        resources = contents / "Resources"
        resources.mkdir(parents=True)
        entry = contents / "MacOS" / BIN
        entry.parent.mkdir()
        shutil.copyfile(ROOT / "src-tauri/icons/icon.icns", resources / "icon.icns")
        (contents / "Info.plist").write_bytes(plistlib.dumps({
            "CFBundleName": DISPLAY_NAME,
            "CFBundleDisplayName": DISPLAY_NAME,
            "CFBundleExecutable": BIN,
            "CFBundleIconFile": "icon.icns",
            "CFBundleIdentifier": "com.vibeshell.gpui",
            "CFBundlePackageType": "APPL",
            "CFBundleVersion": version,
            "CFBundleShortVersionString": version,
            "NSHighResolutionCapable": True,
        }))
    for name in NOTICES:
        (resources / name).parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(ROOT / name, resources / name)
    shutil.copyfile(executable, entry)
    if platform != "windows":
        entry.chmod(0o755)
    if platform == "macos":
        # Ad hoc only. The dash is deliberate: never access a signing identity.
        sp.run(["codesign", "--force", "--sign", "-", "--timestamp=none", app], check=True)
    return entry.relative_to(folder)


def stage_companion(folder, binary, platform):
    # A sibling of the app, never an embedded service or an installed CLI.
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


def inventory(folder):
    return {p.relative_to(folder).as_posix(): digest(p)
            for p in sorted(folder.rglob("*")) if p.is_file()}


def archive_and_verify(folder, destination, platform, entry, companion=None):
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
        with tarfile.open(archive) as t:
            t.extractall(destination, filter="data")
    unpacked = destination / folder.name
    if inventory(unpacked) != expected or not (unpacked / entry).is_file():
        raise RuntimeError("Preview archive does not match staged files")
    if platform != "windows" and not os.access(unpacked / entry, os.X_OK):
        raise RuntimeError("Preview lost its executable bit")
    if platform == "macos":
        sp.run(["codesign", "--verify", "--strict", unpacked / (DISPLAY_NAME + ".app")],
               check=True)
    if companion is not None:
        verify_companion(unpacked / companion, platform)
    (destination / "SHA256SUMS.txt").write_text(
        f"{digest(archive)}  {archive.name}\n", encoding="ascii")
    return archive, unpacked / entry


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--debug", action="store_true", help="use Cargo's faster dev profile")
    parser.add_argument("--smoke-x11", action="store_true",
                        help="test the unpacked Linux binary inside a fresh Xvfb display")
    parser.add_argument("--with-session", action="store_true",
                        help="include and check the optional read-only session companion")
    args = parser.parse_args()
    revision = clean_revision()
    rustc = output("rustc", "-vV").splitlines()
    host, = [line.removeprefix("host: ") for line in rustc if line.startswith("host: ")]
    if host not in HOSTS:
        parser.error(f"unsupported Rust host: {host}")
    platform, arch = HOSTS[host]
    if args.smoke_x11 and platform != "linux":
        parser.error("X11 smoke requires Linux")
    profile = "debug" if args.debug else "release"
    binaries, version = build(platform, profile, args.with_session)
    name = f"VibeShell-GPUI-Preview-{platform}-{arch}-{profile}-{revision[:12]}"
    if args.with_session:
        name += "-session"
    base = DESKTOP / "target/preview"
    base.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=base) as work:
        folder = Path(work) / name
        folder.mkdir()
        entry = stage(folder, binaries[BIN], platform, version)
        companion = None
        if args.with_session:
            companion = stage_companion(folder, binaries[COMPANION], platform)
        manifest = {"channel": "local-preview", "commit": revision,
                    "version": version, "rustc": rustc[0], "target": host,
                    "profile": profile, "entry": entry.as_posix(),
                    "sha256": inventory(folder)}
        if companion is not None:
            manifest["session_companion"] = companion.as_posix()
        (folder / "preview.json").write_text(
            json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
        if clean_revision() != revision:
            raise RuntimeError("Checkout changed during build; refusing to package")
        destination = Path(tempfile.mkdtemp(prefix="run-", dir=base))
        archive, client = archive_and_verify(folder, destination, platform, entry, companion)
    print(f"Local preview: {archive}\nUnpacked executable: {client}", flush=True)
    if companion is not None:
        print(f"Checked companion: {destination / name / companion}", flush=True)
    if args.smoke_x11:
        sp.run([ROOT / "docs/gpui-qa/x11-smoke.sh", client], cwd=ROOT, check=True)


if __name__ == "__main__":
    if sys.version_info < (3, 12):
        raise SystemExit("Python 3.12 or newer is required")
    main()
