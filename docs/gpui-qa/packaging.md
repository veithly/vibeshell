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

By default the script builds **only** the locked GPUI desktop, without Node, WebKit,
the Tauri bundler, CLI or updater. It checks Cargo's executable, stages a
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

To also package the separate, read-only [session companion](agent-bridge.md):

```sh
python3 scripts/package-gpui.py --debug --with-session
```

This explicit option produces a distinct `-session` archive. Its `preview.json`
identifies the additional sibling executable as `session_companion`, with a
hash under `sha256`. The package check runs that **unpacked** helper using an
empty temporary profile and a dummy link, over stdio only. It verifies the
only advertised tool is `session_read`; it never requests a read or contacts
an SSH server. This checks discovery, not end-to-end user approval. On macOS
the helper is separately ad hoc signed. Nothing is installed or auto-started.
Use the printed helper path explicitly, not a different CLI from PATH.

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
