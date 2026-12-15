# VibeShell GPUI desktop preview

This is an experimental native desktop port, **not** a replacement for the
released Tauri application. The existing installer, updater, CLI and Tauri
entry points still use their original release paths. Do not ship this as a
feature-parity build yet.

## Build and try a disposable workspace

Start from a clean checkout and install the prerequisites in
[the acceptance guide](../docs/gpui-qa/README.md). To build and verify an
unpacked Linux, macOS or Windows desktop without changing the installed
app, see [local GPUI preview packages](../docs/gpui-qa/packaging.md).

Use Rust 1.100 or later; the locked GPUI dependencies require APIs
stabilized in 1.100. On macOS, use full Xcode with the Metal Toolchain and
confirm `xcrun --find metal` before compiling. If the machine defaults to
standalone Command Line Tools, set `DEVELOPER_DIR` for this build only. Standalone
Command Line Tools can pass Rust/SSH checks but cannot build these Metal shaders.


```sh
cargo build --locked --manifest-path gpui-desktop/Cargo.toml
# Test with an isolated profile, not the installed Tauri profile.
export VIBESHELL_GPUI_DATA_DIR="$(mktemp -d)"
cargo run --locked --manifest-path gpui-desktop/Cargo.toml
```

On Windows PowerShell use a new absolute directory, for example:
`$env:VIBESHELL_GPUI_DATA_DIR = (New-Item -ItemType Directory -Path
(Join-Path ([IO.Path]::GetTempPath()) ("vs-gpui-" + [guid]::NewGuid()))).FullName`.

The native default profile lives under the data-directory identifier
`com.vibeshell.gpui`. Do not point the environment override at the released
app's profile: there is no in-place migration or downgrade contract. No
installed GitHub/VibeShell credentials are needed for the local preview.
The preview does not start or attach the production CLI/MCP Gateway.
Opening a saved layout should not silently authenticate, start a saved
command, or read private credentials from the released application.

## Check separate acceptance gates

- **Behavior:** GPUI unit/test-window checks; native Rust SSH/SFTP fixtures
  use generated keys and loopback, not an existing account.
- **Windowing:** run the isolated Linux X11 harness and the physical desktop
  cases in the guide. Verify background drag, control exclusion, pane split
  and cancellation, tear-out/return, and mixed-DPI transitions separately.
  Offscreen screenshots are not window-manager evidence.
- **Release:** do not switch existing entry points before data migration,
  packaging and all required platform/feature cases pass. Use the manual CI
  job on the exact feature-branch SHA for native compilation and supported
  automation; compilation does not validate mouse behavior on macOS or Windows.

Keep the remaining features and untested cases visible in the
[acceptance matrix](../docs/gpui-qa/README.md).
