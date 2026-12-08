# Windows shared-terminal output regression

## Diagnosis

The installed U6 desktop and daemon were still 1.2.1. Both displayed remote
sessions had established SSH connections: a read-only SFTP working-directory
request and an independent exec-channel marker succeeded on each. The visible
xterm instance had valid dimensions and canvases, but an empty text buffer.
This was not evidence of invalid passwords or rejected host keys. No credentials,
trust entries, remote files, or system network settings were changed to diagnose it.

The daemon-backed desktop started its session-global output forwarder while
connecting, before the terminal had installed an event listener. The initial
prompt could be emitted and lost. A later attach saw that forwarder in a set
and skipped opening a fresh stream, so it never replayed that prompt. Broadcasting
replay globally also made different windows of one session interfere.

The streaming server additionally started a blocking disconnect read on a
duplicate synchronous Windows pipe handle. Duplicating that handle does not
make its underlying file object asynchronous. The Windows server now checks
peer closure on its own streaming worker instead of keeping a competing read
outstanding while it writes terminal output.

## Changes

Each window/session attachment owns a distinct generation and a cancellable
stream. The frontend installs listeners first; the backend waits for the daemon's
attach acknowledgement and delivers the atomic replay/live sequence only to that
window. A stale cleanup or queued event cannot cancel or write into its replacement.
Closing a silent window closes its stream without decrementing another client's
attachment count. No new SSH session or remote command is created by reattachment.

Failed attachments and unexpected stream closure now expose an in-app retry
action. It rebuilds only the output subscription and terminal view, not the
remote shell. Unknown command completion must still not be treated as success
or cause automatic replay.

The Teleport input path also records a completed PTY write before returning its
task result. If the child exits immediately after consuming that input, its exit
notification must not turn the already-completed write into a cancellation error.
Explicit cancellation of an incomplete write still closes the PTY.

## Repeatable checks

```powershell
node scripts/check-release.mjs v1.2.3
npm test
npm run build
cargo fmt --all -- --check
cargo test --locked -p vibeshell-desktop --lib ipc::socket::streaming_test
cargo test --locked -p vibeshell-desktop --lib remote_output
cargo test --locked -p vibeshell-desktop --lib teleport::pty::tests
cargo test --workspace --locked
```

Streaming tests use a temporary database, an explicitly disconnected synthetic
session, and a unique pipe/socket. They never connect to a saved server, use the
default daemon endpoint, or read stored credentials. They check immediate replay,
live output after an idle period without any client write, cancellation of an
idle observer, multiple clients, attachment-count balance, and replay after return.
Frontend tests cover synchronous replay, failed-attach retry, stale events and
late completion after unmount.

For installed-app acceptance, update both desktop and CLI/daemon, preserve a
consistent data backup, reconnect saved sessions normally, and check prompt
visibility, a harmless marker, SFTP, tab switches, and detach/return. A successful
compile or a backend `connected` flag alone is not UI acceptance. Preserve host
key verification and never log passwords or terminal contents in diagnostics.
