# Local service

Synapse runs as one local process that listens on `127.0.0.1` only. Registration commands write directly to the same state directory, so they work whether or not the service runs.

## State directory

| System | Default |
| --- | --- |
| macOS | `~/Library/Application Support/Synapse` |
| Linux | `$XDG_STATE_HOME/synapse`, else `~/.local/state/synapse` |
| Windows | `%LOCALAPPDATA%\Synapse` |

Override it with `--state-dir DIR` or `SYNAPSE_STATE_DIR`. On Unix the directory is created with mode 0700. It holds:

- `synapse.db`: the registry, browser tokens, the file index, records, saved tasks and personal notes.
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

## Index

The service indexes each registered checkout when it starts, when a checkout first appears (for example after `synapse init` in another terminal), when files change, and at least every five minutes. Passes run after 300 ms without events, or at most every 2 s during a long burst. Nothing in the project is executed.

Each indexed file gets one row. TypeScript, TSX and exported SAP files also get facts, edges and gaps, as described in [React and TypeScript analysis](analyzers/react.md) and [SAP analysis](analyzers/sap.md). `synapse status` shows each checkout's state:

```text
work    /home/dev/src/shop    <checkout id>
  ready, 120 files, 0 stale, 1 failed
  src/legacy.txt: file is larger than 2 MiB
```

A file is stale when its rows were not produced from its current content, for example after a failed analysis or write. A failed write is retried on the next pass, a failed analysis when the file or the analyzer changes. `failed` counts files with an error, and each is listed under its checkout. `synapse status --json` and `GET /api/status` carry the same figures in an `index` object, or `null` before the first pass starts.

### Exclusions

These are never indexed, whatever an ignore file says:

- Directories named `.git`, `.hg`, `.svn`, `node_modules`, `bower_components`, `__pycache__`, `.gradle`, `Pods`, `DerivedData`, `.ssh`, `.aws`, `.gnupg`, `.docker` and `.kube`. Matching ignores case. Also any directory holding `CACHEDIR.TAG` or `pyvenv.cfg`.
- Linked Git worktrees and other registered checkouts nested inside this one. Submodules stay in.
- Secrets: `.env` and `.env.*` except `.example`, `.sample` and `.template`; `*.pem`, `*.key`, `*.p12`, `*.pfx`, `*.jks`, `*.keystore` and `*.kdbx`; SSH private keys; `.netrc`, `.npmrc`, `.pypirc`, `.pgpass`, `.htpasswd`, `.git-credentials`, `credentials` and `credentials.json`; `secrets.*` in YAML, JSON or TOML; `service-account*.json`; and any file with a `PRIVATE KEY` block.
- Symbolic links, FIFOs and other non-regular files. Binary files, which have a NUL in their first 8 KB, get no row. Files over 2 MiB get an error row and no facts.

`.gitignore` files are honored, including nested ones and negations, with or without Git. Parent directories' ignore files are not read, so a worktree inside an ignored folder still indexes. Add `.synapseignore` to any directory to exclude more, with the same syntax. It cannot bring back an always-excluded name, such as `.env`.

### Rebuild

```sh
synapse rebuild [PATH] [--workspace NAME]
```

Deletes the checkout's file rows and index state, so a running service reads every file again within a second or so. Results already cached for the same content are reused, and records stay.

## Tasks and notes

Saved tasks and personal notes are managed on the state directory, as `init` and `rebuild` are:

```sh
synapse tasks                        # id, open or closed, saves, title and checkout, newest save first
synapse forget 1a2b3c4d              # delete a task and every save of it
synapse personal add "…"             # a private note; prints its id
synapse personal list
synapse personal forget ID
synapse personal share 1a2b3c4d      # let this task show the personal notes on resume
synapse personal unshare 1a2b3c4d
```

Personal notes leave the state directory only through a task that shares them. No HTTP route or MCP tool lists tasks or notes, so an agent can resume a task only if someone gives it the id. `rebuild` keeps tasks: a resume after it reports only real changes. `forget` removes every row of the task. The calls are described in [queries](query.md#handover).

## Records

Notes and features that people write on facts, and how they are shared through Git under `.synapse/knowledge/`, are in [records](knowledge.md). The routes are `GET /api/knowledge`, `POST /api/knowledge/save`, `…/forget`, `…/export`, `…/import` and `…/keep`.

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

Routes: `GET /api/status` (each checkout carries its `index`), `POST /api/checkouts` (`{"root", "workspace"}`), `GET /api/resolve?path=&workspace=`, `POST /api/save` and `GET /api/resume`, described in [queries](query.md#handover). `GET /api/knowledge` and the `POST /api/knowledge/…` writes are described in [records](knowledge.md). The query routes `GET /api/find`, `/api/explore`, `/api/impact`, `/api/context` and `/api/expand` are described in [queries](query.md), and `GET /api/map` in [the explorer](explorer.md). Every other `GET` path serves the web interface, which holds no project data. Responses send `Cache-Control: no-store`, `Referrer-Policy: no-referrer`, `X-Content-Type-Options: nosniff` and a `Content-Security-Policy` that allows only the service itself.

## Recovery

- **Service will not start with "already running".** Another `serve` holds the lock. Run `synapse status` to see its address. If `status` reports `stopped`, start again.
- **Stale `service.json` after a crash.** Harmless. `status` ignores it, and the next `serve` overwrites it.
- **Checkout shows `failed`.** Read the file lines under it. A missing or unreadable root keeps the old rows and retries on the next pass. A folder that cannot be read keeps its old rows, and the rest of the checkout still updates. After moving a checkout, register the new location with `synapse init`.
- **Database newer than the binary.** `serve`, `init` and the other commands refuse with a schema version error and leave `synapse.db` unchanged. Use the newer binary.

## Reset the credential

```sh
synapse reset-credential
```

This replaces `credential`, deletes every browser token and works while the service runs. Old bearer values and session cookies return 401 at once. Open the browser again with `synapse login`.

## Limits

- Loopback only and single user: anyone who can read the state directory owns the registry.
- One SQLite connection behind a mutex serializes registry calls.
- Only TypeScript, TSX and exported SAP files have analyzers. Other files get file rows only, so they have no symbols, edges or search results yet.
- Search matches text of three or more characters.
- Changes the OS does not report are picked up by the five-minute pass. A quick pass trusts size and mtime, so an edit that keeps both is seen only by a full pass.
- The analysis cache is never pruned.
- A path is an escape when a registered root it passes through does not contain the link target. A link into a nested checkout inside the same outer checkout is not an escape, and the nested checkout wins.
