# GPUI: review SSH output from the CLI or MCP

This preview companion is separate from the production `vibeshell` CLI,
Tauri daemon and Gateway. It has no session creation, input, shell command,
file, credential or write operations. It does **not** replace the full CLI.
A normal launch has no companion listener.

## Use

1. Build from the checkout. The helper is a separate binary, not installed by
   the preview app. Run it from its trusted build location or install it on
   your PATH. Use the same OS account and the same preview profile for both
   programs (including `VIBESHELL_GPUI_DATA_DIR` if set).
   ```sh
   cargo build --locked --manifest-path gpui-desktop/Cargo.toml -p vibeshell-native-core --bin vibeshell-session
   ```
2. In GPUI, connect to a saved SSH server you control. Complete host-key
   review first. Open **Agent review** (shield), then **Enable read requests**.
   Keep the panel visible. The link ID identifies a private per-session ticket;
   it is not a key. Never give another user or a service the ticket file.
3. Use **Copy CLI command** to request an excerpt with
   `vibeshell-session read <link-id>`. To request less, append
   `--max-bytes 256` (decimal, 1 to 4096, default 4096). It limits the tail
   before escaping; even a one-byte request needs a fresh review. A partial
   UTF-8 character at the cut can appear as a replacement character.
   For an MCP client, use a stdio server
   with the full path of this helper as `command` and
   `["mcp", "<link-id>"]` as `args`. The sole tool is `session_read`,
   with optional integer `max_bytes` from 1 to 4096, default 4096. The limit
   applies to the source bytes, not the length of the escaped text.
4. Inspect the exact frozen excerpt in GPUI. **Deny read** if unexpected or if
   it contains sensitive data. Otherwise select **I reviewed this text**,
   then **Share once** to approve just that request.
   Treat the returned output as sensitive, untrusted data. An MCP client may
   transmit it to a model. A request expires in 45 seconds. **Stop link** or
   close the panel to revoke pairing. Moving to another session or a modal,
   hiding the window, or moving the tab between windows also revokes it.
   A fresh link needs new client arguments.
5. **Latest** and **Older** show review events for this session by default.
   **Show whole profile** includes other sessions in this preview profile;
   **Show this session** or reopening Agent review returns to the narrower view.
   These controls never enable a link. Each page filters up to 40 activity
   records, so an empty page can still have older reviews. Approved records
   reflect the decision, not a guarantee the client received
   the reply. The bridge stores metadata only, not the transcript. Existing
   SSH recording preferences and client-side logs are separate.

## Boundary and checks

The ephemeral listener uses IPv4 loopback, an authenticated encrypted exchange
with fresh connection challenges, and a per-link key. The Unix ticket is in
a mode-0700 directory with a mode-0600 file. On Windows the key uses current-user
DPAPI. Any program running as the same OS user may request a read; the CLI/MCP
label is self-reported, not process authentication. Reject unsolicited prompts.
There is no persistent access grant. An exited app cannot answer; a crash may
leave a stale ticket with no live listener.

Run from `gpui-desktop` using disposable profiles and the local SSH fixture:
```sh
cargo test --locked -p vibeshell-native-core --features loopback-fixture --test bridge_cli
cargo test --locked -p vibeshell-native-core --features loopback-fixture --lib timeout_revokes
cargo test --locked -p vibeshell-gpui --features ui-tests --bin vibeshell-gpui agent_toolbar
```

The first test target exercises the actual CLI/stdio child processes. The last
uses GPUI test-platform clicks, not an OS keyboard or mouse test. Repeat with
the packaged companion on each target before claiming distribution parity.
