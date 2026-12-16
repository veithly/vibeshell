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

## Standalone local text tabs

In the main window, use **Open local files** (the document icon next to +)
or **Cmd/Ctrl+O**. Select one or more UTF-8 documents. You can also pass
explicit paths on cold start, for example `vibeshell-gpui ./README.md`.
Files open in separate tabs without launching a local shell or connecting
to SSH. When offered workspace restoration, finish that choice first.

- **Ctrl+Tab** and **Ctrl+Shift+Tab** cycle through terminal and document tabs.
  **Cmd/Ctrl+S** saves the active document; **Cmd/Ctrl+W** closes it. A dot
  marks unsaved edits. Save or discard them before leaving the app.
- **Cmd/Ctrl+Shift+O** opens the SSH launcher. **Cmd/Ctrl+,** opens Settings.
  **Cmd/Ctrl+N** opens Add Server; use **Ctrl+Shift+N** in a terminal, where
  plain Ctrl+N remains a shell key, like Ctrl+W and Ctrl+S.
- The editor rejects NULs, invalid UTF-8 and files over 4 MiB. Opening is
  bounded to 128 documents and 32 MiB of original text. Saving checks for
  external changes before replacement but cannot guarantee exclusive access.
  File paths, contents and unsaved edits are not part of session restoration.
- This covers local text editing, not Markdown rendering, media/archive
  previews, file associations, reusing a running instance, or splitting and
  detaching document tabs. The session Files button remains the browser for
  local shell and SFTP file operations.

On Linux, the separate opt-in offscreen check is
`cargo test --locked --manifest-path gpui-desktop/Cargo.toml -p vibeshell-gpui --features ui-tests --bin vibeshell-gpui visual_tests::capture_documents -- --exact --ignored --nocapture`.
It opens synthetic documents at 800×600 and 1200×800. This does not exercise
the native OS picker.
