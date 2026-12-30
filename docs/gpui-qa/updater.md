# GPUI native updater

The GPUI desktop uses a separate update channel from the Tauri desktop:

```text
https://github.com/veithly/vibeshell/releases/latest/download/gpui-latest.json
```

The Tauri `latest.json` is intentionally not accepted. A GPUI manifest has
`schema: 1`, `product: "vibeshell-gpui"`, and one native archive per platform.
Each platform entry contains `name`, `format` (`zip` on Windows and `tar.gz`
elsewhere), the GitHub Release URL, and the raw four-line Minisign signature
text. The artifact name must be a versioned `VibeShell-GPUI-*` archive; Tauri
installers and preview archives fail closed.

## Produce a native package

Build the optimized desktop and its matching CLI on the target host from a
clean checkout. The script does not sign the archive, install, publish, or
modify an existing installation. On macOS it applies a local ad hoc signature
to the nested CLI before signing the app, then verifies both after extraction.

```sh
python3 scripts/package-gpui.py --release --release-assets /tmp/vibeshell-gpui-assets
```

The output is a versioned archive such as
`VibeShell-GPUI-0.1.0-linux-x64.tar.gz` plus `<archive>.gpui.json`. The
archive's `gpui-package.json` records the native target, relative `entry`
and `desktop_cli` paths, matching `version` and `desktop_cli_version`, and
file hashes. This local inventory is separate from `gpui-latest.json`.

| Platform | Executable pair | LICENSE, NOTICE and licenses/legacy-MIT.txt |
| --- | --- | --- |
| macOS | `VibeShell GPUI.app/Contents/MacOS/{vibeshell-gpui,vibeshell-gpui-cli}` | `VibeShell GPUI.app/Contents/Resources/` |
| Linux | `vibeshell-gpui` and `vibeshell-gpui-cli` | Package root |
| Windows | `vibeshell-gpui.exe` and `vibeshell-gpui-cli.exe` | Package root |

The desktop uses `gpui-desktop/Cargo.lock`; the dedicated CLI target uses
the repository's `Cargo.lock`. Its version comes from GPUI native core, not
the legacy `vshell` package. The extracted CLI must report the desktop's
version and reject session access without an enabled desktop. Add
`--test-cli-owner` to [check a live loopback owner](packaging.md#use-the-matching-desktop-cli)
before exporting the archive. The optional read-only `vibeshell-session`
is a preview companion, not a substitute for the CLI.

After all four platform archives have been produced, a release operator
signs each exact archive with the authorized Minisign key and then generates
the separate manifest:

```sh
name=VibeShell-GPUI-0.1.0-linux-x64.tar.gz
minisign -Sm "/tmp/vibeshell-gpui-assets/$name" -t "file:$name" -s /path/to/authorized.key
node scripts/generate-gpui-latest-json.js \
  /tmp/vibeshell-gpui-assets 0.1.0 v0.1.0 veithly/vibeshell
```

The generator reads raw `.minisig` or `.sig` sidecars. The signed trusted comment must contain exactly one `file:<archive-name>` field matching the version and platform. It requires the four default GPUI platforms and rejects a directory
that contains only Tauri assets. Cryptographic signature verification remains a
separate release check; no private key belongs in the repository or in a local
preview run.

## Test the producer and consumer together

With Node.js available, run the isolated signing test from the project root:

```sh
cargo test --locked --manifest-path gpui-desktop/Cargo.toml -p vibeshell-native-core --lib \
  updater::tests::signed_gpui_release_reaches_cache_only_after_verification -- --ignored --exact
```

The test signs disposable bytes in memory, invokes the manifest generator,
and serves both modified and signed content on loopback. It verifies cache
publication and subsequent tamper detection. No release signing identity,
GitHub access or installed desktop is involved.

## User flow and rollback boundary

Settings → About has three separate actions:

1. **Check** fetches and validates the GPUI manifest and compares its semantic
   version with the running desktop.
2. **Download and verify** stores a signed archive in the GPUI-owned `updates`
   directory and commits it only after signature verification. Existing
   versioned archives are retained.
3. **Show in folder** verifies the cached archive again and opens its folder in the
   platform file manager.

GPUI does not install an archive, replace its running executable, restart, or
claim an automatic rollback. The archive is a manual platform handoff. Keeping
older verified archives makes a manual rollback possible after a user chooses
to install one, but the installed version remains outside this updater's
authority.
