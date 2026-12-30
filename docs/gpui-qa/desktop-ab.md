# Desktop A/B probes: settings, plugins, glass, drag and IME

These are **fixtures and acceptance criteria, not results**. They extend the
[main acceptance matrix](README.md). Do not replace a missing test by an old
screenshot or a green CI status.

## Freeze the pair and protect the user's profile

- A = Tauri v1.2.5 `02ad74f627db1ce060e8b3fd7b825e31ffc73d15`; B = the exact PR head.
  Use clean checkouts and log each SHA, binary hash, OS build/arch, GPU,
  display scale, compositor, input method and Rust version. Run the locked
  build/test commands in the main guide on all three OSes. The optional
  manual GPUI CI job checks [local packages](packaging.md) but does **not**
  run interactive macOS, Windows or Wayland tests. Do not count zero selected tests.
- Use disposable non-admin OS accounts or VM snapshots, no real hosts,
  shell startup customizations, clipboards, cloud sync, SSH agent or tokens.
  Give B a new, absolute `VIBESHELL_GPUI_DATA_DIR` per target. This does not
  isolate Tauri, the shell, keychain, daemon or OS profile. Keep A and B
  separate. Never enable a plugin, redirect input or record a display on a
  production account. No app install, update, privilege grant or release.
- Run on **macOS** (Retina and 1×), **Windows** (100% and 150% or 200%),
  **Linux X11** and **native Wayland** (verify not XWayland). Require the
  intended unlocked interactive desktop, focused test window, visible pointer
  target and window bounds in the correct display coordinates. Recheck before
  every gesture; stop on focus loss or appearance of a non-test window.
  Record virtual displays separately from hardware. A locked or unobservable
  desktop is Blocked, not a skipped success.
- Round 1: same synthetic content and backdrop, fresh launch at 1200×800 and
  800×600 logical client size. Round 2: relaunch using only that build's
  saved fixture, repeat while detached and under PTY output. Capture both
  themes, EN/ZH, and compare aligned client crops without resizing. Record
  offsets, clipped text, hit areas and focus alongside the interaction. Mask
  only known variable pixels such as caret blink. A responsive but differently
  structured page is not 1:1. Do not count a visible disabled control, mock
  values, or backend method as an implemented user journey.

## U1: settings

| Case | Sequence | Evidence required for each build |
| --- | --- | --- |
| A1 Layout | Reach Settings with pointer and keyboard; navigate sections, scroll to last control, Escape then reopen. | Geometry and order vs original **page** (not merely a dialog); focused header/input, working navigation, no clipped or unreachable controls. Escape must not send input to the shell. |
| A2 Theme | Select all five presets; choose different light/dark presets in System mode and compare both OS appearances on the fixture. Detach before changing, then reattach and relaunch. | Actual palette changes in both windows, terminal and editor; manual and system selections survive restart. Compare built-in appearance only, with custom CSS off on the original. User CSS is not a cutover requirement. |
| A3 Terminal | Check 14 px JetBrains Mono, blinking block and 10,000 history default. Exercise 10/17/24 px, all four families, block/underline/bar, blink off/on, 1,000/17,000/100,000 lines. | Check glyph widths and actual cursor over time, PTY rows/columns after reflow and history in **new** sessions. Distinguish unavailable fonts from successful face changes. Verify no process swap or session input. |
| A4 Defaults | Try invalid port 0/65536, then a fixture port and account. Compare new vs saved profiles, reset cancel vs confirm, unwritable synthetic profile and restart. | New defaults actually applied, existing profile preserved; no false “saved” on error. Test timeout (5–120 s), keepalive (0–300 s) and transfer exclusions independently from port/user. |
| A5 Coverage | Compare every settings section against [the Tauri page](../../src/components/Settings/Settings.tsx), not just the navigation labels. | Record separate rows for security/known hosts, sync, prediction, proxy, recording, Agent Gateway/guard, skills, notices and updates. Use offline doubles only. No calls to production or vendor services. |

### Settings page captures

Run [chrome-reference.mjs](chrome-reference.mjs) inside the isolated release
archive with a separate output directory for each run. Keep the browser
route restricted to its in-memory assets.

- `node chrome-reference.mjs OUT --settings-clicks` captures Appearance,
  the four other navigation targets and one 800×600 English wheel example.
  Record any outer app-shell movement separately from the inner scroll area.
- `node chrome-reference.mjs OUT --settings-flow` enables the desktop capability
  flags in the fixture. It aligns each of 13 section headings inside the
  settings viewport when space permits. Compare the empty recording index,
  two synthetic entries (`recorded`) and expanded notices (`license`) as
  separate states. Browser-mode errors are not native service results.
