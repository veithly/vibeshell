# Native desktop acceptance

For the current migration checkpoint and the next keyboard regression to verify,
see the [GPUI handoff (中文)](next-agent.md).

This is a **test plan**, not a compatibility claim. The comparison target is
[VibeShell 1.2.5, release at 02ad74f](https://github.com/veithly/vibeshell/tree/02ad74f627db1ce060e8b3fd7b825e31ffc73d15).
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

**W7/U2 plugin recovery.** Pin Server Performance and [QA Echo](qa-echo.plugin.json)
to a disposable loopback SSH session. Keep one plugin in a split with the
terminal and the other in a separate window with a file. Restart, compare tab
order, selection and split ratios in both windows, then reverse which window
owns the terminal. Before **Restore** expect no login. After connecting the
original terminal, wait longer than the configured monitor interval: both
execution and status-read counters must remain zero until a fresh review and
explicit run. **Close plugin** must leave sibling tabs and the terminal intact;
native window close must return the group. Repeat after changing the route,
reconnecting in place, disabling the plugin and replacing a manifest under
the same ID. An unavailable tab must not attach to a different session.

Run the [test-window cases](../../gpui-desktop/src/window_tests/plugin_restore.rs)
with `--features ui-tests --bin vibeshell-gpui -- window_tests::plugin_restore`.
For the separate macOS/Linux rendering check, use an isolated account with an
empty HOME, TMPDIR and VIBESHELL_GPUI_DATA_DIR, a disposable shell and a new
private absolute directory in VS_PLUGIN_FRAMES. Run only
`-- --ignored --exact window_tests::plugin_restore::capture_local_plugin_restore`
after the same Cargo options. Inspect all six light/English and dark/Chinese
frames. This check starts local PTYs, not a plugin action.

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
| S6 Documents | Open via menu and keyboard, edit local and remote UTF-8, save/reload and verify exact bytes. Test size/truncation guards, Markdown source/preview/split, images, [PDF and media](pdf-media-parity.md) and archive listings. Closing the last terminal must not discard documents. Repeat W7. |
| S7 Operations | Exercise loopback-only local/reverse/SOCKS forwarding against a fixture service, including occupied ports, stop and session close. Review snippets, recording start/stop/list/delete and cleanup. Raw SSH logs are sensitive, not encrypted playback. |
| U1 Chrome | Single tab/title row, no duplicate single-pane title or extra padding. Check tooltips, accessible names, hover/pressed/focus/disabled states for SFTP, performance, history, more, modal trap and Escape. Compare day/night/system, five presets, font and cursor, and independent terminal/chrome opacity (60%/12% defaults) in both main and detached windows. Use the same built-in appearance without custom CSS. User-supplied CSS import/preview/application/recovery is explicitly out of scope; all other appearance differences must be disclosed. |
| U2 Plugins | Compare catalog and all twelve built-ins, schemas, permissions, install/enable states, local/SSH availability, confirmation and denied sudo. Check performance dock resize/collapse/session switch, database profiles and missing-tool errors. Use synthetic services only. A static table is not live metrics. |
| U3 Agents | Use inert fixture executables for Claude Code, Codex, OpenCode and Pi; check supported launch modes and Git changes/diff. Verify session-specific history, user/CLI origins, older pages, denied requests, command review and foreground restoration. Check authenticated loopback Gateway discovery, busy-port error and CLI/MCP parity separately. Prediction stays opt-in; no external calls or real keys. |
| U4 Data | With synthetic records test versioned export/import bounds, merge, invalid/deletion records and encrypted provider round-trip via a local fixture. Only servers, groups, snippets and plugin installations sync; no credentials, trust, activity, recordings or live processes. Check recovery from corrupt input without overwriting the original. |
| U5 Distribution | Compare menus, shortcuts, file associations, CLI/sidecar launch, notices and updater error handling per packaged OS. Retain existing frontend, legacy backend, release and mobile checks. Debug linking does not validate packaging, signing, installation or upgrades. |

### S1: verify a reviewed SSH file import

Use a fresh GPUI data directory and synthetic files only. Follow the
[file import steps](../../gpui-desktop/README.md#import-ssh-profiles-from-a-file)
with a standalone OpenSSH config, PuTTY registry export and Tabby YAML.
Include one collision, an invalid port, a routed target and an unselected
valid profile. No file or profile changes should occur during preview, after
Cancel, after switching pages with an outstanding picker, or if the file is
replaced before confirmation. Repeat with a late name collision: the whole
batch must roll back. Confirm a valid selection, reopen the same test store
and find each new server by name. Check the exact endpoint, source tag, empty
login and absence of new trust, sessions, forwarding and post-login commands.
The original server and its encrypted credential must be unchanged. Check
Teleport and tag search separately.

Check that a quoted OpenSSH alias stays one alias, while two separate
aliases stay separate. An explicit ProxyJump none before a Host * jump
default allows only the direct exception. Check equivalent IPv6 spellings
in the file, in existing profiles and in a late conflict. For Tabby, check
inherited SSH user/port and independent per-profile overrides.

### S1–S2: exercise the connection dialogs

In a disposable test environment, run the [GPUI connection cases](../../gpui-desktop/src/window_tests/connections.rs)
against the [inert SSH peers](../../gpui-desktop/native-core/src/loopback/login_fixture.rs):

```sh
cargo test --manifest-path gpui-desktop/Cargo.toml --locked --offline -p vibeshell-gpui \
  --features ui-tests --bin vibeshell-gpui -- --test-threads=1 window_tests::connections::
cargo test --manifest-path gpui-desktop/Cargo.toml --locked --offline -p vibeshell-native-core \
  --lib ssh::client::password_fallback_tests::
```

Check denial, then independent trust and key replacement on both listeners.
A changed destination requires an authenticated jump, but no destination
login. A changed gateway must not open a bridge. Verify one-time and saved
encrypted key login, a passphrase-only edit, cancellation while waiting
for a prompt, and no password reply to an OTP or change request. The
partial-success check uses a typed client response: russh 0.63.3's server
resets that flag on password rejection.

On Unix, with a private empty HOME, TMPDIR and GPUI profile, add
`--ignored --exact window_tests::connections::teleport_preview_to_pty`
after the first command's test separator and thread limit **instead of**
the module filter. This runs a disposable `tsh` stand-in in a child-only
PATH, the shared preview function, GPUI JSON review and a real local PTY.
Check one input acknowledgement, EOF and a refused reconnect. It does
not test the CLI process, a live Teleport provider or MFA.

On macOS or Linux, set `VS_FILE_FRAMES` to a fresh empty absolute directory
and use the same command with only
`--ignored --exact panels::profile::editor_tests::capture_passphrase_editor`
after the thread limit. Check the visible blank-passphrase warning in
both languages. At 800×600, scroll to **Save changes**.

### S5: switch file views without changing the target

In both Local files and SFTP, start in a disposable directory with two folders,
a hidden file, a nested empty directory, UTF-8 names and enough files to scroll.
Repeat at 1200×800 and 800×600 with a light and a dark theme.

1. In **Details**, toggle two checkboxes, inspect the partial header mark, then
   clear and select all from the header. Check size, permissions and modification
   time. In a narrow dock, hover a row for the full path and timestamp.
2. Switch to **Icons** without clearing the selection. Resize with a file
   selected near the end. Arrows should follow the grid, Shift should extend
   or shrink the range, and Ctrl/⌘+C should copy the selected paths in listing
   order. Select all must include offscreen files but exclude filtered entries.
3. In **Columns**, click a folder to expand it. Navigate three levels, scroll
   horizontally back and choose a different branch. Scroll each list separately.
   Click an ancestor header to return to it. Right-click a folder to select it
   without entering it. Close the menu with Esc. Left returns to the parent;
   Right enters the selected directory. Changing a listing or its hidden-file
   filter resets the range.
4. In the main window, double-click or press Enter to open a file tab. Check
   that **Edit** still opens the inline editor for text. Verify shortcuts in
   the editor and rename field do not change the file selection. Review a
   mixed download, check the exact file paths and cancel. Reopen the panel:
   the same session retains its position and selection. A fresh session should
   inherit only the saved view mode from `gpui-file-view-v1`.
5. With nothing selected, scroll to the end of each view. Double-click the
   last **filename** without moving the pointer. The first click must leave
   both the file and the action bar in place. Only that file should open.
   Close the tab and verify **Copy path** and **Rename** refer to it; cancel.
6. In **Columns**, add an earlier-sorting file to the parent fixture while
   browsing its child. Double-click the original parent file at its old
   position. Check both a fast and a delayed directory read. Repeat three
   levels deep, where the parent moves sideways. If the file disappears,
   focus leaves the list or the filter changes, the second click must not
   open a file or switch the selection to the replacement row.
7. In each view, right-click a selected item, an unselected item and blank
   space. **Copy path** must use the group, the new item and the retained
   selection respectively. Clear, then right-click empty space and copy the
   directory. Verify **Open in tab** in the main window, inspect **Rename**
   and cancel. On a single synthetic item, inspect **Delete** and cancel.
8. Open the menu near a bottom corner. Shrink the window, scroll to the end,
   navigate with Up, Down, Home and End and activate with Enter. Esc and a
   press outside must dismiss without running a command or changing the range.
   Switch tabs, refresh while pressing a menu item and return a detached
   session with its menu open. No previous menu action should survive.
9. Right-click an ancestor after inserting an earlier-sorting file. Its
   menu must target the original path and type. Replace a file with a folder
   at the same path: no menu should appear. On SFTP, review two folders alone
   and then folders mixed with a file and an archive. Compression includes
   all selected entries, download includes only files, and extraction includes
   only the archive. Cancel all three. Local menus should omit archive commands.
10. Use only a new private synthetic folder or the in-memory SSH fixture in
    [delete tests](../../gpui-desktop/src/panels/files/views/delete_tests.rs).
    In each view, select a nonempty folder, a link and multiple files. Check
    **Delete** from both the menu and action bar. Confirm the session, full
    paths, types, top-level count and descendants, including hidden items.
    Scroll to the last row. Shrink the workspace to 800×600 with the top pane
    at 40%. Check both languages: paths still scroll, but confirmation is
    unavailable. Hold the confirm button in a larger pane, resize and release.
    Verify that only a fresh click after expanding the pane can submit.
    Cancel, then retry with a changed filter, a
    refreshed listing, a replaced entry and a disconnect. Verify no removal
    requests. Select a folder in Columns using Ctrl/⌘-click.
11. On new disposable samples only, confirm deletion. Deny a nested removal
    and check the exact failed path, the number already removed, and which
    later entries ran. Check the refreshed directory, unselected files and
    link targets. On macOS, put two hard links in a folder and keep a third
    name outside. Select the folder and a later file. Check that only the
    third name remains with the original content and link count one.
    On loopback, lose a reply after the server removes the
    file: show **Unconfirmed**, skip later items, and never retry automatically.
    Refresh the original session to find the actual outcome.
12. In an 800×600 vertical split, set the upper pane to 40% and 50%.
    After dismissing the receipt, check that each view shows at least
    one complete row or tile. Scroll to the end and repeat step 5 using
    **Actions**. While the receipt fills the pane, the old header checkbox
    and Cmd/Ctrl+A must not select anything. Hold a checkbox or menu item,
    shrink the pane until the resize hint appears, restore it and release.
    Only a fresh click should change the selection.
13. On macOS, use the [archive tests](../../gpui-desktop/src/panels/files/views/archive_tests.rs)
    with a fresh private temporary directory. The [opt-in fixture](../../gpui-desktop/native-core/src/loopback/archives.rs)
    matches exact SSH requests to fixed system tools and generated inputs.
    It never interprets a shell script. Read back the two-folder tar.gz and
    mixed ZIP via SFTP and check member names and bytes. Cancel, change
    directories and return, change a source type, create a conflicting output
    and disconnect during review: none should submit an archive command.
14. Select all in that fixture. Only five packages should reach the review.
    Confirm once. Expect a successful tar.gz, a corrupt ZIP, a successful ZIP,
    a ZIP whose status was lost, and a skipped ZIP, in that order. Check all
    five paths, the three extracted files and the absence of tail.txt.
    Expect four exec requests and one authentication. Test a source moved
    after review followed by an intact ZIP: only the latter should run.

15. Use only fresh in-memory SFTP samples for [reviewed sync](../../gpui-desktop/src/panels/files/views/update_tests.rs).
    Compare **Sync here** and **Sync into folder** (add only) with **Review
    updates…**. Include equal bytes, a last-byte difference beyond the first
    chunk, different lengths, a new file, an empty directory, a type conflict,
    exclusions and remote-only data. Read back the originals before and after
    **Compare files**, after cancellation and after any failure. Check counts,
    paths and exact bytes after a fresh confirmation. Change the listing,
    source tree, remote bytes and queue separately; stale plans must not write.
    After a first verified write, cancel during the next file, change a
    sibling directory’s ignore rules, and interrupt a staged write in
    separate runs. Check that the receipt retains the verified path, names
    the unpublished destination and counts only later writes as not started.
    Lose a rename reply: expect an unconfirmed path, not a failed or verified
    write. Verify one attempt and compare again on the same SSH login.
    Inspect both languages with the single ignored test
    `panels::files::views::frames::capture_update_manifest` using a fresh
    empty `VS_FILE_FRAMES` directory.

The [view tests](../../gpui-desktop/src/panels/files/views/tests.rs) and
[context menu tests](../../gpui-desktop/src/panels/files/views/menu_tests.rs) run through
GPUI hitboxes and the test clipboard. For the loopback checks:

```sh
cargo test --manifest-path gpui-desktop/Cargo.toml --locked --offline -p vibeshell-gpui \
  --features ui-tests --bin vibeshell-gpui -- --test-threads=1 panels::files::
```

For [offscreen captures](../../gpui-desktop/src/panels/files/views/frames.rs) on
macOS or Linux, set `VS_FILE_FRAMES` to a fresh empty directory and run only
`panels::files::views::frames::capture_browsers` with `--ignored --exact`.
Inspect the 12 frames at 383×490 and 560×690. These are panel dimensions.
For context menus, use another empty directory and run
`panels::files::views::frames::capture_context_menus` with `--ignored --exact`.
Inspect the 14 English and Chinese frames: three views at 383×490 and 560×340
plus the single-folder compression review at 383×490. For the delete review
and partial-failure results, use a fresh empty directory and run only
`panels::files::views::frames::capture_batch_delete` with `--ignored --exact`.
Check the English and Chinese frames at 383×490 and 320×285. The failed
path should appear above successful entries. For archives on macOS, use a
fresh empty directory and run only
`panels::files::views::frames::capture_archive_receipts` with `--ignored --exact`.
Check the warning and all five results at the same sizes in both languages.

The ignored macOS local queue tests start a real PTY. Run only the named
tests in a disposable environment. Use the exact test executable reported by
the candidate's `cargo test --no-run` with the same feature and binary above:

```sh
set -eu
umask 077
: "${VS_UI_TEST_BIN:?Set the absolute path to the GPUI test executable}"
d=$(mktemp -d /private/tmp/vs-files.XXXXXX)
mkdir "$d/home" "$d/data" "$d/tmp"
env -i HOME="$d/home" TMPDIR="$d/tmp/" SHELL=/bin/sh LANG=en_US.UTF-8 \
  PATH=/usr/bin:/bin:/usr/sbin:/sbin USER=fixture LOGNAME=fixture \
  VIBESHELL_GPUI_DATA_DIR="$d/data" VIBESHELL_SKIP_SKILL_AUTO_INSTALL=1 \
  VIBESHELL_SESSION_STORE="$d/aliases.json" VIBESHELL_IPC_NAME=gpui-files-fixture \
  "$VS_UI_TEST_BIN" --ignored --exact --test-threads=1 \
  panels::files::open_tests::selection_tests::view_tests::local_queue_rebinds_ancestor_files_by_path_not_index \
  panels::files::open_tests::selection_tests::view_tests::delete_tests::local_batch_handles_reviewed_hard_links_and_rejects_new_edits \
  panels::files::open_tests::selection_tests::view_tests::delete_tests::local_batch_only_removes_reviewed_synthetic_entries
```

### U3: review an inert agent's workspace and a pending command

Use a private fixture root, never an installed assistant. The opt-in
[launcher tests](../../gpui-desktop/src/coding_agent/tests.rs) check that
`bin/{claude,codex,opencode,pi}` are executable copies of
[inert.sh](../../gpui-desktop/src/coding_agent/tests/inert.sh), that
`bin/fixture-shell` matches [shell.sh](../../gpui-desktop/src/coding_agent/tests/shell.sh),
and that discovery selects those exact files. The programs check their PTY,
agent ID and directory, append arguments to a private receipt and exit.

Use an existing, separately authorized synthetic repository at
`$VS_AGENT_ROOT/review space` on branch `review`. Its baseline has two text
files: `alpha.txt` with `original` and `beta.txt` with `revision 1`. Leave
`alpha.txt` modified to `revised`, stage `beta.txt` with `revision 2`, and
leave `sample 01.txt` through `sample 21.txt` untracked with matching text
(`sample 01` through `sample 21`). Each line ends with LF. Reuse this
repository across runs. The tests do not create commits.

Run the candidate's GPUI `ui-tests` binary in a fresh private HOME, TMPDIR
and GPUI profile under `env -i`. Set `SHELL=$VS_AGENT_ROOT/bin/fixture-shell`,
`PATH=$VS_AGENT_ROOT/bin:/usr/bin:/bin`, `VS_AGENT_REPO` to the repository
above, `VS_AGENT_RECEIPT` to a nonexistent private file and `VS_AGENT_FRAMES`
to an empty private directory. Disable system and global Git configuration
(`GIT_CONFIG_NOSYSTEM=1`, `GIT_CONFIG_GLOBAL=/dev/null`), hooks and signing.
Use `--test-threads=1 --ignored --exact` only for these named cases.
Run each launch test in its own process with a fresh receipt:

- `coding_agent::tests::all_supported_launch_modes_and_agent_tabs`: inspect
  30 launches, deferred prompts for Claude Code and Codex resume pickers,
  and the **Git changes** action on each tool's finished tab.
- `coding_agent::tests::review_files_and_launcher_errors`: confirm errors for
  missing directories and non-repositories, then inspect tracked, staged and
  untracked changes. Refresh the last diff after scrolling, then return to
  the same list position.
- `coding_agent::tests::multiline_prompt_and_launcher_defaults`: paste and
  edit a multiline prompt, switch modes, re-detect tools, and return from Git.
  Check the exact argument in the receipt. Reopen at 800 × 600 and verify
  only the tool and directory were remembered.
- `coding_agent::tests::foreground_refresh_keeps_reading_position`: first
  copy the authorized **synthetic** repository, including its own `.git`
  directory, into a new `$TMPDIR/poll` (no symlinks or shared worktrees).
  The test creates and renames a new long file only in that copy. Verify
  vertical and horizontal scrolling, manual and foreground refresh, suspension
  while hidden, wrapping, removal of a stale selection and switching folders.
- `coding_agent::tests::capture_coding_agent`: inspect light English and dark
  Chinese forms, file lists and diffs using Metal or Vulkan.
- `agent_services::tests::approval_expires_while_hidden`: leave a loopback
  request pending for the real 60-second deadline. After returning, neither
  a stale approval nor a terminal write may succeed.

Run ordinary `coding_agent::diff::unified_line_numbers_follow_hunks_and_eof_markers`,
`agent_services::tests` and `panels::agent::tests` separately
under the same isolation. Verify that leaving the window resets review,
older activity remains paged, new activity appears on return, and ending
the original SSH session invalidates the pending decision.
