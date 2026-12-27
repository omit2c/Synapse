# Local service

Synapse runs as one local process that listens on `127.0.0.1` only. Registration commands write directly to the same state directory, so they work whether or not the service runs.

## State directory

| System | Default |
| --- | --- |
| macOS | `~/Library/Application Support/Synapse` |
| Linux | `$XDG_STATE_HOME/synapse`, else `~/.local/state/synapse` |
| Windows | `%LOCALAPPDATA%\Synapse` |

Override it with `--state-dir DIR` or `SYNAPSE_STATE_DIR`. On Unix the directory is created with mode 0700. It holds:

- `synapse.db`: the registry and browser tokens.
- `credential`: the local bearer credential, mode 0600.
- `service.lock`: held by a running `serve`.
- `open.lock`: held for a moment while a command opens the database.
- `service.json`: `{"port": N}`, written after the listener binds and removed on clean shutdown.

## Start and stop

```sh
synapse serve            # port 4777
synapse serve --port 0   # any free port, printed on start and in service.json
```

Stop with Ctrl-C (or SIGTERM on Unix, Ctrl-Break on Windows). Only one `serve` can run per state directory. A second one exits with status 1 and names the running address.

## Register checkouts

```sh
synapse init ~/src/shop --workspace work
synapse init                       # current directory, workspace "default"
```

A checkout is a directory. Two worktrees of one Git repository share a project but stay separate checkouts. Registering the same directory again returns the same checkout. A directory can belong to several workspaces. Requests that do not name a workspace then get HTTP 409 with the workspace names. Roots may not contain or sit inside the state directory.

Synapse reads `.git` as a file or directory to find the repository. It never runs Git.

## Status

```sh
synapse status          # "running at http://127.0.0.1:4777" or "stopped", then checkouts
synapse status --json
```

Status trusts `service.json` only while `service.lock` is held. After a crash or SIGKILL the lock is released and status reports `stopped`. Start `serve` again to replace the stale file.

## Sign in to the browser

```sh
synapse login
```

Requires a running service. It prints a one-time URL. The code works once, expires after two minutes, and sets an `HttpOnly`, `SameSite=Strict` session cookie that lasts eight hours.

## API access

Every `/api/*` request needs `Authorization: Bearer <credential>` or the session cookie. Other requests get 401 with a constant body. Each request checks, in order:

1. `Host` must be `127.0.0.1:PORT` or `localhost:PORT`, else 403.
2. `Origin`, if present, must be `http://` plus the same host, else 403.
3. `/api/*` needs a valid credential or session, else 401.
4. A cookie-authenticated write must carry `Origin`, else 403.

Routes: `GET /api/status`, `POST /api/checkouts` (`{"root", "workspace"}`), `GET /api/resolve?path=&workspace=`. Responses send `Cache-Control: no-store`, `Referrer-Policy: no-referrer` and `X-Content-Type-Options: nosniff`.

## Recovery

- **Service will not start with "already running".** Another `serve` holds the lock. Run `synapse status` to see its address. If `status` reports `stopped`, start again.
- **Stale `service.json` after a crash.** Harmless. `status` ignores it, and the next `serve` overwrites it.
- **Database newer than the binary.** `serve`, `init` and the other commands refuse with a schema version error and leave `synapse.db` unchanged. Use the newer binary.

## Reset the credential

```sh
synapse reset-credential
```

This replaces `credential`, deletes every browser token and works while the service runs. Old bearer values and session cookies return 401 at once. Open the browser again with `synapse login`.

## Limits

- Loopback only and single user: anyone who can read the state directory owns the registry.
- One SQLite connection behind a mutex serializes registry calls.
- A path is an escape when a registered root it passes through does not contain the link target. A link into a nested checkout inside the same outer checkout is not an escape, and the nested checkout wins.