- In the GPUI isolated test fixture, select only
  `visual_tests::capture_settings` for Metal/Vulkan frames. Compare the same
  locale, palette and dimensions. The fixture opens editors explicitly;
  it stops before scanning tools, installing anything or checking for updates.

Use `settings_keyboard_follows_the_document_and_keeps_editing_local` for
forward/reverse focus, menu dismissal, slider and SSH field editing. Tab
from the username must go to **Respect .gitignore**. Scroll it offscreen:
the first keyboard activation should reveal the switch without toggling it.
In `ssh_timing_is_saved_as_one_validated_draft`, compare the stored values
and the running defaults after a pause, blur, invalid input and write failure.
Use an active test window for blur events. Check that the window refuses to
close on failure and retains the draft. In
`settings_history_requires_confirmation_and_skips_active_files`, use only
the generated disposable logs. Confirm that the last row is keyboard
accessible, cancel once and confirm once; the unfinished entry must remain.

`settings_scroll_is_inert_and_links_use_the_existing_reviews` checks passive
scrolling, the license reader, editor transitions and the existing recordings
and CLI/MCP routes. Neither replaces the live-window checks above.

## U2: plugins

1. Compare all 12 built-in IDs against [the bundled catalog](../../plugins/builtin).
   Verify search/category, installed filter and individual details, supported
   session types, actions and permission descriptions. Catalog browsing,
   selecting a target and opening a confirmation must issue **zero** actions.
2. Inspect [QA Echo](qa-echo.plugin.json) before use. It is an SSH-only
   [v1 manifest](../plugin-spec.md) with fixed POSIX `printf`, four typed
   inputs, explicit confirmation and no elevation. Use only a disposable,
   restricted test SSH endpoint on loopback with a verified ephemeral host key.
   Prefer a fixture that accepts just this operation, counts exec requests
   and returns the expected synthetic row; no real databases or host tools.
   The library's existing loopback unit tests are not an interactive server.
3. Cancel import, then import. Expect installed, **disabled**, no grants.
   Cancel enable, then explicitly grant only `remote_exec`. Reopen and verify
   state; a local tab must not offer SSH execution. Reject malformed JSON,
   built-in ID collision and invalid typed values without side effects.
4. Use tag `A B's 茶`, count `007`, flag `false`, role `beta`. Verify the review
   binds the intended host, action and quoted arguments. Cancel: no exec.
   Confirm once: exactly one exec in that SSH connection, no PTY command,
   one table row containing `A B's 茶`, `7`, `false`, `beta` in separate cells.
   Repeat with a different tag. Test stale review after disconnect, session
   switch, edit or revocation: no action on a new target or changed inputs.
5. Disable (grants revoked), export/reimport (no grants carried over), then
   uninstall and relaunch. Check local built-in availability, missing tools,
   denied elevation, non-zero exit and truncated output using inert fixtures.
   Do not run real administrative actions or enter sudo credentials. Check
   live metrics over time, performance dock resizing and database profile
   workflows separately: a static table or generic JSON is not equivalent.

### U2 test-window probes

With the isolated environment above, run the [catalog tests](../../gpui-desktop/src/panels/plugins/tests/catalog.rs)
from the worktree root:

```sh
cargo test --offline --locked --manifest-path gpui-desktop/Cargo.toml -p vibeshell-gpui \
  --features ui-tests --bin vibeshell-gpui -- panels::plugins:: --test-threads=1
```

The SSH case checks 72 actions and one native status read. Only the
[loopback peer](../../gpui-desktop/native-core/src/loopback.rs) receives these
requests. It matches fixed input vectors, never interprets a command, and
rejects unknown requests. Verify one authentication, no extra execs during
review or cancel, exactly 73 after confirmation, and the matching action
ID and output in each view. Check that a manifest requiring elevation has
no **Run once** button, and a truncated response never promises a full copy.
Before granting permissions, open **Database Inspector → Database profiles**,
save a synthetic profile, and check that it survives reopening with no grant.

The following are individual opt-ins. Replace the arguments after `--` with
`--ignored --exact panels::plugins::tests::catalog::catalog_local_reviews_never_run`
only inside a disposable shell profile: it starts one local PTY and cancels
every review. For bilingual offscreen views, use
`--ignored --exact panels::plugins::tests::catalog::capture_plugin_panels`
with Metal or Vulkan and an empty private `VS_FILE_FRAMES` directory.
Neither case replaces foreground desktop or real-service comparisons.

