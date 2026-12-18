# Changelog

## 1.2.5 — 2026-12-18

### Windows CLI reliability

- Recover the pending local CLI pipe after a disconnected client without restarting the desktop or daemon.
- Limit retries after consecutive listener failures so the background process does not spin.

## 1.2.4 — 2026-12-10

### Command approvals and SSH recovery

- Bring the desktop review dialog forward when a command needs a decision. Recover missed requests and remove withdrawn requests without approving anything automatically.
- Restore live SSH terminals on restart and reconnect missing shells with saved credentials. Show progress and offer a retry when a connection cannot be restored.
- Includes the Windows workspace and terminal output fixes described in 1.2.2 and 1.2.3. Save work and upgrade the desktop and CLI together; a new SSH shell cannot resume a terminated remote process.

## 1.2.3 — 2026-12-08

### Reliable shared terminal output

- Start daemon output subscriptions only after the receiving terminal is ready. Replay buffered prompts on every attachment, including tab switches and detached windows, without broadcasting another window's replay.
- Cancel only the owning window's subscription and ignore stale attachment events. Report output failures and allow reattachment without repeating commands or opening a second SSH session.
- Avoid a pending synchronous Windows pipe read during streaming output, so an idle observer cannot block subsequent writes.
- Correct the Teleport PTY final-input/child-exit race that could report successfully written input as cancelled.
- Includes the Windows live glass and workspace drag fixes prepared for 1.2.2. Upgrade desktop and CLI/daemon together after saving work.

## 1.2.2 — 2026-12-07

### Windows glass and workspace stability

- Render a live, GPU-composited blurred desktop background in supported Windows 11 workspace windows, including detached panes; maintain readable foreground text in light and dark themes. Retain the system material fallback when the private compositor capability is unavailable.
- Fix native caption remnants, competing corner masks, pane overlap and collapsed split layouts during drag and cancel. Position detached windows before showing them.
- Add native desktop-pixel and WebView drag regression checks. The new live material was verified on Windows 11 build 26300.9974; other builds and mixed-DPI multi-monitor arrangements require further visual validation.

## 1.2.1 — 2026-12-02

### CLI approvals and session reuse

- Review guarded CLI commands in the existing desktop window, whether the desktop or the background daemon owns the SSH session. The CLI shows when it is waiting. A manual approval expires after 60 seconds; denial, cancellation, or an unavailable desktop leaves the command unsent.
- Concurrent default SSH opens reuse one session and one alias. Use `--new` to open a separate session. If the CLI loses a reply after submitting a command, check the original session rather than replaying it.
- Upgrade the desktop and native CLI together. Save your work before restarting the process that owns your sessions.

### Glass dialogs and confirmations

- Dialogs, menus, command suggestions and notifications follow the active theme and window tint. Reducing transparency at the system level keeps those surfaces solid and readable.
- Deleting files, discarding edits, resetting settings and confirming plugin actions now use in-app dialogs. File and folder pickers keep their operating system appearance.
- Update the translation dependency to i18next 26.3.6.

### Cross-platform glass workspace and plugin identity

- Use a consistent translucent material for the plugin catalog, dashboards, settings, menus, controls and split workspaces, with monochrome UI accents and independent terminal/code colors.
- Initialize native Windows Acrylic/Blur for main and detached windows when supported; use an in-app glass material on Linux, mobile and unsupported compositor configurations.
- Clip native window and WebView boundaries together. Disable rectangular window shadows, apply DPI-aware Windows regions, and mask the macOS AppKit frame/content layers; remove rounded clipping when fullscreen or maximized as appropriate.
- Give all twelve built-in plugins distinct monochrome glyphs in menus, catalogs, tabs and dashboards. Distinguish the container-terminal action from Docker management, preserving independent child sessions.
- Check production Windows/macOS window configuration, native material capability negotiation, plugin identity and menu grouping. Native appearance remains subject to OS compositor support and accessibility preferences.

### macOS native glass compatibility

On macOS 26 and newer, window backgrounds use the native Liquid Glass
material instead of the legacy sidebar vibrancy surface, which could appear
opaque even with transparent CSS. The legacy material is explicitly removed
after the new material is installed, including in detached workspaces; older
macOS versions retain their existing native fallback. The default terminal
color mask is now 60% to let the background show through while keeping glyphs
fully opaque. Existing saved appearance preferences remain respected.

The native drop shadow is disabled on undecorated macOS glass windows,
including detached panes, to avoid a sharp dark outline projecting beyond
the rounded upper corners.

## 1.2.0 — 2026-11-18

### Container sessions, outbound routing and Gateway preferences

Running Docker containers can open as independent persistent child sessions, with a shared immutable container context across terminal/CLI/MCP/plugin execution and explicit teardown isolation. Native outbound requests support HTTP/HTTPS/SOCKS4/4a/5/5h routing, encrypted proxy credentials and fail-closed errors. Approved remote Markdown images follow bounded, validated HTTP(S) redirects through that same network policy. Agent Gateway ports are configurable and persisted, with occupied-port errors that leave Settings accessible. See [setup and support boundaries](docs/NETWORK_AND_CONTAINERS.md). Installing this release does not automatically replace a running application.

