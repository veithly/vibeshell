# Desktop A/B probes: settings, plugins, glass, drag and IME

These are **fixtures and acceptance criteria, not results**. They extend the
[main acceptance matrix](README.md). Do not replace a missing test by an old
screenshot or a green CI status.

## Freeze the pair and protect the user's profile

- A = Tauri `0e013b27ed0da8108734660279c6385fcb804996`; B = the exact PR head.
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