### U2 native database console

With a fresh private profile and the same test target, use the filter
`panels::plugins::db_profiles::console::tests::` after `--` and run single-threaded.
The [control tests](../../gpui-desktop/src/panels/plugins/db_profiles/console/tests.rs)
use [fixed PostgreSQL and MySQL replies](../../gpui-desktop/src/panels/plugins/db_profiles/console/tests/wire.rs)
on ephemeral 127.0.0.1 ports. Neither a database server nor a shell is required.
Do not run the ignored real-engine tests.

Check draft and saved tests, encrypted password reuse, database/table expansion,
explicit Data and Structure requests, 101-row lookahead, NULL and pagination.
Review and cancel must leave the request count unchanged. The synthetic SQL
responses exercise display truncation, affected rows and sanitized failures.
Check that a stale profile or deactivated window cannot retain an executable
review. A stopped or closed request must not repaint the next profile.

For the offscreen component comparison, provide a new empty `VS_FILE_FRAMES`
directory and run only
`--ignored --exact panels::plugins::db_profiles::console::tests::capture_database_console`.
Copy [database-reference.mjs](database-reference.mjs) to each isolated
reference archive root (02ad74f and da5f415) with matching local dependencies
and Playwright Chromium already available. In each archive run
`node database-reference.mjs /absolute/path/to/new-empty-directory`.
The fixture renders DatabaseConsole with synthetic store data and routes
browser requests to the in-memory build. Compare Data, Structure and SQL at
800×600 and 1200×800, English and Chinese, ink-black and paper-white.
These frames exclude the app shell, profile form and native dialogs.

## S5: staged uploads

On a disposable POSIX test host run the [no-clobber probe](sftp_noclobber_probe.py)
with a trusted local OpenSSH server program, not the interactive client:

```sh
python3 docs/gpui-qa/sftp_noclobber_probe.py /absolute/path/to/sftp-server
```

It sends standard SFTP v3 RENAME requests over pipes in a fresh temporary
directory. Existing bytes must survive a collision; a new name must receive
the staged bytes. This checks **only** the fixture server's rename semantics.
Also exercise the GPUI uploader over loopback, including cancellation, failed
writes, a destination created mid-transfer and cleanup of staged files.

## G: visible glass vs a transparent or opaque window

[Baseline settings](../../src/stores/settingsStore.ts) use **60% terminal
background / 12% window material**. Test each axis independently (50–100%
and 0–100%, in 1% increments). First record the defaults, then terminal 50%
with material 100%, terminal 100% with material 12%, and both 100%. Include
the candidate's glass-off control if present. Verify solid text, icons,
cursor and explicit ANSI backgrounds. Transparent chrome over an opaque
terminal, or fading the whole window, is not a match.

1. Behind the active app use a separate test window with a sharp vertical
   split (gray 32 / 224). Reverse the two colors without moving or refocusing
   either window. [This offline pattern](glass-pattern.html) swaps every ten
   seconds; a native equivalent is fine. Leave a strip visible outside the
   app, clear of shadows. No visible swap in the exposed strip = invalid pair.
2. Capture the **same** isolated display or identical crop in both phases
   after settling. Use lossless composited PNGs in physical pixels, no
   scaling, alpha layers or app-only screenshots. Verify the foreground
   window under the sample is the intended one, especially after tear-out.
   Sample an empty rectangular strip across a single centered boundary in
   the terminal. Repeat independently in the titlebar and detached window;
   avoid text/controls. Use width ≥128 (prefer 300–500), height ≥4. Use an
   exposed control strip with identical X, width and height at another Y.
3. With Python 3.9+ and Pillow installed locally, substitute measured
   top-left **image** coordinates (example only):

   ```sh
   python3 docs/gpui-qa/test_glass_probe.py -v
   python3 docs/gpui-qa/glass_probe.py a.png b.png --window 200 260 320 12 --control-y 20
   ```

   The tool reads only the two files. It reports geometry, signed luminance
   changes, gain relative to the exposed split, and per-phase 10–90% edge
   widths. Exit 0 = `diffused-response` for that strip only: both sides track
   opposite changes and each phase shows a graduated edge ≥8 px against a
   sharp ≤3 px control. Exit 1 = `sharp-response` (transparency without
   measured diffusion) or `no-response` (opaque/frozen, expected for solid
   controls). Exit 2 = inconclusive; recheck alignment, focus, contrast and
   foreground clutter. Do not weaken thresholds to make a target pass.
