# Side-by-side rollback rehearsal

**Do not use an existing profile.** This is a fallback to the original app,
not a migration of the whole profile or a rollback of external effects. Keep
Tauri installed and keep each app's data where it was created. See the
[rollback inventory](profile-import.md#rollback-inventory-not-imported) for
Tauri's database, historic device-key and recordings directory, and WebView
state. None of these is safe to swap with the preview.

## 1. Automated storage and picker gates

From an exact clean revision with locked dependencies:

```sh
cargo test --locked --manifest-path gpui-desktop/Cargo.toml -p vibeshell-native-core --lib profile_import::rollback_acceptance::
cargo test --locked --manifest-path gpui-desktop/Cargo.toml -p vibeshell-native-core --lib profile_import::
cargo test --locked --manifest-path gpui-desktop/Cargo.toml -p vibeshell-gpui --features ui-tests picker_review_back_save_and_return_without_launching
cargo test --locked --manifest-path gpui-desktop/Cargo.toml -p vibeshell-gpui --features ui-tests settings_ui_reviews_then_applies_and_undoes_only_supported_fields
```

Expect one passing rollback rehearsal, with no network, installed app, or
external process. It opens a synthetic current-schema legacy DB and trust
store through the storage entry points used by Tauri. It injects an explicit
temporary historic key directory, rather than using the current OS user or
Rust's in-memory test device key. It tests file-backed encryption on reopen
in the same process; this does **not** prove an old binary or OS account can
restore the correct key across an app restart.

The test inventories closed fixture files by SHA-256, relative name, length,
modified time, and portable read-only mode (full POSIX file mode on Unix).
It verifies the immutable source survives GPUI use without files, journals
or settings being replaced. It reopens Tauri and checks its original profile
ID, endpoint, group, trust and exact password, as well as representative
snippet, recording, plugin and policy rows. It separately reopens GPUI and
checks that its new profile ID, independently entered password, independent
trust and GPUI-only snippet survived. No external files or effects are rolled
back. The picker tests separately drive the real views with synthetic input,
including cancel/close and preference apply/undo.

## 2. Native sign-off (not covered by the automated gate)

1. Use a disposable non-admin account or offline VM snapshot, synthetic
   hosts, passwords, keys, WebView layout and recordings. No imported Gateway
   tokens or approvals, normal user data, real hosts, cloud sync, SSH agent
   or remote services. Capture the A and B source commits, binary hashes, OS,
   runtime/toolchain and fixture version. Build A from the actual Tauri
   baseline and B from the candidate SHA, as in [desktop A/B](desktop-ab.md).
   A regular Tauri startup can start an IPC listener and Agent Gateway.
   An alternate bundle ID or skipping skill install does not turn off all
   services. Do not run A for this rehearsal on an everyday account or
   alongside a real daemon. Isolate the whole OS account/VM, not only a
   folder override. If that isolation is unavailable, record **Blocked**.
2. In A, create a fictional direct host and a dependent jump host, a
   legacy trusted key using only the controlled loopback peer, selected UI
   preferences, one inert snippet and a small fixture recording. Exercise
   actual password/key decryption without showing secrets in artifacts.
   Disable automation and cloud features. Save the old editor buffer, layout
   and key/data pairs together. Close A and its fixture writers. Record a
   private inventory across all legacy locations. Never discard a live WAL,
   SHM or rollback journal to make an import work.
3. Open B with a new profile. Zero initial copied hosts, trust or sessions.
   Open the OS picker, cancel and test Escape after selection. Neither path
   saves. Review and save the jump host before its dependent (dependent
   first must fail), entering fresh credentials explicitly. Review supported
   UI preferences and apply once. Reopen B and check persistence. Audit the
   loopback peer: no connection, key pin, authentication, or command occurred
   due to import. If testing actual SSH, verify the displayed fingerprint
   separately and connect only by deliberate action.
4. Close B and compare the closed legacy inventory **before relaunching A**,
   ignoring access times. Compare Windows ACLs separately; file read-only
   flags are not ACLs. Relaunch A using only its own old profile. Check saved
   IDs, route, credential usability, known-key and changed-key outcomes,
   layouts, the recording list and the matching raw-log file hashes, and
   plugin/policy state. Tauri stored raw output, not timed playback.
   GPUI's read-only final-screen preview covers only supported recordings
   in its own profile and does not reconstruct original timing or import
   historical logs. Do not copy B's database or keys back. Then relaunch B
   separately to verify that its own prior edits and settings were not
   removed by the rollback. A can legitimately touch its own database after
   reopening, so compare logical state then, not a permanent hash freeze.
5. Record which cases actually ran and what remained untouched. Do not mark
   install, upgrade, file associations, signed update, OS key storage,
   production IPC/MCP ownership or system-level rollback as covered by this
   rehearsal. Keep the [replacement gate](cutover.md) closed for those.

| While back on Tauri | What remains in GPUI |
| --- | --- |
| Original closed DB, trust, device keys, WebView and indexed recordings remain the source of truth. | Saved imports and later edits, newly entered encrypted credentials and separately reviewed trust remain in the separate profile. |
| Tauri takes only its own settings/layout (including where the WebView fallback is used). | GPUI's applied preferences and one saved undo, workspace, any opted-in encrypted drafts and GPUI-only recordings remain there. No automatic reverse sync. |
| Returning to an old binary does not undo writes made by a different binary. | Remote SFTP writes, uploaded files, forwarded connections, plugin operations and external state need their own review; do not assume toggling apps reverses them. Live PTYs do not transfer. |
