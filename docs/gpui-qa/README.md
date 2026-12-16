# Native desktop acceptance

This is a **test plan**, not a compatibility claim. The comparison target is
[VibeShell 1.2.4, dev at 0e013b2](https://github.com/veithly/vibeshell/tree/0e013b27ed0da8108734660279c6385fcb804996).
Keep the old desktop available until the [replacement gate](cutover.md) passes. A green library test,
a linked executable and a user-visible workflow are different evidence.

See [focused desktop A/B probes](desktop-ab.md) for control-by-control
settings, plugins, compositor pixels, PTY continuity and native IME checks.

## Repeatable checks

Use a clean checkout of the candidate SHA. From the repository root with
stable Rust and rustfmt:

```sh
cargo fmt --manifest-path gpui-desktop/Cargo.toml --all -- --check
cargo check --manifest-path gpui-desktop/Cargo.toml --locked --workspace --all-targets
cargo test --manifest-path gpui-desktop/Cargo.toml --locked --workspace
cargo build --manifest-path gpui-desktop/Cargo.toml --locked --bin vibeshell-gpui
cargo test --manifest-path gpui-desktop/Cargo.toml --locked -p vibeshell-gpui --features ui-tests
```

The `ui-tests` feature runs synthetic GPUI events against production views,
not a system window manager. For a focused SSH regression use
`cargo test --manifest-path gpui-desktop/Cargo.toml --locked -p vibeshell-native-core --lib loopback`.
This uses the **library** test build's temporary key and a loopback server.
It doesn't authenticate against an installed profile or open a visible UI.

The [additional workflow](../../.github/workflows/gpui-desktop.yml) lists
Linux prerequisites, uses native Windows, macOS and Linux runners, and does
not release or replace required CI. It is dispatch-only. GitHub [requires a
workflow on the default branch](https://docs.github.com/en/actions/how-tos/manage-workflow-runs/manually-run-a-workflow)
before it can be dispatched directly. On a feature branch a maintainer can
instead explicitly opt in via the existing manual CI entry point:

```sh
gh workflow run ci.yml --ref BRANCH_NAME -f gpui=true
```

This runs **all existing CI jobs too**. The local reusable workflow is loaded
[from the same commit as the caller](https://docs.github.com/en/actions/how-tos/reuse-automations/reuse-workflows#calling-a-reusable-workflow).
Verify the run SHA matches the intended branch head. The extra job is
read-only and off by default. Its failure fails the overall run even though
the legacy status publisher reports only its original required jobs. Record
`git rev-parse HEAD`, `rustc -vV`, the runner image and failures separately.

## Offscreen rendering (Linux)

On a disposable account with a Vulkan adapter (including Mesa lavapipe)
and Latin/CJK fonts, run **only** the named ignored test:

```sh
cargo test --manifest-path gpui-desktop/Cargo.toml --locked -p vibeshell-gpui --features ui-tests \
  --bin vibeshell-gpui visual_tests::capture_workspace -- --exact --ignored --test-threads=1 --nocapture
```

Expect exactly one passing test and 14 PNGs in a fresh
`test-results/gpui-offscreen-*` directory. The GPUI WGPU renderer draws six
workspace states at each of 1200×800 and 800×600: empty, local launcher, SSH
grid and list, profile editor and settings. The terminal receives synthetic
ANSI and Chinese text at 1× and 2×. Checks reject blank frames, unchanged
states, unexpected sizes, an invisible New Session icon and missing green
text. Inspect the PNGs too: these checks cannot prove that each glyph is
correct or that controls are accessible.

These are actual **offscreen** GPUI views with injected profiles, not OS
windows, a live SSH session, terminal input tests or a pixel match against
Tauri. The fixture never opens a database, starts a shell or loads saved hosts.

## Window-manager smoke (Linux X11)

Linux only, with an ordinary non-root user and the dependencies in that workflow:

```sh
docs/gpui-qa/x11-smoke.sh --preflight
docs/gpui-qa/x11-smoke.sh gpui-desktop/target/debug/vibeshell-gpui
```

If using `CARGO_TARGET_DIR`, substitute the actual built path. Preflight
starts **only** Xvfb, a session bus and Openbox. The second command launches
the actual GPUI binary with a temporary home and no inherited desktop or SSH
agent. It injects XTEST pointer input, reads absolute client bounds and checks
focus, a nonblank surface, body drag exclusion, a sub-threshold motion, two
opposite titlebar drags and double-click maximize/restore. The fixture assumes
a blank titlebar gutter at (550,20), body at (550,300), fresh 1200×800 client
and 1680×1050 virtual display. If startup changes, inspect the first frame and
update the fixture deliberately. Do not weaken the drag expectations.

Each invocation leaves local logs and, when rendered, PNGs under
`test-results/gpui-x11.*`. Inspect for private data before sharing. Missing
Vulkan, denied local sockets or no mapped window must not count as success.
Do not disable X authentication or expose a display to the network. Xvfb
does not validate real touch, glass, native Wayland, another desktop's window
manager, multi-monitor handoff or physical mouse-release behavior.

## Native Wayland preflight (Linux)

Only inside a designated disposable, non-root **local** Wayland session,
use the preinstalled system [wayland-info](https://wayland.freedesktop.org/extras.html)
and Python 3.9+. Supply the known fixture socket, **not** a value copied
blindly from the environment. Example path only:

```sh
python3 docs/gpui-qa/test_wayland_preflight.py -v
env -u DISPLAY python3 docs/gpui-qa/wayland_preflight.py \
  --disposable-socket /run/user/1001/wayland-1
```

The tests use simulated socket metadata and registry, without connecting.
The second command checks a private runtime directory, socket identity,
advertised GPUI 0.3.0 protocol versions, one pointer/keyboard seat and
output count. It starts **only** the registry utility. Exit 2 = **Blocked**;
do not override an inherited socket, remote session or headless marker.
Exit 0 = prerequisites only, **not** proof of isolation, an unlocked seat,
actual app backend, IME behavior or a working GPU. No detector catches
every remote session. Keep `DISPLAY` unset for the candidate process too,
verify the native Wayland surface in the compositor and check the target
window, focus, bounds and scale before any input.

Run [the desktop probes](desktop-ab.md) separately: blank-caption move with
an actual pointer press, tab tear-out, toolbar Return, then native close.
Linux shipping builds do not enable automatic mouse redocking, even when
a synthetic UI test does. During visible Pinyin composition, transfer
focus away and back, compare cancellation vs auto-commit with Tauri, then
confirm fresh `你X` arrives exactly once with no stale preedit. Report each
result separately. An advertised text-input manager alone proves none of these.

## Physical desktop sign-off

Use throwaway OS users/VMs with no saved keys, session sockets, credentials,
sync providers or production data. Use identical **synthetic** hosts, terminal
output, files, fonts, locale, theme and scale on both builds. Do not run a new
database writer on the baseline profile. Use the same OS and compositor for
each A/B pair. [README images](../../assets/readme/README.md) are visual
references, not interactive tests or uncropped per-platform goldens.

| Required target | Round 1: cold start and visual comparison | Round 2: restoration and interaction stress | Additional evidence |
| --- | --- | --- | --- |
| macOS, Retina + external 1× | Not run | Not run | AppKit traffic lights, titlebar system preference, Spaces, blur |
| Windows, 100% + 150%/200% | Not run | Not run | Snap, DWM, per-monitor DPI, named-pipe replay |
| Linux, X11, desktop WM | Not run | Not run | Window moves, decorations, selection, compositor |
| Linux, native Wayland | Not run | Not run | Native compositor move/resize, focus, fractional scaling; verify not XWayland |

1. On each target, render both builds at 1200×800 then 800×600 logical
   client size. Capture the same states: launcher, connected terminal, split,
   SFTP, file editor, plugin, settings, approval, detached and restored
   workspace. Include light/dark, English and Chinese. Compare client crops at
   equal scale by overlay/blink; record measured offsets, wrapping, clipping,
   alignment, contrast, missing symbols and actual click targets. Mask only
   nondeterministic regions (clock, caret), never an entire panel. A visual
   match without working actions fails.
2. Restart the same candidate with the synthetic layout. Repeat W1–W7 below
   with a physical pointer, active output, a dirty buffer and another monitor.
   Repeat the connect, transfer, retry and teardown cases. Capture before,
   during, after and post-restart states. Re-test failing steps after changes;
   do not reuse a result from a different SHA as a pass for this one.

For each case record `candidate SHA | baseline SHA | OS/build | arch | WM |
display scales | round | case | expected | observed | result | evidence`.
Use **Pass**, **Fail**, **Missing**, **Blocked** (reason), or **Not run**.
A control without its backend is **Missing**. Keep outstanding cases visible;
one successful platform, a mock renderer or a historical Tauri test does
not close another platform's row.

## Window and focus gates

Derived from [window management](../window-management.md),
[Windows glass/drag regressions](../windows-glass-drag-verification.md) and
[shared-terminal replay](../windows-session-io-verification.md). A move that
silently creates a new shell, loses a draft or changes PTY size before drop is
a failure even when the final screenshot looks right.

| ID | Exercise | Required observation |
| --- | --- | --- |
| W1 | Single click, tiny motion, then drag empty titlebar in each direction; repeat when inactive. Press a tab, close icon, toolbar button, splitter and terminal selection separately and cross the gutter while held. | Only the blank gutter initiates a window move. No jump, accidental action or stuck drag after release. Click and keyboard focus return to the intended target. |
| W2 | Double-click empty titlebar; drag a maximized window down; snap, restore, resize all edges/corners to minimum, minimize/refocus, toggle fullscreen. | OS policy respected, including macOS configured double-click behavior. No duplicate caption, invisible resize zone, clipping, drag stuck to the pointer or stale hit boxes. |
| W3 | Move main and detached windows between mixed-scale displays in both directions, including a display to the left of the origin. Unplug one and relaunch. | Pointer stays anchored through scale changes; fonts and target rectangles update. Restored bounds clamp to a usable screen, not a stale physical coordinate. |
| W4 | Reorder terminal, file and plugin tabs; for **each** drag to left, right, top and bottom of a nested target. Try self-drop and a tenth pane. | Preview identifies destination. Existing page moves once, splitters persist, no duplicate sessions; nine-pane cap enforced. No 0/100% temporary split or live PTY resize before successful drop. |
| W5 | During each page-type drag cancel with Escape, focus loss, workspace exit and source unmount. Repeat rapidly with delayed window creation, releasing before initialization finishes. | No ghost, preview, stuck button or orphan window. Old callbacks cannot finish a newer gesture. Surviving ratios, buffers, tab order and terminal sizes stay intact. |
| W6 | Tear out across titlebar and a side edge. Simulate failed/late recipient acknowledgement. Drag back to strip and page edges; test Return, native close and explicit tab close/cancel. | Source removed only after acknowledgement; latest physical release position wins. No reconnect or re-executed command. Return and native close restore content; termination is separate and confirmed. Baseline automatic mouse-release docking is macOS/Windows only; test the Linux return button and report any automatic-docking gap separately. |
| W7 | Move a dirty document during a save; edit again after remount. Restart with detached windows and split ratios. Simulate bounds-capture and storage failures in fixtures. | Outgoing save finishes before handoff; old completion never replaces newer text. Moves never write drafts. Order, selection, ratios and remapped session IDs survive. Last usable bounds retained; save failure reported and exit cancellable. No secret, plugin command or automatic Agent rerun in layout. |

For material tests put a moving high-contrast **test** pattern behind the
window and overlap main/detached windows. The background, not text or chrome
icons, must blur where supported. Check wallpaper-only areas, focus changes,
resizing, high contrast and reduced transparency/motion. Compare macOS
AppKit and Windows DWM independently. A solid Linux fallback is not proof
that either native material works.

## Functional comparison

The [feature reference](../FEATURES.md) defines the baseline and its limits.
For transport tests use generated disposable host/client keys and **loopback**
servers on ephemeral high ports. Use separate listeners for destination and
jump host. Check all host fingerprints against fixture values before authenticating.
Record connection counts, exit states, byte counts and file hashes, not terminal
contents, tokens or secrets. Never run a blanket ignored-test suite against a
real account. A daemon or CLI check alone does not prove a GPUI button works.

| ID | Exercise and expected result |
| --- | --- |
| S1 Profiles | Search/list/cards, groups/tags, add/edit, import preview for synthetic OpenSSH, PuTTY and Tabby profiles; test explicit Teleport fixtures separately. Validate host, port, username, routing, jump and post-login settings. Preserve untouched credentials byte-for-byte, encrypted at rest, never prefilled; failed writes must not leave half-updated metadata. |
| S2 Trust | Reject first contact, accept the fixture key, reconnect and then rotate it. Repeat for each hop. Denial or a changed key stops authentication and shell creation. Check password, encrypted key/passphrase, supported keyboard-interactive fallback and cancellation. No silent proxy bypass. Stored ForwardAgent metadata does not prove forwarding; do not claim arbitrary MFA. |
| S3 Sessions | Open the same target twice. Check CLI reuse versus `--new`, independent tab focus, local shell vs SSH and independent container child identity. Set a harmless shell variable and change directory. Attach, detach, close an idle observer and retry after stream interruption. The initial prompt, state and one numbered output sequence survive; no duplicated input, lost replay or stale cleanup. Verify daemon-owned vs GUI-owned shutdown and session-specific routing. Unknown exit status remains unknown; never replay a mutation on timeout. |
| S4 Terminal | Exercise mouse selection/copy, paste, Ctrl+C, arrows, function keys, scrollback, search where supported, ANSI colors, cursor/blink, alternate screen, CJK/emoji, IME composition and rapid output while resizing. Compare reported PTY size to visible rows/columns and focus across tabs. Check completion, history, snippets and shortcuts separately from optional prediction. |
| S5 Files | Compare local browsing and SFTP. Test details/column/icon views, navigation, selection, rename, create/delete, folder transfer, cancellation and error feedback. Verify a multi-chunk binary by hash after a completed write; test same-size edits and nested ignore rules. Archive preview is read-only; test compression/extraction only with known fixtures in disposable directories. |
| S6 Documents | Open via menu and keyboard, edit local and remote UTF-8, save/reload and verify exact bytes. Test size/truncation guards, Markdown source/preview/split, images, PDF, media and archive listings. Closing the last terminal must not discard documents. Repeat W7. |
| S7 Operations | Exercise loopback-only local/reverse/SOCKS forwarding against a fixture service, including occupied ports, stop and session close. Review snippets, recording start/stop/list/delete and cleanup. Raw SSH logs are sensitive, not encrypted playback. |
| U1 Chrome | Single tab/title row, no duplicate single-pane title or extra padding. Check tooltips, accessible names, hover/pressed/focus/disabled states for SFTP, performance, history, more, modal trap and Escape. Compare day/night/system, five presets, font and cursor, and independent terminal/chrome opacity (60%/12% defaults) in both main and detached windows. Use the same built-in appearance without custom CSS. User-supplied CSS import/preview/application/recovery is explicitly out of scope; all other appearance differences must be disclosed. |
| U2 Plugins | Compare catalog and all twelve built-ins, schemas, permissions, install/enable states, local/SSH availability, confirmation and denied sudo. Check performance dock resize/collapse/session switch, database profiles and missing-tool errors. Use synthetic services only. A static table is not live metrics. |
| U3 Agents | Use inert fixture executables for Claude Code, Codex, OpenCode and Pi; check supported launch modes and Git changes/diff. Verify session-specific history, user/CLI origins, older pages, denied requests, command review and foreground restoration. Check authenticated loopback Gateway discovery, busy-port error and CLI/MCP parity separately. Prediction stays opt-in; no external calls or real keys. |
| U4 Data | With synthetic records test versioned export/import bounds, merge, invalid/deletion records and encrypted provider round-trip via a local fixture. Only servers, groups, snippets and plugin installations sync; no credentials, trust, activity, recordings or live processes. Check recovery from corrupt input without overwriting the original. |
| U5 Distribution | Compare menus, shortcuts, file associations, CLI/sidecar launch, notices and updater error handling per packaged OS. Retain existing frontend, legacy backend, release and mobile checks. Debug linking does not validate packaging, signing, installation or upgrades. |