4. Repeat with the background shifted horizontally behind the stationary
   app; the edge must follow. Move/overlap windows, maximize/restore eight
   times and check corners, duplicate captions and recursive ghosting.
   Compare A and B gain/width at identical scale. Inspect both by eye.
   A signal neither identifies the API nor proves feature parity. Record OS
   fallback separately from live blur: Linux without a supporting compositor
   or disabled effects may be acceptably opaque, never a blur pass. The
   [Tauri Windows fixture](../windows-glass-drag-verification.md) targets
   specific WebView windows and cannot validate a GPUI HWND.

## W1–W7 / S2–S4: native gestures, SSH continuity and IME

Use a separate synthetic POSIX fixture shell (including for Windows clients
over SSH) for this test. It must not be a real user's account. The
[PTY probe](pty_probe.py) is a foreground Python 3.9+ program, not an SSH
server; it does not read global keyboard state or create files.

- Run `python3 pty_probe.py stream --seconds 60` in the fixture directory.
  Capture origin and size before/after a blank-gutter drag right and left,
  tiny motion, terminal selection and toolbar drag. Only the gutter moves
  the window. Record cursor displacement and client displacement separately.
  Repeat across scale boundaries; check native snap/restore and hit targets.
- While output flows, drag a tab across all four preview edges, cancel,
  drop, tear out, return by button, then repeat with native close. Check
  **mouse-release redocking separately** on macOS/Windows; Linux's Return
  path is distinct. Repeat for file and plugin tabs. Preview/cancel must
  preserve size; a successful split may resize. Require the same stream
  token, numbers 0000–0299 exactly once and matching final count; confirm
  one authenticated shell and no reconnect using server-side counters.
  Use fresh streams per gesture group. Sampling dimensions at 5 Hz cannot
  exclude transient resize: check every SSH window-change event as well.
  Reconnect after process restart is a separate layout-restoration case.
- With a native Pinyin IME and the correct terminal focused, run
  `python3 pty_probe.py ime-cancel`. During READY compose `ni`, navigate
  candidates and cancel within the IME. Expect zero bytes. Then run
  `python3 pty_probe.py ime-commit`: compose and commit 你 once, switch to
  Latin and type X, no Enter. Expect exactly four bytes (`exact=True`).
  Observe preedit, candidate placement at the caret, focus and no duplicate
  characters. Repeat after moving a window. No input at all also passes the
  cancellation byte check, so require visual evidence of active composition
  and the positive commit. Only use synthetic input in this timed test.

For each case retain a private record of both SHAs, environment, round,
case ID, expected vs actual, evidence reference, and **Pass / Fail / Missing /
Blocked (reason) / Not run**. Never attach credentials, actual session data,
raw user screenshots, or unredacted profiles to the PR.

## U1: repeatable comparison of the title row

Compare **logical client** coordinates at 1×, 1200×800 and 800×600. Use a
disposable HOME, TMPDIR and GPUI profile, with no agents, clipboard bridge,
credentials or remote endpoints. This probe uses the two opaque-mask
controls (100% / 100%), not the native glass test above.

**A — released React/CSS.** Run in a fresh private directory. Use the
checkout's matching installed npm dependencies and an existing Playwright
package plus its local Chromium. No downloads. Set `PAIR` to a new private
absolute directory, `PLAYWRIGHT_PACKAGE` to the package directory and
`PLAYWRIGHT_BROWSERS_PATH` to the matching cache. From the worktree root:

```sh
mkdir -p "$PAIR/a/node_modules" "$PAIR/tauri"
git archive 02ad74f627db1ce060e8b3fd7b825e31ffc73d15 \
  src scripts index.html LICENSE NOTICE package.json package-lock.json \
  tailwind.config.js postcss.config.js tsconfig.json tsconfig.node.json vite.config.ts |
  tar -x -C "$PAIR/a"
cp docs/gpui-qa/chrome-reference.mjs "$PAIR/a/reference.mjs"
for pkg in "$PWD"/node_modules/*; do ln -s "$pkg" "$PAIR/a/node_modules/"; done
test -e "$PAIR/a/node_modules/playwright" ||
  ln -s "$PLAYWRIGHT_PACKAGE" "$PAIR/a/node_modules/playwright"
(cd "$PAIR/a" && node reference.mjs "$PAIR/tauri")
```

[The reference runner](chrome-reference.mjs) builds the archived app in
memory. A Playwright route serves only built assets and aborts other page
requests. The fixture supplies synthetic store state, a listening local
terminal without a real event stream, and a ready detached handoff. It
dismisses the browser-only warning via its own close control. No Tauri
binary, native titlebar events or profile are involved.

