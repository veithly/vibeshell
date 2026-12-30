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
Use **CLI & MCP** to explicitly start the isolated desktop owner. The preview does not attach to the production Gateway.
Opening a saved layout should not silently authenticate, start a saved
command, or read private credentials from the released application.

## Open a connection

Click **+** or press **Cmd+T / Ctrl+Shift+T**. The first view is a list
of detected shells with the default first. Search by name or path. Selecting
a shell starts that shell, not necessarily the default. A non-default shell
and a running coding agent are not relaunched from the saved layout.

Select **SSH** or press **Ctrl+Shift+O** from the workspace. Search by name,
host, user, tag or port. A group name appears under the address. Hover over
a server for a separate new-session action. Hover over the dialog header
or tab through its controls for **Groups** (SSH) and **Profiles & migration**.
The category and list/icon choice are saved in `gpui-launcher-v1.json`;
the search and connection approvals are not.

### Set defaults for your next SSH connection

Under **Settings → SSH Defaults**, enter a port (1–65535), connection
timeout (5–120 seconds), keepalive interval (0–300 seconds) and optional
username. Use ↑ / ↓ to step a number. Valid changes save automatically
after a 200 ms pause or when you leave a field. **Tab** from the username
moves to **Respect .gitignore** when directory transfer is available.

If a value is invalid or saving fails, Settings stays open with your draft.
Correct the value or retry by leaving the field. **Discard SSH edits** reloads
the last saved defaults. New profiles start with the saved port and username;
existing profiles keep their own.

The timeout (default 30 seconds) limits each new SSH transport handshake,
including the route and server banner. A jump connection also bounds the
forwarding request. Host-key review and authentication are separate.
The client sends a keepalive after 60 seconds of silence by default;
set it to **0** to disable sending. Changes apply to new and reconnected
GPUI SSH sessions, not existing channels, Teleport, Tauri or the CLI.

## Review changes before starting a coding agent

Select **+ → Coding Agent** for Claude Code, Codex, OpenCode or Pi.
This view checks PATH without running a login shell. Check the path under
the tool name. Use **Detect tools** to search the login environment as well.
If launch resolves a different executable, refresh and check the new path
before trying again. On a short screen scroll down to the launch button.
The compact form is also available in Workspace tools.
Choose a folder, then use **Check Git status → Diff** to review the work
without starting an assistant. **Back** returns to the list, then the form.

**Enter** adds a line to the prompt. Only **Start coding agent** starts the
selected tool. Internal line breaks and indentation travel in one argument;
outer whitespace is trimmed. With Claude Code or Codex, **Choose session** (**Resume…** in the compact form) leaves
the prompt for you to enter in the terminal after picking a session. Switch
back to **New** to recover your draft before launch. The GPUI profile remembers
the selected installed tool and chosen folder (or a typed path after a successful
launch) in `gpui-coding-agent-v1.json`, never the prompt or access mode.

From an agent tab, use **Git changes** even after the process exits. In a
narrow window, look for the code and branch icons. The foreground view polls
every 2.5 seconds. **Refresh** keeps your position in the current diff while
the path remains in the changes list. The left and right number columns show
old and new lines. Scroll sideways or turn on **Wrap lines** for long lines.

## Optional AI command prediction

In **Settings → AI Command Prediction → Configure**, choose OpenAI or Claude, check the provider's
base URL and model, and enter a key. **Allow until quit** authorizes predictions
for **all local and SSH terminals** in this app. Provider charges may apply.
Use HTTPS without URL credentials or query parameters. Plain HTTP is restricted
to literal `127.0.0.1` with no proxy. Requests use the native network route,
reject redirects and time out after three seconds.

Prediction is off by default. **Disable and forget**, turning off **Command suggestions**
below the provider form, or quitting clears the authorization. Reopening
**Configure** during the same run shows the active destination, never the key. No prediction
settings survive a restart; reselect the provider and enter the key to opt in
again. Ordinary local suggestions do not require an AI provider.

