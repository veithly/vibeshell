# Windows native validation

Run on a warm, isolated Windows NTFS VM or dedicated disposable non-admin
account. Use native Rust 1.100+ with MSVC, C++ build tools, GPU drivers and
Python 3.12+. Record the exact commit, CPU and OS build; do not count checks
from older SHAs as a pass. No installer, workflow dispatch, privilege
changes or user profile tests are needed for the checks below.

## Native build and filesystem checks

From a clean checkout, with `TEMP` and `TMP` on the disposable local NTFS
volume (not mapped storage):

```powershell
git rev-parse HEAD
rustc -vV
$m = 'gpui-desktop/Cargo.toml'
cargo check --locked --manifest-path $m --workspace --all-targets
if ($LASTEXITCODE) { throw 'Windows check failed' }
cargo test --locked --manifest-path $m -p vibeshell-native-core --lib profile_import::
if ($LASTEXITCODE) { throw 'Windows profile and NTFS import tests failed' }
cargo test --locked --manifest-path $m -p vibeshell-native-core --lib ui_preferences_import::
if ($LASTEXITCODE) { throw 'Windows preference projection tests failed' }
cargo test --locked --manifest-path $m -p vibeshell-native-core --lib preview_path_tests::
if ($LASTEXITCODE) { throw 'Windows preview profile guard tests failed' }
cargo test --locked --manifest-path $m -p vibeshell-native-core --lib loopback::
if ($LASTEXITCODE) { throw 'Windows fixture transport tests failed' }
cargo test --locked --manifest-path $m -p vibeshell-gpui --features ui-tests
if ($LASTEXITCODE) { throw 'Windows GPUI tests failed' }
$bridge = & cargo test --locked --color never --manifest-path $m -p vibeshell-native-core --features loopback-fixture --test bridge_cli 2>&1
$bridgeExit = $LASTEXITCODE
$bridge | Out-Host
if ($bridgeExit -ne 0 -or -not ($bridge -match '^test result: ok\. 3 passed; 0 failed; 0 ignored;')) {
    throw 'Expected all 3 Windows companion process tests to pass'
}
```

For each targeted run, confirm a nonzero test count; Cargo can exit successfully
when a filter or disabled feature selects no tests. Confirm the Windows-only
lexical prefix case actually ran. Explicit UNC,
verbatim UNC, device names and drive-relative paths must be rejected before
the scanner calls the filesystem. Use only the lexical test for network
prefixes, never contact a share to validate rejection. The tests also check
hard links to closed SQLite, an ordinary closed path with non-ASCII,
`#` and `%`, and read-only projection without sidecars. The preview guard
also refuses hard-linked synthetic key, trust and preference-lock files
before creating its own SQLite database. On a local NTFS volume separately
make the `recordings` entry inside a *new disposable preview directory* a
junction to the synthetic legacy fixture directory. Confirm refusal, no new
files and byte-identical original. If testing an override that is itself a
junction, it must lead into the **disposable account's** actual protected
Tauri default root; the guard cannot identify arbitrary unlinked fixture
copies by path. Keep an empty unlinked preview control which succeeds. Never
target a real profile, grant administrator privileges, or provision network
mappings. If the filesystem or account cannot create the fixture links,
mark the relevant case **Blocked**.

SQLite's Win32 VFS does not guarantee enforcing `NOFOLLOW` at open. These
checks exercise pre-existing links/reparse points, not concurrent directory
replacement. Drive prefixes cannot prove the disk is local, and the
bundled VFS may impose stricter path-length limits than the OS. Record the
normal and long path outcomes separately, never hide a failure by switching
to a shorter path after a long-path claim. The Unix IPC and file permission
tests are not Windows named-pipe ACL or NTFS DACL validation.

## Native package and real pointer gates (separate sign-off)

```powershell
py -3.12 scripts/package-gpui.py --debug
if ($LASTEXITCODE) { throw 'Windows local preview package failed' }
```

Verify the printed ZIP against `SHA256SUMS.txt`, and open `preview.json`
from the extracted folder. Check `commit`, native MSVC `target`, and
every recorded hash. Use the **printed extracted .exe**, not an older Cargo
binary. A successful ZIP is not a launch. Give the app a new absolute
`VIBESHELL_GPUI_DATA_DIR` and record start, close, restart and a known synthetic
state. Follow the [rollback rehearsal](rollback-rehearsal.md) for A/B
independence, native picker and rollback. Confirm no change to default
file/CLI routes or to the old app, and verify signed installation, publisher
trust and update rollback separately before any replacement.

For native drag tests, check the intended unlocked desktop, actual
foreground owner and window coordinates before sending input. If the fixture
will not take foreground, stop without sending pointer events. Do not
bypass session restrictions. Apply [W1–W7 and S2–S4](desktop-ab.md) twice
including control exclusions, titlebar moves, Snap, two scales, terminal IME,
and tear-out/return preserving an active fixture session. Distinguish
rendering, physical user-input, and package evidence in the report; a
linked .exe, virtual test platform or logged-in WTS session is not a
foreground test.
