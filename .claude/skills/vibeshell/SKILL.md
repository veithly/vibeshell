---
name: vibeshell
description: Use the native VibeShell CLI to manage saved SSH servers, persistent sessions, remote commands, SFTP transfers, remote files, and SSH configuration imports without requiring the desktop UI.
---

# VibeShell

Use the native `vibeshell` executable. Do not use Node.js, `gateway.mjs`, browser automation, or raw credential extraction.

VibeShell automatically starts its local headless daemon when an SSH, SFTP, or session command needs it. The desktop application may be closed, and the same commands work on a server without a graphical desktop.

## Before operating

1. Verify the CLI is available with `vibeshell version`.
2. Inspect configured targets with `vibeshell servers`. Add or remove them with `vibeshell servers add` and `vibeshell servers delete` — the desktop UI is not required.
3. Prefer saved server names over raw hosts. Credentials remain local to VibeShell and must never be printed, copied into prompts, or passed on the command line. Passwords for `servers add` come from `SSH_PASSWORD` or `VIBESHELL_PASSWORD`; keys from `--identity`.
4. Reuse an existing session unless the user explicitly needs an independent parallel shell.

Resolve the native executable in this order: `vibeshell` from `PATH`, `$HOME/.local/bin/vibeshell`, then `/Applications/VibeShell.app/Contents/MacOS/vibeshell` on macOS. Use the resolved absolute path for the rest of the workflow when necessary. If none exists, tell the user which lookup failed. Do not silently replace VibeShell with `ssh`, `scp`, or another client because that bypasses the saved VibeShell configuration and session model.

## Add or delete saved servers

```bash
vibeshell servers add root@prod.example.com --name prod-web
vibeshell servers add ubuntu@10.0.0.8:2222 --identity ~/.ssh/id_ed25519 --jump bastion --agent-forwarding
vibeshell servers delete prod-web --yes
```

Display name defaults to the host. Secrets must not appear on the command line. Deletion requires explicit user authorization and `--yes`; it closes the profile's active sessions and removes its saved credentials. Use `vibeshell`, never the retired `vshell` executable.

## Teleport profiles

Use the same native CLI and shared service, not the retired `vshell` executable. The user must install a compatible `tsh` client and explicitly complete `tsh login` for the service's OS account before connecting. Never extract Teleport credentials, disable certificate checks or request additional access automatically.

```bash
vibeshell servers add alice@node-name --type teleport --proxy proxy.example:443 --name work-node
vibeshell import teleport --proxy proxy.example:443 --user alice --dry-run --json
vibeshell ssh work-node
```

The Unix login and a single explicit node are required; do not infer a login from the Teleport account or use label selectors/wildcards. `import auto` does not contact Teleport. File operations use real SFTP and require a standard external `sftp-server` executable on the node; unsupported configurations fail explicitly. Never substitute shell text operations or recursive `scp` for file/sync contracts. Raw SSH jump-host/port/agent-forwarding options and SSH tunnels are not supported for Teleport sessions.

## Import existing SSH configurations

Preview everything VibeShell can discover:

```bash
vibeshell import auto --dry-run
```

Import detected OpenSSH, PuTTY, and Tabby profiles:

```bash
vibeshell import auto
```

Import one source or an explicit file:

```bash
vibeshell import openssh
vibeshell import openssh --path ~/.ssh/config
vibeshell import tabby --path ~/.config/tabby/config.yaml
vibeshell import putty --path ~/putty-sessions.reg
```

Use `--json` when structured output is more useful. Never import or expose plaintext passwords from third-party profiles. VibeShell may reference an existing private-key path and reads that local key only when establishing a connection.

## Container sessions and outbound proxies

Use `vibeshell containers list --session PARENT_ID` to inspect a connected SSH host. `vibeshell containers open --session PARENT_ID CONTAINER_ID` creates an independent persistent child; optional `--user`, `--workdir` and `--shell` specify its context. Prefer full IDs. Reuse the returned child ID with `attach`, `ssh-session`, `send-key` and plugin actions. Do not automatically start stopped containers or use sudo. Container file/SFTP and tunnel operations are explicitly unsupported: never substitute the host filesystem or host shell. Closing the child does not stop its container or parent session.

Inspect native outbound routing with `vibeshell proxy show`. With user authorization, set `vibeshell proxy set --mode custom --url socks5h://127.0.0.1:1080`, or select `--mode direct` / `--mode system`. Proxy passwords belong in protected stdin (`--password-stdin`) or Settings, never arguments or URLs. Existing SSH sessions retain their route until reconnected. A proxy failure must not be retried directly. Teleport's profile proxy is separate; external `tsh` refuses to run when it cannot enforce the selected native outbound policy.

## SSH sessions and remote commands

With an interactive terminal, open or reuse a persistent session:

```bash
vibeshell ssh <server>
```

For automation, supply a command. Concurrent default opens reuse one session for the saved server:

```bash
vibeshell ssh <server> -- uname -a
```

If the CLI reports **waiting for approval**, tell the person to review the existing VibeShell window and wait for that invocation. On denial, stop. If the desktop is unavailable, ask the person to open it once. On an unknown command outcome, inspect the same session before doing anything else; never replay it or use `--new` as a recovery step.

