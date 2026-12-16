# Preview recordings from a closed legacy export

## Browse a private export

1. Stop Tauri and any recorder, and make an ordinary private **local copy**
   of the closed `recordings` folder. Do not use a live profile, a sync or
   network folder, or a folder being modified. Keep its name `recordings`.
2. In the GPUI workspace without a selected terminal, choose **Recordings →
   Browse exported recordings → Choose recordings copy**. Select that folder
   itself. The desktop lists file metadata, newest UTC filename first.
   Session panels intentionally offer only ordinary capture/history.
3. Choose **Review copy** to compute the whole-file SHA-256 and see the final
   100 × 36 screen of the first 256 KiB. The screen is inert; this is not
   timed playback. **Back to export** discards the preview. **Close export**,
   dismissal and hiding the window discard the folder selection and preview.
   If the copy changes or review fails, make a fresh selection.

No SSH connection, legacy database, legacy key or migration is needed
to read the copy. The browser neither imports a row nor writes, renames
or deletes a log. Do not use it as a backup or proof of authenticity.

The browser counts all entries (up to 64 at the root and 256 total inside
canonical session directories), refusing an over-budget selection rather than
silently truncating it. Files over 2 MiB are listed without Review. No
recursive descent, live profile directories, symlinks, junctions, hard-linked
files, or network/device paths. On macOS use a local mount with ordinary
non-aliased components; on Linux use a supported local filesystem (ext,
XFS, Btrfs, tmpfs, overlay or ZFS); on Windows use an ordinary fixed-drive
path. These checks are not a guarantee against hostile concurrent directory
or mount changes. Use only a trusted closed copy.

## What a legacy export contains

The Tauri reference `0e013b27ed0da8108734660279c6385fcb804996`
writes raw terminal-output bytes directly under
`recordings/<session UUID>/<YYYY-MM-DD_HH-MM-SS>.log`. The filename time is
UTC, represented as whole seconds. The SQLite row separately records a recording
UUID, session UUID, server ID, start/end wall time, stored file path, and
sync status. Its path is a historical hint, not authority to open a file.
An ordinary export of the **closed recordings directory** therefore supports
a local list sorted by start time, byte size, full-file SHA-256 on explicit
Review, and a bounded inert terminal preview. It cannot establish an end
time, original host, recording UUID, completion status, or frame timing.
In Tauri, two attempts in one second could name the same file. Never claim
that distinct index rows imply distinct bytes or that missing bytes can
be recovered.

A future optional database association would need its own explicit consent
and tests: select a separate closed local SQLite copy, project only the
recording metadata and **never SELECT the stored file path column**. Match
exact normalized session UUID plus strictly reconstructed UTC basename
under the already selected directory; reject duplicate keys, incomplete
rows and inconsistencies rather than inferring a match. Do not fall back to
live DB, discover another root, resolve legacy paths, or claim old trust,
settings or credentials came along. Keep this out of v1.

## Implementation and acceptance boundary

- Teach the user to stop Tauri and any recording daemon, then make a private,
  ordinary copy on local storage and select the copied `recordings`
  directory itself. No archive extraction, network/URL input, UNC/device
  paths, auto-detection, default-path scan, or writes. Refuse the installed
  Tauri/historic and GPUI-owned roots and their descendants or ancestors.
  Choosing a folder confirms scope, not that it has no other writers.
  Do not accept untrusted or concurrently edited exports. A drive letter
  alone is not evidence that it is local; use a proven disposable local
  volume in acceptance, not a mapped share or network mount.
- Walk **exactly two levels**, with independent entry-count budgets
  (≤64 root entries and ≤256 second-level entries across the scan).
  Count unrelated/skipped names too; stop at budget with an explicit limit
  warning instead of reading the rest. Refuse an oversize selection and let
  users pick a smaller copy, rather than show a platform-dependent subset.
  Ignore all other entries. A session directory must
  round-trip as the original canonical lowercase hyphenated UUID; the file
  must round-trip as the exact ASCII filename shape and a valid UTC
  calendar value. Join only these vetted single components. Never parse
  a log for paths, interpret escapes as files, dereference a link, or accept
  a deeper layout, extension alias, current GPUI UUID suffix, or a path
  supplied by a database.
