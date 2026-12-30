# Local GPUI preview packages

Build on **each host**, from a clean Git checkout. Follow the native
[prerequisites](README.md), use Rust 1.100+ (native toolchain, no cross
target), Git and Python 3.12+. Python's standard library suffices. On macOS
select full Xcode with Metal, and use a current Python rather than the
bundled system Python. On Windows use the MSVC toolchain and `python` or
`py -3.12` instead of `python3`.

```sh
python3 scripts/package-gpui.py             # optimized Cargo build
python3 scripts/package-gpui.py --debug     # quicker local iteration
```

By default the preview contains **only** the locked GPUI desktop, without Node,
WebKit, the Tauri bundler or a CLI. It checks Cargo's executable, stages a
short allowlist including license notices, packs and re-extracts it, and
compares file hashes and executable permissions. It checks the native app
signature after extraction on macOS. Outputs stay in a new
`gpui-desktop/target/preview/run-*/` directory each time:

- **macOS:** tar.gz containing a Finder-launchable `VibeShell GPUI Preview.app`
  with a separate bundle ID and local ad hoc signature, **not** Developer
  ID signed or notarized.
- **Windows:** ZIP with `vibeshell-gpui.exe`, not a signed installer.
- **Linux:** tar.gz with `vibeshell-gpui`. Native display, fonts, Vulkan and
  system runtime libraries are still required. Test on the intended distro.
- `SHA256SUMS.txt` beside the archive, and `preview.json` inside the
  extracted folder with the commit, compiler, target, profile, relative
  executable path and file hashes. Hashes detect corruption, not authorship.

## Use the matching desktop CLI

The [native updater archive](updater.md#produce-a-native-package) always
includes the GPUI CLI. To include it in a preview and test the extracted
client against a disposable desktop owner, run:

```sh
python3 scripts/package-gpui.py --debug --with-cli --test-cli-owner
```

Use the **Checked desktop CLI** path printed by the script, or enable
**CLI & MCP** in the desktop and select **Copy command** (**Copy PowerShell
command** on Windows). The copied command specifies both the sibling executable
and the absolute GPUI home. After switching versions, copy it again from the
new desktop. Keep the two executables together. Nothing updates PATH, installs
a command alias or replaces the Tauri `vibeshell` client.

To check routing by hand, launch the unpacked desktop with an empty absolute
`VIBESHELL_GPUI_DATA_DIR` as described [below](#test-the-unpacked-desktop).
Set `cli` to the printed absolute CLI path. On macOS or Linux, compare:

```sh
"$cli" --version
"$cli" sessions
"$cli" --gpui-home "$VIBESHELL_GPUI_DATA_DIR" sessions
```

Both session commands must report that GPUI is unavailable until explicitly
enabled. With one synthetic loopback SSH tab and access enabled, both must
list the same session exactly once. A different empty `--gpui-home` must
remain unavailable even then. Stopping access revokes both clients without
disconnecting the tab. No command starts a legacy daemon. The automated
`--test-cli-owner` check exercises these transitions in a GPUI test window,
including authenticated MCP approval and reattachment; it does not drive a
native foreground window.

## macOS Open With preview

On a clean macOS checkout, `python3 scripts/package-gpui.py --debug --open-with`
builds a separate `-open-with` preview with bundle ID `com.vibeshell.gpui`.
Its Info.plist declares **Alternate** handlers for Markdown, text/config
files and the native PNG, JPEG, GIF, WebP and BMP viewers. SVG opens as
source only, and SVG, ICO and AVIF are not advertised as image previews.
No URL scheme is registered. The script does not call Launch Services,
install an app or change defaults. Default preview and updater archives
omit the declarations; this option is rejected with `--release` or on other hosts.

Use a disposable macOS account and synthetic files. Inspect the extracted
Info.plist, then choose the extracted preview explicitly in Finder's **Open
With** without changing the default. Try the same file with spaces and CJK
characters at launch and after an unsaved edit. Expect one tab with the edit
intact. Also try **Workspace → Open Files…**, multiple selection and Cancel.
Finder starts apps outside your shell environment: a temporary data variable
set in a terminal alone does not isolate a Finder launch.

## Optional session companion

To also package the separate, read-only [session companion](agent-bridge.md):

```sh
python3 scripts/package-gpui.py --debug --with-session
```

This preview-only option can be combined with `--with-cli`. It adds
`vibeshell-session` at the archive root, outside the macOS app. Its
`preview.json` lists it as `session_companion` with a hash under `sha256`.
It has a separate entry from `desktop_cli`. The package check runs that
**unpacked** helper using an
empty temporary profile and a dummy link, over stdio only. It verifies the
only advertised tool is `session_read`; it never requests a read or contacts
an SSH server. This checks discovery, not end-to-end user approval. On macOS
the helper is separately ad hoc signed. Nothing is installed or auto-started.
Use the printed helper path explicitly, not a different CLI from PATH.

## Test the unpacked desktop

For a disposable test run the **printed unpacked executable** (not Cargo)
from a disposable account, with an absolute empty `VIBESHELL_GPUI_DATA_DIR`
as described in the [preview instructions](../../gpui-desktop/README.md).
Do not reuse the production profile. The normal preview data ID is
`com.vibeshell.gpui`. This build does not migrate installed file associations,
replace the Tauri app or start a production CLI/MCP service.

The manual GPUI workflow runs the debug archive checks on all three hosts.
On Linux it additionally runs the isolated [X11 movement test](README.md)
against the unpacked executable, equivalent to:

```sh
python3 scripts/package-gpui.py --debug --smoke-x11
```

**Local evaluation only.** Nothing is uploaded or installed by this script.
Do not circulate a binary alone. Public distribution requires corresponding
source (including the separate GPUI lockfile and dependencies), notices,
trusted signing and updater integration, platform installation and rollback
tests, and the other feature and desktop checks. A package check is not a UI
pass. The existing release workflow remains Tauri-only.
