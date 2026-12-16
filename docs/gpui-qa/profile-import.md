# Moving selected VibeShell servers to the GPUI preview

This is a reviewed, one-way copy of connection metadata, **not** an in-place
upgrade or a credentials transfer. The desktop application and GPUI retain
separate profiles. Do not set `VIBESHELL_GPUI_DATA_DIR` to a Tauri profile
or a copy of one. The preview refuses the known legacy roots and linked
database/key/trust files, but an ordinary copied database is not a preview
profile marker. Use a fresh GPUI directory and select a closed source with
the import picker; do not link one app's files into the other.

1. Close the Tauri desktop and any writer using its database. Use your own
   closed `vibeshell.db` or a consistent offline snapshot. Do not move or
   remove journal files to make an active database pass the check.
2. In GPUI open **SSH → Add Server → Import from Tauri…**. Selecting a valid
   source replaces the unsaved Add Server draft. The file picker does not run
   at startup. Typical desktop profile locations:
   - macOS: `~/Library/Application Support/com.vibeshell.desktop/vibeshell.db`
   - Windows: `%APPDATA%\com.vibeshell.desktop\vibeshell.db`
   - Linux: `$XDG_DATA_HOME/com.vibeshell.desktop/vibeshell.db`
     (normally `~/.local/share/com.vibeshell.desktop/vibeshell.db`).
3. Choose **Review**. Check the host, login, port, group name, tags and, if
   present, jump or Teleport proxy. Save direct jump hosts first using their
   original names. A dependent server requires a matching direct SSH profile
   in GPUI by name, host, username and port, with no automatic login
   commands, agent forwarding or nested jump. The destination is checked
   again within the save transaction. Unsupported chains are skipped, not
   converted to direct connections.
4. Enter a fresh password or explicitly select a private key and, if needed,
   its passphrase. Teleport uses the existing `tsh` login on a later explicit
   connection. **Save imported server** commits only this entry, using the
   normal encrypted credential store and a new ID. A name collision fails;
   use **Save as** to change the destination name. **Back to list** discards
   the current credentials. **Done** returns to the refreshed SSH launcher.
   Closing the dialog never rolls back entries you already saved.
5. Connect separately and verify the host key via a trusted channel. Profile
   import does not open a session, migrate trust or enable automatic actions.
   Recreate any needed post-login commands and agent forwarding separately.

The reader queries only allowlisted fields from ordinary `servers` and
`groups` tables using an immutable, read-only SQLite URI. No source key,
credential tables, private-key paths, post-login commands, fingerprints,
settings, tunnels, history, recordings, plugins or workspace are imported.
Only a group's name is retained, not its parent or color. The picker accepts
the current desktop schema, up to 512 MiB, 1,000 groups and 1,000 servers.
Sources with WAL/SHM/journal sidecars, links to another database, malformed
schemas or excess row counts are refused. Use a closed local copy at a short
path. Windows UNC and device paths are unsupported; a drive letter alone
does not guarantee local storage. A skipped count flags malformed or unsupported entries. Never
use a database sent by an untrusted party.

## Export and reimport one saved profile

In the SSH launcher, open **Edit server → Export saved profile…**. Review
the saved name, endpoint, login type and (if applicable) Teleport proxy.
Choose a new local JSON file. The export uses the persisted profile, not
unsaved editor fields, and refuses if that profile changes before writing.
Existing files and symlinks are never overwritten. Keep the file private:
it contains the displayed host and username even though it has no secrets.

Reimport this file with **Add server → Import profile JSON…** and re-enter
credentials, as below. The output uses the same restricted profile-preview
shape as the legacy CLI reader and has no database IDs, group details, tags,
saved credentials, private-key paths, known hosts, login commands or agent
forwarding. Jump-based SSH profiles are refused rather than silently
exported as a direct connection. This is not the legacy portable-sync
workspace bundle or a cloud sync operation.

## Import a legacy CLI preview instead

Use **Add server → Import profile JSON…** with a local UTF-8 JSON file from
the legacy CLI's **dry run**, not the normal import report or the output of
`servers list`. For example, the source format is produced by
`vibeshell import openssh --path /path/to/trusted-config --dry-run --json`.
Treat such previews as private: the old CLI output can include local paths,
names and post-login commands. GPUI only reads the file you select. It does
not invoke the CLI, follow references, look up keys, contact Teleport, or
read a database to discover servers.

- Review each endpoint, then enter a fresh password or explicitly choose a
  private key. Teleport retains a validated proxy and uses your separate
  `tsh` login only on a later connection. Nothing connects on save.
