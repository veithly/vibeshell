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


def build(platform, profile):
    # Select only the executable Cargo actually produced. Do not scan target/
    # for an old build, sidecar or a test binary. Only native builds for now.
    locked = ["--manifest-path", "gpui-desktop/Cargo.toml", "--locked"]
    metadata = json.loads(output("cargo", "metadata", *locked, "--no-deps", "--format-version=1"))
    package, = [p for p in metadata["packages"] if p["name"] == BIN]
    flags = ["--release"] if profile == "release" else []
    log = output("cargo", "build", *locked, *flags, "--bin", BIN,
                 "--message-format=json-render-diagnostics")
    executables = [Path(m["executable"]) for m in map(json.loads, log.splitlines())
                   if m["reason"] == "compiler-artifact" and m["package_id"] == package["id"]
                   and m["target"]["kind"] == ["bin"] and m["target"]["name"] == BIN
                   and m.get("executable")]
    name = BIN + (".exe" if platform == "windows" else "")
    expected = Path(metadata["target_directory"]) / profile / name
    if (executables != [expected] or not expected.is_file()
            or expected.is_symlink() or not expected.stat().st_size):
        raise RuntimeError("Expected exactly one native GPUI executable from this build")
    return expected, package["version"]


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


def inventory(folder):
    return {p.relative_to(folder).as_posix(): digest(p)
            for p in sorted(folder.rglob("*")) if p.is_file()}


def archive_and_verify(folder, destination, platform, entry):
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
    (destination / "SHA256SUMS.txt").write_text(
        f"{digest(archive)}  {archive.name}\n", encoding="ascii")
    return archive, unpacked / entry


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--debug", action="store_true", help="use Cargo's faster dev profile")
    parser.add_argument("--smoke-x11", action="store_true",
                        help="test the unpacked Linux binary inside a fresh Xvfb display")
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
    exe, version = build(platform, profile)
    name = f"VibeShell-GPUI-Preview-{platform}-{arch}-{profile}-{revision[:12]}"
    base = DESKTOP / "target/preview"
    base.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=base) as work:
        folder = Path(work) / name
        folder.mkdir()
        entry = stage(folder, exe, platform, version)
        manifest = {"channel": "local-preview", "commit": revision,
                    "version": version, "rustc": rustc[0], "target": host,
                    "profile": profile, "entry": entry.as_posix(),
                    "sha256": inventory(folder)}
        (folder / "preview.json").write_text(
            json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
        if clean_revision() != revision:
            raise RuntimeError("Checkout changed during build; refusing to package")
        destination = Path(tempfile.mkdtemp(prefix="run-", dir=base))
        archive, client = archive_and_verify(folder, destination, platform, entry)
    print(f"Local preview: {archive}\nUnpacked executable: {client}", flush=True)
    if args.smoke_x11:
        sp.run([ROOT / "docs/gpui-qa/x11-smoke.sh", client], cwd=ROOT, check=True)


if __name__ == "__main__":
    if sys.version_info < (3, 12):
        raise SystemExit("Python 3.12 or newer is required")
    main()