### A more flexible, translucent desktop workspace

The macOS desktop uses native translucent window materials, with light, dark and system-following appearances. The tab strip shares the window titlebar; SFTP, performance, history and more actions have compact icon-only controls. Theme selection and separate window/terminal background controls live in Settings, rather than being scattered through the top-level menu. The terminal remains readable over translucent surfaces, with reduced-transparency fallbacks.

Terminals, file editors and previews, and operations plugins can be arranged as independent panes **inside one main window**. Pane titlebars, close/detach affordances and dragging behavior are consistent across the light and dark themes. Tabs and file workspaces can still be moved to a separate native window when needed; no additional split-toolbar buttons are required.

### Everyday file and operations workflows

The performance panel opens beneath the active terminal, preserving command context and allowing the height to be adjusted. SFTP, plugin dashboards, file previews, Settings, dialogs and menus share a consistent surface/control system, with accessible hover, focus and disabled states. Existing SFTP edit, preview, archive extraction and directory synchronization functionality remains available.

### Native server management and Teleport

The supported `vibeshell` CLI can create saved servers and delete them with explicit confirmation. Profile, optional group, encrypted credentials and sync metadata commit atomically; secret whitespace is preserved and secret-bearing IPC/activity payloads are redacted. The retired `vshell` executable is not restored.

Teleport profiles use the current shared-session owner, authenticated PTY readiness, bounded/cancellable subprocess I/O and actual command exit codes. File operations use the normal binary SFTP and ignore-aware synchronization paths rather than shell-text or recursive-copy substitutes. An explicitly logged-in compatible `tsh` client is required, and file access additionally requires an executable standard SFTP server on the node. See [Teleport support boundaries](docs/TELEPORT.md).

### Documentation and release alignment

The English, Simplified Chinese and Japanese READMEs focus on practical workflows: mixing several terminals/plugins/previews in one window, command completion, editing and previewing files over SFTP, and reviewing Agent activity. Gallery images show the current interface with synthetic example data; the macOS glass screenshots were captured in an isolated virtual display rather than over an operator's desktop.

Desktop, CLI, Tauri, Cargo workspace packages and agent plugin metadata are aligned at version **1.2.0**. Updating an installed application and its native CLI is a separate step from the published source release; save active sessions before restarting.

## 1.1.0 — 2026-09-18

### A shared workspace for people and agents

Agent and native CLI commands now have visible operation notifications and durable, encrypted local history. Repeated and multiline commands retain separate records. Agent-created SSH sessions appear as distinct UI tabs without taking focus from a person's active tab.

GUI-first and daemon-first workflows route terminal, SFTP, tunnel, recording and database-probe requests to the process that owns the session. Native plugin discovery, action schemas, live reference documents and guarded execution are available through both CLI and MCP. All 12 built-in plugin references are generated from the same validated manifests used at runtime.

### Safer editing and transfers

Saved passwords, private keys and passphrases can be edited without recreating a server. Omitted fields preserve stored values; metadata and secret changes commit atomically. Credential loading no longer replaces existing key material on corruption or read failures, and first-time key initialization is serialized.

SFTP downloads wait for local file writes before reporting completion. Directory sync detects same-size content changes, protects excluded paths and nested ignore rules from deletion, and rejects overlapping local roots. PTYs can reopen after a remote shell exits; forwarding includes readiness, cancellation and half-close handling.

### UX and packaging

Searchable connection launchers, keyboard focus handling, reduced-motion support, split/detached file workspaces and explicit error states keep terminal work in context. The connection-card animation now uses browser-native APIs; GSAP and its React wrapper have been removed.

The desktop, native CLI, workspace crates, Tauri configuration and agent marketplace metadata share version 1.1.0. English, Simplified Chinese and Japanese READMEs explain workflows and limits rather than claiming universal SSH compatibility.

### Project governance and licensing

The project as a whole moves to **GPL-3.0-only**. Earlier MIT permissions and attribution remain preserved in `licenses/legacy-MIT.txt`; third-party licenses remain their own. Release packaging includes license notices and matching source materials.

`dev` is the default integration branch; `main` is the stable release branch. Feature and fix PRs target `dev`, followed by release-promotion PRs from `dev` to `main`. Publication is tag-driven and stays a draft until validation and all release jobs succeed.

### Not included / compatibility notes

The proposed CLI server-create/delete and Teleport integrations are not merged into 1.1.0; they require changes to preserve credential and file-operation guarantees. Mobile parity, every MFA/hardware-token flow, and every remote plugin dependency are not promised. Remote performance collection assumes Linux `/proc`.

An owner process must remain alive to retain its SSH connections. Upgrade the desktop and CLI together and save ongoing work before restarting either. Existing dependency advisories are not resolved merely by passing functional tests.
