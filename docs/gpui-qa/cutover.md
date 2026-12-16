# Tauri → GPUI replacement gate

GPUI is the candidate; the released Tauri app remains the fallback until
the checks below pass. Compare against the released desktop represented by
`0e013b27ed0da8108734660279c6385fcb804996`, and recheck against the target
`dev` head before promoting if the baseline has moved.

**Scope:** user-supplied CSS import, preview, application, and recovery are
not ported. Do not load such files when upgrading. Keep the five built-in
themes, system appearance, terminal/chrome opacity and eligible native blur.
The old Tauri CSS implementation is left intact for rollback. This
exception does not waive any operational capability or required platform
test. A backend that compiles without its UI is not a port of the workflow.

| Gate | Required before changing the default |
| --- | --- |
| First start and recovery | Install, cold-start and upgrade over a synthetic old profile on each OS. Compare servers/groups, jump routing, trusted keys, secrets, preferences, snippets, plugin grants, sync and layout recovery. Validate credentials without revealing their bytes. Roll back to the old app with its data intact. Never automatically reconnect, run a saved command, or join a previous Gateway merely because a profile was copied. |
| Daily terminal and connections | Use the launcher, normal auth, host-key review, known-key mismatch, SSH jump and supported Teleport paths. Test terminal paste, ANSI, paging, resizing, real IME, history/completion, reconnect, explicit new connection and in-flight active output. Core transport checks alone do not count. |
| Native layout | Two A/B rounds per supported OS/compositor. Check caption controls and drag exclusion, split, tear-out, cancel, Return/native close and automatic docking where present in the original. Exercise live disposition across monitors, scale changes, and different kinds of Windows/Wayland windows. Same SSH channel and unsaved document must survive a successful handoff. |
| Files | Local/SFTP browsing and transfers, binary hash, conflict/cancellation and interruption. Ctrl/Cmd+O, independent documents and previews, dirty-buffer preservation across close, drag and restart. Do not report a local-only document editor as remote file parity. |
| Operations | Tunnel control and persistence, SSH recording/history, snippets, all built-in plugin dashboards, approved plugin execution and clear off-by-default entry points. Test with isolated fixture services. |
| CLI, MCP and Agent | One verified owner for each visible session. Native UI must attach vs create correctly, maintain replay and route tools to the selected session. Approval UI must fail closed on deny, timeout, process/window teardown and stale requests. Do not enable unreviewed execution or reuse a production auth token in a test. |
| Packaging and upgrade | Reproducible signed platform packages, file associations and default CLI/runtime routing; clean install and supported upgrade/rollback on each platform. Keep legacy release entry points until exact-SHA sign-off. A portable preview package is not an updater or signed installer. |

Record whether each row is passed, failed, missing or blocked and link to
evidence from the **same candidate SHA**. Do not use historical screenshots,
a linked binary, or a Linux offscreen/virtual X11 pass to mark native macOS,
Windows, mixed-DPI or Wayland sign-off. Document what was not tested and
keep the PR draft if a replacement gate fails.

See the [test protocol](README.md), [rollback rehearsal](rollback-rehearsal.md)
and [Windows native validation plan](windows-native.md) for reproducible
acceptance criteria. They are not evidence that the replacement gate passed.