**B — production GPUI views.** On a disposable Mac with Metal, a
`/bin/sh` test shell and the same isolation as above, choose a fresh empty
absolute `VS_FILE_FRAMES` directory. This named opt-in starts local PTYs.
The foreground OS and native window manager are not under test.

```sh
cargo test --offline --locked --manifest-path gpui-desktop/Cargo.toml \
  -p vibeshell-gpui --features ui-tests --bin vibeshell-gpui -- \
  --ignored --exact visual_tests::capture_chrome --nocapture --test-threads=1
```

Expect 36 same-named pairs: empty, local, two files plus the selected local
session, detached; two languages × two themes × two widths. Hover and More
add four more pairs. Compare the top 48 rows without resampling, then
inspect the menu and screenshots at full size. A has `geometry.json`;
B prints rail bounds and the dedicated TestWindow probes exercise hit
testing. Run `ui_tests::chrome_` and
`panels::plugins::tests::chrome_performance_shortcut_never_starts_a_monitor`
without `--ignored` using the same binary options. On a disposable PTY
profile also run the two separate exact ignored tests
`ui_tests::local_pane_gestures` and `ui_tests::detached_tab_drag_return`.
Verify no resize during preview, a 34px pane caption on commit and the
original session after Return. These checks do not replace W1–W7.

The main row keeps SFTP, performance, activity history and More pinned.
Scroll horizontally to reach the plus in a crowded rail, or use Cmd+T /
Ctrl+Shift+T. With one local terminal and no installed plugins, More
opens six rows in a 240 × 216 menu. Press Escape, then Enter or Space to
reopen it without sending a key to the terminal or an editor. Right-click
More or press Ctrl+Shift+U for GPUI-only workspace tools. Ctrl+Shift+M
or a secondary click on the detached caption opens the child window menu. A tab's context menu targets that page. “Remove pane” unpins the
page from the split; it does not close the session or discard a buffer.

## U1: launcher and empty workspace

Use a **fresh** A archive as above, with
`plugins/builtin/disk-usage/plugin.json` included in the archive paths. Copy
[launcher-reference.mjs](launcher-reference.mjs) beside `reference.mjs`.
Keep both masks opaque and use test profiles. For each run use a new empty
output directory. Run B only on a disposable Mac with the system Bash, Zsh
and POSIX shell, no additional detected shells or coding agents, and
`SHELL=/bin/sh`. Keep Cargo's toolchain on its normal build PATH; constrain
the test process PATH via its isolated runner.

```sh
(cd "$PAIR/a" && node reference.mjs "$PAIR/tauri" --launcher)
mkdir "$PAIR/native"
# UI_TEST_BIN is the exact --features ui-tests test executable from this checkout.
# Run it with the isolated HOME/TMPDIR/GPUI profile described above.
env PATH=/usr/bin:/bin SHELL=/bin/sh VS_FILE_FRAMES="$PAIR/native" \
  "$UI_TEST_BIN" --ignored --exact visual_tests::capture_launcher --nocapture
```

Compare the 64 base pairs at 1×: empty home, local list/grid, SSH
list/grid with a Lab member, the shared-tag filter, Coding Agent and an empty
SSH store. At 800×600 the dialog is (24,80) 752×504; at 1200×800 it is
(88,80) 1024×704. A uses release 02ad74f's center hint. da5f415 instead
leaves the empty panel blank. The launcher and coding-agent components
are the same in both revisions.

Also compare the 56 interaction pairs: hover on filtered Beta, nested
confirmation, keyboard focus on ×, and return by Cancel, Escape, × or the
backdrop. Each return keeps the original filtered grid and Delete Beta focus.
Never activate Delete in the confirmation. Stationary captures disable
motion. Run `ui_tests::launcher_motion_staggers_cards_and_pauses_on_hover`
for timing and `ui_tests::launcher_removal_keeps_the_filtered_list_and_button`
for scrolled results, focus containment and cancellation in the editor.

Run `ui_tests::launcher_keyboard_geometry_and_category_memory` and
`sign_in::tests::tag_search_keeps_original_targets_in_grid_and_list` for
keyboard and route selection. Separately opt in to
`ui_tests::launcher_chooses_the_displayed_shell` only with a disposable
`/bin/sh` profile. Use the [isolated coding-agent fixture](README.md)
for `coding_agent::tests::plus_launcher_scrolls_to_start_and_checks_the_selected_executable`;
it starts the inert Codex once and checks the actual multiline argument.
