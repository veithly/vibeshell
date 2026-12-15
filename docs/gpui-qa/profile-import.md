# Moving selected VibeShell servers to the GPUI preview

This is a reviewed, one-way copy of connection metadata, **not** an in-place
upgrade or a credentials transfer. The desktop application and GPUI retain
separate profiles. Do not set `VIBESHELL_GPUI_DATA_DIR` to the old profile.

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
   in GPUI by name, host, username and port. Unsupported chains are skipped,
   not converted to direct connections.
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
Sources with WAL/SHM/journal sidecars, malformed schemas or excess row counts
are refused. A skipped count flags malformed or unsupported entries. Never
use a database sent by an untrusted party.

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