- This reader accepts current OpenSSH, PuTTY, Tabby and Teleport preview
  records with a name, host, port, username and authentication type. It
  generates a source tag and new local ID. It does not copy source aliases,
  commands, agent forwarding, key paths, group tags, trust or credentials.
- **Verify the route.** Third-party exports can lose proxy settings. The
  legacy OpenSSH parser keeps only part of a jump chain. Every record with
  a non-null jump is therefore skipped, never imported as direct. If a
  route matters, configure it explicitly or use the closed desktop database
  path above to review a supported jump.
- Files over 2 MiB, symlinks, more than 1,000 entries, unknown fields,
  missing route fields, duplicate names and warnings are rejected. Supported
  records are shown separately from a count of skipped endpoints. No
  warnings, secrets or raw file contents appear in error messages.

## Isolated checks

```sh
cargo test --locked --manifest-path gpui-desktop/Cargo.toml -p vibeshell-native-core profile_import::
cargo test --locked --manifest-path gpui-desktop/Cargo.toml -p vibeshell-gpui --features ui-tests panels::profile::
```

The tests use temporary source and destination directories, synthetic
credentials and no connections. The GPUI test platform supplies the file
picker response and mouse/text events; this is **not** validation of an
operating-system picker, keychain or native display. For native testing use
a disposable source populated with fictional servers and a separate empty
preview profile. Check cancel, back, duplicate names, a dependent entry before
and after its jump host, restart persistence and an unchanged source digest.

## Rollback inventory (not imported)

Keep Tauri and its data until all three storage locations have been accounted
for. These are code-derived defaults, not a scan of an installed profile.

- The current **desktop root** above contains `vibeshell.db` and
  `ssh_fingerprints.json`. The desktop startup copy from the older project
  root only fills missing files; selecting an old copy can show stale hosts.
  GPUI uses its own `com.vibeshell.gpui` directory by default.
- A separate **project root** may still contain the old database and
  fingerprints. The released app also uses this root for the device key
  pairs `ssh_credentials.{key,salt}` and `dbconn.{key,salt}`, plus
  `recordings/<session-id>/*.log`. The recordings index and stored paths
  are in SQLite. Do not upload key files or assume copying the database
  alone transfers credentials or playable recordings. The normal roots
  from `ProjectDirs::from("com", "vibeshell", "VibeShell").data_dir()` are:
  - macOS: `~/Library/Application Support/com.vibeshell.VibeShell`
  - Windows: `%APPDATA%\vibeshell\VibeShell\data`
  - Linux: `$XDG_DATA_HOME/vibeshell` (normally `~/.local/share/vibeshell`).
- The original **webview's localStorage** contains
  `vibeshell.workspace-layout.v2`, `vibeshell.detached-layout.v2`,
  `vibeshell.editor-buffer.v1.*` and the `vibeshell_settings` fallback.
  Save edits before closing the desktop. The native `gpui-workspace-v1.json`
  is separate; server IDs change, and importing profiles will not recreate
  panes, file/plugin tabs, detached geometry, drafts or active sessions.

A profile JSON export is not a restorable application backup. For a
rollback, keep the old Tauri app and its original directories intact.
If making an offline backup, stop writers first and preserve the matching
database, trust file, device keys, recordings, and webview data together
in private storage. Rehearse any restore into a separate disposable profile;
never replace the original Tauri store with GPUI's database or key files.

For source verification see `src-tauri/src/{platform/app_data,storage/crypto,logging/session_logger}.rs`
and `src/lib/{workspacePersistence,detach,fileEditBuffer}.ts`.

## Groups-only import

In the GPUI **SSH launcher → Groups**, choose **Import Tauri groups…**
and explicitly select an ordinary local closed copy of the old database.
Review each name, immediate parent and color, then apply or cancel without
writing. Import covers at most 128 groups in one transaction, assigning new
local IDs and preserving hierarchy. A duplicate or conflicting name, invalid
row, missing parent or cycle prevents the entire batch; nothing is merged into
an existing group. It does not import or move SSH profiles or credentials,
start a connection, or enable or run cloud sync. The saved entries are
normal local groups. Import server profiles separately.

Use disposable source/destination profiles. Check no writes before Apply,
source bytes unchanged, a late duplicate leaves the destination unchanged,
and a failure during the second local commit step rolls back the earlier
group and its local sync entry. See also the programmatic source restrictions
and Windows VFS limitations above.
