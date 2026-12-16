# Checking a remote document after an unconfirmed save

This applies to the standalone SFTP document tab, not all file transfers.
The save may have reached the server even if the app lost its reply. The
tab keeps the pre-save baseline, the submitted bytes and the current editor
buffer separate. Do not use Discard as a way to find out what happened;
it can discard local work without undoing a server-side change.

1. Keep the original SSH session open. In the document tab, explicitly
   choose **Check remote file**. This is a bounded read of the exact original
   SFTP path over the same connected and verified SSH route. The check does
   not log in, reconnect, bind to a similar profile, send a command, rename
   or write. If it cannot use that original connection, it stops.
2. Interpret the result as **what the server returned at check time**:

   | Result | Effect on the editor |
   | --- | --- |
   | Remote bytes equal the submitted bytes | Those bytes become the confirmed baseline for the same document. Mark clean only if the current buffer still equals them; newer edits stay dirty. |
   | Remote bytes equal the pre-save baseline | The check observed the earlier contents, not proof the write never ran or cannot arrive late. Keep edits. A later write requires a fresh review and comparison. |
   | Remote bytes differ from both, the file cannot be safely read, or the route is unavailable | The outcome remains unresolved. Preserve the buffer and both comparison points; do not accept the differing remote contents or write over them automatically. |

   A stale response after switching away, loss of the verified live session,
   or a route/path change must not change a different or newly focused tab.
   Checking the file is not permission to resume an older save review.
3. If blocked, keep or copy the unsaved text before closing. Inspect the
   destination separately through an independently verified connection if
   needed. That inspection must not retroactively mark the old tab saved.
   Neither check nor closing the tab removes any leftover staging file.

## Fixture verification

Use only the disposable SSH peer in the existing GPUI integration fixtures.
Do not point these commands at user-managed hosts or connect a client to
an unrelated daemon. From the exact candidate checkout:

```sh
cargo test --locked --manifest-path gpui-desktop/Cargo.toml -p vibeshell-gpui --features ui-tests documents::tests::
```

Confirm the filtered suite actually selected the intended tests. Keep these
distinctions in the report:

- Publication followed by a lost SFTP acknowledgement: the transport
  fixture must apply the rename, close the relevant subsystem channel,
  and leave the original authenticated SSH connection alive. Before
  explicitly checking, the UI reports uncertainty and attempts no new
  write. After the check, confirm exact observed bytes, one rename, one
  authentication, and no extra writes or automatic retry.
- Repeat while changing the editor before the result returns. The later
  buffer remains byte-identical and dirty against the newly confirmed
  baseline. Changing the local buffer back to its old contents alone is
  not a resolution of uncertainty.
- Old base, a third byte sequence, a closed/replaced session, and a tab
  switched away and back during a read are distinct cases. Verify no stale
  result can clear an outstanding attempt, overwrite the editor, or
  approve a path/route not in the original review. Record which use
  a real loopback peer and which are state-machine or GPUI event fixtures.
- Exactly one effective reviewed change or a no-op, never extra writes.
  User consent to write is separate from the read-only check.

SFTP comparisons are not compare-and-swap. Even a successful read cannot
prove that the earlier save caused those bytes to appear, or guarantee that
a late packet or a separate writer will not change them afterward. This
does not assert directory fsync/crash durability, hard-link semantics,
ACL/xattr preservation, or recovery across SSH reconnects.