Type a recognized command such as `git log` at an echoed, single-line shell
prompt. Network predictions require a fresh shell with a recognizable startup
prompt (for example, `user@host:~$ `). The entire prompt must match before
typing and after echo. Reattached shells and changed or unrecognized prompts
fall back to local completion. Prompt matching cannot authenticate the process
printing it. Disable prediction before using a program that imitates the shell.

After local completion checks the echo, prediction waits for the
configured delay (450 ms by default; 150–2000 ms) and minimum length (2 by
default; 1–20). Only prefixes from the built-in command and subcommand catalog
are eligible. History, arbitrary argument values, paths, pasted lines and IME
compositions stay out of requests. If no safe prediction is available,
typing and local completion continue.

Review suggestions with **Ctrl+Space** and **↑ / ↓**. Local candidates keep
their order; AI suggestions appear in the accent color inline and carry an AI
label in the list when space permits. **Tab** or **→** inserts the selected
suffix for editing. **Esc** dismisses it. Insertion never sends Enter.

## Import SSH profiles from a file

In **SSH → Add Server → Import SSH file…**, choose OpenSSH, PuTTY or Tabby
and select **one local file**. Review the path and each proposed
`user@host:port`. Select the profiles you want, choose **Review selection**,
then **Import selected**. Nothing is selected by default. **Change file**
discards the selection. **Done** returns to SSH, where you can search by
name or host, edit credentials, or sign in once.

- Use a regular file (no links), up to 1 MiB and 512 profiles. For OpenSSH,
  use a standalone UTF-8 config with literal Host aliases and optional
  `Host *` defaults. Split out Include, Match, CanonicalizeHostname and other
  patterns first. For PuTTY, choose one session file or a .reg export
  (UTF-8 or UTF-16 with BOM); for Tabby, use UTF-8 config.yaml with
  `type: ssh` entries. No automatic discovery or registry access.
- Review the resolved user and port. Explicit Tabby SSH options override
  `profileDefaults.ssh.options.user` and `.port` independently. Missing
  values fall back to the local username and port 22. OpenSSH keeps quoted
  aliases together; an alias with spaces needs a valid HostName. An earlier
  `ProxyJump none` takes precedence over a later wildcard ProxyJump.
- Set up routed profiles manually. Mixed ProxyCommand and ProxyJump,
  duplicate names, matching user/host/port combinations, reserved credential
  names and unsupported entries are skipped. Equivalent IPv6 spellings count
  as the same host, without DNS resolution.
- Confirmation replaces the unsaved form. It adds the selected names,
  endpoints and source tags together, using normal profile sync rules.
  It never imports passwords, key paths, host trust, agent forwarding or
  commands, reads referenced files, or connects. If the source changes or a
  destination conflict appears, choose the file again and review a fresh list.

The existing **Import from Tauri…** and **Import profile JSON…** flows use
separate formats and review credentials one server at a time. The
[CLI importer](../cli/README.md) retains its own discovery, path and routing
behavior; it is not invoked by this file picker.

## Connect to a reviewed profile

Verify the host, port and fingerprint before choosing **Trust and connect**.
With a jump host, check the gateway first and the destination separately.
Cancelling the second check leaves the gateway trusted. If either key has
changed, the client stops before authenticating to that host.

For a profile without a saved login, **Connect once** accepts a password or
a private key and optional passphrase. It skips saved startup commands.
In the server editor, turn on **Change passphrase** to update only the
locally saved passphrase. Leaving that field empty while the option is on
clears it. This does not change the key file. On small windows, scroll
inside the editor to **Save changes**.

If password login fails and the server offers keyboard-interactive, the
client can answer one hidden login prompt such as `Password:`. It does
not handle arbitrary challenges, password changes or MFA. Close the
connecting tab to cancel a pending exchange.

For [Teleport](../docs/TELEPORT.md), use **Import profile JSON…** with
the explicit Teleport CLI dry-run JSON. Check the proxy, node identity
and Unix login before saving. Opening the node uses your existing `tsh`
login and requires a compatible network route.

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

## Split and move workspace tabs