- No symlinks, reparse points, junctions, multiple hard links, special files
  or objects outside the selected export root. Check metadata without
  following links before opening. Implement a same-file, non-following
  read of the selected relative path: verify the actual checked handle is
  regular and singly linked, pin its identity and the original contained
  directory identities, and reject changed path/directory/handle state
  before returning anything. On Unix check device/inode/link count; on
  Windows check reparse attributes, volume/file ID and link count from the
  actual handle, not a reopened string. Refuse on any unsupported safe-open
  primitive; do not approximate an atomic no-follow open with
  `canonicalize()` followed by an unchecked open. Primary scope is a
  closed, isolated copy; do not claim protection against arbitrary
  concurrent directory replacement without descriptor-relative support.
  Leave `gpui-desktop/native-core/src/recordings.rs::checked_path` strict.
- Scan metadata only. On explicit **Review**, pin the selected generation
  (root, typed relative name, scanned identity/size/mtime); revalidate it
  via the checked handle. Read at most 2 MiB + a one-byte overflow sentinel,
  hash the **whole accepted file** with existing SHA-256, and give the inert
  viewer only the first 256 KiB. Files above that first-slice ceiling
  should be visibly unsupported, never given a misleading prefix hash.
  On change, short read inconsistent with metadata, or expiry, return no
  output and ask to reselect/rescan. A digest confirms those read bytes,
  not authenticity, server ownership, completion, or the absence of
  later changes. Show logical UTC start, size, digest and explicit
  **Legacy copy · read-only · original timing unavailable**.
- The scanner lives in
  `gpui-desktop/native-core/src/recordings/legacy.rs` for the typed relative
  folder + Scan/Review receipt. The UI in
  `gpui-desktop/src/panels/recordings/legacy.rs` reuses the existing inert
  vt100 viewer and `view_generation` guards, with no changes to capture,
  modern Review/Delete, database, trust, replay or profiles. Work off the
  GPUI thread. Cancel, hide, change page/owner, switch away and back,
  close/back, or select another folder must discard stale work and avoid
  persisting source paths or output. Use no URI links, clipboard writes,
  terminal responses, shell or OS viewer. Do not print paths/log text or
  upload them in the test evidence.

## Fixtures and pass criteria

From `gpui-desktop/`, run the Rust scanner and GPUI test-platform checks:

```sh
cargo test --locked -p vibeshell-native-core --lib recordings::
cargo test --locked -p vibeshell-gpui --features ui-tests --bin vibeshell-gpui panels::recordings::
```

These tests do not exercise a physical OS picker. The synthetic Python
acceptance below separately models legacy database ambiguity; the production
browser intentionally **does not project or associate any database rows**.

Create all fixtures inside disposable local temp directories; do not call
an installed legacy app or seed with user logs. With existing rustfmt,
temporary-folder helpers, SHA-256 and vt100:

1. A fixture in the exact old file shape must list deterministically after
   explicit selection, with no content read until Review. Read known binary
   ANSI/UTF-8 output with a predetermined full hash. Compare complete
   inventories/digests and ACL/mode or unchanged metadata before and after;
   no new recording row, copy, key, sidecar, or other destination file.
2. Reject malformed dates (including normalized but not exact names),
   oversized files, count overflow, outside paths, extra directory depth,
   dashed/case aliases, directory links, file links, NTFS reparse points and
   hard links even within the same export. Include an unrelated private
   sentinel outside the boundary that never appears in the result, and a
   small ordinary sibling positive control. Use controllable fixture hooks
   to replace a file between scan and Review and to cancel while it reads.
   Never approve stale receipts. Skip no Windows link case silently: mark
   Blocked until a disposable NTFS run is possible.
3. GPUI synthetic picker: cancel, review known entry, expose cap and hash,
   then hide/reopen or select another root while a late response is in
   flight. No stale log contents in the fresh panel. ANSI, partial UTF-8,
   OSC 52/report bytes, bidi controls and hostile names do not produce
   clipboard actions, terminal writes, dialogs or server calls. The modern
   history remains independently usable alongside the external read-only
   preview. No native picker, Windows filesystem or live-app equivalence
   claim until those actual gates run separately.

### Executable synthetic acceptance

Run `python3 docs/gpui-qa/test_legacy_recording_fixture.py -v` (Python 3.11+,
standard library only). It reconstructs the exact legacy recordings table
and the legacy truncate-on-create sequence in a private temp directory.
It distinguishes physical file keys from index rows, refuses to project
`file_path` using an actual SQLite authorizer, and verifies whole-file
hashes for equal preview-plus-sentinel prefixes and checks the file and
row caps. This is a **fixture
model**, not the GPUI legacy scanner: no real-user input, path resolver,
binary-version rollback, native picker, NTFS or descriptor-race claim.