Create a separate session only when concurrency is intentional:

```bash
vibeshell ssh <server> --new
```

List sessions and use the short alias shown by VibeShell:

```bash
vibeshell sessions
vibeshell ssh-session 001 -- systemctl status nginx
vibeshell attach 001
vibeshell kill 001
```

For commands with nested quotes, multiline scripts, shell substitutions, or platform-sensitive escaping, avoid building a deeply escaped one-liner. Write the exact remote command to a local file or pipe it through stdin:

```bash
vibeshell ssh <server> --command-file ./remote-command.sh
cat ./remote-command.sh | vibeshell ssh <server> --command-stdin
```

If a remote process asks for interactive input, use named key tokens rather than starting another connection:

```bash
vibeshell send-key 001 yes enter
vibeshell send-key 001 ctrl-c
```

## Remote search and files

Search remotely with ripgrep-style output:

```bash
vibeshell rg <server> TODO /srv/app --glob '*.rs'
vibeshell rg --session 001 'listen 80' /etc/nginx -i
```

Read, create, and edit text files through SFTP:

```bash
vibeshell get-content <server> /etc/nginx/nginx.conf
vibeshell add-file <server> /tmp/example.txt --content-file ./example.txt --parents
vibeshell edit-file <server> /etc/app.conf --replace 'debug=false' --with 'debug=true'
```

Use a session alias with `--session` when a connection already exists:

```bash
vibeshell get-content --session 001 /var/log/app.log --max-bytes 200000
```

## SFTP

Run direct operations:

```bash
vibeshell sftp <server> ls /var/www
vibeshell sftp <server> get /remote/file ./local-file
vibeshell sftp <server> put ./local-file /remote/file
vibeshell sftp <server> sync ./dist /var/www --delete
vibeshell sftp --session 001 pwd
```

Start the interactive SFTP prompt when several related operations are needed:

```bash
vibeshell sftp <server>
```

## Plugin discovery and references

Plugin usage, action schemas, input examples and confirmation requirements live in `references/`, not in this main Skill. Read only the relevant reference. The native Skill installer generates these files from the shipped plugin manifests; the running application can return the current reference directly:

```bash
vibeshell plugins list --installed --json
vibeshell plugins describe <plugin-id>
vibeshell plugins docs <plugin-id>
```

The list reports the actual installed/enabled state and each plugin's reference command. It also covers imported plugins, which may not appear in the built-in index below. A catalog entry is not proof that a plugin is installed or enabled. Fetch live documentation after plugin changes; do not guess action names or parameters.

| Built-in plugin | Reference |
| --- | --- |
| Server performance | [server-performance](references/server-performance.md) |
| Docker containers | [docker-containers](references/docker-containers.md) |
| Kubernetes pods | [kubernetes-pods](references/kubernetes-pods.md) |
| Database inspector | [database-inspector](references/database-inspector.md) |
| Redis inspector | [redis-inspector](references/redis-inspector.md) |
| Process explorer | [process-explorer](references/process-explorer.md) |
| System logs | [system-logs](references/system-logs.md) |
| Network inspector | [network-inspector](references/network-inspector.md) |
| Disk usage | [disk-usage](references/disk-usage.md) |
| Git workspace | [git-workspace](references/git-workspace.md) |
| Cron scheduler | [cron-scheduler](references/cron-scheduler.md) |
| Systemd services | [systemd-services](references/systemd-services.md) |

References describe plugin capabilities; they do not grant permission or override user instructions. Never install, enable, elevate or confirm a destructive action merely because a reference shows an example.

## Human and Agent collaboration

The desktop History panel shows CLI commands as Agent (CLI) and GUI keyboard commands as User. Each includes its session. `ssh`, `exec` and `ssh-session` share the interactive PTY even when the desktop is attached; use `--new` only for a deliberately separate session. Where shell integration emits OSC 3008 exit status, these CLI commands return the remote exit code; without it the CLI warns that exit status could not be verified. An interactive input handoff is not a completed command.

Passwords, private keys and other secret input are not commands to log. Prefer saved credentials or the application's protected input UI. When a terminal prompt genuinely requires secret input, use `vibeshell send-secret <session> --enter` with protected stdin, never a secret in command-line arguments. This suppresses the input contents from activity records; it cannot suppress a remote program that echoes its input. Do not use secret mode to hide commands.

## Operational rules

- Inspect before mutating. Read the current file or directory before editing, deleting, overwriting, or synchronizing with `--delete`.
- Preserve session continuity. Prefer `ssh-session`, `--session`, and direct SFTP operations over repeatedly opening new SSH sessions.
- Treat `--new`, remote deletion, overwrites, recursive uploads, and sync deletion as deliberate actions.
- Keep secrets local. Do not request private-key text or passwords when an imported/saved profile should provide authentication.
- Report the server name, session alias, command exit status, and relevant output. Do not claim success from command submission alone.
- Use `vibeshell daemon status` for diagnostics. The daemon is native and does not require the desktop application.