Right-click **More actions** and choose **Open local files**, or press **Cmd/Ctrl+O**
in the main window. On macOS, **Workspace → Open Files…** (**工作区 → 打开文件…**)
follows the language in Settings. From a separate window, this menu and
**Cmd+O** use the main window's picker. Select one or more files or pass
literal paths at launch, for example `vibeshell-gpui "./笔记 1.md"`.

The macOS app also handles local file-open events before and after startup.
New files open in the main window. Reopening a file selects its existing
editor, even in a separate window, without reloading unsaved edits. Finish
the restore choice or active review first; queued files never start a shell,
connect to SSH or read SFTP. If only separate windows remain, reopen the app
after closing them to start a new main workspace. Return separate windows
before using **Quit VibeShell**. See the [optional Open With preview](../docs/gpui-qa/packaging.md#macos-open-with-preview).

- **Ctrl+Shift+M** opens **More actions**. **Esc** returns focus to the
  button; **Enter** or **Space** opens it again. Click a terminal to resume typing.
  Click a tab to dismiss the menu and switch pages in one step. On a
  disconnected SSH tab, right-click the tab for **Reconnect**, or right-click
  **More actions** for **Use another login** on eligible saved profiles.
- Right-click **More actions**, press **Ctrl+Shift+U**, or choose **Workspace →
  Workspace tools** in the app menu for local files, coding agents, drafts,
  CLI & MCP, migration, and recordings. In a detached window, right-click
  the title bar or press **Ctrl+Shift+M**.
- **Ctrl+Tab** and **Ctrl+Shift+Tab** cycle through terminal, document and plugin tabs.
  **Cmd/Ctrl+S** saves the active document; **Cmd/Ctrl+W** closes it. A dot
  marks unsaved edits. Save or discard them before leaving the app.
- **Cmd/Ctrl+Shift+O** opens the SSH launcher. **Cmd/Ctrl+,** opens Settings.
  **Cmd/Ctrl+N** opens Add Server; use **Ctrl+Shift+N** in a terminal, where
  plain Ctrl+N remains a shell key, like Ctrl+W and Ctrl+S.
- In Settings, scroll for all sections. The five shortcuts jump within the
  page. **Tab** and **Shift+Tab** follow the controls in either direction.
  Use **Enter** or **Space** to activate a button and the arrow keys to move
  a slider or choose an option. **Esc** dismisses an open list before
  leaving Settings. **Detect tools** checks local skill installations;
  scrolling past Skills does not start a scan.
- In **Files**, **Cmd/Ctrl-click** toggles a row. **Shift-click** selects the
  visible range from the last clicked or toggled row.
  Click empty space below the rows to clear the selection. With the list focused,
  **Cmd/Ctrl+A** selects all visible entries and **Esc** clears the selection.
  **Copy path** (**Cmd/Ctrl+C**) copies one absolute path per line in list
  order, or the current directory when nothing is selected. Refreshing,
  changing directories or changing hidden-file visibility clears the selection.
- In a short split, click the current path to jump to another directory and
  use **Actions** for selection, transfers and file commands. Dismiss a
  full-pane deletion receipt to return to the list. If a row or tile no
  longer fits, drag the divider to enlarge the pane. The selection stays
  in place, but list shortcuts and menu actions pause until the files return.
- Right-click a file or folder in **Details**, **Columns** or **Icons**.
  Right-clicking a selected item keeps the group. Right-clicking an
  unselected item selects just that one. Right-click empty space to keep the selection or,
  with nothing selected, to **Copy current path**. Use **↑/↓**, **Home/End**
  and **Enter** in the menu. **Esc** or a click outside closes it without
  clearing the selection. An earlier column is reloaded before its menu opens.
- Use **Upload folder** to create a new SFTP tree. **Sync here** adds
  missing files and empty directories to the current directory. Select one
  remote folder to **Sync into folder** instead. Both keep all existing
  files, even when their contents differ. Neither removes remote-only files.
- To update changed files, choose **Review updates…** with the same destination
  selection. Check **To** and **From**, then choose **Compare files**. This
  only reads. Review each path before choosing **Replace files**, **Replace &
  add** or **Add only**. Identical files and type conflicts are left alone.
  Cancel to write nothing. After confirmation, the receipt counts verified
  writes, including new folders. Stopping keeps those items in place.
  **Not written** means the app stopped before publishing that path.
  **Write unconfirmed** means it may already have changed. **Not started**
  counts later writes only, not identical files or conflicts.
- Reviews compare binary content to EOF and expire after five minutes.
  Compare at most 512 entries, 64 MiB combined local and remote data and
  64 KiB of remote path names per batch. Use direct SFTP v3. Replacement
  requires OpenSSH POSIX rename and verifiable owner, group and permissions.
  The client verifies a staged sibling and rechecks both sides before
  renaming. Hard links, ACLs and extended attributes may change. Avoid
  concurrent edits: SFTP has no atomic compare-and-swap.
- If a reply is lost, check the destination and any reported
  `.vibeshell-*.part` file on the original session. The app does not retry
  automatically. Compare again before deciding whether to resume.
- **Settings → File Transfer** lists the exclusions
  for folder uploads and both sync modes. Keep the defaults you need (including `node_modules/`,
  `.git/` and `target/`) and add patterns such as `*.log`, one per line.
  Click **Save** or leave the field. **Back** and **Esc** also
  save the list. If saving fails, correct the draft or choose **Discard rule
  edits** to reload the saved rules. Editing the list replaces it; clearing
  it removes the listed exclusions. **Reset settings** restores
  the 17 defaults and turns **Respect .gitignore** back on.
- Only `.gitignore` files in the chosen folder and its subfolders apply.
  A nested `!keep.log` can override a parent `*.log` rule, but not an
  explicit exclusion. Turning **Respect .gitignore** off still applies the
  list and any additional `VIBESHELL_SFTP_EXCLUDES` patterns. Other hidden
  files are included. Single-file uploads and downloads bypass these rules.
  The native desktop checks the tree before writing: up to 10,000 entries,
  32 levels and 4 MiB of active `.gitignore` files in total. Links and
  unreadable rules stop the transfer.
- In SFTP, **Compress .tar.gz** and **Compress .zip** review all selected
  files and folders. Enter the name without the extension; use a new name.
  **Extract here** reviews only archives, in listing order. Extract only
  trusted packages: their contents can overwrite files in the current folder.
  The connected host needs a POSIX shell and the appropriate tool (tar, zip,
  unzip, gunzip, bunzip2, xz, 7z or unrar). Local sessions have no archive
  commands.
- Check the path and status for each package. A nonzero tool exit or a
  changed source does not block the next valid package. A lost reply stops
  the batch: **Unconfirmed** may already have written files; **Not processed**
  was not attempted. Refresh and inspect the folder before retrying.
- A mixed **Download files** selection skips folders; use **Download folder**
  on one remote folder instead. **Rename** reviews one item at a time.
- For **Delete**, select files or folders, then use the action bar or
  right-click a selected item. Check the session, full paths, types and counts;
  scroll for the rest. If the pane is too small, drag the divider or enlarge
  the window until the warning and **Confirm delete** appear. Click again after
  resizing. Deletion is permanent and includes hidden folder contents.
  Removing a link leaves its target and unselected hard links intact.
  **Cancel** or **Esc** leaves the selection intact. The review allows
  256 selections, 4,096 entries in total and 32 levels including the selection.
  Unsupported entries stop the review.
- If the selection changes, review it again. Avoid concurrent changes: SFTP
  cannot atomically compare and delete an entry. An ordinary failure stops
  that folder but the next selected item can still run. Read the results
  before retrying: a folder may be partly deleted. If a reply is lost, check
  **Refresh** before trying again. Use **Dismiss** to return to the list.
- Drag a file, session or plugin tab to a pane edge to split, or onto another
  tab to reorder. **Open in a separate window** moves the current page.
  Closing that window returns it to the main workspace, including unsaved
  edits. A moved SFTP editor still saves through its original SSH session;
  return it before closing that session or checking an uncertain save.
- Detached windows are restored only after you choose **Restore**. Their
  latest usable position, size, active page and split layout are saved in the
  encrypted workspace record when file or plugin references are present. A missing
  display or off-screen rectangle is clamped to the current usable display;
  if a child window cannot be opened, its page remains in the main window.
  Closing the main window leaves clean detached windows open and preserves
  their layout for the next start. A save failure keeps the close action
  cancellable and never discards the previous good layout.
- **Settings → File Transfer → File settings → Restore local files** is off by default. When enabled,
  local paths and layout are encrypted in the active device profile. Choose
  **Restore** on next launch to read the current files from disk. Missing or
  redirected paths are skipped. Keep an encrypted draft for unsaved text.
- **Settings → File Transfer → File settings → Restore SFTP tabs** is a separate opt-in. Encrypted
  bookmarks keep the split and the originating SSH tab, never a credential
  or a file buffer. On restart, choose **Restore**, finish the host check
  if prompted, then **Read from server** on the file tab. A changed route,
  one-time login, container or attachment cannot authorize a read. Another
  connection to the same server does not take over that tab.
- From a connected terminal, choose **Plugins**, select an enabled compatible
  plugin and choose **Open in tab**. Drag it beside the terminal or into
  another window. Each plugin tab stays bound to its original connection.
  Switching away, moving between windows or closing the tab stops monitoring.
  **Close plugin** or **Cmd/Ctrl+W** closes just that tab, even in a separate
  window. Closing the window itself returns its tabs to the main window.
- **Restore** puts plugin tabs back in their splits without running them.
  If prompted, use **Show terminal** to finish the original connection. Then
  select **Choose an action** → an action → **Review action**. Only **Run once**
  or **Start monitoring** starts work. If the plugin or original connection
  is unavailable, close that tab and open the plugin from a connected terminal.
  The encrypted layout keeps the plugin ID and installation revision, the
  originating tab reference and layout. Commands, inputs, outputs, monitoring
  state and approvals are never restored.
- Editable text is UTF-8 without NULs, up to 4 MiB. Larger text opens as a
  read-only prefix. Up to 128 documents share a 96 MiB retained-data budget.
  Saving checks for external changes before replacement but cannot guarantee
  exclusive access. Markdown supports source, preview and split views.
- On macOS, open an **MP4** with **Cmd+O**, or select it in **Files** on a
  saved SSH session and choose **Open in tab**. The video stays paused until
  you choose **Play**. Click the timeline to seek, use **Space** to play or
  pause, or use **← / →** to skip five seconds. **Mute** affects this player
  only. Switching tabs stops playback; close and reopen to read a new copy.
  The tab requires H.264 video with optional AAC audio, at most 64 MiB per
  file and four open videos. Remote videos require the original live SSH
  connection. [Media limits and QA](../docs/gpui-qa/pdf-media-parity.md).

On Linux, the separate opt-in offscreen check is
`cargo test --locked --manifest-path gpui-desktop/Cargo.toml -p vibeshell-gpui --features ui-tests --bin vibeshell-gpui visual_tests::capture_documents -- --exact --ignored --nocapture`.
It opens synthetic documents at 800×600 and 1200×800. This does not exercise
the native OS picker.

## Review plugin actions and watch performance

Open **Plugins** from a connected terminal. Search by name or ID and check
the permission list before **Install → Grant and enable**. Choose an action,
fill in the fields, then choose **Review action**. Check the host and command.
**Cancel** returns to the form. **Run once** sends just that request. Commands
are recorded in activity history; never enter credentials in action fields.
The native runner does not offer sudo retries or a password prompt.

- **Server Performance**: choose **Preferences**, set the monitor interval and
  save. Open **Read server performance → Review action → Start monitoring**.
  The first network sample shows totals; the next shows rates. Use **Dock
  below terminal** and drag the upper edge or press ↑/↓ on the resize handle.
  Collapsing the dock or leaving the session stops monitoring. Expanding
  doesn't restart it.
- **Database Inspector → Database profiles** opens device-local PostgreSQL
  and MySQL profiles without installing the plugin or granting command access.
  **Test connection** checks a draft. Saving only updates the local profile.
  The separate command-based plugin actions still use the terminal's client,
  never the saved database password.
- **Raw mode** shows the captured output behind a dashboard. **Copy output**
  can retrieve rows omitted from the preview, but not bytes lost to truncation.

### Browse a database or review a statement

Choose **Console** on a saved profile. Check the endpoint before using
**Test connection** or **Databases**. Each request uses a fresh connection
through this profile's network settings, independent of the terminal. Neither
database client uses TLS here; use only a trusted route.

Open a database in the tree, select a table, then choose **Data** or
**Structure**. Data shows 100 rows per page. Without an explicit order, rows
can move between pages. The list icon toggles the tree in a narrow panel.

Enter one statement in **SQL**. **Review SQL** or ⌘/Ctrl + Enter shows the
target and exact text without executing it. Choose **Edit SQL** to go back,
or **Run SQL once** to send it. Statements may modify data. The 500-row
display limit does not restrict writes. Only a final semicolon is allowed;
the input limit is 16 KiB. Result text is limited to 2 MiB and 256 columns.
**Stop waiting** and the 15-second timeout do not guarantee a rollback:
check the server before resubmitting. Leaving the panel or deactivating
the window discards the review and unsaved database drafts.

## Use tunnels, snippets and terminal recordings

- **SSH Tunnels → Add tunnel** saves a rule for the current server. Choose
  **Local** to reach a remote service, **Remote** to expose a local service
  to the SSH server, or **SOCKS5** for dynamic forwarding. Listen only on
  loopback. Port 0 requests a free port; check the assigned port after
  **Start → Start tunnel**. A server may widen a reverse bind. The SOCKS
  listener has no authentication. Check the direction before starting.
  **Refresh** updates traffic counts. Hiding the panel or detaching the
  session keeps forwarding; **Stop** or ending the SSH session closes it.
  Reopening a saved configuration never starts a listener.
- **Snippets → Add snippet** stores plain text. On a connected tab, choose
  **Review → Insert text** at an empty shell prompt. This sends a single
  printable line without Enter. A running interactive program can still
  react to individual keystrokes.
- Right-click a connected SSH or local terminal tab and choose **Start Recording**.
  Review the warning and confirm to save output on this device. The log is
  unencrypted and may include secrets and echoed input. Closing the panel does
  not stop recording. Right-click the tab and choose **Stop Recording** before
  closing it. In a separate window right-click the title bar and choose **Recordings**.
  **Settings → Session Recording** lists recordings in the current GPUI
  profile. Select the trash icon next to a completed log, check its name
  and choose **Delete log** or **Cancel**. Incomplete logs cannot be removed
  from Settings.
  Open **Recordings** without an active terminal for global history. **Review**
  shows the final 100 × 36 screen from the first 256 KiB, not timed playback.
  **Delete** removes the completed log and its history entry after confirmation.
  For an interrupted native capture, choose **Refresh → Discard log** once
  the writer has released the file. Active captures and older incomplete
  files without a verifiable writer lock cannot be discarded here.

## Move workspace records between devices

Open **Settings → Cloud Sync → Manage sync** for servers, groups, command snippets and plugin
installations. Saved credentials, host trust, activity, recordings and live
sessions stay on the original device.

- **Encrypted cloud sync:** create a vault with GitHub Gist or an HTTPS WebDAV
  file URL. Use **Copy pairing code** before leaving the page. The code includes
  the vault key and provider credentials. Keep it private, enter it on the
  second device with **Join vault**, then clear the clipboard. Use **Sync now**
  on each device. **Lock** requires the code to rejoin. Choosing **Done**,
  jumping to another section or leaving Settings clears the form and the
  copy action but does not lock the vault.
- **Portable workspace file:** export writes **unencrypted JSON**. Treat
  hostnames, snippets and login commands as sensitive. Import merges a trusted
  version 1 file (up to 16 MiB) and rejects deletion records. The receipt counts
  applied and ignored records; conflicts can occur in either group.

## Check for GPUI updates

Use **Settings → About → Check for updates** to look for a signed native
release. **Latest release** opens the GitHub release page in your browser.
Expand **GPL-3.0-only** to read the notices and license offline.
**Download and verify** checks the exact signed archive;
**Show in folder** rechecks the cached file. Installation and rollback are
manual. See the [native release format](../docs/gpui-qa/updater.md).
